//! HerCode Agents sidebar panel — calm slate + signal-lamp tree backed by `herdr-core`.

use cpui_render::{Color, Font, Rect, Stroke};
use hercode_core::AgentStatus;

use super::*;

const AMBER_ATTENTION: Color = Color::hex(0xD9822B);
const SAGE_WORKING: Color = Color::hex(0x5B9A74);
const SLATE_IDLE: Color = Color::hex(0x7A828A);
const CLAY_FINISHED: Color = Color::hex(0x8C5E58);

fn status_color(status: AgentStatus) -> Color {
    match status {
        AgentStatus::Attention => AMBER_ATTENTION,
        AgentStatus::Working => SAGE_WORKING,
        AgentStatus::Idle => SLATE_IDLE,
        AgentStatus::Finished => CLAY_FINISHED,
    }
}

/// Minimal line icon matching Winc's `STROKE = 1.25` aesthetic: 3 stacked agent beacon dots.
pub(in crate::view) fn draw_agents_tab_icon(
    frame: &mut Frame<'_>,
    (cx, cy): (f32, f32),
    scale: f32,
    color: Color,
    attention: bool,
    clip: Rect,
) {
    let s = 13.5 * scale;
    let r = (s * 0.11).max(1.25);
    let dy = s * 0.30;
    let dot_x = cx - s * 0.30;
    let line_x0 = cx - s * 0.04;
    let line_x1 = cx + s * 0.38;
    let dot = |x: f32, y: f32| Rect::new(x - r, y - r, r * 2.0, r * 2.0);
    frame.rect_clipped(
        dot(dot_x, cy - dy),
        r,
        if attention { AMBER_ATTENTION } else { color },
        clip,
    );
    frame.rect_clipped(dot(dot_x, cy), r, color, clip);
    frame.rect_clipped(dot(dot_x, cy + dy), r, color, clip);
    let lines = [
        Stroke::Line(line_x0, cy - dy, line_x1, cy - dy),
        Stroke::Line(line_x0, cy, line_x1, cy),
        Stroke::Line(line_x0, cy + dy, line_x1, cy + dy),
    ];
    frame.stroke(&lines, 1.25 * scale, color, clip);
}

/// Draw the Agents sidebar body (`SidebarView::Agents`).
pub(in crate::view) fn draw_agents_view(app: &App, frame: &mut Frame<'_>) {
    let p = &*app.palette;
    let clip = app.panel_rect();
    let rows = app.hercode_agent_rows();
    let total = rows.len();
    let connected = app.hercode_connected();
    let mouse = app.mouse();

    // Minimal header: `会话 (N)` + single `+` action (matches Files sidebar restraint).
    let header_title = if connected {
        format!("会话 ({total})")
    } else {
        "会话 · 未连接".to_owned()
    };
    let header_rect = Rect::new(clip.x + 12.0, clip.y, (clip.w - 48.0).max(0.0), 30.0);
    label(
        frame,
        app,
        app.fonts.ui_small,
        (header_rect.x, header_rect),
        &header_title,
        p.text_muted,
        clip,
    );

    let add = app.hercode_new_button();
    if add.contains(mouse.0, mouse.1) {
        frame.rect_clipped(add, RADIUS_ROW, p.hover, clip);
    }
    icons::plus(frame, center(add), 10.0, p.text_muted, clip);

    let list_bottom = app.hercode_list_bottom();
    let target = app.hercode_target();
    let repo_root = app
        .editor
        .root()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !connected {
        let empty_rect = Rect::new(clip.x + 12.0, clip.y + 40.0, (clip.w - 24.0).max(0.0), 22.0);
        label(
            frame,
            app,
            app.fonts.ui_small,
            (empty_rect.x, empty_rect),
            "后台会话服务 (hc) 未连接",
            p.text_muted,
            clip,
        );
        let btn = app.hercode_reconnect_button();
        let hovered = btn.contains(mouse.0, mouse.1);
        frame.rect_clipped(
            btn,
            RADIUS_ROW,
            if hovered { p.selected } else { p.hover },
            clip,
        );
        let txt = "重新连接";
        let tw = frame.measure(Font::ui(app.fonts.ui_small), txt);
        label(
            frame,
            app,
            app.fonts.ui_small,
            ((btn.x + (btn.w - tw) / 2.0).round(), btn),
            txt,
            p.text,
            clip,
        );
        return;
    }

    if rows.is_empty() {
        let msg = "暂无会话，点右上角 + 新建";
        let empty_rect = Rect::new(clip.x + 12.0, clip.y + 40.0, (clip.w - 24.0).max(0.0), 24.0);
        label(
            frame,
            app,
            app.fonts.ui_small,
            (empty_rect.x, empty_rect),
            msg,
            p.text_dim,
            clip,
        );
    }

    for (i, item) in rows.iter().enumerate() {
        let row = app.hercode_agent_row(i);
        if row.bottom() > list_bottom {
            break;
        }
        let agent = &item.info;
        let hovered = row.contains(mouse.0, mouse.1);
        let is_open = app.hercode_is_open(&agent.address);
        let is_target = target.as_deref() == Some(agent.address.as_str());
        if is_target {
            frame.rect_clipped(row, RADIUS_ROW, p.selected.alpha(0.65), clip);
            let bar = Rect::new(row.x + 1.0, row.y + 8.0, 2.5, (row.h - 16.0).max(0.0));
            let bar_color = if agent.status == AgentStatus::Attention {
                AMBER_ATTENTION
            } else {
                SAGE_WORKING
            };
            frame.rect_clipped(bar, 1.5, bar_color, clip);
        } else if hovered {
            frame.rect_clipped(row, RADIUS_ROW, p.hover, clip);
        }

        let indent = item.depth as f32 * crate::app::hercode::AGENT_INDENT;
        if item.depth > 0 {
            let lx = row.x + indent - 4.0;
            let mid_y = row.y + row.h * 0.36;
            let connector = [
                Stroke::Line(lx, row.y, lx, mid_y),
                Stroke::Line(lx, mid_y, lx + 6.0, mid_y),
            ];
            frame.stroke(&connector, 1.0, p.text_dim.alpha(0.45), clip);
        }

        // Left status beacon.
        let dot_color = status_color(agent.status);
        let dot_x = row.x + indent + 10.0;
        let dot_y = row.y + row.h * 0.36;
        let r = 3.5;
        frame.rect_clipped(
            Rect::new(dot_x - r, dot_y - r, r * 2.0, r * 2.0),
            r,
            dot_color,
            clip,
        );

        let right_reserved = if hovered {
            let kill = app.hercode_row_kill_button(row);
            if kill.contains(mouse.0, mouse.1) {
                frame.rect_clipped(kill, 4.0, CLAY_FINISHED.alpha(0.35), clip);
            }
            icons::close(frame, center(kill), 8.0, p.text_muted, clip);
            let mut used = 26.0;
            if matches!(agent.status, AgentStatus::Working | AgentStatus::Attention) {
                let stop = app.hercode_row_stop_button(row);
                if stop.contains(mouse.0, mouse.1) {
                    frame.rect_clipped(stop, 4.0, AMBER_ATTENTION.alpha(0.3), clip);
                }
                let sq = Rect::new(stop.x + 5.5, stop.y + 5.5, 7.0, 7.0);
                frame.rect_clipped(sq, 1.5, AMBER_ATTENTION, clip);
                used = 46.0;
            }
            used
        } else {
            // Address chip (`t1`, `t2`, ...); tinted when attached to an open editor tab.
            let addr_w = frame.measure(Font::ui(app.fonts.ui_small), &agent.address) + 10.0;
            let addr_rect = Rect::new(row.right() - addr_w - 6.0, row.y + 6.0, addr_w, 16.0);
            frame.rect_clipped(
                addr_rect,
                4.0,
                if is_open {
                    SAGE_WORKING.alpha(0.22)
                } else {
                    p.hover
                },
                clip,
            );
            label(
                frame,
                app,
                app.fonts.ui_small,
                (addr_rect.x + 5.0, addr_rect),
                &agent.address,
                if is_open { p.text } else { p.text_muted },
                clip,
            );
            addr_w + 14.0
        };

        // Line 1: human-readable session title (`debugger` / `hercode` / `~`).
        let text_x = row.x + indent + 22.0;
        let title_w = (row.right() - text_x - right_reserved).max(0.0);
        let raw_title = agent.display_title();
        let title = ellipsize(frame, &raw_title, app.fonts.ui, title_w);
        let top_rect = Rect::new(text_x, row.y + 4.0, title_w, 18.0);
        let title_color = if is_open || is_target {
            p.text
        } else {
            p.text_muted
        };
        label(
            frame,
            app,
            app.fonts.ui,
            (text_x, top_rect),
            &title,
            title_color,
            clip,
        );

        // Line 2: concise kind/status + open/background + external dir only when outside workspace.
        let kind_or_status = if agent.status == AgentStatus::Idle && agent.status_msg.is_empty() {
            if agent.is_plain_shell() {
                "终端".to_owned()
            } else {
                "Agent".to_owned()
            }
        } else {
            agent.status_detail()
        };
        let state_tag = if agent.status == AgentStatus::Finished {
            None
        } else if is_open {
            Some("已打开")
        } else {
            Some("后台")
        };
        let extra_loc = if !repo_root.is_empty() && agent.cwd == repo_root {
            None
        } else if !repo_root.is_empty()
            && let Some(rel) = agent.cwd.strip_prefix(&repo_root)
            && let Some(sub) = rel.strip_prefix('/')
        {
            Some(sub.to_owned())
        } else {
            let short = agent.short_cwd();
            (short != raw_title).then_some(short)
        };
        let mut parts = vec![kind_or_status];
        if let Some(tag) = state_tag {
            parts.push(tag.to_owned());
        }
        if let Some(loc) = extra_loc {
            parts.push(loc);
        }
        let sub_text = parts.join(" · ");
        let sub_w = (row.right() - text_x - 6.0).max(0.0);
        let sub = ellipsize(frame, &sub_text, app.fonts.ui_small, sub_w);
        let bot_rect = Rect::new(text_x, row.y + 22.0, sub_w, 16.0);
        let sub_color = if agent.status == AgentStatus::Attention {
            AMBER_ATTENTION
        } else {
            p.text_muted
        };
        label(
            frame,
            app,
            app.fonts.ui_small,
            (text_x, bot_rect),
            &sub,
            sub_color,
            clip,
        );
    }

    // Contextual footer: only appears when a code file is open in the editor.
    if app.hercode_show_send_button() {
        let div_y = list_bottom - 2.0;
        frame.stroke(
            &[Stroke::Line(clip.x + 8.0, div_y, clip.right() - 8.0, div_y)],
            1.0,
            p.border,
            clip,
        );
        let send_btn = app.hercode_send_button();
        let send_label = match &target {
            Some(addr) => format!("发送当前代码 → {addr}"),
            None => "发送当前代码".to_owned(),
        };
        let hovered = send_btn.contains(mouse.0, mouse.1);
        frame.rect_clipped(
            send_btn,
            RADIUS_ROW,
            if hovered {
                SAGE_WORKING.alpha(0.35)
            } else {
                SAGE_WORKING.alpha(0.22)
            },
            clip,
        );
        let tw = frame.measure(Font::ui(app.fonts.ui_small), &send_label);
        label(
            frame,
            app,
            app.fonts.ui_small,
            ((send_btn.x + (send_btn.w - tw) / 2.0).round(), send_btn),
            &send_label,
            p.text,
            clip,
        );
    }
}
