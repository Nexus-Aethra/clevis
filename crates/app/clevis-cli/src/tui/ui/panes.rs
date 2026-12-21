use super::support::*;
use crate::tui::app::App;
use crate::tui::model::{Node, NodeKind, TreeRow};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

#[derive(Clone, Copy)]
struct TreeCols {
    name: u16,
    gen: u16,
    state: u16,
    active: u16,
    wide: bool,
}

impl TreeCols {
    fn for_width(width: u16) -> Self {
        let wide = width >= 52;
        let gen = 3;
        let state = if wide { 12 } else { 10 };
        let active = if wide { 6 } else { 3 };
        let gaps = 3;
        let name = width.saturating_sub(gen + state + active + gaps).max(8);
        Self {
            name,
            gen,
            state,
            active,
            wide,
        }
    }
}

pub(super) fn render_tree(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(model) = &app.model else {
        render_empty_navigation(frame, area, app);
        return;
    };
    let searching = !app.query.trim().is_empty();
    let rows: Vec<TreeRow> = if searching {
        model.search_tree(&app.query)
    } else {
        model.focused_tree(&app.selected)
    };
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(area);

    let left = if searching {
        Line::from(vec![
            Span::styled("筛选  ", Style::default().fg(MUTED)),
            Span::styled(format!("/{}", app.query), Style::default().fg(YELLOW)),
        ])
    } else {
        Line::from(vec![
            Span::styled("› ", Style::default().fg(BLUE)),
            Span::styled(
                model.breadcrumb(&app.selected),
                Style::default().fg(BLUE).add_modifier(Modifier::BOLD),
            ),
        ])
    };
    let right = if searching {
        Line::styled(format!("{} 条结果", rows.len()), Style::default().fg(MUTED))
    } else {
        Line::styled("聚焦视图", Style::default().fg(MUTED))
    };
    render_split_line(frame, sections[0], left, right, BG);

    let cols = TreeCols::for_width(area.width);
    let header_style = Style::default().fg(MUTED);
    let header = Line::from(vec![
        Span::styled(align_left("NODE", cols.name as usize), header_style),
        Span::raw(" "),
        Span::styled(align_right("GEN", cols.gen as usize), header_style),
        Span::raw(" "),
        Span::styled(align_left("STATE", cols.state as usize), header_style),
        Span::raw(" "),
        Span::styled(
            align_right(
                if cols.wide { "ACTIVE" } else { "ACT" },
                cols.active as usize,
            ),
            header_style,
        ),
    ]);
    frame.render_widget(
        Paragraph::new(header).style(Style::default().bg(BG)),
        sections[1],
    );
    hairline(frame, sections[2], BORDER, BG);

    if rows.is_empty() {
        let message = if searching {
            "没有匹配项"
        } else {
            "暂无节点"
        };
        render_nav_message(frame, sections[3], message);
        return;
    }
    let selected_index = rows.iter().position(|row| row.key == app.selected);
    let lines: Vec<(Line<'static>, bool)> = rows
        .iter()
        .map(|row| {
            let node = &model.nodes[&row.key];
            let selected = row.key == app.selected;
            (
                tree_row(node, row.depth, searching, selected, cols),
                selected,
            )
        })
        .collect();
    paint_nav_rows(frame, sections[3], lines, selected_index);
}

fn tree_row(
    node: &Node,
    depth: usize,
    searching: bool,
    selected: bool,
    cols: TreeCols,
) -> Line<'static> {
    let kind_style = node_style(node);
    let label_style = if selected {
        kind_style.add_modifier(Modifier::BOLD)
    } else {
        kind_style
    };
    let name_w = cols.name as usize;
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;

    if selected {
        spans.push(Span::styled("▌", Style::default().fg(BLUE)));
    } else {
        spans.push(Span::raw(" "));
    }
    used += 1;

    let max_indent = name_w.saturating_sub(4);
    let depth_eff = depth.min(max_indent / 2);
    let indent = "  ".repeat(depth_eff);
    used += depth_eff * 2;
    spans.push(Span::raw(indent));

    let icon = match node.kind {
        NodeKind::Root => "/",
        NodeKind::Directory => "›",
        NodeKind::Plugin => "▪",
        NodeKind::Interface => "○",
        NodeKind::Method => "·",
    };
    spans.push(Span::styled(format!("{icon} "), kind_style));
    used += 2;

    let label_budget = name_w.saturating_sub(used);
    let label = truncate(&node.label, label_budget);
    let label_w = cell_width(&label);
    spans.push(Span::styled(label, label_style));
    used += label_w;

    if searching && name_w.saturating_sub(used + 2) >= 10 {
        let avail = name_w - used - 2;
        let path_text = if node.kind == NodeKind::Method {
            compact_method_path(&node.path, &node.label, avail)
        } else {
            compact_path(&node.path, avail)
        };
        let path_text = truncate(&path_text, avail);
        let path_w = cell_width(&path_text);
        if path_w > 0 {
            spans.push(Span::raw("  "));
            let path_style = if selected {
                Style::default().fg(SUBTEXT)
            } else {
                Style::default().fg(FAINT)
            };
            spans.push(Span::styled(path_text, path_style));
            used += 2 + path_w;
        }
    }
    if used < name_w {
        spans.push(Span::raw(" ".repeat(name_w - used)));
    }

    let secondary = SUBTEXT;
    let (gen_text, gen_style) = match &node.generation {
        Some(generation) => (generation.id.to_string(), Style::default().fg(secondary)),
        None => ("—".into(), Style::default().fg(MUTED)),
    };
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
        align_right(&gen_text, cols.gen as usize),
        gen_style,
    ));

    let (state_text, state_style) = match &node.generation {
        Some(generation) => (
            fit_state(&generation.state, cols.state as usize),
            state_style(&generation.state),
        ),
        None => ("—".into(), Style::default().fg(MUTED)),
    };
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
        align_left(&state_text, cols.state as usize),
        state_style,
    ));

    let (active_text, active_style) = match &node.generation {
        Some(generation) => (
            generation.active_calls.to_string(),
            if generation.active_calls > 0 {
                Style::default().fg(YELLOW)
            } else {
                Style::default().fg(secondary)
            },
        ),
        None => ("—".into(), Style::default().fg(MUTED)),
    };
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
        align_right(&active_text, cols.active as usize),
        active_style,
    ));
    Line::from(spans)
}

#[derive(Clone, Copy)]
struct ListCols {
    path: u16,
    kind: u16,
    gen: u16,
    state: u16,
    active: u16,
    auth: u16,
    wide: bool,
}

impl ListCols {
    fn for_width(width: u16) -> Self {
        let wide = width >= 52;
        let kind = if wide { 9 } else { 6 };
        let gen = if wide { 3 } else { 0 };
        let state = if wide { 12 } else { 9 };
        let active = if wide { 6 } else { 3 };
        let auth = if wide { 7 } else { 0 };
        let gaps = if wide { 5 } else { 3 };
        let path = width
            .saturating_sub(kind + gen + state + active + auth + gaps)
            .max(8);
        Self {
            path,
            kind,
            gen,
            state,
            active,
            auth,
            wide,
        }
    }
}

pub(super) fn render_list(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(model) = &app.model else {
        render_empty_navigation(frame, area, app);
        return;
    };
    let keys = model.visible_list(&app.query);
    let searching = !app.query.trim().is_empty();
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(area);

    let left = if searching {
        Line::from(vec![
            Span::styled("筛选  ", Style::default().fg(MUTED)),
            Span::styled(format!("/{}", app.query), Style::default().fg(YELLOW)),
        ])
    } else {
        Line::styled("全部节点", Style::default().fg(MUTED))
    };
    let right = Line::styled(format!("{} 项", keys.len()), Style::default().fg(MUTED));
    render_split_line(frame, sections[0], left, right, BG);

    let cols = ListCols::for_width(area.width);
    let header_style = Style::default().fg(MUTED);
    let mut header_spans = vec![
        Span::styled(align_left("PATH", cols.path as usize), header_style),
        Span::raw(" "),
        Span::styled(align_left("TYPE", cols.kind as usize), header_style),
        Span::raw(" "),
    ];
    if cols.gen > 0 {
        header_spans.push(Span::styled(
            align_right("GEN", cols.gen as usize),
            header_style,
        ));
        header_spans.push(Span::raw(" "));
    }
    header_spans.extend([
        Span::styled(align_left("STATE", cols.state as usize), header_style),
        Span::raw(" "),
        Span::styled(
            align_right(
                if cols.wide { "ACTIVE" } else { "ACT" },
                cols.active as usize,
            ),
            header_style,
        ),
    ]);
    if cols.wide {
        header_spans.push(Span::raw(" "));
        header_spans.push(Span::styled(
            align_left("AUTH", cols.auth as usize),
            header_style,
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(header_spans)).style(Style::default().bg(BG)),
        sections[1],
    );
    hairline(frame, sections[2], BORDER, BG);

    if keys.is_empty() {
        let message = if searching {
            "没有匹配项"
        } else {
            "暂无节点"
        };
        render_nav_message(frame, sections[3], message);
        return;
    }
    let selected_index = keys.iter().position(|key| key == &app.selected);
    let lines: Vec<(Line<'static>, bool)> = keys
        .iter()
        .map(|key| {
            let node = &model.nodes[key];
            let selected = key == &app.selected;
            (list_row(node, selected, cols), selected)
        })
        .collect();
    paint_nav_rows(frame, sections[3], lines, selected_index);
}

fn list_row(node: &Node, selected: bool, cols: ListCols) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let path_text = if node.kind == NodeKind::Method {
        compact_method_path(&node.path, &node.label, cols.path as usize)
    } else {
        compact_path(&node.path, cols.path as usize)
    };
    let path_text = truncate(&path_text, cols.path as usize);
    let path_style = if selected {
        node_style(node).add_modifier(Modifier::BOLD)
    } else {
        node_style(node)
    };
    spans.push(Span::styled(
        align_left(&path_text, cols.path as usize),
        path_style,
    ));

    let secondary = if selected { SUBTEXT } else { MUTED };
    let value_style = Style::default().fg(if selected { TEXT } else { SUBTEXT });
    let type_text = if cols.wide {
        node.kind.label()
    } else {
        compact_type(node.kind)
    };
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
        align_left(type_text, cols.kind as usize),
        Style::default().fg(secondary),
    ));

    if cols.gen > 0 {
        let (gen_text, gen_style) = match &node.generation {
            Some(generation) => (generation.id.to_string(), value_style),
            None => ("—".into(), Style::default().fg(MUTED)),
        };
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            align_right(&gen_text, cols.gen as usize),
            gen_style,
        ));
    }

    let (state_text, state_style) = match &node.generation {
        Some(generation) => (
            fit_state(&generation.state, cols.state as usize),
            state_style(&generation.state),
        ),
        None => ("—".into(), Style::default().fg(MUTED)),
    };
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
        align_left(&state_text, cols.state as usize),
        state_style,
    ));

    let (active_text, active_style) = match &node.generation {
        Some(generation) => (
            generation.active_calls.to_string(),
            if generation.active_calls > 0 {
                Style::default().fg(YELLOW)
            } else {
                value_style
            },
        ),
        None => ("—".into(), Style::default().fg(MUTED)),
    };
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
        align_right(&active_text, cols.active as usize),
        active_style,
    ));

    if cols.wide {
        let auth = match node.kind {
            NodeKind::Plugin => format!("{} svc", node.grants.len()),
            NodeKind::Method => "caller".into(),
            _ => "—".into(),
        };
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            align_left(&auth, cols.auth as usize),
            Style::default().fg(secondary),
        ));
    }
    Line::from(spans)
}

fn paint_nav_rows(
    frame: &mut Frame<'_>,
    area: Rect,
    rows: Vec<(Line<'static>, bool)>,
    selected: Option<usize>,
) {
    let height = area.height as usize;
    if height == 0 || rows.is_empty() {
        return;
    }
    let total = rows.len();
    let selected = selected.unwrap_or(0).min(total - 1);
    let start = if total <= height {
        0
    } else {
        selected.saturating_sub(height.saturating_sub(1))
    };
    for (slot, (line, is_selected)) in rows.into_iter().skip(start).take(height).enumerate() {
        let rect = Rect::new(area.x, area.y + slot as u16, area.width, 1);
        let bg = if is_selected { SELECTED } else { BG };
        frame.render_widget(Paragraph::new(line).style(Style::default().bg(bg)), rect);
    }
}

fn render_nav_message(frame: &mut Frame<'_>, area: Rect, message: &str) {
    if area.height == 0 {
        return;
    }
    let line = Line::styled(format!("  {message}"), Style::default().fg(MUTED));
    frame.render_widget(
        Paragraph::new(line).style(Style::default().bg(BG)),
        Rect::new(area.x, area.y, area.width, 1),
    );
}

fn render_empty_navigation(frame: &mut Frame<'_>, area: Rect, app: &App) {
    if area.height == 0 {
        return;
    }
    let top = (area.height / 2).saturating_sub(1);
    let mut lines: Vec<Line<'static>> = vec![Line::raw(""); top as usize];
    if let Some(error) = &app.last_error {
        lines.push(Line::from(vec![
            Span::styled("● offline  ", Style::default().fg(RED)),
            Span::styled(error.clone(), Style::default().fg(SUBTEXT)),
        ]));
    } else {
        lines.push(Line::from(vec![
            Span::styled("● connecting  ", Style::default().fg(YELLOW)),
            Span::styled("等待运行时快照…", Style::default().fg(MUTED)),
        ]));
    }
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(BG))
            .wrap(Wrap { trim: false }),
        area,
    );
}
