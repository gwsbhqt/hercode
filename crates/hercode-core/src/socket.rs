//! `herdr-core` (`hc`) socket path & binary discovery.

use std::env;
use std::fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Session name (`HC_SESSION` env var, defaults to `"default"`).
pub fn session_name() -> String {
    env::var("HC_SESSION")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "default".to_owned())
}

/// Resolve the `herdr-core` Unix domain socket path matching `hc`'s own discovery rules.
pub fn discover_socket() -> Option<PathBuf> {
    if let Ok(explicit) = env::var("HC_SOCKET") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    if let Some(from_cfg) = socket_from_config() {
        return Some(from_cfg);
    }
    let session = session_name();
    if let Some(run_dir) = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty() && p.is_dir())
    {
        let sock = run_dir.join("herdr-core").join(format!("{session}.sock"));
        if sock.exists() {
            return Some(sock);
        }
    }
    let state = state_dir(&session)?;
    Some(state.join(format!("{session}.sock")))
}

fn state_dir(session: &str) -> Option<PathBuf> {
    if let Some(xdg) = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Some(xdg.join("herdr-core").join(session));
    }
    let home = env::var_os("HOME").map(PathBuf::from)?;
    Some(
        home.join(".local")
            .join("state")
            .join("herdr-core")
            .join(session),
    )
}

fn socket_from_config() -> Option<PathBuf> {
    let config_root = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    let path = config_root.join("herdr-core").join("config.toml");
    let text = fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() == "socket" {
            let unquoted = val.trim().trim_matches('"').trim_matches('\'');
            if !unquoted.is_empty() {
                return Some(PathBuf::from(unquoted));
            }
        }
    }
    None
}

/// Locate the `hc` / `herdr-core` binary on this machine.
pub fn discover_hc_binary() -> Option<PathBuf> {
    if let Ok(explicit) = env::var("HC_BIN") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for rel in ["hc", "herdr-core", "../Helpers/hc"] {
            let p = dir.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        for name in ["hc", "herdr-core"] {
            let p = home.join(".local").join("bin").join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            for name in ["hc", "herdr-core"] {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Return a live socket path, attempting `<hc> server start` if the daemon is not listening yet.
pub fn ensure_server_running() -> Option<PathBuf> {
    let sock = discover_socket()?;
    if can_connect(&sock) {
        return Some(sock);
    }
    let bin = discover_hc_binary()?;
    let status = Command::new(bin)
        .args(["server", "start"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if can_connect(&sock) {
            return Some(sock);
        }
        thread::sleep(Duration::from_millis(50));
    }
    None
}

fn can_connect(sock: &Path) -> bool {
    UnixStream::connect(sock).is_ok()
}

/// Read the `command:` field from `~/.config/herdr-core/templates/<name>.md`.
pub fn read_template_command(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
        return None;
    }
    let config_root = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    let path = config_root
        .join("herdr-core")
        .join("templates")
        .join(format!("{name}.md"));
    let text = fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        if let Some((key, val)) = trimmed.split_once(':')
            && key.trim() == "command"
        {
            let cmd = val.trim();
            if !cmd.is_empty() {
                return Some(cmd.to_owned());
            }
        }
    }
    None
}
