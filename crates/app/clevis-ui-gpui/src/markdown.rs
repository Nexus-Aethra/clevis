//! Restricted Markdown parsing and GPUI rendering for [`UiNode::Markdown`].
//!
//! The parser intentionally supports a small, safe subset (headings H1-H3,
//! strong/emphasis, lists with indentation, block quotes, inline code,
//! fenced code blocks, http(s) links and horizontal rules). Raw HTML is never
//! interpreted: every tag-like sequence stays literal text. All colours come
//! from the semantic [`Theme`] roles.

use crate::app::ClevisUi;
use crate::interaction::element_key_for;
use crate::model::ActionOrigin;
use crate::render::{FontStackExt, Theme, DISPLAY_FONT, MONO_FONT, UI_FONT};
use clevis_ui::tokens::typography;
use gpui::prelude::*;
use gpui::{
    div, px, relative, AnyElement, Context, FontWeight, MouseButton, Rgba, SharedString, Styled,
};

/// Maximum indentation depth (2 spaces per level) rendered for list items.
pub(crate) const MAX_LIST_DEPTH: u8 = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MarkdownSpan {
    Text(String),
    Strong(Vec<MarkdownSpan>),
    Emphasis(Vec<MarkdownSpan>),
    Code(String),
    Link {
        label: Vec<MarkdownSpan>,
        url: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MarkdownBlock {
    Heading {
        level: u8,
        spans: Vec<MarkdownSpan>,
    },
    Paragraph(Vec<MarkdownSpan>),
    ListItem {
        depth: u8,
        unordered: bool,
        marker: String,
        spans: Vec<MarkdownSpan>,
    },
    Quote(Vec<MarkdownSpan>),
    Code {
        language: Option<String>,
        text: String,
    },
    Rule,
}

/// The collapsible thinking block only exists when real reasoning content or
/// a real reasoning duration is present.
pub(crate) fn reasoning_visible(reasoning: Option<&str>, reasoning_ms: Option<u32>) -> bool {
    reasoning
        .map(|text| !text.trim().is_empty())
        .unwrap_or(false)
        || reasoning_ms.is_some()
}

/// A link target is only accepted when it is an absolute http(s) URL with no
/// whitespace, control characters or HTML-significant characters.
pub(crate) fn safe_link_url(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    if trimmed.len() > 2048 {
        return None;
    }
    if trimmed.chars().any(|ch| {
        ch.is_whitespace() || ch.is_control() || matches!(ch, '"' | '<' | '>' | '\'' | '`')
    }) {
        return None;
    }
    Some(trimmed.to_string())
}

fn flush_text(spans: &mut Vec<MarkdownSpan>, text: &mut String) {
    if !text.is_empty() {
        spans.push(MarkdownSpan::Text(std::mem::take(text)));
    }
}

fn find_closing(source: &str, from: usize, delimiter: &str) -> Option<usize> {
    if from > source.len() {
        return None;
    }
    source[from..].find(delimiter).map(|offset| from + offset)
}

fn find_char_closing(source: &str, from: usize, ch: char) -> Option<usize> {
    if from > source.len() {
        return None;
    }
    source[from..].find(ch).map(|offset| from + offset)
}

/// Parses inline Markdown spans. HTML tag sequences are kept as text.
pub(crate) fn parse_inline(source: &str) -> Vec<MarkdownSpan> {
    let mut spans = Vec::new();
    let mut text = String::new();
    let bytes = source.as_bytes();
    let len = source.len();
    let mut i = 0usize;
    while i < len {
        let rest = &source[i..];
        // Inline code: `code`
        if bytes[i] == b'`' {
            if let Some(end) = find_char_closing(source, i + 1, '`') {
                flush_text(&mut spans, &mut text);
                spans.push(MarkdownSpan::Code(source[i + 1..end].to_string()));
                i = end + 1;
                continue;
            }
        }
        // Strong: **text** or __text__
        if rest.starts_with("**") || rest.starts_with("__") {
            let delimiter = &rest[..2];
            if let Some(end) = find_closing(source, i + 2, delimiter) {
                if end > i + 2 {
                    flush_text(&mut spans, &mut text);
                    let inner = parse_inline(&source[i + 2..end]);
                    spans.push(MarkdownSpan::Strong(inner));
                    i = end + 2;
                    continue;
                }
            }
        }
        // Emphasis: *text* or _text_ (underscore only at word boundaries)
        if bytes[i] == b'*' || bytes[i] == b'_' {
            let marker = bytes[i] as char;
            let boundary = marker == '*'
                || i == 0
                || !source[..i]
                    .chars()
                    .next_back()
                    .map(|ch| ch.is_alphanumeric())
                    .unwrap_or(false);
            if boundary {
                if let Some(end) = find_char_closing(source, i + 1, marker) {
                    if end > i + 1 {
                        let next_is_marker = source[end + 1..].starts_with(marker);
                        if !next_is_marker {
                            let inner_text = &source[i + 1..end];
                            if !inner_text.trim().is_empty() {
                                flush_text(&mut spans, &mut text);
                                spans.push(MarkdownSpan::Emphasis(parse_inline(inner_text)));
                                i = end + 1;
                                continue;
                            }
                        }
                    }
                }
            }
        }
        // Link: [label](url)
        if bytes[i] == b'[' {
            if let Some(label_end) = find_char_closing(source, i + 1, ']') {
                if source[label_end + 1..].starts_with('(') {
                    if let Some(url_end) = find_char_closing(source, label_end + 2, ')') {
                        let label = &source[i + 1..label_end];
                        let url = &source[label_end + 2..url_end];
                        if !label.is_empty() {
                            if let Some(url) = safe_link_url(url) {
                                flush_text(&mut spans, &mut text);
                                spans.push(MarkdownSpan::Link {
                                    label: parse_inline(label),
                                    url,
                                });
                                i = url_end + 1;
                                continue;
                            }
                        }
                    }
                }
            }
        }
        // Default: consume one character as literal text (including '<', '>').
        let ch = rest.chars().next().unwrap_or_default();
        text.push(ch);
        i += ch.len_utf8();
    }
    flush_text(&mut spans, &mut text);
    spans
}

fn heading_level(line: &str) -> Option<(u8, &str)> {
    let trimmed = line.trim_start();
    let hashes = trimmed.chars().take_while(|ch| *ch == '#').count();
    if !(1..=3).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let content = rest.trim();
    if content.is_empty() {
        return None;
    }
    let content = content.trim_end_matches('#').trim_end();
    Some((hashes as u8, content))
}

fn is_rule(line: &str) -> bool {
    let trimmed: String = line.chars().filter(|ch| !ch.is_whitespace()).collect();
    if trimmed.len() < 3 {
        return false;
    }
    let first = trimmed.chars().next().unwrap_or_default();
    if !matches!(first, '-' | '*' | '_') {
        return false;
    }
    trimmed.chars().all(|ch| ch == first)
}

/// Parses a fenced-code delimiter after leading indentation has been
/// trimmed. Returns `(fence_char, run_length, remainder_after_run)` when the
/// line starts with at least three identical backtick or tilde characters.
///
/// CommonMark treats backtick and tilde fences as distinct and a closing
/// run must be at least as long as the opening run, so callers compare the
/// returned character and length against the recorded opening fence.
fn parse_fence_run(trimmed: &str) -> Option<(char, usize, &str)> {
    let fence_char = trimmed.chars().next()?;
    if !matches!(fence_char, '`' | '~') {
        return None;
    }
    let run_length = trimmed.chars().take_while(|ch| *ch == fence_char).count();
    if run_length < 3 {
        return None;
    }
    // Fence characters are ASCII, so the character count is also a byte
    // offset and lands on a UTF-8 boundary.
    Some((fence_char, run_length, &trimmed[run_length..]))
}

fn parse_list_item(line: &str) -> Option<(u8, bool, String, &str)> {
    let leading_spaces = line.chars().take_while(|ch| *ch == ' ').count();
    let depth = ((leading_spaces / 2) as u8).min(MAX_LIST_DEPTH);
    let trimmed = line.trim_start();
    let rest = if let Some(rest) = trimmed.strip_prefix("- ") {
        (true, "•".to_string(), rest)
    } else if let Some(rest) = trimmed.strip_prefix("* ") {
        (true, "•".to_string(), rest)
    } else if let Some(rest) = trimmed.strip_prefix("+ ") {
        (true, "•".to_string(), rest)
    } else {
        // Ordered list: 1. item or 1) item
        let digits = trimmed.chars().take_while(|ch| ch.is_ascii_digit()).count();
        if digits == 0 || digits > 3 {
            return None;
        }
        let after = &trimmed[digits..];
        if let Some(rest) = after
            .strip_prefix(". ")
            .or_else(|| after.strip_prefix(") "))
        {
            (false, format!("{}.", &trimmed[..digits]), rest)
        } else {
            return None;
        }
    };
    Some((depth, rest.0, rest.1, rest.2))
}

/// Parses a restricted Markdown document into renderable blocks.
pub(crate) fn parse_markdown(source: &str) -> Vec<MarkdownBlock> {
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut blocks = Vec::new();
    let mut paragraph: Vec<MarkdownSpan> = Vec::new();
    let mut quote_lines: Vec<&str> = Vec::new();
    let mut code_language: Option<String> = None;
    let mut code_lines: Vec<String> = Vec::new();
    let mut code_fence: Option<(char, usize)> = None;
    let mut in_code = false;

    fn flush_paragraph(blocks: &mut Vec<MarkdownBlock>, paragraph: &mut Vec<MarkdownSpan>) {
        if !paragraph.is_empty() {
            blocks.push(MarkdownBlock::Paragraph(std::mem::take(paragraph)));
        }
    }
    fn flush_quote(
        blocks: &mut Vec<MarkdownBlock>,
        quote_lines: &mut Vec<&str>,
        paragraph: &mut Vec<MarkdownSpan>,
    ) {
        if !quote_lines.is_empty() {
            let joined = quote_lines.join(" ");
            paragraph.clear();
            blocks.push(MarkdownBlock::Quote(parse_inline(joined.trim())));
            quote_lines.clear();
        }
    }

    for line in lines {
        if in_code {
            let closes = match (code_fence, parse_fence_run(line.trim_start())) {
                (Some((open_char, open_len)), Some((close_char, close_len, _rest))) => {
                    open_char == close_char && close_len >= open_len
                }
                _ => false,
            };
            if closes {
                let text = code_lines.join("\n");
                blocks.push(MarkdownBlock::Code {
                    language: code_language.take(),
                    text,
                });
                code_lines.clear();
                code_fence = None;
                in_code = false;
            } else {
                code_lines.push(line.to_string());
            }
            continue;
        }
        let trimmed_start = line.trim_start();
        if let Some((fence_char, fence_len, info)) = parse_fence_run(trimmed_start) {
            flush_paragraph(&mut blocks, &mut paragraph);
            flush_quote(&mut blocks, &mut quote_lines, &mut paragraph);
            in_code = true;
            code_fence = Some((fence_char, fence_len));
            let language = info.trim();
            code_language = if language.is_empty() {
                None
            } else {
                Some(language.to_string())
            };
            continue;
        }
        if line.trim().is_empty() {
            flush_paragraph(&mut blocks, &mut paragraph);
            flush_quote(&mut blocks, &mut quote_lines, &mut paragraph);
            continue;
        }
        if let Some((level, content)) = heading_level(line) {
            flush_paragraph(&mut blocks, &mut paragraph);
            flush_quote(&mut blocks, &mut quote_lines, &mut paragraph);
            blocks.push(MarkdownBlock::Heading {
                level,
                spans: parse_inline(content),
            });
            continue;
        }
        if is_rule(line) {
            flush_paragraph(&mut blocks, &mut paragraph);
            flush_quote(&mut blocks, &mut quote_lines, &mut paragraph);
            blocks.push(MarkdownBlock::Rule);
            continue;
        }
        if let Some(quote) = line.trim_start().strip_prefix('>') {
            flush_paragraph(&mut blocks, &mut paragraph);
            quote_lines.push(quote.trim_start());
            continue;
        }
        flush_quote(&mut blocks, &mut quote_lines, &mut paragraph);
        if let Some((depth, unordered, marker, content)) = parse_list_item(line) {
            flush_paragraph(&mut blocks, &mut paragraph);
            blocks.push(MarkdownBlock::ListItem {
                depth,
                unordered,
                marker,
                spans: parse_inline(content),
            });
            continue;
        }
        let mut joined = trimmed_start.to_string();
        if !paragraph.is_empty() {
            joined = format!(" {}", joined);
        }
        paragraph.extend(parse_inline(&joined));
    }
    if in_code {
        blocks.push(MarkdownBlock::Code {
            language: code_language.take(),
            text: code_lines.join("\n"),
        });
    }
    flush_paragraph(&mut blocks, &mut paragraph);
    flush_quote(&mut blocks, &mut quote_lines, &mut paragraph);
    blocks
}

fn span_size(compact: bool) -> f32 {
    if compact {
        typography::SMALL
    } else {
        typography::BODY
    }
}

fn render_span(
    span: &MarkdownSpan,
    theme: Theme,
    size: f32,
    color: Rgba,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    match span {
        MarkdownSpan::Text(text) => div()
            .text_size(px(size))
            .font_stack(UI_FONT)
            .text_color(color)
            .line_height(relative(1.5))
            .whitespace_normal()
            .child(SharedString::from(text.clone()))
            .into_any_element(),
        MarkdownSpan::Strong(inner) => {
            let mut el = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .text_size(px(size))
                .font_stack(UI_FONT)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_primary());
            for child in inner {
                el = el.child(render_span(child, theme, size, theme.text_primary(), cx));
            }
            el.into_any_element()
        }
        MarkdownSpan::Emphasis(inner) => {
            let mut el = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .text_size(px(size))
                .font_stack(UI_FONT)
                .italic()
                .text_color(color);
            for child in inner {
                el = el.child(render_span(child, theme, size, color, cx));
            }
            el.into_any_element()
        }
        MarkdownSpan::Code(code) => div()
            .px(px(4.0))
            .py(px(1.0))
            .rounded(px(4.0))
            .bg(theme.surface_2())
            .border_1()
            .border_color(theme.border_subtle())
            .text_size(px((size - 1.0).max(10.0)))
            .font_stack(MONO_FONT)
            .text_color(theme.text_primary())
            .whitespace_nowrap()
            .child(SharedString::from(code.clone()))
            .into_any_element(),
        MarkdownSpan::Link { label, url } => {
            let mut el = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .text_size(px(size))
                .font_stack(UI_FONT)
                .text_color(theme.accent())
                .underline();
            for child in label {
                el = el.child(render_span(child, theme, size, theme.accent(), cx));
            }
            let target = url.clone();
            el.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_this, _event: &gpui::MouseDownEvent, _window, cx| {
                    cx.open_url(&target);
                }),
            )
            .into_any_element()
        }
    }
}

fn render_spans(
    spans: &[MarkdownSpan],
    theme: Theme,
    size: f32,
    color: Rgba,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let mut row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(2.0))
        .min_w(px(0.));
    for span in spans {
        row = row.child(render_span(span, theme, size, color, cx));
    }
    row.into_any_element()
}

fn render_blocks(
    blocks: &[MarkdownBlock],
    theme: Theme,
    compact: bool,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let size = span_size(compact);
    let mut column = div()
        .flex()
        .flex_col()
        .gap(px(if compact { 6.0 } else { 8.0 }))
        .min_w(px(0.))
        .w_full();
    for block in blocks {
        let element = match block {
            MarkdownBlock::Heading { level, spans } => {
                let (size, font) = match level {
                    1 => (typography::DISPLAY, DISPLAY_FONT),
                    2 => (typography::TITLE, DISPLAY_FONT),
                    _ => (typography::STRONG, UI_FONT),
                };
                let mut heading = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .text_size(px(size))
                    .font_stack(font)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_primary());
                for span in spans {
                    heading =
                        heading.child(render_span(span, theme, size, theme.text_primary(), cx));
                }
                heading.into_any_element()
            }
            MarkdownBlock::Paragraph(spans) => {
                render_spans(spans, theme, size, theme.text_secondary(), cx)
            }
            MarkdownBlock::ListItem {
                depth,
                unordered,
                marker,
                spans,
            } => {
                let indent = 8.0 + (*depth as f32) * 14.0;
                let marker_color = if *unordered {
                    theme.text_muted()
                } else {
                    theme.accent()
                };
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(6.0))
                    .pl(px(indent))
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex_none()
                            .w(px(18.0))
                            .text_size(px(size))
                            .font_stack(UI_FONT)
                            .text_color(marker_color)
                            .child(SharedString::from(marker.clone())),
                    )
                    .child(render_spans(spans, theme, size, theme.text_secondary(), cx))
                    .into_any_element()
            }
            MarkdownBlock::Quote(spans) => div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(8.0))
                .pl(px(2.0))
                .min_w(px(0.))
                .child(
                    div()
                        .w(px(2.0))
                        .h(px(18.0))
                        .flex_none()
                        .rounded_full()
                        .bg(theme.accent().opacity(0.6)),
                )
                .child(render_spans(spans, theme, size, theme.text_muted(), cx))
                .into_any_element(),
            MarkdownBlock::Code { language, text } => {
                let mut panel = div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .w_full()
                    .min_w(px(0.))
                    .p(px(if compact { 8.0 } else { 10.0 }))
                    .rounded(px(clevis_ui::tokens::radius::MD))
                    .bg(theme.canvas())
                    .border_1()
                    .border_color(theme.border_subtle())
                    .overflow_hidden();
                if let Some(language) = language {
                    panel = panel.child(
                        div()
                            .text_size(px(typography::CAPTION))
                            .font_stack(UI_FONT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_faint())
                            .child(SharedString::from(language.clone())),
                    );
                }
                let mut body = div()
                    .flex()
                    .flex_col()
                    .gap(px(0.))
                    .text_size(px(typography::SMALL))
                    .font_stack(MONO_FONT)
                    .text_color(theme.text_secondary())
                    .line_height(relative(1.5));
                for line in text.split('\n') {
                    body = body.child(SharedString::from(if line.is_empty() {
                        " ".to_string()
                    } else {
                        line.to_string()
                    }));
                }
                panel.child(body).into_any_element()
            }
            MarkdownBlock::Rule => div()
                .w_full()
                .h(px(1.0))
                .bg(theme.divider())
                .into_any_element(),
        };
        column = column.child(element);
    }
    column.into_any_element()
}

fn reasoning_label(reasoning_ms: Option<u32>) -> String {
    match reasoning_ms {
        Some(ms) if ms >= 1000 => format!("Thought for {:.1}s", ms as f32 / 1000.0),
        Some(ms) => format!("Thought for {}ms", ms.max(1)),
        None => "Thinking".into(),
    }
}

/// Renders a complete Markdown node with its optional collapsible thinking
/// block. The thinking block is only emitted when real reasoning data exists.
pub(crate) fn render_markdown(
    id: &str,
    text: &str,
    compact: bool,
    reasoning: Option<&str>,
    reasoning_ms: Option<u32>,
    origin: &ActionOrigin,
    ui: &ClevisUi,
    theme: Theme,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let mut root = div().flex().flex_col().gap(px(8.0)).min_w(px(0.)).w_full();
    if reasoning_visible(reasoning, reasoning_ms) {
        let key = element_key_for(origin, &format!("{id}.reasoning"));
        let open = ui.markdown_reasoning_open(&key);
        let label = reasoning_label(reasoning_ms);
        let toggle_key = key.clone();
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .cursor_pointer()
            .child(
                div()
                    .text_size(px(typography::CAPTION))
                    .font_stack(UI_FONT)
                    .text_color(theme.text_muted())
                    .child(SharedString::from(if open { "▾" } else { "▸" })),
            )
            .child(
                div()
                    .text_size(px(typography::CAPTION))
                    .font_stack(UI_FONT)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text_muted())
                    .child(SharedString::from(label)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event: &gpui::MouseDownEvent, _window, cx| {
                    this.toggle_markdown_reasoning(&toggle_key);
                    cx.notify();
                }),
            );
        root = root.child(header);
        if open {
            if let Some(reasoning) = reasoning.filter(|value| !value.trim().is_empty()) {
                root = root.child(render_blocks(
                    &parse_markdown(reasoning),
                    theme,
                    compact,
                    cx,
                ));
            }
        }
    }
    let blocks = parse_markdown(text);
    if !blocks.is_empty() {
        root = root.child(render_blocks(&blocks, theme, compact, cx));
    }
    root.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_emphasis_and_inline_code() {
        let blocks = parse_markdown("# Title\n\n## Sub **bold** and *soft*\n\nUse `cargo test`.");
        assert_eq!(
            blocks[0],
            MarkdownBlock::Heading {
                level: 1,
                spans: vec![MarkdownSpan::Text("Title".into())]
            }
        );
        match &blocks[1] {
            MarkdownBlock::Heading { level, spans } => {
                assert_eq!(level, &2);
                assert!(spans.contains(&MarkdownSpan::Text("Sub ".into())));
                assert!(
                    spans.contains(&MarkdownSpan::Strong(vec![MarkdownSpan::Text(
                        "bold".into()
                    )]))
                );
                assert!(spans
                    .iter()
                    .any(|span| matches!(span, MarkdownSpan::Emphasis(_))));
            }
            other => panic!("expected heading, got {other:?}"),
        }
        match &blocks[2] {
            MarkdownBlock::Paragraph(spans) => {
                assert!(spans
                    .iter()
                    .any(|span| matches!(span, MarkdownSpan::Code(code) if code == "cargo test")));
            }
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    #[test]
    fn parses_lists_with_indentation_and_ordering() {
        let blocks = parse_markdown("- one\n  - nested\n    - deep\n1. first\n2) second");
        assert_eq!(blocks.len(), 5);
        match &blocks[0] {
            MarkdownBlock::ListItem {
                depth,
                unordered,
                marker,
                ..
            } => {
                assert_eq!(*depth, 0);
                assert!(*unordered);
                assert_eq!(marker, "•");
            }
            other => panic!("expected list item, got {other:?}"),
        }
        match &blocks[1] {
            MarkdownBlock::ListItem { depth, .. } => assert_eq!(*depth, 1),
            other => panic!("expected nested list item, got {other:?}"),
        }
        match &blocks[2] {
            MarkdownBlock::ListItem { depth, .. } => assert_eq!(*depth, 2),
            other => panic!("expected deep list item, got {other:?}"),
        }
        match &blocks[3] {
            MarkdownBlock::ListItem {
                unordered, marker, ..
            } => {
                assert!(!*unordered);
                assert_eq!(marker, "1.");
            }
            other => panic!("expected ordered list item, got {other:?}"),
        }
    }

    #[test]
    fn parses_quotes_code_blocks_and_rules() {
        let blocks = parse_markdown("> quoted **text**\n\n```rust\nfn main() {}\n```\n\n---");
        match &blocks[0] {
            MarkdownBlock::Quote(spans) => {
                assert!(spans
                    .iter()
                    .any(|span| matches!(span, MarkdownSpan::Strong(_))));
            }
            other => panic!("expected quote, got {other:?}"),
        }
        assert_eq!(
            blocks[1],
            MarkdownBlock::Code {
                language: Some("rust".into()),
                text: "fn main() {}".into()
            }
        );
        assert_eq!(blocks[2], MarkdownBlock::Rule);
    }

    #[test]
    fn code_fence_closes_only_on_matching_char_and_length() {
        // A tilde fence cannot close a backtick block and vice versa.
        let blocks = parse_markdown("```\ncode\n~~~\nstill code\n```");
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            MarkdownBlock::Code { language, text } => {
                assert_eq!(language, &None);
                assert_eq!(text, "code\n~~~\nstill code");
            }
            other => panic!("expected one code block, got {other:?}"),
        }

        let blocks = parse_markdown("~~~\ncode\n```\nstill code\n~~~");
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            MarkdownBlock::Code { text, .. } => assert_eq!(text, "code\n```\nstill code"),
            other => panic!("expected one code block, got {other:?}"),
        }

        // A closing run shorter than the opening run is code content; an
        // equal-or-longer run closes.
        let blocks = parse_markdown("````\nbody\n```\nmore\n````");
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            MarkdownBlock::Code { text, .. } => assert_eq!(text, "body\n```\nmore"),
            other => panic!("expected one code block, got {other:?}"),
        }

        let blocks = parse_markdown("```\nbody\n````");
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            MarkdownBlock::Code { text, .. } => assert_eq!(text, "body"),
            other => panic!("expected one code block, got {other:?}"),
        }

        let blocks = parse_markdown("~~~~\nbody\n~~~\nmore\n~~~~~");
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            MarkdownBlock::Code { text, .. } => assert_eq!(text, "body\n~~~\nmore"),
            other => panic!("expected one code block, got {other:?}"),
        }

        // Indentation and trailing spaces on the closing line are tolerated.
        let blocks = parse_markdown("```\nbody\n   ```   ");
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            MarkdownBlock::Code { text, .. } => assert_eq!(text, "body"),
            other => panic!("expected one code block, got {other:?}"),
        }

        // An unclosed fence runs to end of document.
        let blocks = parse_markdown("```rust\nfn main() {}");
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            MarkdownBlock::Code { language, text } => {
                assert_eq!(language.as_deref(), Some("rust"));
                assert_eq!(text, "fn main() {}");
            }
            other => panic!("expected one code block, got {other:?}"),
        }

        // A valid close resets parser state for following blocks.
        let blocks = parse_markdown("```\nx\n```\nafter");
        assert_eq!(blocks.len(), 2);
        assert!(matches!(blocks[0], MarkdownBlock::Code { .. }));
        assert!(matches!(blocks[1], MarkdownBlock::Paragraph(_)));
    }

    #[test]
    fn links_only_allow_http_schemes_and_safe_urls() {
        assert_eq!(
            safe_link_url("https://example.com/a?b=1"),
            Some("https://example.com/a?b=1".into())
        );
        assert_eq!(
            safe_link_url("http://localhost:8080"),
            Some("http://localhost:8080".into())
        );
        assert_eq!(safe_link_url("javascript:alert(1)"), None);
        assert_eq!(safe_link_url("data:text/html,<script>"), None);
        assert_eq!(safe_link_url("file:///etc/passwd"), None);
        assert_eq!(
            safe_link_url("https://example.com/\"onmouseover=evil"),
            None
        );
        assert_eq!(safe_link_url("https://example.com/ space"), None);

        let spans = parse_inline("see [docs](https://example.com/docs) now");
        assert!(spans.iter().any(|span| matches!(span, MarkdownSpan::Link { url, .. } if url == "https://example.com/docs")));

        // Unsafe schemes stay literal text and never become links.
        let unsafe_spans = parse_inline("[click](javascript:alert(1))");
        assert!(!unsafe_spans
            .iter()
            .any(|span| matches!(span, MarkdownSpan::Link { .. })));
    }

    #[test]
    fn html_is_kept_as_literal_text_and_never_interpreted() {
        let spans = parse_inline("<script>alert(1)</script> **safe**");
        assert!(spans.iter().any(|span| matches!(span, MarkdownSpan::Text(text) if text.contains("<script>alert(1)</script>"))));
        assert!(spans
            .iter()
            .any(|span| matches!(span, MarkdownSpan::Strong(_))));
        let blocks = parse_markdown("<img src=x onerror=alert(1)>");
        match &blocks[0] {
            MarkdownBlock::Paragraph(spans) => {
                assert!(spans
                    .iter()
                    .all(|span| matches!(span, MarkdownSpan::Text(_))));
            }
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    #[test]
    fn reasoning_block_only_appears_for_real_data() {
        assert!(!reasoning_visible(None, None));
        assert!(!reasoning_visible(Some("   "), None));
        assert!(reasoning_visible(Some("step by step"), None));
        assert!(reasoning_visible(None, Some(1500)));
        assert_eq!(reasoning_label(Some(1500)), "Thought for 1.5s");
        assert_eq!(reasoning_label(None), "Thinking");
    }
}
