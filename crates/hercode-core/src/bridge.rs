//! Drop-in `winc_pty::client::Client` counterpart backed by `herdr-core` (`hc`).
//!
//! Runs a dedicated single-threaded worker owning `winc_pty::Terminal` instances (since
//! `Terminal` is intentionally `!Send`), feeding raw `hc` attach byte streams into them and
//! emitting `FromHelper` messages back to `winc-app`.
//!
//! Closing a tab or exiting HerCode only detaches the viewer channel (`FrameKind::Close`);
//! underlying `hc` terminals stay alive with `keep: true` and `die_with_parent: false`.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;

use winc_pty::Terminal;
use winc_pty::client::{Client, Poll};
use winc_pty::protocol::{FromHelper, MAGIC, Size, StartFailure, Theme, ToHelper, VERSION};

use crate::client::{AgentInfo, ChannelEvent, HcClient};
use crate::socket;
use crate::wire::CREDIT_THRESHOLD;

struct TabSession {
    address: String,
    repo: Option<String>,
    channel: u32,
    term: Terminal,
    credit: bool,
    unacked_bytes: usize,
}

enum Cmd {
    ToHelper(ToHelper),
    AttachExisting {
        tab: u16,
        address: String,
        size: Size,
        scrollback: u32,
    },
    Opened {
        tab: u16,
        address: String,
        channel: u32,
        repo: Option<String>,
        size: Size,
        scrollback: u32,
    },
    OpenFailed {
        tab: u16,
        address: Option<String>,
        program: String,
        error: String,
    },
    StaleAttach {
        tab: u16,
        address: String,
    },
    Stream {
        tab: u16,
        event: ChannelEvent,
    },
    ClosedCheck {
        tab: u16,
        address: String,
        still_live: bool,
    },
    StopWorker,
}

struct CmdQueue {
    items: Mutex<VecDeque<Cmd>>,
    cv: Condvar,
}

impl CmdQueue {
    fn new() -> Self {
        Self {
            items: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
        }
    }

    fn push(&self, cmd: Cmd) {
        let mut guard = self.items.lock().unwrap_or_else(PoisonError::into_inner);
        guard.push_back(cmd);
        self.cv.notify_one();
    }

    fn pop(&self) -> Cmd {
        let mut guard = self.items.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(cmd) = guard.pop_front() {
                return cmd;
            }
            guard = self.cv.wait(guard).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Persistent `herdr-core`-backed terminal bridge speaking `ToHelper` / `FromHelper`.
pub struct HcBridge {
    hc: HcClient,
    cmds: Arc<CmdQueue>,
    inbox: Arc<Mutex<VecDeque<FromHelper>>>,
    tab_addrs: Arc<Mutex<HashMap<u16, String>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Drop for HcBridge {
    fn drop(&mut self) {
        self.cmds.push(Cmd::StopWorker);
    }
}

impl HcBridge {
    /// Connect to `herdr-core` (starting the daemon if installed and stopped) and subscribe to
    /// live agent/terminal events.
    pub fn start(wake: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        let sock = socket::ensure_server_running()
            .ok_or_else(|| "herdr-core (hc) not available".to_owned())?;
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let wake_for_hc = Arc::clone(&wake);
        let hc = HcClient::connect(&sock, move || wake_for_hc())
            .map_err(|e| format!("hc connect failed: {e}"))?;
        let _ = hc.list_terminals();
        let _ = hc.subscribe_events();

        let mut initial = VecDeque::new();
        initial.push_back(FromHelper::Hello {
            magic: MAGIC,
            version: VERSION,
            build: "hercode-core (hc)".to_owned(),
        });
        let cmds = Arc::new(CmdQueue::new());
        let inbox = Arc::new(Mutex::new(initial));
        let tab_addrs = Arc::new(Mutex::new(HashMap::new()));

        let w_hc = hc.clone();
        let w_cmds = Arc::clone(&cmds);
        let w_inbox = Arc::clone(&inbox);
        let w_addrs = Arc::clone(&tab_addrs);
        let w_wake = Arc::clone(&wake);
        thread::Builder::new()
            .name("hercode-hc-bridge".into())
            .spawn(move || worker_loop(w_hc, w_cmds, w_inbox, w_addrs, w_wake))
            .map_err(|e| format!("spawn hc bridge failed: {e}"))?;

        wake();
        Ok(Self {
            hc,
            cmds,
            inbox,
            tab_addrs,
            wake,
        })
    }

    pub fn hc(&self) -> &HcClient {
        &self.hc
    }

    pub fn agents(&self) -> (u64, Vec<AgentInfo>) {
        self.hc.agents_snapshot()
    }

    pub fn address_of(&self, tab: u16) -> Option<String> {
        self.tab_addrs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&tab)
            .cloned()
    }

    pub fn tab_for_address(&self, address: &str) -> Option<u16> {
        self.tab_addrs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(_, addr)| addr.as_str() == address)
            .map(|(tab, _)| *tab)
    }

    pub fn active_addresses(&self) -> Vec<String> {
        self.tab_addrs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    /// Attach an existing `hc` terminal (`address`) to tab id `tab` asynchronously.
    pub fn attach_existing(&self, tab: u16, address: String, size: Size, scrollback: u32) {
        self.cmds.push(Cmd::AttachExisting {
            tab,
            address,
            size,
            scrollback,
        });
    }

    pub fn send(&self, message: &ToHelper) {
        self.cmds.push(Cmd::ToHelper(message.clone()));
    }

    pub fn poll(&self) -> Poll {
        let mut guard = self.inbox.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(msg) = guard.pop_front() {
            return Poll::Message(msg);
        }
        if self.hc.is_closed() {
            return Poll::Closed;
        }
        Poll::Empty
    }

    pub fn wake(&self) {
        (self.wake)();
    }

    pub fn refresh_agents(&self) {
        let hc = self.hc.clone();
        let wake = Arc::clone(&self.wake);
        let _ = thread::Builder::new()
            .name("hercode-hc-refresh".into())
            .spawn(move || {
                let _ = hc.list_terminals();
                wake();
            });
    }

    pub fn interrupt_agent(&self, address: String) {
        let hc = self.hc.clone();
        let wake = Arc::clone(&self.wake);
        let _ = thread::Builder::new()
            .name("hercode-hc-interrupt".into())
            .spawn(move || {
                let _ = hc.interrupt_terminal(&address);
                let _ = hc.list_terminals();
                wake();
            });
    }

    pub fn kill_and_remove_agent(&self, address: String) {
        let hc = self.hc.clone();
        let wake = Arc::clone(&self.wake);
        let _ = thread::Builder::new()
            .name("hercode-hc-rm".into())
            .spawn(move || {
                hc.kill_terminal(&address);
                let _ = hc.remove_terminal(&address);
                let _ = hc.list_terminals();
                wake();
            });
    }

    /// Query fresh `hc` state off the UI thread and kill+remove `address` iff it is an idle
    /// plain shell with no live children; otherwise leave it running detached in the background.
    pub fn smart_close_agent(&self, address: String) {
        let hc = self.hc.clone();
        let wake = Arc::clone(&self.wake);
        let _ = thread::Builder::new()
            .name("hercode-hc-smart-close".into())
            .spawn(move || {
                let Ok(list) = hc.list_terminals() else {
                    return;
                };
                if should_kill_on_close(&address, &list) {
                    hc.kill_terminal(&address);
                    let _ = hc.remove_terminal(&address);
                    let _ = hc.list_terminals();
                    wake();
                }
            });
    }

    /// Send a structured text message to `address` via `terminal.send` (arrives as `<hc from=...>`).
    pub fn send_to_agent(&self, address: String, text: String) {
        let hc = self.hc.clone();
        let wake = Arc::clone(&self.wake);
        let _ = thread::Builder::new()
            .name("hercode-hc-send".into())
            .spawn(move || {
                let _ = hc.send_text(&address, &text, false);
                wake();
            });
    }

    /// Spawn a persistent child terminal under `parent` in `cwd`, tagged with `hercode.repo`.
    pub fn spawn_child_agent(
        &self,
        parent: Option<String>,
        name: Option<String>,
        cwd: Option<String>,
        argv: Option<Vec<String>>,
    ) {
        let hc = self.hc.clone();
        let wake = Arc::clone(&self.wake);
        let _ = thread::Builder::new()
            .name("hercode-hc-spawn-child".into())
            .spawn(move || {
                let labels: Vec<(String, String)> = cwd
                    .as_deref()
                    .and_then(|p| std::path::Path::new(p).file_name())
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .map(|repo| vec![("hercode.repo".to_owned(), repo.to_owned())])
                    .unwrap_or_default();
                let _ = hc.run_terminal_with_options(
                    cwd.as_deref(),
                    argv,
                    100,
                    30,
                    name.as_deref(),
                    parent.as_deref(),
                    &labels,
                );
                let _ = hc.list_terminals();
                wake();
            });
    }

    /// Persist `repo -> [address, ...]` into `hc`'s versioned document store (`hercode.state`).
    pub fn save_repo_tabs(&self, repo: String, addresses: Vec<String>) {
        let hc = self.hc.clone();
        let _ = thread::Builder::new()
            .name("hercode-hc-doc-save".into())
            .spawn(move || {
                let (version, mut map) = match hc.doc_get("hercode.state") {
                    Ok(Some((v, winc_config::Json::Object(obj)))) => (v, obj),
                    Ok(Some((v, _))) => (v, std::collections::BTreeMap::new()),
                    Ok(None) => (0, std::collections::BTreeMap::new()),
                    Err(_) => return,
                };
                let arr = winc_config::Json::Array(
                    addresses
                        .into_iter()
                        .map(winc_config::Json::String)
                        .collect(),
                );
                map.insert(repo, arr);
                let _ = hc.doc_set("hercode.state", version, winc_config::Json::Object(map));
            });
    }

    /// Load live saved `hc` terminal addresses for `repo` from `hercode.state`.
    pub fn load_repo_tabs(&self, repo: &str) -> Vec<String> {
        let Ok(Some((_, winc_config::Json::Object(map)))) = self.hc.doc_get("hercode.state") else {
            return Vec::new();
        };
        let (_, agents) = self.hc.agents_snapshot();
        let live: std::collections::HashSet<&str> = agents
            .iter()
            .filter(|a| a.status != crate::client::AgentStatus::Finished)
            .map(|a| a.address.as_str())
            .collect();
        map.get(repo)
            .and_then(winc_config::Json::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(winc_config::Json::as_str)
                    .filter(|addr| live.contains(addr))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Fetch available template names from `hc templates`.
    pub fn templates(&self) -> Vec<String> {
        self.hc.list_templates().unwrap_or_default()
    }

    /// Attempt to start/reconnect to `herdr-core` with exponential backoff (250ms → 5s).
    pub fn start_with_backoff(
        wake: impl Fn() + Send + Sync + 'static,
        max_attempts: u32,
    ) -> Result<Self, String> {
        let mut delay = std::time::Duration::from_millis(250);
        let mut last_err = String::new();
        let wake = Arc::new(wake);
        for attempt in 0..max_attempts.max(1) {
            let w = Arc::clone(&wake);
            match Self::start(move || w()) {
                Ok(bridge) => return Ok(bridge),
                Err(err) => {
                    last_err = err;
                    if attempt + 1 < max_attempts {
                        thread::sleep(delay);
                        delay = (delay * 2).min(std::time::Duration::from_secs(5));
                    }
                }
            }
        }
        Err(last_err)
    }
}

/// Return `true` iff `address` is an idle plain shell with no live child sessions and should
/// be killed & removed when its workspace tab is closed.
///
/// Named agents, template roles, non-shell foreground commands (`pa`/`claude`/`codex`/tasks),
/// `Working`/`Attention` sessions, and parents with live children all return `false` so they
/// remain alive detached in the background.
pub fn should_kill_on_close(address: &str, agents: &[AgentInfo]) -> bool {
    let Some(agent) = agents.iter().find(|a| a.address == address) else {
        return false;
    };
    if !agent.is_plain_shell()
        || agent.template.is_some()
        || agent.status != crate::client::AgentStatus::Idle
    {
        return false;
    }
    let has_live_child = agents.iter().any(|child| {
        child.parent.as_deref() == Some(address)
            && child.status != crate::client::AgentStatus::Finished
    });
    !has_live_child
}

fn command_argv(cmd: &str) -> Vec<String> {
    let trimmed = cmd.trim();
    let path_prefix =
        "export PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:/opt/homebrew/bin:$PATH\"";
    let script = if trimmed.contains([';', '&', '|', '\n']) {
        format!("{path_prefix}; {trimmed}")
    } else {
        format!("{path_prefix}; exec {trimmed}")
    };
    vec!["/bin/sh".to_owned(), "-lc".to_owned(), script]
}

fn push_msg(inbox: &Mutex<VecDeque<FromHelper>>, wake: &(dyn Fn() + Send + Sync), msg: FromHelper) {
    inbox
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push_back(msg);
    wake();
}

fn spawn_open(
    hc: HcClient,
    cmds: Arc<CmdQueue>,
    tab: u16,
    existing_address: Option<String>,
    cwd: Option<String>,
    argv: Option<Vec<String>>,
    name: Option<String>,
    parent: Option<String>,
    size: Size,
    scrollback: u32,
) {
    let _ = thread::Builder::new()
        .name(format!("hercode-hc-open-{tab}"))
        .spawn(move || {
            let repo = cwd
                .as_deref()
                .and_then(|p| std::path::Path::new(p).file_name())
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let address = match existing_address {
                Some(addr) => addr,
                None => {
                    let labels: Vec<(String, String)> = cwd
                        .as_deref()
                        .and_then(|p| std::path::Path::new(p).file_name())
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty())
                        .map(|repo| vec![("hercode.repo".to_owned(), repo.to_owned())])
                        .unwrap_or_default();
                    match hc.run_terminal_with_options(
                        cwd.as_deref(),
                        argv,
                        size.cols.max(1),
                        size.rows.max(1),
                        name.as_deref(),
                        parent.as_deref(),
                        &labels,
                    ) {
                        Ok(addr) => addr,
                        Err(err) => {
                            if let Some(expected_name) = name.as_deref()
                                && let Ok(list) = hc.list_terminals()
                                && let Some(live) = list.into_iter().find(|a| {
                                    a.name == expected_name
                                        && a.status != crate::client::AgentStatus::Finished
                                })
                            {
                                live.address
                            } else {
                                cmds.push(Cmd::OpenFailed {
                                    tab,
                                    address: None,
                                    program: "herdr-core".to_owned(),
                                    error: err,
                                });
                                return;
                            }
                        }
                    }
                }
            };
            let stream_cmds = Arc::clone(&cmds);
            let sink = Arc::new(move |event: ChannelEvent| {
                stream_cmds.push(Cmd::Stream { tab, event });
            });
            match hc.attach(&address, size.cols.max(1), size.rows.max(1), 1000, sink) {
                Ok(channel) => cmds.push(Cmd::Opened {
                    tab,
                    address,
                    channel,
                    repo,
                    size,
                    scrollback,
                }),
                Err(err) => {
                    if err.contains("no terminal") || err.contains("not found") {
                        cmds.push(Cmd::StaleAttach { tab, address });
                    } else {
                        cmds.push(Cmd::OpenFailed {
                            tab,
                            address: Some(address),
                            program: "herdr-core".to_owned(),
                            error: err,
                        });
                    }
                }
            }
        });
}

fn worker_loop(
    hc: HcClient,
    cmds: Arc<CmdQueue>,
    inbox: Arc<Mutex<VecDeque<FromHelper>>>,
    tab_addrs: Arc<Mutex<HashMap<u16, String>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let mut tabs: HashMap<u16, TabSession> = HashMap::new();
    let mut pending_claims: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut theme: Option<Theme> = None;
    let save_repo = |hc: &HcClient, repo: String, tabs: &HashMap<u16, TabSession>| {
        let mut addrs: Vec<String> = tabs
            .values()
            .filter(|s| s.repo.as_deref() == Some(repo.as_str()))
            .map(|s| s.address.clone())
            .collect();
        addrs.sort();
        addrs.dedup();
        let save_hc = hc.clone();
        let _ = thread::Builder::new()
            .name("hercode-hc-doc-save".into())
            .spawn(move || {
                let (version, mut map) = match save_hc.doc_get("hercode.state") {
                    Ok(Some((v, winc_config::Json::Object(obj)))) => (v, obj),
                    Ok(Some((v, _))) => (v, std::collections::BTreeMap::new()),
                    Ok(None) => (0, std::collections::BTreeMap::new()),
                    Err(_) => return,
                };
                map.insert(
                    repo,
                    winc_config::Json::Array(
                        addrs.into_iter().map(winc_config::Json::String).collect(),
                    ),
                );
                let _ = save_hc.doc_set("hercode.state", version, winc_config::Json::Object(map));
            });
    };

    loop {
        match cmds.pop() {
            Cmd::StopWorker => {
                // Detach viewer channels without killing underlying `hc` sessions.
                for (_, session) in tabs.drain() {
                    hc.detach_channel(session.channel);
                }
                tab_addrs
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clear();
                break;
            }
            Cmd::AttachExisting {
                tab,
                address,
                size,
                scrollback,
            } => {
                spawn_open(
                    hc.clone(),
                    Arc::clone(&cmds),
                    tab,
                    Some(address),
                    None,
                    None,
                    None,
                    None,
                    size,
                    scrollback,
                );
            }
            Cmd::Opened {
                tab,
                address,
                channel,
                repo,
                size,
                scrollback,
            } => {
                pending_claims.remove(&address);
                let mut term = Terminal::new(
                    size.cols.max(1) as usize,
                    size.rows.max(1) as usize,
                    scrollback as usize,
                );
                if let Some(t) = theme {
                    term.set_theme(Some(t));
                }
                let effective_repo = repo.or_else(|| {
                    let (_, agents) = hc.agents_snapshot();
                    agents.into_iter().find(|a| a.address == address).and_then(|a| {
                        a.label_value("hercode.repo")
                            .map(str::to_owned)
                            .or_else(|| {
                                std::path::Path::new(&a.cwd)
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned)
                            })
                    })
                });
                tab_addrs
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(tab, address.clone());
                tabs.insert(
                    tab,
                    TabSession {
                        address: address.clone(),
                        repo: effective_repo.clone(),
                        channel,
                        term,
                        credit: true,
                        unacked_bytes: 0,
                    },
                );
                if let Some(repo) = effective_repo {
                    save_repo(&hc, repo, &tabs);
                }
                let list_hc = hc.clone();
                let list_wake = Arc::clone(&wake);
                let _ = thread::Builder::new()
                    .name("hercode-hc-refresh".into())
                    .spawn(move || {
                        let _ = list_hc.list_terminals();
                        list_wake();
                    });
                push_msg(&inbox, &*wake, FromHelper::Process { tab, name: address });
            }
            Cmd::StaleAttach { tab, address } => {
                pending_claims.remove(&address);
                push_msg(&inbox, &*wake, FromHelper::Exited { tab, code: 0 });
            }
            Cmd::OpenFailed {
                tab,
                address,
                program,
                error,
            } => {
                if let Some(addr) = address {
                    pending_claims.remove(&addr);
                }
                push_msg(
                    &inbox,
                    &*wake,
                    FromHelper::Failed {
                        tab,
                        reason: StartFailure::Refused,
                        program,
                        error,
                    },
                );
            }
            Cmd::Stream {
                tab,
                event: ChannelEvent::Data(bytes),
            } => {
                let byte_len = bytes.len();
                let Some(session) = tabs.get_mut(&tab) else {
                    continue;
                };
                session.term.feed(&bytes);
                let replies = session.term.take_responses();
                if !replies.is_empty() {
                    hc.send_automatic_input(session.channel, &replies);
                }
                let events = session.term.take_events();
                let mut emitted = false;
                if let Some(blocks) = session.term.take_blocks() {
                    inbox
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push_back(FromHelper::Blocks {
                            tab,
                            blocks,
                            early: false,
                        });
                    emitted = true;
                }
                for event in events {
                    inbox
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push_back(FromHelper::Event { tab, event });
                    emitted = true;
                }
                if session.credit
                    && let Some(frame) = session.term.take_frame()
                {
                    session.credit = false;
                    inbox
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push_back(FromHelper::Frame { tab, frame });
                    emitted = true;
                }
                session.unacked_bytes += byte_len;
                if session.unacked_bytes >= CREDIT_THRESHOLD {
                    let consumed = session.unacked_bytes as u32;
                    session.unacked_bytes = 0;
                    hc.send_credit(session.channel, consumed);
                }
                if emitted {
                    wake();
                }
            }
            Cmd::Stream {
                tab,
                event: ChannelEvent::Closed,
            } => {
                if let Some(session) = tabs.get(&tab) {
                    let address = session.address.clone();
                    let chk_hc = hc.clone();
                    let chk_cmds = Arc::clone(&cmds);
                    let _ = thread::Builder::new()
                        .name("hercode-hc-close-check".into())
                        .spawn(move || {
                            let still_live = chk_hc
                                .list_terminals()
                                .ok()
                                .is_some_and(|list| {
                                    list.iter().any(|a| {
                                        a.address == address
                                            && a.status != crate::client::AgentStatus::Finished
                                    })
                                });
                            chk_cmds.push(Cmd::ClosedCheck {
                                tab,
                                address,
                                still_live,
                            });
                        });
                }
            }
            Cmd::ClosedCheck {
                tab,
                address,
                still_live,
            } => {
                if tabs.get(&tab).is_some_and(|s| s.address == address) {
                    if still_live {
                        push_msg(&inbox, &*wake, FromHelper::Disconnected { tab });
                    } else {
                        if let Some(session) = tabs.remove(&tab) {
                            tab_addrs
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .remove(&tab);
                            if let Some(repo) = session.repo {
                                save_repo(&hc, repo, &tabs);
                            }
                        }
                        push_msg(&inbox, &*wake, FromHelper::Exited { tab, code: 0 });
                    }
                }
            }
            Cmd::ToHelper(msg) => match msg {
                ToHelper::Spawn {
                    tab,
                    program,
                    args,
                    cwd,
                    scrollback,
                    size,
                    ..
                } => {
                    let prog_str = program.as_deref().and_then(|p| std::str::from_utf8(p).ok());
                    if let Some(addr) = prog_str
                        .and_then(|s| s.strip_prefix("__hc_attach__:"))
                        .filter(|s| !s.is_empty())
                    {
                        spawn_open(
                            hc.clone(),
                            Arc::clone(&cmds),
                            tab,
                            Some(addr.to_owned()),
                            None,
                            None,
                            None,
                            None,
                            size,
                            scrollback,
                        );
                        continue;
                    }
                    let cwd_str = String::from_utf8_lossy(&cwd).into_owned();
                    if let Some(spec) = prog_str
                        .and_then(|s| s.strip_prefix("__hc_tpl__:"))
                        .filter(|s| !s.is_empty())
                    {
                        let (tpl, parent) = match spec.split_once('@') {
                            Some((t, p)) if !p.is_empty() => (t, Some(p.to_owned())),
                            _ => (spec, None),
                        };
                        let Some(cmd) = crate::socket::read_template_command(tpl) else {
                            cmds.push(Cmd::OpenFailed {
                                tab,
                                address: None,
                                program: tpl.to_owned(),
                                error: format!("模板 {tpl} 缺少 command 配置"),
                            });
                            continue;
                        };
                        let (_, agents) = hc.agents_snapshot();
                        if let Some(live) = agents
                            .iter()
                            .find(|a| a.name == tpl && a.status != crate::client::AgentStatus::Finished)
                        {
                            spawn_open(
                                hc.clone(),
                                Arc::clone(&cmds),
                                tab,
                                Some(live.address.clone()),
                                None,
                                None,
                                None,
                                None,
                                size,
                                scrollback,
                            );
                            continue;
                        }
                        let argv = Some(command_argv(&cmd));
                        spawn_open(
                            hc.clone(),
                            Arc::clone(&cmds),
                            tab,
                            None,
                            Some(cwd_str),
                            argv,
                            Some(tpl.to_owned()),
                            parent,
                            size,
                            scrollback,
                        );
                        continue;
                    }
                    if prog_str == Some("__hc_pa__") {
                        let argv = Some(command_argv("prime-agent"));
                        spawn_open(
                            hc.clone(),
                            Arc::clone(&cmds),
                            tab,
                            None,
                            Some(cwd_str),
                            argv,
                            None,
                            None,
                            size,
                            scrollback,
                        );
                        continue;
                    }
                    let force_new = prog_str == Some("__hc_new__");
                    let argv = if force_new {
                        None
                    } else {
                        program.map(|prog| {
                            let mut v = vec![String::from_utf8_lossy(&prog).into_owned()];
                            for a in args {
                                v.push(String::from_utf8_lossy(&a).into_owned());
                            }
                            v
                        })
                    };
                    let mut existing: Option<String> = None;
                    if !force_new
                        && let Some(repo) = std::path::Path::new(&cwd_str)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .filter(|s| !s.is_empty())
                    {
                        let (_, agents) = hc.agents_snapshot();
                        let attached: std::collections::HashSet<&str> =
                            tabs.values().map(|s| s.address.as_str()).collect();
                        if let Ok(Some((_, winc_config::Json::Object(map)))) =
                            hc.doc_get("hercode.state")
                            && let Some(items) = map.get(repo).and_then(winc_config::Json::as_array)
                        {
                            existing = items
                                .iter()
                                .filter_map(winc_config::Json::as_str)
                                .find(|addr| {
                                    !attached.contains(addr)
                                        && !pending_claims.contains(*addr)
                                        && agents.iter().any(|a| {
                                            a.address == *addr
                                                && a.status != crate::client::AgentStatus::Finished
                                        })
                                })
                                .map(str::to_owned);
                        }
                        if existing.is_none() {
                            existing = agents
                                .iter()
                                .find(|a| {
                                    a.status != crate::client::AgentStatus::Finished
                                        && !attached.contains(a.address.as_str())
                                        && !pending_claims.contains(&a.address)
                                        && (a.label_value("hercode.repo") == Some(repo)
                                            || a.cwd == cwd_str)
                                })
                                .map(|a| a.address.clone());
                        }
                        if let Some(ref addr) = existing {
                            pending_claims.insert(addr.clone());
                        }
                    }
                    spawn_open(
                        hc.clone(),
                        Arc::clone(&cmds),
                        tab,
                        existing,
                        Some(cwd_str),
                        argv,
                        None,
                        None,
                        size,
                        scrollback,
                    );
                }
                ToHelper::Input { tab, bytes, .. } => {
                    if let Some(session) = tabs.get(&tab) {
                        hc.send_data(session.channel, &bytes);
                    }
                }
                ToHelper::Resize { tab, size } => {
                    if let Some(session) = tabs.get_mut(&tab) {
                        session.term.resize_keeping_history(size);
                        hc.resize(session.channel, size.cols.max(1), size.rows.max(1));
                        if session.credit
                            && let Some(frame) = session.term.take_frame()
                        {
                            session.credit = false;
                            push_msg(&inbox, &*wake, FromHelper::Frame { tab, frame });
                        }
                    }
                }
                ToHelper::Credit { tab } => {
                    if let Some(session) = tabs.get_mut(&tab) {
                        if let Some(frame) = session.term.take_frame() {
                            session.credit = false;
                            push_msg(&inbox, &*wake, FromHelper::Frame { tab, frame });
                        } else {
                            session.credit = true;
                        }
                    }
                }
                ToHelper::History {
                    tab,
                    id,
                    start,
                    end,
                } => {
                    if let Some(session) = tabs.get(&tab) {
                        let (actual_start, lines) = session.term.history(start, end);
                        push_msg(
                            &inbox,
                            &*wake,
                            FromHelper::History {
                                tab,
                                id,
                                start: actual_start,
                                lines,
                                more: false,
                            },
                        );
                    }
                }
                ToHelper::Output {
                    tab,
                    id,
                    start,
                    end,
                } => {
                    if let Some(session) = tabs.get(&tab) {
                        let (actual_start, lines) = session.term.lines_between(start, end);
                        push_msg(
                            &inbox,
                            &*wake,
                            FromHelper::History {
                                tab,
                                id,
                                start: actual_start,
                                lines,
                                more: false,
                            },
                        );
                    }
                }
                ToHelper::Clear { tab } => {
                    if let Some(session) = tabs.get_mut(&tab) {
                        session.term.clear();
                        if session.credit
                            && let Some(frame) = session.term.take_frame()
                        {
                            session.credit = false;
                            push_msg(&inbox, &*wake, FromHelper::Frame { tab, frame });
                        }
                    }
                }
                ToHelper::Close { tab } => {
                    if let Some(session) = tabs.remove(&tab) {
                        tab_addrs
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .remove(&tab);
                        hc.detach_channel(session.channel);
                        if let Some(repo) = session.repo {
                            save_repo(&hc, repo, &tabs);
                        }
                    }
                }
                ToHelper::Stop { tab } => {
                    if let Some(session) = tabs.get(&tab) {
                        let addr = session.address.clone();
                        let kill_hc = hc.clone();
                        let _ = thread::Builder::new()
                            .name("hercode-hc-kill".into())
                            .spawn(move || kill_hc.kill_terminal(&addr));
                    }
                }
                ToHelper::Theme(t) => {
                    theme = Some(t);
                    for session in tabs.values_mut() {
                        session.term.set_theme(Some(t));
                    }
                }
                ToHelper::Record { .. } => {}
            },
        }
    }
}

/// Backend owning a terminal tab inside [`TerminalClient`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabBackend {
    Local,
    Herdr,
}

/// Outcome of polling [`TerminalClient`].
#[derive(Debug)]
pub enum TerminalPoll {
    Message(FromHelper),
    Empty,
    /// Local `winc-pty` exited; `affected` lists any tab ids still routed to it.
    LocalClosed { affected: Vec<u16> },
    /// Persistent `herdr-core` (`hc`) connection closed; `affected` lists its tab ids.
    HerdrClosed { affected: Vec<u16> },
}

fn to_helper_tab(message: &ToHelper) -> Option<u16> {
    match message {
        ToHelper::Spawn { tab, .. }
        | ToHelper::Input { tab, .. }
        | ToHelper::Resize { tab, .. }
        | ToHelper::Credit { tab }
        | ToHelper::History { tab, .. }
        | ToHelper::Output { tab, .. }
        | ToHelper::Clear { tab }
        | ToHelper::Record { tab, .. }
        | ToHelper::Close { tab }
        | ToHelper::Stop { tab } => Some(*tab),
        ToHelper::Theme(_) => None,
    }
}

/// Unified terminal client handle used by `winc-app`: can run an ephemeral local `winc-pty`
/// [`Client`] (bottom/side dock terminals) alongside a persistent `herdr-core` (`hc`) [`HcBridge`]
/// (main-workspace editor terminals), routing per-tab messages to the owning backend.
pub struct TerminalClient {
    local: Option<Client>,
    herdr: Option<HcBridge>,
    routes: Mutex<HashMap<u16, TabBackend>>,
    poll_herdr_first: AtomicBool,
}

impl TerminalClient {
    pub fn from_local(client: Client) -> Self {
        Self {
            local: Some(client),
            herdr: None,
            routes: Mutex::new(HashMap::new()),
            poll_herdr_first: AtomicBool::new(true),
        }
    }

    pub fn from_herdr(bridge: HcBridge) -> Self {
        Self {
            local: None,
            herdr: Some(bridge),
            routes: Mutex::new(HashMap::new()),
            poll_herdr_first: AtomicBool::new(true),
        }
    }

    pub fn set_local(&mut self, client: Option<Client>) {
        if client.is_none() {
            self.drop_local();
        } else {
            self.local = client;
        }
    }

    pub fn set_herdr(&mut self, bridge: Option<HcBridge>) {
        if bridge.is_none() {
            self.herdr = None;
            self.routes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|_, b| *b != TabBackend::Herdr);
        } else {
            self.herdr = bridge;
        }
    }

    /// Drop the local `winc-pty` handle and clear its routes while preserving `herdr`.
    pub fn drop_local(&mut self) {
        self.local = None;
        self.routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, b| *b != TabBackend::Local);
    }

    pub fn has_local(&self) -> bool {
        self.local.is_some()
    }

    pub fn as_herdr(&self) -> Option<&HcBridge> {
        self.herdr.as_ref()
    }

    pub fn is_empty(&self) -> bool {
        self.local.is_none() && self.herdr.is_none()
    }

    pub fn route_of(&self, tab: u16) -> Option<TabBackend> {
        self.routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&tab)
            .copied()
    }

    pub fn has_local_tabs(&self) -> bool {
        self.routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .any(|&b| b == TabBackend::Local)
    }

    pub fn has_herdr_tabs(&self) -> bool {
        self.routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .any(|&b| b == TabBackend::Herdr)
    }

    /// Send a message explicitly targeted to `backend`, recording tab ownership on `Spawn`.
    pub fn send_to(&self, backend: TabBackend, message: &ToHelper) {
        match message {
            ToHelper::Spawn { tab, .. } => {
                self.routes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(*tab, backend);
            }
            ToHelper::Close { tab } => {
                self.routes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(tab);
            }
            _ => {}
        }
        match backend {
            TabBackend::Local => {
                if let Some(c) = &self.local {
                    c.send(message);
                }
            }
            TabBackend::Herdr => {
                if let Some(h) = &self.herdr {
                    h.send(message);
                }
            }
        }
    }

    pub fn send(&self, message: &ToHelper) {
        if matches!(message, ToHelper::Theme(_)) {
            if let Some(c) = &self.local {
                c.send(message);
            }
            if let Some(h) = &self.herdr {
                h.send(message);
            }
            return;
        }
        let Some(tab) = to_helper_tab(message) else {
            return;
        };
        let backend = if matches!(message, ToHelper::Close { .. }) {
            self.routes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&tab)
        } else {
            self.route_of(tab)
        };
        let resolved = backend.unwrap_or_else(|| {
            if let ToHelper::Spawn { program, .. } = message {
                let is_hc_spec = program
                    .as_deref()
                    .and_then(|p| std::str::from_utf8(p).ok())
                    .is_some_and(|s| s.starts_with("__hc_"));
                let chosen = if is_hc_spec && self.herdr.is_some() {
                    TabBackend::Herdr
                } else if self.local.is_some() {
                    TabBackend::Local
                } else {
                    TabBackend::Herdr
                };
                self.routes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(tab, chosen);
                return chosen;
            }
            if self.local.is_some() {
                TabBackend::Local
            } else {
                TabBackend::Herdr
            }
        });
        match resolved {
            TabBackend::Local => {
                if let Some(c) = &self.local {
                    c.send(message);
                }
            }
            TabBackend::Herdr => {
                if let Some(h) = &self.herdr {
                    h.send(message);
                }
            }
        }
    }

    fn poll_local(&mut self) -> Option<TerminalPoll> {
        let local = self.local.as_ref()?;
        match local.poll() {
            Poll::Message(msg) => {
                if let FromHelper::Failed { tab, .. } = &msg {
                    self.routes
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(tab);
                }
                Some(TerminalPoll::Message(msg))
            }
            Poll::Empty => None,
            Poll::Closed => {
                self.local = None;
                let mut affected = Vec::new();
                self.routes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .retain(|&tab, backend| {
                        if *backend == TabBackend::Local {
                            affected.push(tab);
                            false
                        } else {
                            true
                        }
                    });
                Some(TerminalPoll::LocalClosed { affected })
            }
        }
    }

    fn poll_herdr(&mut self) -> Option<TerminalPoll> {
        let herdr = self.herdr.as_ref()?;
        match herdr.poll() {
            Poll::Message(msg) => {
                if let FromHelper::Failed { tab, .. } = &msg {
                    self.routes
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(tab);
                }
                Some(TerminalPoll::Message(msg))
            }
            Poll::Empty => None,
            Poll::Closed => {
                self.herdr = None;
                let mut affected = Vec::new();
                self.routes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .retain(|&tab, backend| {
                        if *backend == TabBackend::Herdr {
                            affected.push(tab);
                            false
                        } else {
                            true
                        }
                    });
                Some(TerminalPoll::HerdrClosed { affected })
            }
        }
    }

    /// Fairly drain messages from both `herdr` and `local` backends.
    pub fn poll(&mut self) -> TerminalPoll {
        let herdr_first = self.poll_herdr_first.fetch_xor(true, Ordering::Relaxed);
        if herdr_first {
            if let Some(ev) = self.poll_herdr() {
                return ev;
            }
            if let Some(ev) = self.poll_local() {
                return ev;
            }
        } else {
            if let Some(ev) = self.poll_local() {
                return ev;
            }
            if let Some(ev) = self.poll_herdr() {
                return ev;
            }
        }
        TerminalPoll::Empty
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::AgentStatus;

    fn agent(address: &str, agent: &str, status: AgentStatus) -> AgentInfo {
        AgentInfo {
            address: address.to_owned(),
            name: String::new(),
            parent: None,
            agent: agent.to_owned(),
            cwd: "/tmp/demo".to_owned(),
            title: String::new(),
            where_label: String::new(),
            turn: 0,
            status,
            status_kind: None,
            status_msg: String::new(),
            status_app: String::new(),
            status_task: String::new(),
            status_progress: None,
            labels: Vec::new(),
            template: None,
            exit_code: None,
            keep: true,
        }
    }

    #[test]
    fn smart_close_kills_only_idle_plain_shell_without_live_children() {
        let idle_shell = agent("t1", "fish", AgentStatus::Idle);
        assert!(should_kill_on_close("t1", std::slice::from_ref(&idle_shell)));

        // Foreground command running in plain shell -> detach only.
        let busy_cmd = agent("t2", "cargo", AgentStatus::Idle);
        assert!(!should_kill_on_close("t2", &[busy_cmd]));

        // Plain shell in Working or Attention status -> detach only.
        let working = agent("t3", "fish", AgentStatus::Working);
        let attention = agent("t4", "zsh", AgentStatus::Attention);
        assert!(!should_kill_on_close("t3", &[working]));
        assert!(!should_kill_on_close("t4", &[attention]));

        // Agent (`prime-agent` / `claude` / `codex`) -> detach only.
        for bin in ["prime-agent", "pa", "claude", "codex"] {
            let a = agent("t5", bin, AgentStatus::Idle);
            assert!(!should_kill_on_close("t5", &[a]), "must keep {bin}");
        }

        // Named role or template -> detach only.
        let mut named = agent("t6", "fish", AgentStatus::Idle);
        named.name = "reviewer".to_owned();
        assert!(!should_kill_on_close("t6", &[named]));

        let mut templated = agent("t7", "fish", AgentStatus::Idle);
        templated.template = Some("debugger".to_owned());
        assert!(!should_kill_on_close("t7", &[templated]));

        // Plain shell with a live child -> detach only.
        let mut live_child = agent("t8", "prime-agent", AgentStatus::Idle);
        live_child.parent = Some("t1".to_owned());
        assert!(!should_kill_on_close("t1", &[idle_shell.clone(), live_child]));

        // Plain shell whose only child is Finished -> safe to kill.
        let mut dead_child = agent("t9", "prime-agent", AgentStatus::Finished);
        dead_child.parent = Some("t1".to_owned());
        assert!(should_kill_on_close("t1", &[idle_shell, dead_child]));
    }

    #[test]
    fn command_argv_prepends_local_paths() {
        let argv = command_argv("prime-agent");
        assert_eq!(argv[0], "/bin/sh");
        assert_eq!(argv[1], "-lc");
        assert!(argv[2].contains("$HOME/.local/bin"));
        assert!(argv[2].ends_with("exec prime-agent"));

        let compound = command_argv("FOO=1 && bar");
        assert!(!compound[2].contains("exec "));
    }
}
