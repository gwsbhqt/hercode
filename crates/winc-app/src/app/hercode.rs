//! HerCode multi-agent sidebar state & actions backed by `herdr-core` (`hc`).

use std::collections::HashSet;
use std::sync::atomic::{AtomicU8, Ordering};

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
            Self::Here => "当前",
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

/// Flattened parent → child display row inside the Agents sidebar.
pub(crate) struct AgentRow {
    pub(crate) info: AgentInfo,
    pub(crate) depth: usize,
}

impl App {
    pub(crate) fn hercode_filter(&self) -> AgentFilter {
        AgentFilter::from_u8(FILTER.load(Ordering::Relaxed))
    }

    /// Switch sidebar to the Agents view and ensure `herdr-core` is connected.
    pub(in crate::app) fn show_agents(&mut self) {
        self.set_sidebar_view(SidebarView::Agents);
        if self.terminal.client.is_none() && self.terminal_enabled() {
            self.start_terminal();
        }
        if let Some(h) = self.terminal.client.as_ref().and_then(|c| c.as_herdr()) {
            h.refresh_agents();
        }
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
        let repo_name = self
            .editor
            .root()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_owned();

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

        let visible: Vec<AgentInfo> = all.into_iter().filter(matches).collect();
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
        // Fallback for any cyclic parent reference.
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

    pub(crate) fn hercode_row_kill_button(&self, row: Rect) -> Rect {
        Rect::new(row.right() - 22.0, row.y + 6.0, 18.0, 18.0)
    }

    pub(crate) fn hercode_row_stop_button(&self, row: Rect) -> Rect {
        Rect::new(row.right() - 42.0, row.y + 6.0, 18.0, 18.0)
    }

    /// Handle clicks inside the Agents sidebar body.
    pub(in crate::app) fn click_agents_view(&mut self, x: f32, y: f32) -> bool {
        if self.hercode_refresh_button().contains(x, y) {
            if let Some(h) = self.terminal.client.as_ref().and_then(|c| c.as_herdr()) {
                h.refresh_agents();
            }
            self.request_redraw();
            return true;
        }
        if self.hercode_new_button().contains(x, y) {
            self.new_editor_terminal(None);
            return true;
        }
        for (i, filter) in AgentFilter::ALL.into_iter().enumerate() {
            if self.hercode_filter_rect(i).contains(x, y) {
                FILTER.store(filter as u8, Ordering::Relaxed);
                self.request_redraw();
                return true;
            }
        }
        let rows = self.hercode_agent_rows();
        for (i, item) in rows.iter().enumerate() {
            let row = self.hercode_agent_row(i);
            if !row.contains(x, y) {
                continue;
            }
            if self.hercode_row_kill_button(row).contains(x, y) {
                if let Some(h) = self.terminal.client.as_ref().and_then(|c| c.as_herdr()) {
                    h.kill_and_remove_agent(item.info.address.clone());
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
    }

    /// Focus the editor tab showing document `doc_id` if present.
    fn focus_editor_terminal(&mut self, doc_id: winc_editor::DocumentId) {
        if let Some(index) = self.editor.tabs().iter().position(|doc| doc.id == doc_id) {
            self.activate_tab(index);
        }
        self.set_focus(Focus::Terminal);
    }
}
