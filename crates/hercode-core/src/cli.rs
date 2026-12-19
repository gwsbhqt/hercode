//! Pre-GUI CLI subcommands for HerCode (`skill`, `--skill`, `hc`, `install-skill`).
//!
//! Runs before any window/AppKit/winit initialization so agents and shell scripts can invoke
//! `hercode` directly as a thin, auto-starting wrapper around `herdr-core` (`hc`).

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::socket;

/// Canonical `SKILL.md` installed by `hercode install-skill` (and displayed by `hercode skill`).
pub const SKILL_MD: &str = r#"---
name: hercode
description: 在 HerCode（基于 herdr-core / hc）终端工作区中编排多 Agent 协作、派发子会话、等待与回传结果。当 `$HC_TERMINAL_ID` 存在，或需要启动/管理持久化 `hc` 会话与模板角色（debugger、implementer、reviewer）时使用。
---

# hercode

HerCode 把主工作区终端标签接到 `herdr-core`（`hc`）持久化会话上，供人和多个 Agent 共同观看、接管与协作。

## 关键约定

- **主工作区 vs 底部抽屉**：主工作区标签是持久化 `hc` 会话（显示在左侧 Sessions 列表）；底部抽屉是临时本地 PTY，不进 `hc`，也不会出现在 Sessions 列表。
- **你的地址**：若环境变量 `$HC_TERMINAL_ID` 已设置，你正运行在 HerCode / `hc` 会话中，`$HC_TERMINAL_ID` 就是你的地址。你启动的终端默认是你的子会话，随你结束而结束（除非加 `--outlive-parent`）。
- **统一入口**：直接用 `hc <args...>` 或 `hercode hc <args...>`；`hercode hc` 会自动定位 `hc` 并在需要时拉起 `herdr-core` 服务，透传参数、标准 IO 与退出码。
- **现成模板**：先跑 `hc templates` / `hercode hc templates` 查看角色模板（`~/.config/herdr-core/templates/`，如 `debugger`、`implementer`、`reviewer`）。

## 派发子 Agent 与等待

```sh
# 用模板派发（始终带 --bg、清晰命名和范围，把首条任务写进 run）
hercode hc run --bg --name review --cwd /path/to/repo reviewer "只审 src/x.rs，只读不改文件、不再派生子 Agent。完成或卡住时执行 hc send $HC_TERMINAL_ID 回传结论或阻塞。"

# 后台执行慢命令（构建、测试、CI），不阻塞自己接收消息
hercode hc run --bg --rm --no-notify --name test cargo test

# 查看与等待（不要 sleep 轮询，也不要在单次工具调用里循环 wait）
hercode hc ls --table
hercode hc get review
hercode hc wait --children all    # 或 --children any / hc wait <t>
hercode hc read --lines 100 review

# 收尾清理已回收的子会话
hercode hc kill review && hercode hc rm review
```

- 启动带首条任务的 Agent 后检查返回里的 `first_message.sent`；若为 `false`，先 `hc read <t>` 处理确认弹窗或就绪问题，不要盲目重发。
- 若使用 Codex，必须带 `--no-daemon`，否则命令会在 `hc` 之外执行。

## 作为子 Agent 回传

收到 `<hc from="tX ..." reach="hc send tX ...">` 或任务要求向父会话汇报时，无论完成还是卡住，都直接执行：

```sh
hc send <parent> "<结论或阻塞，长内容写文件并传路径>"
# 或
hercode hc send <parent> "<结论或阻塞>"
```

不要只发“收到”之类的空确认。

## 进阶与安装

- 查看完整 `hc` 参数与跨机手册：`hercode skill`（组合本说明与实时 `hc --skill`）。
- 写入通用技能目录 `~/.agents/skills/hercode/SKILL.md`：`hercode install-skill`。
- 不要擅自执行 `hc server stop` 或重启用户正在使用的 core；隔离测试需使用独立的 `HC_SESSION` 与临时 XDG 目录。
"#;

/// Dispatch HerCode pre-GUI CLI subcommands.
///
/// Returns `Some(exit_code)` when a HerCode CLI subcommand was handled (caller must exit without
/// launching the GUI), or `None` to fall through to normal `winc_app::run()`.
pub fn dispatch<I>(args: I) -> Option<i32>
where
    I: IntoIterator<Item = OsString>,
{
    let args: Vec<OsString> = args.into_iter().collect();
    let first = args.first()?.to_str()?;
    let rest = &args[1..];
    match first {
        "skill" | "--skill" => Some(cmd_skill(rest)),
        "hc" => Some(cmd_hc(rest)),
        "install-skill" => Some(cmd_install_skill(rest)),
        _ => None,
    }
}

fn cmd_skill(args: &[OsString]) -> i32 {
    if let Some(first) = args.first() {
        if matches!(first.to_str(), Some("-h" | "--help")) && args.len() == 1 {
            println!("Usage: hercode skill (alias: hercode --skill)");
            return 0;
        }
        eprintln!(
            "hercode skill: unexpected argument `{}`",
            first.to_string_lossy()
        );
        eprintln!("Usage: hercode skill (alias: hercode --skill)");
        return 2;
    }

    let mut out = io::stdout().lock();
    let mut err = io::stderr().lock();
    run_skill(&mut out, &mut err, socket::discover_hc_binary().as_deref())
}

fn run_skill<W1: Write, W2: Write>(out: &mut W1, err: &mut W2, hc_bin: Option<&Path>) -> i32 {
    let body = strip_frontmatter(SKILL_MD);
    if writeln!(out, "{body}").is_err() {
        return 1;
    }
    let Some(bin) = hc_bin else {
        let _ = writeln!(
            err,
            "hercode: note: `hc` binary not found; install herdr-core (or set HC_BIN) to append live `hc --skill` guidance."
        );
        return 0;
    };
    match Command::new(bin).arg("--skill").output() {
        Ok(output) if output.status.success() => {
            if write!(out, "\n---\n\n").is_err() || out.write_all(&output.stdout).is_err() {
                return 1;
            }
            if !output.stdout.ends_with(b"\n") && writeln!(out).is_err() {
                return 1;
            }
            0
        }
        Ok(output) => {
            let _ = err.write_all(&output.stderr);
            let _ = writeln!(
                err,
                "hercode: `hc --skill` exited with status {}",
                status_code(&output.status)
            );
            status_code(&output.status)
        }
        Err(e) => {
            let _ = writeln!(
                err,
                "hercode: failed to run `{}` --skill: {e}",
                bin.display()
            );
            1
        }
    }
}

fn cmd_hc(args: &[OsString]) -> i32 {
    let Some(bin) = socket::discover_hc_binary() else {
        eprintln!(
            "hercode: could not find `hc` (herdr-core) binary; install herdr-core or set HC_BIN"
        );
        return 127;
    };
    if should_autostart(args) {
        // Best-effort auto-start: if it fails, still run `hc` so it emits its structured error.
        let _ = socket::ensure_server_running();
    }
    match Command::new(&bin)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
    {
        Ok(status) => status_code(&status),
        Err(e) => {
            eprintln!("hercode: failed to execute `{}`: {e}", bin.display());
            126
        }
    }
}

fn cmd_install_skill(args: &[OsString]) -> i32 {
    if let Some(first) = args.first() {
        if matches!(first.to_str(), Some("-h" | "--help")) && args.len() == 1 {
            println!("Usage: hercode install-skill");
            return 0;
        }
        eprintln!(
            "hercode install-skill: unexpected argument `{}`",
            first.to_string_lossy()
        );
        eprintln!("Usage: hercode install-skill");
        return 2;
    }

    let Some(home) = env::var_os("HOME").map(PathBuf::from) else {
        eprintln!("hercode install-skill: HOME environment variable is not set");
        return 1;
    };
    match install_skill_into(&home) {
        Ok(path) => {
            println!("Installed {}", path.display());
            0
        }
        Err(e) => {
            eprintln!("hercode install-skill: {e}");
            1
        }
    }
}

fn install_skill_into(home: &Path) -> io::Result<PathBuf> {
    let dir = home.join(".agents").join("skills").join("hercode");
    fs::create_dir_all(&dir)?;
    let path = dir.join("SKILL.md");
    fs::write(&path, SKILL_MD)?;
    Ok(path)
}

fn should_autostart(args: &[OsString]) -> bool {
    let Some(first) = args.first().and_then(|a| a.to_str()) else {
        return false;
    };
    !matches!(
        first,
        "--help" | "-h" | "--version" | "-V" | "--skill" | "help" | "server" | "update" | "completions"
    )
}

fn strip_frontmatter(md: &str) -> &str {
    let Some(rest) = md.strip_prefix("---\n") else {
        return md;
    };
    if let Some(idx) = rest.find("\n---\n") {
        rest[idx + 5..].trim_start_matches('\n')
    } else {
        md
    }
}

fn status_code(status: &std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    if let Some(sig) = status.signal() {
        return 128 + sig;
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn os_args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "hercode-cli-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn dispatch_returns_none_for_gui_args() {
        assert_eq!(dispatch(os_args(&[])), None);
        assert_eq!(dispatch(os_args(&["."])), None);
        assert_eq!(dispatch(os_args(&["--help"])), None);
        assert_eq!(dispatch(os_args(&["plugin", "list"])), None);
    }

    #[test]
    fn should_autostart_skips_meta_and_server_commands() {
        assert!(!should_autostart(&os_args(&[])));
        assert!(!should_autostart(&os_args(&["--help"])));
        assert!(!should_autostart(&os_args(&["-h"])));
        assert!(!should_autostart(&os_args(&["--version"])));
        assert!(!should_autostart(&os_args(&["--skill"])));
        assert!(!should_autostart(&os_args(&["help", "run"])));
        assert!(!should_autostart(&os_args(&["server", "stop"])));
        assert!(!should_autostart(&os_args(&["update"])));
        assert!(should_autostart(&os_args(&["ls"])));
        assert!(should_autostart(&os_args(&["run", "--bg", "echo", "hi"])));
    }

    #[test]
    fn strip_frontmatter_removes_yaml_header() {
        let body = strip_frontmatter(SKILL_MD);
        assert!(body.starts_with("# hercode\n"));
        assert!(!body.contains("name: hercode"));
    }

    #[test]
    fn install_skill_writes_valid_skill_md() {
        let dir = temp_dir("install");
        let path = install_skill_into(&dir).expect("install");
        assert_eq!(path, dir.join(".agents/skills/hercode/SKILL.md"));
        let content = fs::read_to_string(&path).expect("read");
        assert!(content.starts_with("---\nname: hercode\n"));
        assert!(content.contains("hercode hc"));
        assert!(content.contains("$HC_TERMINAL_ID"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn run_skill_handles_missing_hc_binary() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_skill(&mut out, &mut err, None);
        assert_eq!(code, 0);
        let stdout = String::from_utf8(out).expect("utf8");
        let stderr = String::from_utf8(err).expect("utf8");
        assert!(stdout.contains("# hercode"));
        assert!(stdout.contains("$HC_TERMINAL_ID"));
        assert!(stderr.contains("`hc` binary not found"));
    }

    #[test]
    fn unexpected_args_return_exit_code_2() {
        assert_eq!(cmd_skill(&os_args(&["extra"])), 2);
        assert_eq!(cmd_install_skill(&os_args(&["extra"])), 2);
        assert_eq!(cmd_skill(&os_args(&["--help"])), 0);
        assert_eq!(cmd_install_skill(&os_args(&["--help"])), 0);
    }
}
