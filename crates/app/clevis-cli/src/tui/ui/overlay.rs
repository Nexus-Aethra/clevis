use super::support::*;
use crate::tui::app::{App, Overlay};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use ratatui::Frame;

pub(super) fn render_overlay(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(overlay) = &app.overlay else {
        return;
    };
    let rect = centered(
        area,
        area.width.saturating_sub(6).clamp(40, 110),
        area.height.saturating_sub(2).clamp(8, 26),
    );
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Block::default().style(Style::default().bg(PANEL).fg(TEXT)),
        rect,
    );
    let inner = padded(rect);
    if inner.width == 0 || inner.height < 3 {
        return;
    }
    let title = match overlay {
        Overlay::Help => "帮助与命令".to_string(),
        Overlay::Audit(_) => "审计日志".to_string(),
        Overlay::History(plugin_id) => format!("Generation 历史 · {plugin_id}"),
        Overlay::Config { plugin_id, .. } => format!("插件配置 · {plugin_id}"),
    };
    let header_area = Rect::new(inner.x, inner.y, inner.width, 1);
    let line_area = Rect::new(inner.x, inner.y + 1, inner.width, 1);
    let body_area = Rect::new(inner.x, inner.y + 2, inner.width, inner.height - 2);
    let left = Line::from(vec![Span::styled(
        format!(" {title} "),
        Style::default()
            .fg(BLUE)
            .bg(SURFACE)
            .add_modifier(Modifier::BOLD),
    )]);
    let right = Line::from(vec![
        Span::styled("Esc", Style::default().fg(SUBTEXT)),
        Span::styled(" 关闭", Style::default().fg(MUTED)),
    ]);
    render_split_line(frame, header_area, left, right, PANEL);
    hairline(frame, line_area, BORDER, PANEL);
    let lines = overlay_lines(app, overlay, inner.width as usize);
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(PANEL))
            .wrap(Wrap { trim: false })
            .scroll((app.overlay_scroll, 0)),
        body_area,
    );
}

pub(super) fn render_confirm(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(action) = &app.confirm else {
        return;
    };
    let width = area.width.saturating_sub(8).clamp(36, 72);
    let rect = centered(area, width, 7);
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Block::default().style(Style::default().bg(PANEL).fg(TEXT)),
        rect,
    );
    let inner = padded(rect);
    if inner.width == 0 || inner.height < 3 {
        return;
    }
    let lines = vec![
        Line::from(vec![
            Span::styled(
                " 确认操作 ",
                Style::default()
                    .fg(YELLOW)
                    .bg(SURFACE)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(action.prompt(), Style::default().fg(TEXT)),
        ]),
        hairline_line(inner.width as usize),
        Line::from(vec![
            Span::styled("y / Enter", Style::default().fg(GREEN)),
            Span::styled(" 确认    ", Style::default().fg(MUTED)),
            Span::styled("n / Esc", Style::default().fg(SUBTEXT)),
            Span::styled(" 取消", Style::default().fg(MUTED)),
        ]),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(PANEL))
            .wrap(Wrap { trim: false }),
        inner,
    );
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width.saturating_sub(width)) / 2,
        area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    )
}

fn hairline_line(width: usize) -> Line<'static> {
    Line::styled("─".repeat(width), Style::default().fg(BORDER))
}

fn overlay_lines(app: &App, overlay: &Overlay, width: usize) -> Vec<Line<'static>> {
    match overlay {
        Overlay::Help => {
            vec![
            Line::styled("操作键", Style::default().fg(BLUE).add_modifier(Modifier::BOLD)),
            Line::from(vec![
                Span::styled("R", Style::default().fg(GREEN)),
                Span::styled(" 重载选中插件    ", Style::default().fg(MUTED)),
                Span::styled("B", Style::default().fg(YELLOW)),
                Span::styled(" 回滚 generation", Style::default().fg(MUTED)),
            ]),
            Line::from(vec![
                Span::styled("U", Style::default().fg(RED)),
                Span::styled(" 卸载并禁用      ", Style::default().fg(MUTED)),
                Span::styled("D", Style::default().fg(RED)),
                Span::styled(" 禁用插件", Style::default().fg(MUTED)),
            ]),
            Line::from(vec![
                Span::styled("E", Style::default().fg(GREEN)),
                Span::styled(" 启用插件        ", Style::default().fg(MUTED)),
                Span::styled("a", Style::default().fg(BLUE)),
                Span::styled(" 审计日志", Style::default().fg(MUTED)),
            ]),
            Line::from(vec![
                Span::styled("H", Style::default().fg(BLUE)),
                Span::styled(" generation 历史 ", Style::default().fg(MUTED)),
                Span::styled("c", Style::default().fg(BLUE)),
                Span::styled(" 查看插件配置", Style::default().fg(MUTED)),
            ]),
            Line::from(vec![
                Span::styled(":", Style::default().fg(BLUE)),
                Span::styled(" 命令面板        ", Style::default().fg(MUTED)),
                Span::styled("Ctrl+C", Style::default().fg(SUBTEXT)),
                Span::styled(" 退出", Style::default().fg(MUTED)),
            ]),
            blank(),
            Line::styled("命令", Style::default().fg(BLUE).add_modifier(Modifier::BOLD)),
            Line::styled(
                "  reload [id|--all] · rollback <id> · unload <id> · disable <id> · enable <id>",
                Style::default().fg(SUBTEXT),
            ),
            Line::styled(
                "  grant <caller> [path] · revoke <caller> [path] · scope [path] [grants...]",
                Style::default().fg(SUBTEXT),
            ),
            Line::styled(
                "  admit <plugin-id> /system/<path> · config [id] · audit [limit]",
                Style::default().fg(SUBTEXT),
            ),
            Line::styled(
                "  history · apply <file> · restore <seq> · quit",
                Style::default().fg(SUBTEXT),
            ),
            blank(),
            Line::styled(
                "危险操作会弹出确认层；所有操作通过认证控制 socket 执行并写入审计日志。",
                Style::default().fg(MUTED),
            ),
        ]
        }
        Overlay::Audit(events) => {
            let mut lines = vec![Line::from(vec![Span::styled(
                format!(
                    "{:<5} {:<13} {:<6} {:<11} {:<18} {:<7} {}",
                    "SEQ", "TIME(MS)", "ACTOR", "ACTION", "TARGET", "RESULT", "DETAIL"
                ),
                Style::default().fg(MUTED),
            )])];
            if events.is_empty() {
                lines.push(Line::styled(
                    "  (no audit events)",
                    Style::default().fg(MUTED),
                ));
            }
            for event in events {
                let detail = truncate(&event.detail, width.saturating_sub(70).max(10));
                let outcome_style = if event.outcome == "ok" {
                    Style::default().fg(GREEN)
                } else {
                    Style::default().fg(RED)
                };
                lines.push(Line::from(vec![
                    Span::styled(format!("{:<5} ", event.seq), Style::default().fg(SUBTEXT)),
                    Span::styled(
                        format!("{:<13} ", short_time(event.timestamp_ms)),
                        Style::default().fg(MUTED),
                    ),
                    Span::styled(
                        format!("{:<6} ", truncate(&event.actor, 6)),
                        Style::default().fg(TEXT),
                    ),
                    Span::styled(
                        format!("{:<11} ", truncate(&event.action, 11)),
                        Style::default().fg(BLUE),
                    ),
                    Span::styled(
                        format!("{:<18} ", truncate(&event.target, 18)),
                        Style::default().fg(TEXT),
                    ),
                    Span::styled(
                        format!("{:<7} ", truncate(&event.outcome, 7)),
                        outcome_style,
                    ),
                    Span::styled(detail, Style::default().fg(SUBTEXT)),
                ]));
            }
            lines
        }
        Overlay::History(plugin_id) => {
            let Some(model) = &app.model else {
                return vec![Line::styled("no model", Style::default().fg(MUTED))];
            };
            let Some(plugin) = model.plugin_for(plugin_id) else {
                return vec![Line::styled(
                    format!("plugin {plugin_id} not present in snapshot"),
                    Style::default().fg(MUTED),
                )];
            };
            let mut lines = vec![
                line_kv("plugin", plugin_id.clone(), TEXT),
                line_kv("version", plugin.version.clone(), SUBTEXT),
                line_kv("artifact", plugin.artifact_hash.clone(), MUTED),
                blank(),
                Line::styled(
                    format!(
                        "当前 generation g{} · {} · active {}",
                        plugin.generation, plugin.state, plugin.active_calls
                    ),
                    Style::default().fg(GREEN).add_modifier(Modifier::BOLD),
                ),
            ];
            if plugin.retired.is_empty() {
                lines.push(Line::styled(
                    "  没有退役 generation",
                    Style::default().fg(MUTED),
                ));
            } else {
                lines.push(blank());
                lines.push(Line::styled(
                    "退役 generation",
                    Style::default().fg(BLUE).add_modifier(Modifier::BOLD),
                ));
                for generation in &plugin.retired {
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("  g{:<4} ", generation.id),
                            Style::default().fg(SUBTEXT),
                        ),
                        Span::styled(
                            format!("{:<16} ", generation.state),
                            state_style(&generation.state),
                        ),
                        Span::styled(
                            format!("active {} ", generation.active_calls),
                            Style::default().fg(MUTED),
                        ),
                        Span::styled(generation.services.join(", "), Style::default().fg(BLUE)),
                    ]));
                }
            }
            lines
        }
        Overlay::Config { text, .. } => text
            .lines()
            .map(|line| Line::styled(line.to_string(), Style::default().fg(TEXT)))
            .collect(),
    }
}

fn line_kv(key: &str, value: String, color: ratatui::style::Color) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{key:<11}"), Style::default().fg(MUTED)),
        Span::styled(value, Style::default().fg(color)),
    ])
}

fn short_time(timestamp_ms: u64) -> String {
    let tail = timestamp_ms % 1_000_000_000;
    format!("{tail:09}")
}
