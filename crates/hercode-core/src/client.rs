//! Thread-safe framed Unix socket client for `herdr-core` (`hc`).

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use winc_config::Json;

use crate::wire::{self, Frame, FrameKind};

/// High-level state classification for an `hc` terminal / coding agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentStatus {
    /// Blocked / waiting for user input, permission, question, auth, or errored.
    Attention = 0,
    /// Actively working / running a turn.
    Working = 1,
    /// Live shell or agent idle / ready.
    Idle = 2,
    /// Process exited / finished.
    Finished = 3,
}

impl AgentStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Attention => "等待确认",
            Self::Working => "运行中",
            Self::Idle => "空闲",
            Self::Finished => "已结束",
        }
    }
}

/// Summary of one terminal/agent managed by `herdr-core`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentInfo {
    pub address: String,
    pub name: String,
    pub agent: String,
    pub cwd: String,
    pub where_label: String,
    pub status: AgentStatus,
    pub exit_code: Option<i64>,
    pub keep: bool,
}

impl AgentInfo {
    pub fn short_cwd(&self) -> String {
        if let Some(home) = std::env::var_os("HOME").and_then(|h| h.into_string().ok())
            && let Some(rest) = self.cwd.strip_prefix(&home)
        {
            if rest.is_empty() {
                return "~".to_owned();
            }
            return format!("~{rest}");
        }
        self.cwd.clone()
    }

    pub fn display_title(&self) -> &str {
        if !self.name.is_empty() {
            &self.name
        } else if !self.agent.is_empty() {
            &self.agent
        } else {
            &self.address
        }
    }
}

/// Inbound event routed to an attached terminal stream channel.
#[derive(Debug, Clone)]
pub enum ChannelEvent {
    Data(Vec<u8>),
    Closed,
}

type RpcWaiter = (Mutex<Option<Result<Json, String>>>, Condvar);
type StreamSink = Arc<dyn Fn(ChannelEvent) + Send + Sync>;

struct Shared {
    closed: AtomicBool,
    outbox: Mutex<VecDeque<Vec<u8>>>,
    outbox_cv: Condvar,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, Arc<RpcWaiter>>>,
    streams: Mutex<HashMap<u32, StreamSink>>,
    event_channel: Mutex<Option<u32>>,
    agents: Mutex<Vec<AgentInfo>>,
    agents_rev: AtomicU64,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn push_frame(&self, channel: u32, kind: FrameKind, payload: &[u8]) -> io::Result<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "hc disconnected"));
        }
        let encoded = wire::encode_frame(channel, kind, payload)?;
        let mut out = self.outbox.lock().unwrap_or_else(PoisonError::into_inner);
        out.push_back(encoded);
        self.outbox_cv.notify_one();
        Ok(())
    }

    fn fail_all(&self) {
        self.closed.store(true, Ordering::Release);
        self.outbox_cv.notify_all();
        let waiters: Vec<_> = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .map(|(_, w)| w)
            .collect();
        for waiter in waiters {
            let mut slot = waiter.0.lock().unwrap_or_else(PoisonError::into_inner);
            if slot.is_none() {
                *slot = Some(Err("hc connection closed".to_owned()));
                waiter.1.notify_all();
            }
        }
        let sinks: Vec<_> = self
            .streams
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .map(|(_, s)| s)
            .collect();
        for sink in sinks {
            sink(ChannelEvent::Closed);
        }
        (self.wake)();
    }

    fn handle_frame(&self, frame: Frame) {
        if frame.channel == 0 && frame.kind == FrameKind::Data {
            if let Ok(text) = std::str::from_utf8(&frame.payload) {
                self.handle_rpc_message(text);
            }
            return;
        }
        let is_event_ch = {
            let guard = self
                .event_channel
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *guard == Some(frame.channel)
        };
        if is_event_ch {
            if frame.kind == FrameKind::Data
                && let Ok(text) = std::str::from_utf8(&frame.payload)
                && let Some(json) = Json::parse(text)
            {
                self.apply_event_payload(&json);
            }
            return;
        }
        match frame.kind {
            FrameKind::Data => {
                let sink = self
                    .streams
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(&frame.channel)
                    .cloned();
                if let Some(sink) = sink {
                    sink(ChannelEvent::Data(frame.payload));
                }
            }
            FrameKind::Close => {
                let sink = self
                    .streams
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&frame.channel);
                if let Some(sink) = sink {
                    sink(ChannelEvent::Closed);
                }
            }
            _ => {}
        }
    }

    fn handle_rpc_message(&self, text: &str) {
        let Some(json) = Json::parse(text) else {
            return;
        };
        let Some(id_num) = json.get("id").and_then(Json::as_number) else {
            return;
        };
        let id = id_num as u64;
        let waiter = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        let Some(waiter) = waiter else {
            return;
        };
        let res = if let Some(err) = json.get("error") {
            let msg = err
                .get("message")
                .and_then(Json::as_str)
                .unwrap_or("hc rpc error")
                .to_owned();
            Err(msg)
        } else {
            Ok(json.get("result").cloned().unwrap_or(Json::Null))
        };
        let mut slot = waiter.0.lock().unwrap_or_else(PoisonError::into_inner);
        *slot = Some(res);
        waiter.1.notify_all();
    }

    fn apply_event_payload(&self, json: &Json) {
        // `events.subscribe` delivers snapshots (`terminals`) and updates (`terminal` / `removed`).
        let mut changed = false;
        let mut agents = self.agents.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(list) = json.get("terminals").and_then(Json::as_array) {
            *agents = list.iter().filter_map(parse_agent_info).collect();
            sort_agents(&mut agents);
            changed = true;
        } else if let Some(term) = json.get("terminal")
            && let Some(info) = parse_agent_info(term)
        {
            if let Some(existing) = agents.iter_mut().find(|a| a.address == info.address) {
                *existing = info;
            } else {
                agents.push(info);
            }
            sort_agents(&mut agents);
            changed = true;
        } else if let Some(addr) = json
            .get("removed")
            .and_then(Json::as_str)
            .or_else(|| json.get("address").and_then(Json::as_str))
            && json.get("event").and_then(Json::as_str) == Some("terminal.removed")
        {
            let before = agents.len();
            agents.retain(|a| a.address != addr);
            changed = agents.len() != before;
        } else if let Some(data) = json.get("data") {
            drop(agents);
            self.apply_event_payload(data);
            return;
        }
        drop(agents);
        if changed {
            self.agents_rev.fetch_add(1, Ordering::Release);
            (self.wake)();
        }
    }
}

/// Framed Unix socket handle to a running `herdr-core` daemon.
#[derive(Clone)]
pub struct HcClient {
    shared: Arc<Shared>,
}

impl HcClient {
    pub fn connect(sock: &Path, wake: impl Fn() + Send + Sync + 'static) -> io::Result<Self> {
        let mut stream = UnixStream::connect(sock)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"hello\",\"params\":{\"framed\":true}}\n")?;
        stream.flush()?;

        let mut reader = BufReader::new(stream.try_clone()?);
        let mut hello_line = String::new();
        let n = reader.read_line(&mut hello_line)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "hc closed during hello",
            ));
        }
        let hello = Json::parse(&hello_line).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid hc hello JSON")
        })?;
        if hello.get("error").is_some() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("hc hello rejected: {hello_line}"),
            ));
        }
        // Switch reader to blocking mode after handshake.
        stream.set_read_timeout(None)?;
        let mut writer = stream;

        let shared = Arc::new(Shared {
            closed: AtomicBool::new(false),
            outbox: Mutex::new(VecDeque::new()),
            outbox_cv: Condvar::new(),
            next_id: AtomicU64::new(2),
            pending: Mutex::new(HashMap::new()),
            streams: Mutex::new(HashMap::new()),
            event_channel: Mutex::new(None),
            agents: Mutex::new(Vec::new()),
            agents_rev: AtomicU64::new(0),
            wake: Arc::new(wake),
        });

        // Writer thread.
        let ws = Arc::clone(&shared);
        thread::Builder::new()
            .name("hercode-hc-writer".into())
            .spawn(move || {
                loop {
                    let next = {
                        let mut out = ws.outbox.lock().unwrap_or_else(PoisonError::into_inner);
                        while out.is_empty() && !ws.closed.load(Ordering::Acquire) {
                            out = ws
                                .outbox_cv
                                .wait(out)
                                .unwrap_or_else(PoisonError::into_inner);
                        }
                        out.pop_front()
                    };
                    let Some(bytes) = next else {
                        break;
                    };
                    if writer.write_all(&bytes).is_err() || writer.flush().is_err() {
                        ws.fail_all();
                        break;
                    }
                }
            })?;

        // Reader thread.
        let rs = Arc::clone(&shared);
        thread::Builder::new()
            .name("hercode-hc-reader".into())
            .spawn(move || {
                while let Ok(frame) = wire::read_frame(&mut reader) {
                    rs.handle_frame(frame);
                }
                rs.fail_all();
            })?;

        Ok(Self { shared })
    }

    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::Acquire)
    }

    /// Issue a synchronous JSON-RPC request on channel 0 with a 10-second timeout.
    pub fn call(&self, method: &str, params: Json) -> Result<Json, String> {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let waiter: Arc<RpcWaiter> = Arc::new((Mutex::new(None), Condvar::new()));
        self.shared
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, Arc::clone(&waiter));
        let req = Json::object([
            ("jsonrpc", Json::String("2.0".to_owned())),
            ("id", Json::Number(id as f64)),
            ("method", Json::String(method.to_owned())),
            ("params", params),
        ]);
        let payload = req.compact();
        if let Err(err) = self
            .shared
            .push_frame(0, FrameKind::Data, payload.as_bytes())
        {
            self.shared
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            return Err(err.to_string());
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut slot = waiter.0.lock().unwrap_or_else(PoisonError::into_inner);
        while slot.is_none() {
            let now = Instant::now();
            if now >= deadline {
                self.shared
                    .pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id);
                return Err(format!("hc rpc timeout: {method}"));
            }
            let (guard, _) = waiter
                .1
                .wait_timeout(slot, deadline - now)
                .unwrap_or_else(PoisonError::into_inner);
            slot = guard;
        }
        slot.take().unwrap_or_else(|| Err("hc rpc dropped".into()))
    }

    pub fn list_terminals(&self) -> Result<Vec<AgentInfo>, String> {
        let res = self.call(
            "terminal.list",
            Json::object([("all", Json::Bool(true))]),
        )?;
        let list = res
            .get("terminals")
            .and_then(Json::as_array)
            .map(|items| items.iter().filter_map(parse_agent_info).collect())
            .unwrap_or_default();
        let mut sorted: Vec<AgentInfo> = list;
        sort_agents(&mut sorted);
        {
            let mut guard = self
                .shared
                .agents
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *guard = sorted.clone();
            self.shared.agents_rev.fetch_add(1, Ordering::Release);
        }
        Ok(sorted)
    }

    pub fn subscribe_events(&self) -> Result<(), String> {
        let res = self.call("events.subscribe", Json::object([] as [(&str, Json); 0]))?;
        if let Some(ch) = res.get("channel").and_then(Json::as_number) {
            *self
                .shared
                .event_channel
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(ch as u32);
        }
        self.shared.apply_event_payload(&res);
        Ok(())
    }

    pub fn run_terminal(
        &self,
        cwd: Option<&str>,
        argv: Option<Vec<String>>,
        cols: u16,
        rows: u16,
    ) -> Result<String, String> {
        let mut items: Vec<(&str, Json)> = vec![
            ("keep", Json::Bool(true)),
            ("die_with_parent", Json::Bool(false)),
            (
                "size",
                Json::Array(vec![Json::Number(cols as f64), Json::Number(rows as f64)]),
            ),
        ];
        if let Some(dir) = cwd.filter(|s| !s.is_empty()) {
            items.push(("cwd", Json::String(dir.to_owned())));
        }
        if let Some(args) = argv.filter(|a| !a.is_empty()) {
            items.push((
                "argv",
                Json::Array(args.into_iter().map(Json::String).collect()),
            ));
        }
        let res = self.call("terminal.run", Json::object(items))?;
        res.get("address")
            .or_else(|| res.get("terminal").and_then(|t| t.get("address")))
            .and_then(Json::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "hc terminal.run missing address".to_owned())
    }

    pub fn attach(
        &self,
        address: &str,
        cols: u16,
        rows: u16,
        history: u32,
        sink: StreamSink,
    ) -> Result<u32, String> {
        let res = self.call(
            "terminal.attach",
            Json::object([
                ("terminal", Json::String(address.to_owned())),
                ("cols", Json::Number(cols as f64)),
                ("rows", Json::Number(rows as f64)),
                ("history", Json::Number(history as f64)),
                ("observe", Json::Bool(false)),
                ("resize_notifications", Json::Bool(true)),
                ("size_control", Json::Bool(true)),
            ]),
        )?;
        let channel = res
            .get("channel")
            .and_then(Json::as_number)
            .map(|n| n as u32)
            .ok_or_else(|| "hc terminal.attach missing channel".to_owned())?;
        self.shared
            .streams
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(channel, sink);
        Ok(channel)
    }

    pub fn send_data(&self, channel: u32, bytes: &[u8]) {
        let _ = self.shared.push_frame(channel, FrameKind::Data, bytes);
    }

    pub fn send_automatic_input(&self, channel: u32, bytes: &[u8]) {
        let _ = self
            .shared
            .push_frame(channel, FrameKind::AutomaticInput, bytes);
    }

    pub fn send_credit(&self, channel: u32, consumed: u32) {
        let _ = self
            .shared
            .push_frame(channel, FrameKind::Credit, &wire::encode_credit(consumed));
    }

    pub fn resize(&self, channel: u32, cols: u16, rows: u16) {
        let _ = self.shared.push_frame(
            channel,
            FrameKind::Resize,
            &wire::encode_resize(cols, rows),
        );
    }

    pub fn detach_channel(&self, channel: u32) {
        self.shared
            .streams
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&channel);
        let _ = self.shared.push_frame(channel, FrameKind::Close, &[]);
    }

    pub fn kill_terminal(&self, address: &str) {
        let _ = self.call(
            "terminal.kill",
            Json::object([("terminal", Json::String(address.to_owned()))]),
        );
    }

    pub fn agents_snapshot(&self) -> (u64, Vec<AgentInfo>) {
        let rev = self.shared.agents_rev.load(Ordering::Acquire);
        let list = self
            .shared
            .agents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        (rev, list)
    }
}

fn sort_agents(agents: &mut [AgentInfo]) {
    agents.sort_by(|a, b| a.status.cmp(&b.status).then_with(|| a.address.cmp(&b.address)));
}

pub fn parse_agent_info(json: &Json) -> Option<AgentInfo> {
    let address = json.get("address").and_then(Json::as_str)?.to_owned();
    let name = json
        .get("name")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_owned();
    let agent = json
        .get("agent")
        .and_then(Json::as_str)
        .or_else(|| {
            json.get("foreground")
                .and_then(|fg| fg.get("name"))
                .and_then(Json::as_str)
        })
        .unwrap_or("")
        .to_owned();
    let cwd = json
        .get("foreground")
        .and_then(|fg| fg.get("cwd"))
        .and_then(Json::as_str)
        .or_else(|| json.get("cwd").and_then(Json::as_str))
        .unwrap_or("")
        .to_owned();
    let where_label = json
        .get("where")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_owned();
    let exit_code = json
        .get("exit_code")
        .and_then(Json::as_number)
        .map(|n| n as i64);
    let keep = json.get("keep").and_then(Json::as_bool).unwrap_or(false);
    let raw_status = json
        .get("status")
        .and_then(Json::as_str)
        .or_else(|| {
            json.get("status")
                .and_then(|s| s.get("state"))
                .and_then(Json::as_str)
        })
        .or_else(|| json.get("state").and_then(Json::as_str))
        .unwrap_or("live");
    let status = if exit_code.is_some() || json.get("finished_ms").and_then(Json::as_number).is_some()
    {
        AgentStatus::Finished
    } else {
        match raw_status.to_ascii_lowercase().as_str() {
            "blocked" | "attention" | "waiting" | "permission" | "question" | "auth" | "error" => {
                AgentStatus::Attention
            }
            "working" | "running" | "busy" | "active" => AgentStatus::Working,
            "finished" | "exited" | "dead" => AgentStatus::Finished,
            _ => AgentStatus::Idle,
        }
    };
    Some(AgentInfo {
        address,
        name,
        agent,
        cwd,
        where_label,
        status,
        exit_code,
        keep,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_live_hc_terminal_entry() {
        let sample = r#"{"address":"t1","cwd":"/tmp/demo","exit_code":null,"foreground":{"name":"claude","cwd":"/tmp/demo/wt"},"keep":true,"state":"live","status":"blocked"}"#;
        let json = Json::parse(sample).unwrap();
        let info = parse_agent_info(&json).unwrap();
        assert_eq!(info.address, "t1");
        assert_eq!(info.agent, "claude");
        assert_eq!(info.cwd, "/tmp/demo/wt");
        assert_eq!(info.status, AgentStatus::Attention);
        assert!(info.keep);
    }
}
