use crate::tui::model::{Node, NodeKind};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

pub(super) const BG: Color = Color::Rgb(0x1a, 0x1b, 0x26);
pub(super) const PANEL: Color = Color::Rgb(0x16, 0x16, 0x1e);
pub(super) const FLOAT: Color = Color::Rgb(0x1f, 0x23, 0x35);
pub(super) const SURFACE: Color = Color::Rgb(0x24, 0x28, 0x3b);
pub(super) const SELECTED: Color = Color::Rgb(0x2e, 0x3a, 0x59);
pub(super) const BORDER: Color = Color::Rgb(0x2f, 0x35, 0x49);
pub(super) const FAINT: Color = Color::Rgb(0x3b, 0x42, 0x61);
pub(super) const MUTED: Color = Color::Rgb(0x56, 0x5f, 0x89);
pub(super) const SUBTEXT: Color = Color::Rgb(0xa9, 0xb1, 0xd6);
pub(super) const TEXT: Color = Color::Rgb(0xc0, 0xca, 0xf5);
pub(super) const BLUE: Color = Color::Rgb(0x7a, 0xa2, 0xf7);
pub(super) const CYAN: Color = Color::Rgb(0x7d, 0xcf, 0xff);
pub(super) const PURPLE: Color = Color::Rgb(0xbb, 0x9a, 0xf7);
pub(super) const GREEN: Color = Color::Rgb(0x9e, 0xce, 0x6a);
pub(super) const YELLOW: Color = Color::Rgb(0xe0, 0xaf, 0x68);
pub(super) const RED: Color = Color::Rgb(0xf7, 0x76, 0x8e);

pub(super) fn blank() -> Line<'static> {
    Line::raw("")
}

pub(super) fn muted(text: &str) -> Line<'static> {
    Line::styled(text.to_string(), Style::default().fg(MUTED))
}

pub(super) fn section(title: &str, width: usize) -> Line<'static> {
    let title_width = cell_width(title);
    let rule = width.saturating_sub(title_width + 1);
    Line::from(vec![
        Span::styled(
            title.to_string(),
            Style::default().fg(BLUE).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled("─".repeat(rule), Style::default().fg(FAINT)),
    ])
}

pub(super) fn kv(key: &str, value: String) -> Line<'static> {
    kv_spans(key, vec![Span::styled(value, Style::default().fg(TEXT))])
}

pub(super) fn kv_accent(key: &str, value: String) -> Line<'static> {
    kv_spans(key, vec![Span::styled(value, Style::default().fg(BLUE))])
}

pub(super) fn kv_spans(key: &str, value: Vec<Span<'static>>) -> Line<'static> {
    let mut spans = vec![Span::styled(
        format!("{key:<11}"),
        Style::default().fg(MUTED),
    )];
    spans.extend(value);
    Line::from(spans)
}

pub(super) fn node_color(node: &Node) -> Color {
    match node.kind {
        NodeKind::Root => TEXT,
        NodeKind::Directory => BLUE,
        NodeKind::Plugin => CYAN,
        NodeKind::Interface => PURPLE,
        NodeKind::Method => GREEN,
    }
}

pub(super) fn node_style(node: &Node) -> Style {
    let style = Style::default().fg(node_color(node));
    if node.kind == NodeKind::Plugin {
        style.add_modifier(Modifier::BOLD)
    } else {
        style
    }
}

pub(super) fn node_title(node: &Node) -> String {
    match node.kind {
        NodeKind::Root => "runtime".into(),
        NodeKind::Directory => node.path.clone(),
        _ => node.label.clone(),
    }
}

pub(super) fn state_style(state: &str) -> Style {
    match state {
        "accepting" => Style::default().fg(GREEN),
        "draining" => Style::default().fg(YELLOW),
        "retired" => Style::default().fg(RED),
        "unloaded" => Style::default().fg(MUTED),
        "resident_retired" => Style::default().fg(PURPLE),
        "preparing" => Style::default().fg(BLUE),
        _ => Style::default().fg(MUTED),
    }
}

pub(super) fn fit_state(state: &str, width: usize) -> String {
    if cell_width(state) <= width {
        state.to_string()
    } else {
        compact_state(state).to_string()
    }
}

pub(super) fn compact_state(state: &str) -> &'static str {
    match state {
        "accepting" => "accept",
        "draining" => "drain",
        "retired" => "retired",
        "unloaded" => "unload",
        "resident_retired" => "resident",
        "preparing" => "prepare",
        _ => "unknown",
    }
}

pub(super) fn compact_type(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Root => "root",
        NodeKind::Directory => "dir",
        NodeKind::Plugin => "plugin",
        NodeKind::Interface => "iface",
        NodeKind::Method => "method",
    }
}

pub(super) fn compact_path(path: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if cell_width(path) <= max_chars {
        return path.into();
    }
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let Some(last) = segments.last() else {
        return truncate(path, max_chars);
    };
    let mut tail = (*last).to_string();
    for segment in segments.iter().rev().skip(1) {
        let candidate = format!("{segment}/{tail}");
        if cell_width(&candidate) + 2 <= max_chars {
            tail = candidate;
        } else {
            break;
        }
    }
    truncate(&format!("…/{tail}"), max_chars)
}

pub(super) fn compact_method_path(service: &str, method: &str, max_chars: usize) -> String {
    let suffix = format!("::{method}");
    let full = format!("{service}{suffix}");
    if cell_width(&full) <= max_chars {
        return full;
    }
    let suffix_width = cell_width(&suffix);
    if max_chars <= suffix_width {
        return truncate(&full, max_chars);
    }
    let service_budget = max_chars - suffix_width;
    format!("{}{suffix}", compact_path(service, service_budget))
}

pub(super) fn compact_socket(path: &std::path::Path) -> String {
    let value = path.to_string_lossy();
    if cell_width(&value) <= 30 {
        return value.into_owned();
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| value.into_owned());
    format!("…/{name}")
}

pub(super) fn cell_width(text: &str) -> usize {
    Span::raw(text).width()
}

pub(super) fn truncate(text: &str, max: usize) -> String {
    if cell_width(text) <= max {
        return text.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let budget = max - 1;
    let mut out = String::new();
    for ch in text.chars() {
        let mut probe = out.clone();
        probe.push(ch);
        if cell_width(&probe) > budget {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

pub(super) fn align_left(text: &str, width: usize) -> String {
    let mut out = truncate(text, width);
    let current = cell_width(&out);
    if current < width {
        out.push_str(&" ".repeat(width - current));
    }
    out
}

pub(super) fn align_right(text: &str, width: usize) -> String {
    let mut out = truncate(text, width);
    let current = cell_width(&out);
    if current < width {
        out = format!("{}{}", " ".repeat(width - current), out);
    }
    out
}

pub(super) fn padded(area: Rect) -> Rect {
    if area.width <= 2 {
        area
    } else {
        Rect::new(area.x + 1, area.y, area.width - 2, area.height)
    }
}

pub(super) fn hairline(frame: &mut Frame<'_>, area: Rect, fg: Color, bg: Color) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let line = "─".repeat(area.width as usize);
    frame.render_widget(
        Paragraph::new(Line::styled(line, Style::default().fg(fg))).style(Style::default().bg(bg)),
        area,
    );
}

pub(super) fn render_split_line(
    frame: &mut Frame<'_>,
    area: Rect,
    left: Line<'static>,
    right: Line<'static>,
    bg: Color,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let right_w = right.width();
    let left_w = left.width();
    let show_right = right_w > 0 && left_w + 2 + right_w <= area.width as usize;
    frame.render_widget(Paragraph::new(left).style(Style::default().bg(bg)), area);
    if show_right {
        let rect = Rect::new(
            area.x + area.width - right_w as u16,
            area.y,
            right_w as u16,
            1,
        );
        frame.render_widget(Paragraph::new(right).style(Style::default().bg(bg)), rect);
    }
}
