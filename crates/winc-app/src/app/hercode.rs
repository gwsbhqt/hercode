//! HerCode multi-agent sidebar state & actions backed by `herdr-core` (`hc`).

use std::collections::HashSet;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

use cpui_render::Rect;
use hercode_core::{AgentInfo, AgentStatus};

use super::*;
use crate::layout::SidebarView;

/// Vertical row height for each agent row in the Agents sidebar.
pub(crate) const AGENT_ROW_H: f32 = 44.0;
/// Top header height inside the Agents sidebar panel.
pub(crate) const AGENT_HEADER_H: f32 = 30.0;
/// Filter pill strip height under the Agents header.
pub(crate) const AGENT_FILTER_H: f32 = 26.0;
/// Bottom quick-action bar height inside the Agents sidebar.
pub(crate) const AGENT_FOOTER_H: f32 = 38.0;
/// Optional template chip row height above the quick-action bar.
pub(crate) const AGENT_TEMPLATE_H: f32 = 42.0;
/// Horizontal indent per parent → child nesting level.
pub(crate) const AGENT_INDENT: f32 = 14.0;

/// Sentinel prefix passed via `new_editor_terminal(Some(...))` so `hercode-core::HcBridge`
/// attaches straight to an existing persistent `hc` terminal instead of spawning a new one.
pub(crate) const HC_ATTACH_PREFIX: &str = "__hc_attach__:";

/// Sidebar filter tabs (stored atomically to keep zero diff on upstream `App`/`Workspace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum AgentFilter {
    All = 0,
    Attention = 1,
    Working = 2,
    Here = 3,
}

impl AgentFilter {
    pub(crate) const ALL: [Self; 4] = [Self::All, Self::Attention, Self::Working, Self::Here];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Attention => "待办",
            Self::Working => "运行",
            Self::Here => "本项目",
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Attention,
            2 => Self::Working,
            3 => Self::Here,
            _ => Self::All,
        }
    }
}

static FILTER: AtomicU8 = AtomicU8::new(AgentFilter::All as u8);

fn cached_templates() -> &'static Mutex<Vec<String>> {
    static TEMPLATES: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    TEMPLATES.get_or_init(|| Mutex::new(Vec::new()))
}

fn target_address_slot() -> &'static Mutex<Option<String>> {
    static TARGET: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    TARGET.get_or_init(|| Mutex::new(None))
}

/// Flattened parent → child display row inside the Agents sidebar.
pub(crate) struct AgentRow {
    pub(crate) info: AgentInfo,
    pub(crate) depth: usize,
}

impl App {
    pub(crate) fn hercode_filter(&self) -> AgentFilter {
        AgentFilter::from_u8(FILTER.load(Ordering::Relaxed))
    }

    pub(crate) fn hercode_templates(&self) -> Vec<String> {
        cached_templates()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn refresh_hercode_templates(&self) {
        let Some(h) = self.terminal.client.as_ref().and_then(|c| c.as_herdr()) else {
            return;
        };
        let list = h.templates();
        *cached_templates()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = list;
    }

    /// Re-attach saved live `hc` terminal for the open project, or spawn a fresh one.
    pub(in crate::app) fn hercode_restore_or_spawn(&mut self) {
        if self.terminal.client.is_none() && self.terminal_enabled() {
            self.start_terminal();
        }
        let repo = self.hercode_repo_name();
        let saved = repo.as_deref().and_then(|name| {
            self.terminal
                .client
                .as_ref()
                .and_then(|c| c.as_herdr())
                .and_then(|h| h.load_repo_tabs(name).into_iter().next())
        });
        if let Some(addr) = saved {
            self.set_hercode_target(Some(addr.clone()));
            self.new_editor_terminal(Some(format!("{HC_ATTACH_PREFIX}{addr}")));
        } else {
            self.new_editor_terminal(None);
        }
    }

    /// Save currently attached `hc` addresses for this repo into `hercode.state`.
    pub(in crate::app) fn hercode_save_workspace(&self) {
        let (Some(repo), Some(h)) = (
            self.hercode_repo_name(),
            self.terminal.client.as_ref().and_then(|c| c.as_herdr()),
        ) else {
            return;
        };
        let repo_root = self
            .editor
            .root()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let agents = self.hercode_agents();
        let mut addrs: Vec<String> = h
            .active_addresses()
            .into_iter()
            .filter(|addr| {
                agents.iter().any(|a| {
                    a.address == *addr
                        && a.status != AgentStatus::Finished
                        && (a.label_value("hercode.repo") == Some(repo.as_str())
                            || (!repo_root.is_empty() && a.cwd.starts_with(&repo_root)))
                })
            })
            .collect();
        addrs.sort();
        addrs.dedup();
        h.save_repo_tabs(repo, addrs);
    }

    fn hercode_repo_name(&self) -> Option<String> {
        self.editor
            .root()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    fn set_hercode_target(&self, addr: Option<String>) {
        *target_address_slot()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = addr;
    }

    /// Currently targeted agent address (for `发送选区` and parent of `+ 子 Agent`).
    /// Priority: explicit live selection → active attached tab → first live agent in this repo → first live agent.
    pub(crate) fn hercode_target(&self) -> Option<String> {
        let agents = self.hercode_agents();
        let is_live = |addr: &str| {
            agents
                .iter()
                .any(|a| a.address == addr && a.status != AgentStatus::Finished)
        };
        let selected = target_address_slot()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(addr) = selected.filter(|a| is_live(a)) {
            return Some(addr);
        }
        if let Some(active_tab) = self.terminal.tabs.get(self.terminal.active)
            && let Some(h) = self.terminal.client.as_ref().and_then(|c| c.as_herdr())
            && let Some(addr) = h.address_of(active_tab.id)
            && is_live(&addr)
        {
            return Some(addr);
        }
        let repo_root = self
            .editor
            .root()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let repo_name = self.hercode_repo_name().unwrap_or_default();
        if let Some(here) = agents.iter().find(|a| {
            a.status != AgentStatus::Finished
                && ((!repo_name.is_empty() && a.label_value("hercode.repo") == Some(&repo_name))
                    || (!repo_root.is_empty() && a.cwd.starts_with(&repo_root)))
        }) {
            return Some(here.address.clone());
        }
        agents
            .into_iter()
            .find(|a| a.status != AgentStatus::Finished)
            .map(|a| a.address)
    }

    /// Map `(x, y)` inside the Agents sidebar to a stable hover token for instant redraws.
    pub(crate) fn hercode_hover_at(&self, x: f32, y: f32) -> Hover {
        if self.hercode_refresh_button().contains(x, y) {
            return Hover::Agents(1);
        }
        if self.hercode_new_button().contains(x, y) {
            return Hover::Agents(2);
        }
        if !self.hercode_connected() {
            if self.hercode_reconnect_button().contains(x, y) {
                return Hover::Agents(5);
            }
            return Hover::None;
        }
        if self.hercode_show_send_button() && self.hercode_send_button().contains(x, y) {
            return Hover::Agents(3);
        }
        if self.hercode_primary_new_button().contains(x, y) {
            return Hover::Agents(4);
        }
        for i in 0..AgentFilter::ALL.len() {
            if self.hercode_filter_rect(i).contains(x, y) {
                return Hover::Agents(10 + i);
            }
        }
        let templates = self.hercode_templates();
        for i in 0..templates.len() {
            if self.hercode_template_chip(i, templates.len()).contains(x, y) {
                return Hover::Agents(30 + i);
            }
        }
        let list_bottom = self.hercode_list_bottom();
        let rows = self.hercode_agent_rows();
        for i in 0..rows.len() {
            let row = self.hercode_agent_row(i);
            if row.bottom() > list_bottom {
                break;
            }
            if row.contains(x, y) {
                if self.hercode_row_kill_button(row).contains(x, y) {
                    return Hover::Agents(1000 + i * 4 + 2);
                }
                if self.hercode_row_stop_button(row).contains(x, y) {
                    return Hover::Agents(1000 + i * 4 + 1);
                }
                return Hover::Agents(1000 + i * 4);
            }
        }
        Hover::None
    }

    /// Ensure the `herdr-core` client is connected and its agent/template snapshots are loaded.
    pub(in crate::app) fn ensure_hercode_connected(&mut self) {
        if self.terminal.client.is_none() && self.terminal_enabled() {
            self.start_terminal();
        }
        if let Some(h) = self.terminal.client.as_ref().and_then(|c| c.as_herdr()) {
            h.refresh_agents();
        }
        self.refresh_hercode_templates();
    }

    /// Switch sidebar to the Agents view and ensure `herdr-core` is connected.
    pub(in crate::app) fn show_agents(&mut self) {
        self.set_sidebar_view(SidebarView::Agents);
        self.ensure_hercode_connected();
        self.hercode_save_workspace();
        self.request_redraw();
    }

    /// Snapshot of live `herdr-core` terminals/agents, sorted Attention → Working → Idle → Finished.
    pub(crate) fn hercode_agents(&self) -> Vec<AgentInfo> {
        self.terminal
            .client
            .as_ref()
            .and_then(|c| c.as_herdr())
            .map(|h| h.agents().1)
            .unwrap_or_default()
    }

    /// Filtered agents ordered as a readable parent → child tree.
    pub(crate) fn hercode_agent_rows(&self) -> Vec<AgentRow> {
        let all = self.hercode_agents();
        let filter = self.hercode_filter();
        let repo_root = self
            .editor
            .root()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let repo_name = self.hercode_repo_name().unwrap_or_default();

        let matches = |a: &AgentInfo| -> bool {
            match filter {
                AgentFilter::All => true,
                AgentFilter::Attention => a.status == AgentStatus::Attention,
                AgentFilter::Working => a.status == AgentStatus::Working,
                AgentFilter::Here => {
                    (!repo_name.is_empty() && a.label_value("hercode.repo") == Some(&repo_name))
                        || (!repo_root.is_empty() && a.cwd.starts_with(&repo_root))
                }
            }
        };

        let mut visible: Vec<AgentInfo> = all.into_iter().filter(matches).collect();
        visible.sort_by_key(|a| {
            let in_repo = (!repo_name.is_empty()
                && a.label_value("hercode.repo") == Some(repo_name.as_str()))
                || (!repo_root.is_empty() && a.cwd.starts_with(&repo_root));
            (!in_repo, a.is_plain_shell())
        });
        let present: HashSet<&str> = visible.iter().map(|a| a.address.as_str()).collect();
        let mut out = Vec::with_capacity(visible.len());
        let mut used = HashSet::new();

        fn push_tree(
            node: &AgentInfo,
            depth: usize,
            all: &[AgentInfo],
            used: &mut HashSet<String>,
            out: &mut Vec<AgentRow>,
        ) {
            if !used.insert(node.address.clone()) {
                return;
            }
            out.push(AgentRow {
                info: node.clone(),
                depth,
            });
            if depth >= 3 {
                return;
            }
            for child in all {
                if child.parent.as_deref() == Some(node.address.as_str()) {
                    push_tree(child, depth + 1, all, used, out);
                }
            }
        }

        for a in &visible {
            let has_visible_parent = a
                .parent
                .as_deref()
                .is_some_and(|p| present.contains(p));
            if !has_visible_parent {
                push_tree(a, 0, &visible, &mut used, &mut out);
            }
        }
        for a in &visible {
            if !used.contains(&a.address) {
                push_tree(a, 0, &visible, &mut used, &mut out);
            }
        }
        out
    }

    /// Number of agents currently awaiting attention (drives the amber badge dot).
    pub(crate) fn hercode_attention_count(&self) -> usize {
        self.hercode_agents()
            .iter()
            .filter(|a| a.status == AgentStatus::Attention)
            .count()
    }

    /// Whether `terminal.client` is connected to `herdr-core`.
    pub(crate) fn hercode_connected(&self) -> bool {
        self.terminal
            .client
            .as_ref()
            .and_then(|c| c.as_herdr())
            .is_some()
    }

    /// Format an editor tab title for an `hc`-backed terminal (`debugger · t1n`, `hercode · t1k`).
    pub(crate) fn hercode_tab_label(&self, tab: &crate::app::terminal::TermTab) -> Option<String> {
        let h = self.terminal.client.as_ref()?.as_herdr()?;
        let addr = h.address_of(tab.id)?;
        if let Some(agent) = self.hercode_agents().into_iter().find(|a| a.address == addr) {
            let title = agent.display_title();
            if !title.is_empty() && title != addr {
                return Some(format!("{title} · {addr}"));
            }
        }
        let base = tab.label().trim();
        if base.is_empty() || base == addr {
            Some(format!("终端 · {addr}"))
        } else {
            Some(format!("{base} · {addr}"))
        }
    }

    /// Whether `address` is currently attached in any open editor terminal tab.
    pub(crate) fn hercode_is_open(&self, address: &str) -> bool {
        self.terminal
            .client
            .as_ref()
            .and_then(|c| c.as_herdr())
            .and_then(|h| h.tab_for_address(address))
            .is_some()
    }

    /// Whether `address` is the terminal currently shown in the active editor tab.
    pub(crate) fn hercode_is_active_tab(&self, address: &str) -> bool {
        let Some(h) = self.terminal.client.as_ref().and_then(|c| c.as_herdr()) else {
            return false;
        };
        self.terminal
            .tabs
            .get(self.terminal.active)
            .and_then(|t| h.address_of(t.id))
            .is_some_and(|a| a == address)
    }

    /// Close the open editor terminal tab attached to `address` (used before killing in `hc`).
    fn close_hercode_agent_tab(&mut self, address: &str) {
        let Some(tab_id) = self
            .terminal
            .client
            .as_ref()
            .and_then(|c| c.as_herdr())
            .and_then(|h| h.tab_for_address(address))
        else {
            return;
        };
        self.close_terminal_now(tab_id);
    }

    pub(crate) fn hercode_refresh_button(&self) -> Rect {
        let panel = self.panel_rect();
        Rect::new(panel.right() - 52.0, panel.y + 4.0, 22.0, 22.0)
    }

    pub(crate) fn hercode_new_button(&self) -> Rect {
        let panel = self.panel_rect();
        Rect::new(panel.right() - 28.0, panel.y + 4.0, 22.0, 22.0)
    }

    pub(crate) fn hercode_filter_rect(&self, index: usize) -> Rect {
        let panel = self.panel_rect();
        let total = (panel.w - 16.0).max(0.0);
        let gap = 4.0;
        let w = ((total - gap * 3.0) / 4.0).max(0.0);
        Rect::new(
            panel.x + 8.0 + index as f32 * (w + gap),
            panel.y + AGENT_HEADER_H + 2.0,
            w,
            20.0,
        )
    }

    pub(crate) fn hercode_agent_row(&self, idx: usize) -> Rect {
        let panel = self.panel_rect();
        Rect::new(
            panel.x + 6.0,
            panel.y + AGENT_HEADER_H + AGENT_FILTER_H + idx as f32 * AGENT_ROW_H,
            (panel.w - 12.0).max(0.0),
            AGENT_ROW_H - 2.0,
        )
    }

    pub(crate) fn hercode_show_send_button(&self) -> bool {
        self.hercode_connected()
            && self.hercode_target().is_some()
            && self.editor.active().is_some_and(|doc| !doc.terminal)
    }

    pub(crate) fn hercode_reconnect_button(&self) -> Rect {
        let panel = self.panel_rect();
        let w = (panel.w - 32.0).clamp(80.0, 140.0);
        Rect::new(panel.x + 12.0, panel.y + 96.0, w, 28.0)
    }

    pub(crate) fn hercode_list_bottom(&self) -> f32 {
        let panel = self.panel_rect();
        if !self.hercode_connected() {
            return panel.bottom() - 8.0;
        }
        let tpl_h = if self.hercode_templates().is_empty() {
            0.0
        } else {
            AGENT_TEMPLATE_H
        };
        panel.bottom() - AGENT_FOOTER_H - tpl_h
    }

    pub(crate) fn hercode_template_chip(&self, idx: usize, count: usize) -> Rect {
        let panel = self.panel_rect();
        let y = panel.bottom() - AGENT_FOOTER_H - 22.0;
        let total = (panel.w - 16.0).max(0.0);
        let gap = 4.0;
        let n = count.max(1) as f32;
        let w = ((total - gap * (n - 1.0)) / n).max(0.0);
        Rect::new(panel.x + 8.0 + idx as f32 * (w + gap), y, w, 22.0)
    }

    pub(crate) fn hercode_send_button(&self) -> Rect {
        let panel = self.panel_rect();
        let w = ((panel.w - 20.0) * 0.54).max(0.0);
        Rect::new(panel.x + 8.0, panel.bottom() - AGENT_FOOTER_H + 6.0, w, 26.0)
    }

    pub(crate) fn hercode_primary_new_button(&self) -> Rect {
        let panel = self.panel_rect();
        if self.hercode_show_send_button() {
            let send = self.hercode_send_button();
            let w = (panel.right() - 8.0 - (send.right() + 4.0)).max(0.0);
            Rect::new(send.right() + 4.0, send.y, w, 26.0)
        } else {
            Rect::new(
                panel.x + 8.0,
                panel.bottom() - AGENT_FOOTER_H + 6.0,
                (panel.w - 16.0).max(0.0),
                26.0,
            )
        }
    }

    pub(crate) fn hercode_row_kill_button(&self, row: Rect) -> Rect {
        Rect::new(row.right() - 22.0, row.y + 6.0, 18.0, 18.0)
    }

    pub(crate) fn hercode_row_stop_button(&self, row: Rect) -> Rect {
        Rect::new(row.right() - 42.0, row.y + 6.0, 18.0, 18.0)
    }

    /// Extract active editor selection (or current line) with relative `path:Lstart-Lend`
    /// and send it straight to the targeted `hc` agent via `terminal.send`.
    pub(in crate::app) fn hercode_send_editor_context(&mut self) {
        let Some(target) = self.hercode_target() else {
            self.flash("没有可发送的 Agent 会话");
            return;
        };
        let Some(h) = self.terminal.client.as_ref().and_then(|c| c.as_herdr()) else {
            self.flash("未连接到 herdr-core (hc)");
            return;
        };
        let Some(doc) = self.editor.active() else {
            self.flash("请先打开一个代码文件");
            return;
        };
        let rel_path = doc
            .path
            .as_ref()
            .map(|p| {
                if let Some(root) = self.editor.root()
                    && let Ok(rel) = p.strip_prefix(root)
                {
                    rel.to_string_lossy().into_owned()
                } else {
                    p.to_string_lossy().into_owned()
                }
            })
            .unwrap_or_else(|| "untitled".to_owned());
        let content = doc.text();
        let sel = doc.selection;
        let (range, start_line, end_line) = if sel.is_empty() {
            let line = content.line_of(sel.head);
            let span = content.line_span(line);
            (span.start..span.end, line + 1, line + 1)
        } else {
            let r = sel.range();
            let s = content.line_of(r.start) + 1;
            let e = content.line_of(r.end.saturating_sub(1).max(r.start)) + 1;
            (r, s, e)
        };
        let snippet = doc
            .text_range(range.start, range.end)
            .unwrap_or_default()
            .trim_end_matches(['\n', '\r'])
            .to_owned();
        if snippet.trim().is_empty() {
            self.flash("当前选区/行为空");
            return;
        }
        let loc = if start_line == end_line {
            format!("{rel_path}:L{start_line}")
        } else {
            format!("{rel_path}:L{start_line}-L{end_line}")
        };
        let payload = format!("[{loc}]\n```\n{snippet}\n```");
        h.send_to_agent(target.clone(), payload);
        self.flash(format!("已发送 {loc} → {target}"));
    }

    /// Launch an Agent template directly in a new editor terminal tab so the user sees it live.
    /// Only links `parent` when the active target is itself an Agent (never under a plain shell).
    pub(in crate::app) fn hercode_launch_template(&mut self, tpl: &str) {
        self.ensure_hercode_connected();
        if let Some(existing) = self
            .hercode_agents()
            .into_iter()
            .find(|a| a.name == tpl && a.status != AgentStatus::Finished)
        {
            self.set_hercode_target(Some(existing.address.clone()));
            self.open_hercode_agent(&existing.address);
            return;
        }
        let parent = self.hercode_target().filter(|addr| {
            self.hercode_agents()
                .iter()
                .any(|a| a.address == *addr && !a.is_plain_shell())
        });
        let spec = match parent {
            Some(p) => format!("__hc_tpl__:{tpl}@{p}"),
            None => format!("__hc_tpl__:{tpl}"),
        };
        self.new_editor_terminal(Some(spec));
    }

    /// Handle clicks inside the Agents sidebar body.
    pub(in crate::app) fn click_agents_view(&mut self, x: f32, y: f32) -> bool {
        if self.hercode_refresh_button().contains(x, y) {
            self.ensure_hercode_connected();
            self.request_redraw();
            return true;
        }
        if self.hercode_new_button().contains(x, y) {
            self.new_editor_terminal(Some("__hc_new__".to_owned()));
            return true;
        }
        if !self.hercode_connected() {
            if self.hercode_reconnect_button().contains(x, y) {
                self.ensure_hercode_connected();
                self.request_redraw();
                return true;
            }
            return false;
        }
        if self.hercode_show_send_button() && self.hercode_send_button().contains(x, y) {
            self.hercode_send_editor_context();
            return true;
        }
        if self.hercode_primary_new_button().contains(x, y) {
            self.new_editor_terminal(Some("__hc_new__".to_owned()));
            return true;
        }
        let templates = self.hercode_templates();
        for (i, tpl) in templates.iter().enumerate() {
            if self.hercode_template_chip(i, templates.len()).contains(x, y) {
                self.hercode_launch_template(tpl);
                return true;
            }
        }
        for (i, filter) in AgentFilter::ALL.into_iter().enumerate() {
            if self.hercode_filter_rect(i).contains(x, y) {
                FILTER.store(filter as u8, Ordering::Relaxed);
                self.request_redraw();
                return true;
            }
        }
        let list_bottom = self.hercode_list_bottom();
        let rows = self.hercode_agent_rows();
        for (i, item) in rows.iter().enumerate() {
            let row = self.hercode_agent_row(i);
            if row.bottom() > list_bottom {
                break;
            }
            if !row.contains(x, y) {
                continue;
            }
            if self.hercode_row_kill_button(row).contains(x, y) {
                let addr = item.info.address.clone();
                self.close_hercode_agent_tab(&addr);
                if let Some(h) = self.terminal.client.as_ref().and_then(|c| c.as_herdr()) {
                    h.kill_and_remove_agent(addr);
                }
                self.request_redraw();
                return true;
            }
            if matches!(
                item.info.status,
                AgentStatus::Working | AgentStatus::Attention
            ) && self.hercode_row_stop_button(row).contains(x, y)
            {
                if let Some(h) = self.terminal.client.as_ref().and_then(|c| c.as_herdr()) {
                    h.interrupt_agent(item.info.address.clone());
                }
                self.request_redraw();
                return true;
            }
            self.set_hercode_target(Some(item.info.address.clone()));
            self.open_hercode_agent(&item.info.address);
            return true;
        }
        false
    }

    /// Focus an already-open tab attached to `address`, or attach it in a new editor terminal tab.
    pub(in crate::app) fn open_hercode_agent(&mut self, address: &str) {
        let existing_tab = self
            .terminal
            .client
            .as_ref()
            .and_then(|c| c.as_herdr())
            .and_then(|h| h.tab_for_address(address));
        if let Some(tab_id) = existing_tab {
            for at in 0..self.terminal.group_count() {
                let idx = if at == self.terminal.group_at {
                    self.terminal.tabs.iter().position(|t| t.id == tab_id)
                } else {
                    self.terminal.groups[at]
                        .tabs
                        .iter()
                        .position(|t| t.id == tab_id)
                };
                if let Some(idx) = idx {
                    if let Some(doc_id) = self.terminal.editor_at(at) {
                        self.focus_editor_terminal(doc_id);
                    } else {
                        self.terminal.group_at = at;
                        self.terminal.active = idx;
                        self.set_focus(Focus::Terminal);
                    }
                    self.request_redraw();
                    return;
                }
            }
        }
        self.new_editor_terminal(Some(format!("{HC_ATTACH_PREFIX}{address}")));
        self.hercode_save_workspace();
    }

    /// Focus the editor tab showing document `doc_id` if present.
    fn focus_editor_terminal(&mut self, doc_id: winc_editor::DocumentId) {
        if let Some(index) = self.editor.tabs().iter().position(|doc| doc.id == doc_id) {
            self.activate_tab(index);
        }
        self.set_focus(Focus::Terminal);
    }
}
