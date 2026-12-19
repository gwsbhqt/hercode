//! HerCode Agents sidebar panel — calm slate + signal-lamp status list backed by `herdr-core`.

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
    let agents = app.hercode_agents();
    let connected = app.hercode_connected();

    // Header row: title + count + `+` button to open a new persistent `hc` terminal.
    let header_title = if connected {
        format!("Agents ({})", agents.len())
    } else {
        "Agents · 离线".to_owned()
    };
    let header_rect = Rect::new(clip.x + 12.0, clip.y, (clip.w - 46.0).max(0.0), 32.0);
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
    let mouse = app.mouse();
    if add.contains(mouse.0, mouse.1) {
        frame.rect_clipped(add, RADIUS_ROW, p.hover, clip);
    }
    icons::plus(frame, center(add), 10.0, p.text_muted, clip);

    if agents.is_empty() {
        let msg = if connected {
            "暂无会话，点 + 新建终端"
        } else {
            "未检测到 herdr-core (hc)"
        };
        let empty_rect = Rect::new(clip.x + 12.0, clip.y + 44.0, (clip.w - 24.0).max(0.0), 24.0);
        label(
            frame,
            app,
            app.fonts.ui_small,
            (empty_rect.x, empty_rect),
            msg,
            p.text_dim,
            clip,
        );
        return;
    }

    for (i, agent) in agents.iter().enumerate() {
        let row = app.hercode_agent_row(i);
        if row.y > clip.bottom() {
            break;
        }
        let hovered = row.contains(mouse.0, mouse.1);
        if hovered {
            frame.rect_clipped(row, RADIUS_ROW, p.hover, clip);
        }

        // Left status beacon.
        let dot_color = status_color(agent.status);
        let dot_x = row.x + 10.0;
        let dot_y = row.y + row.h * 0.36;
        let r = 3.5;
        frame.rect_clipped(
            Rect::new(dot_x - r, dot_y - r, r * 2.0, r * 2.0),
            r,
            dot_color,
            clip,
        );

        // Address chip on the right (`t1`, `t2`, ...).
        let addr_w = frame.measure(Font::ui(app.fonts.ui_small), &agent.address) + 10.0;
        let addr_rect = Rect::new(row.right() - addr_w - 6.0, row.y + 7.0, addr_w, 16.0);
        frame.rect_clipped(addr_rect, 4.0, p.hover, clip);
        let addr_x = addr_rect.x + 5.0;
        label(
            frame,
            app,
            app.fonts.ui_small,
            (addr_x, addr_rect),
            &agent.address,
            p.text_dim,
            clip,
        );

        // Line 1: title (`claude` / `fish` / name).
        let title_w = (addr_rect.x - (row.x + 22.0) - 6.0).max(0.0);
        let title = ellipsize(frame, agent.display_title(), app.fonts.ui, title_w);
        let top_rect = Rect::new(row.x + 22.0, row.y + 4.0, title_w, 18.0);
        label(frame, app, app.fonts.ui, (top_rect.x, top_rect), &title, p.text, clip);

        // Line 2: status label + short cwd.
        let sub_text = format!("{} · {}", agent.status.label(), agent.short_cwd());
        let sub_w = (row.w - 28.0).max(0.0);
        let sub = ellipsize(frame, &sub_text, app.fonts.ui_small, sub_w);
        let bot_rect = Rect::new(row.x + 22.0, row.y + 22.0, sub_w, 16.0);
        let sub_color = if agent.status == AgentStatus::Attention {
            AMBER_ATTENTION
        } else {
            p.text_dim
        };
        label(
            frame,
            app,
            app.fonts.ui_small,
            (bot_rect.x, bot_rect),
            &sub,
            sub_color,
            clip,
        );
    }
}
