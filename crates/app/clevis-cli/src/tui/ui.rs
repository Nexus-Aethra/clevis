use crate::tui::app::{App, Mode};
use crate::tui::model::NodeKind;
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph, Wrap},
    Frame,
};

// Tokyo-night inspired palette: layered dark surfaces with soft accents.

mod detail;
mod overlay;
mod panes;
mod support;

use detail::detail_lines;
use overlay::{render_confirm, render_overlay};
use panes::{render_list, render_tree};
use support::*;

pub fn render(frame: &mut Frame<'_>, app: &App) {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(BG).fg(TEXT)),
        area,
    );
    if area.width < 40 || area.height < 10 {
        let message = "terminal too small";
        frame.render_widget(
            Paragraph::new(Line::styled(message, Style::default().fg(YELLOW))),
            area,
        );
        return;
    }

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(4),
            Constraint::Length(3),
        ])
        .split(area);
    render_header(frame, rows[0], app);

    let body_area = rows[1];
    let nav_width = ((body_area.width as usize) * 55 / 100)
        .max(22)
        .min(body_area.width.saturating_sub(2) as usize) as u16;
    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(nav_width),
            Constraint::Length(1),
            Constraint::Min(12),
        ])
        .split(body_area);
    render_navigation(frame, columns[0], app);
    render_divider(frame, columns[1]);
    render_inspector(frame, columns[2], app);
    if app.details_open {
        render_details_modal(frame, columns[2], app);
    }
    if app.overlay.is_some() {
        render_overlay(frame, body_area, app);
    }
    if app.confirm.is_some() {
        render_confirm(frame, body_area, app);
    }
    render_footer(frame, rows[2], app);
}

fn render_header(frame: &mut Frame<'_>, area: Rect, app: &App) {
    frame.render_widget(
        Block::default().style(Style::default().bg(PANEL).fg(TEXT)),
        area,
    );
    if area.height < 2 {
        return;
    }
    let inner = padded(area);
    let content = Rect::new(inner.x, inner.y, inner.width, 1);
    let line = Rect::new(inner.x, inner.y + 1, inner.width, 1);
    hairline(frame, line, BORDER, PANEL);

    let mut left = vec![
        Span::styled("▌", Style::default().fg(BLUE)),
        Span::raw(" "),
        Span::styled(
            "clevis",
            Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled("│", Style::default().fg(FAINT)),
        Span::raw("  "),
    ];
    left.push(mode_tab("tree", app.mode == Mode::Tree));
    left.push(Span::raw(" "));
    left.push(mode_tab("list", app.mode == Mode::List));
    let left = Line::from(left);

    let status = if app.last_error.is_some() {
        Span::styled("● offline", Style::default().fg(RED))
    } else if app.model.is_none() {
        Span::styled("● connecting", Style::default().fg(YELLOW))
    } else {
        Span::styled("● live", Style::default().fg(GREEN))
    };
    let mut right_spans = vec![status];
    if let Some(model) = &app.model {
        right_spans.push(Span::styled("  ·  ", Style::default().fg(FAINT)));
        right_spans.push(Span::styled(
            format!("{} plugins", model.plugins.len()),
            Style::default().fg(SUBTEXT),
        ));
        right_spans.push(Span::styled("  ·  ", Style::default().fg(FAINT)));
        right_spans.push(Span::styled(
            model.backend.clone(),
            Style::default().fg(MUTED),
        ));
        if area.width >= 104 {
            right_spans.push(Span::styled("  ·  ", Style::default().fg(FAINT)));
            right_spans.push(Span::styled("socket ", Style::default().fg(MUTED)));
            right_spans.push(Span::styled(
                compact_socket(&app.socket),
                Style::default().fg(SUBTEXT),
            ));
        }
    }
    let right = Line::from(right_spans);
    render_split_line(frame, content, left, right, PANEL);
}

fn mode_tab(label: &str, active: bool) -> Span<'static> {
    let text = format!(" {label} ");
    if active {
        Span::styled(
            text,
            Style::default()
                .fg(BLUE)
                .bg(SURFACE)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(text, Style::default().fg(MUTED))
    }
}

fn render_navigation(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let inner = padded(area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    match app.mode {
        Mode::Tree => render_tree(frame, inner, app),
        Mode::List => render_list(frame, inner, app),
    }
}

fn render_divider(frame: &mut Frame<'_>, area: Rect) {
    let lines = vec![Line::styled("│", Style::default().fg(BORDER)); area.height as usize];
    frame.render_widget(Paragraph::new(lines).style(Style::default().bg(BG)), area);
}

fn render_inspector(frame: &mut Frame<'_>, area: Rect, app: &App) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    frame.render_widget(
        Block::default().style(Style::default().bg(FLOAT).fg(TEXT)),
        area,
    );
    let inner = padded(area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if inner.height < 3 {
        frame.render_widget(
            Paragraph::new(detail_lines(app, inner.width))
                .style(Style::default().bg(FLOAT))
                .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    }
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(inner);

    let header = app
        .model
        .as_ref()
        .and_then(|model| model.node(&app.selected))
        .map(|node| {
            let left = Line::from(vec![
                Span::styled(
                    node.kind.label().to_uppercase(),
                    Style::default()
                        .fg(node_color(node))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    node_title(node),
                    Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
                ),
            ]);
            let right = Line::from(vec![
                Span::styled("Enter", Style::default().fg(SUBTEXT)),
                Span::styled(" 详情", Style::default().fg(MUTED)),
            ]);
            (left, right)
        })
        .unwrap_or_else(|| {
            (
                Line::styled(
                    "INSPECTOR",
                    Style::default().fg(MUTED).add_modifier(Modifier::BOLD),
                ),
                Line::raw(""),
            )
        });
    render_split_line(frame, sections[0], header.0, header.1, FLOAT);
    hairline(frame, sections[1], BORDER, FLOAT);
    let lines = detail_lines(app, inner.width);
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(FLOAT))
            .wrap(Wrap { trim: false }),
        sections[2],
    );
}

fn render_details_modal(frame: &mut Frame<'_>, area: Rect, app: &App) {
    frame.render_widget(Clear, area);
    frame.render_widget(
        Block::default().style(Style::default().bg(PANEL).fg(TEXT)),
        area,
    );
    let inner = padded(area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if inner.height < 3 {
        let lines = detail_lines(app, inner.width);
        frame.render_widget(
            Paragraph::new(lines)
                .style(Style::default().bg(PANEL))
                .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    }
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(inner);
    let breadcrumb = app
        .model
        .as_ref()
        .map(|model| model.breadcrumb(&app.selected))
        .unwrap_or_else(|| "DETAIL".into());
    let left = Line::from(vec![
        Span::styled(
            " 详情 ",
            Style::default()
                .fg(BLUE)
                .bg(SURFACE)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            breadcrumb,
            Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
        ),
    ]);
    let right = Line::from(vec![
        Span::styled("Esc", Style::default().fg(SUBTEXT)),
        Span::styled(" 关闭", Style::default().fg(MUTED)),
    ]);
    render_split_line(frame, sections[0], left, right, PANEL);
    hairline(frame, sections[1], BORDER, PANEL);

    let lines = detail_lines(app, inner.width);
    let height = sections[2].height as usize;
    let max_scroll = lines.len().saturating_sub(height);
    let scroll = (app.detail_scroll as usize).min(max_scroll) as u16;
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(PANEL))
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0)),
        sections[2],
    );
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, app: &App) {
    frame.render_widget(
        Block::default().style(Style::default().bg(PANEL).fg(TEXT)),
        area,
    );
    if area.height < 2 {
        return;
    }
    let inner = padded(area);
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(inner);
    hairline(frame, sections[0], BORDER, PANEL);

    // Status row.
    let status = if app.command_open {
        Line::from(vec![
            Span::styled(":", Style::default().fg(BLUE)),
            Span::styled(app.command.clone(), Style::default().fg(TEXT)),
            Span::styled("█", Style::default().fg(BLUE)),
        ])
    } else if let Some(action) = &app.confirm {
        Line::from(vec![
            Span::styled("● 待确认  ", Style::default().fg(YELLOW)),
            Span::styled(action.prompt(), Style::default().fg(TEXT)),
        ])
    } else if app.search_active {
        let matches = app.visible_keys().len();
        let mut spans = vec![
            Span::styled("搜索  ", Style::default().fg(MUTED)),
            Span::styled("/", Style::default().fg(FAINT)),
            Span::styled(app.query.clone(), Style::default().fg(TEXT)),
            Span::styled("█", Style::default().fg(BLUE)),
        ];
        if !app.query.is_empty() {
            spans.push(Span::styled(
                format!("  ·  {matches} 条匹配"),
                Style::default().fg(MUTED),
            ));
        }
        Line::from(spans)
    } else if let Some(error) = &app.last_error {
        Line::from(vec![
            Span::styled("● snapshot error  ", Style::default().fg(RED)),
            Span::styled(error.clone(), Style::default().fg(SUBTEXT)),
        ])
    } else if let Some(notice) = &app.notice {
        Line::styled(format!("● {notice}"), Style::default().fg(YELLOW))
    } else if let Some(model) = &app.model {
        let nodes = model
            .nodes
            .values()
            .filter(|node| node.kind != NodeKind::Root)
            .count();
        let visible = app.visible_keys();
        let selected = visible
            .iter()
            .position(|key| key == &app.selected)
            .map(|index| index + 1)
            .unwrap_or(0);
        Line::from(vec![
            Span::styled("plugins ", Style::default().fg(MUTED)),
            Span::styled(
                model.plugins.len().to_string(),
                Style::default().fg(SUBTEXT),
            ),
            Span::styled("  ·  ", Style::default().fg(FAINT)),
            Span::styled("nodes ", Style::default().fg(MUTED)),
            Span::styled(nodes.to_string(), Style::default().fg(SUBTEXT)),
            Span::styled("  ·  ", Style::default().fg(FAINT)),
            Span::styled("selected ", Style::default().fg(MUTED)),
            Span::styled(
                format!("{selected}/{}", visible.len()),
                Style::default().fg(SUBTEXT),
            ),
        ])
    } else {
        Line::raw("")
    };
    let right_status = if app.model.is_some()
        && !app.search_active
        && !app.command_open
        && app.confirm.is_none()
        && app.overlay.is_none()
        && app.last_error.is_none()
        && app.notice.is_none()
    {
        Line::styled("live · 500ms", Style::default().fg(FAINT))
    } else {
        Line::raw("")
    };
    render_split_line(frame, sections[1], status, right_status, PANEL);

    // Key hints row.
    let hints: Vec<(&str, &str)> = if app.command_open {
        vec![("Enter", "执行"), ("Esc", "取消"), ("Bksp", "删除")]
    } else if app.confirm.is_some() {
        vec![("y/Enter", "确认"), ("n/Esc", "取消")]
    } else if app.overlay.is_some() {
        vec![("↑↓", "滚动"), ("PgUp/PgDn", "翻页"), ("Esc", "关闭")]
    } else if app.search_active {
        vec![("Enter", "应用"), ("Esc", "清除"), ("Bksp", "删除")]
    } else if app.details_open {
        vec![("↑↓", "滚动"), ("PgUp/PgDn", "翻页"), ("Esc", "关闭")]
    } else {
        let mut hints = vec![
            ("↑↓", "移动"),
            ("←→", "层级"),
            (
                "Tab",
                if app.mode == Mode::Tree {
                    "列表"
                } else {
                    "树"
                },
            ),
            ("Enter", "详情"),
            (":", "命令"),
            ("R", "重载"),
            ("a", "审计"),
            ("?", "帮助"),
        ];
        if !app.query.trim().is_empty() {
            hints.push(("Esc", "清除"));
        }
        if area.width >= 100 {
            hints.push(("q", "退出"));
        }
        hints
    };
    let mut hint_spans: Vec<Span<'static>> = Vec::new();
    for (index, (key, label)) in hints.iter().enumerate() {
        if index > 0 {
            hint_spans.push(Span::raw("  "));
        }
        hint_spans.push(Span::styled(*key, Style::default().fg(SUBTEXT)));
        hint_spans.push(Span::raw(" "));
        hint_spans.push(Span::styled(*label, Style::default().fg(MUTED)));
    }
    frame.render_widget(
        Paragraph::new(Line::from(hint_spans)).style(Style::default().bg(PANEL)),
        sections[2],
    );
}
