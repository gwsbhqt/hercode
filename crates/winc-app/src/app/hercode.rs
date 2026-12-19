//! HerCode multi-agent sidebar state & actions backed by `herdr-core` (`hc`).

use cpui_render::Rect;
use hercode_core::{AgentInfo, AgentStatus};

use super::*;
use crate::layout::SidebarView;

/// Vertical row height for each agent row in the Agents sidebar.
pub(crate) const AGENT_ROW_H: f32 = 44.0;
/// Top header height inside the Agents sidebar panel.
pub(crate) const AGENT_HEADER_H: f32 = 32.0;

/// Sentinel prefix passed via `new_editor_terminal(Some(...))` so `hercode-core::HcBridge`
/// attaches straight to an existing persistent `hc` terminal instead of spawning a new one.
pub(crate) const HC_ATTACH_PREFIX: &str = "__hc_attach__:";

impl App {
    /// Switch sidebar to the Agents view and ensure `herdr-core` is connected.
    pub(in crate::app) fn show_agents(&mut self) {
        self.set_sidebar_view(SidebarView::Agents);
        if self.terminal.client.is_none() && self.terminal_enabled() {
            self.start_terminal();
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

    /// Compute the row rect for agent index `idx` inside the sidebar body.
    pub(crate) fn hercode_agent_row(&self, idx: usize) -> Rect {
        let panel = self.panel_rect();
        Rect::new(
            panel.x + 6.0,
            panel.y + AGENT_HEADER_H + idx as f32 * AGENT_ROW_H,
            (panel.w - 12.0).max(0.0),
            AGENT_ROW_H - 2.0,
        )
    }

    /// Compute the `+` new-terminal button rect inside the Agents sidebar header.
    pub(crate) fn hercode_new_button(&self) -> Rect {
        let panel = self.panel_rect();
        Rect::new(panel.right() - 28.0, panel.y + 5.0, 22.0, 22.0)
    }

    /// Handle clicks inside the Agents sidebar body.
    pub(in crate::app) fn click_agents_view(&mut self, x: f32, y: f32) -> bool {
        if self.hercode_new_button().contains(x, y) {
            self.new_editor_terminal(None);
            return true;
        }
        let agents = self.hercode_agents();
        for (i, agent) in agents.iter().enumerate() {
            if self.hercode_agent_row(i).contains(x, y) {
                self.open_hercode_agent(&agent.address);
                return true;
            }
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
