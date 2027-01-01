use crate::media::{decode_media_data_uri, UiMediaKind};
use crate::protocol::*;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Default)]
struct NodeStats {
    nodes: usize,
    text_bytes: usize,
    ids: HashSet<String>,
}

/// Validates identifiers used for owners, surface ids, windows and nodes.
pub fn validate_identifier(value: &str, label: &str, max_len: usize) -> Result<(), String> {
    if value.is_empty() || value.len() > max_len {
        return Err(format!(
            "{label} must be 1..={max_len} bytes, got {}",
            value.len()
        ));
    }
    let mut chars = value.chars();
    let first = chars.next().unwrap_or_default();
    if !first.is_ascii_alphanumeric() {
        return Err(format!("{label} must start with an ASCII letter or digit"));
    }
    if !value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(format!(
            "{label} may only contain ASCII letters, digits, '.', '_' or '-'"
        ));
    }
    Ok(())
}

fn validate_text(
    value: &str,
    label: &str,
    max_bytes: usize,
    allow_newlines: bool,
) -> Result<(), String> {
    if value.len() > max_bytes {
        return Err(format!(
            "{label} exceeds {max_bytes} bytes ({} bytes)",
            value.len()
        ));
    }
    for ch in value.chars() {
        if ch == '\0' || (ch.is_control() && !(allow_newlines && matches!(ch, '\n' | '\t'))) {
            return Err(format!("{label} contains a control character"));
        }
    }
    Ok(())
}

fn add_text(stats: &mut NodeStats, value: &str) -> Result<(), String> {
    stats.text_bytes = stats.text_bytes.saturating_add(value.len());
    if stats.text_bytes > MAX_TEXT_BYTES {
        return Err(format!("contribution text exceeds {MAX_TEXT_BYTES} bytes"));
    }
    Ok(())
}

/// Validates a single-line text input value: at most [`MAX_INPUT_VALUE_BYTES`]
/// bytes and no control characters (including newlines, tabs and NUL).
pub fn validate_text_input_value(value: &str) -> Result<(), String> {
    validate_text(value, "text input value", MAX_INPUT_VALUE_BYTES, false)
}

/// Validates restricted Markdown source: bounded length, no control
/// characters (newlines and tabs are allowed) and no raw HTML tags. Renderers
/// still escape any markup as literal text as defence in depth.
pub fn validate_markdown_text(value: &str, label: &str, max_bytes: usize) -> Result<(), String> {
    validate_text(value, label, max_bytes, true)?;
    let bytes = value.as_bytes();
    for index in 0..bytes.len() {
        if bytes[index] != b'<' {
            continue;
        }
        if let Some(next) = bytes.get(index + 1) {
            if next.is_ascii_alphabetic() || matches!(next, b'/' | b'!' | b'?') {
                return Err(format!("{label} must not contain raw HTML"));
            }
        }
    }
    Ok(())
}

fn validate_payload(payload: &Value, label: &str) -> Result<(), String> {
    let bytes =
        serde_json::to_vec(payload).map_err(|e| format!("{label} is not serializable: {e}"))?;
    if bytes.len() > MAX_ACTION_PAYLOAD_BYTES {
        return Err(format!(
            "{label} exceeds {MAX_ACTION_PAYLOAD_BYTES} bytes ({} bytes)",
            bytes.len()
        ));
    }
    Ok(())
}

fn validate_gap(gap: Option<u8>, label: &str) -> Result<(), String> {
    if let Some(gap) = gap {
        if gap > 12 {
            return Err(format!("{label} gap must be 0..=12 spacing units"));
        }
    }
    Ok(())
}

/// Validates a contribution against protocol v1 limits and node rules.
pub fn validate_contribution(contribution: &UiContribution) -> Result<(), String> {
    if !contribution.components.is_empty() {
        return Err(
            "contribution.components must be expanded with expand_contribution before validation"
                .into(),
        );
    }
    if contribution.protocol != UI_PROTOCOL_VERSION {
        return Err(format!(
            "unsupported UI protocol version {} (expected {UI_PROTOCOL_VERSION})",
            contribution.protocol
        ));
    }
    validate_identifier(&contribution.surface_id, "surface_id", 64)?;
    validate_identifier(&contribution.window, "window", 64)?;
    if let Some(category) = &contribution.category {
        validate_identifier(category, "category", 64)?;
    }
    if let Some(title) = &contribution.title {
        if title.is_empty() {
            return Err("title must not be empty when present".into());
        }
        validate_text(title, "title", 160, false)?;
    }
    let mut stats = NodeStats::default();
    validate_node(&contribution.root, 0, false, &mut stats)?;
    let serialized = serde_json::to_vec(contribution)
        .map_err(|err| format!("contribution is not serializable: {err}"))?;
    if serialized.len() > MAX_CONTRIBUTION_BYTES {
        return Err(format!(
            "contribution exceeds {MAX_CONTRIBUTION_BYTES} bytes ({} bytes)",
            serialized.len()
        ));
    }
    Ok(())
}

fn validate_node(
    node: &UiNode,
    depth: usize,
    in_overlay: bool,
    stats: &mut NodeStats,
) -> Result<(), String> {
    if depth > MAX_NODE_DEPTH {
        return Err(format!("node nesting exceeds max depth {MAX_NODE_DEPTH}"));
    }
    stats.nodes = stats.nodes.saturating_add(1);
    if stats.nodes > MAX_NODES {
        return Err(format!("contribution exceeds max node count {MAX_NODES}"));
    }
    let id = node.id();
    validate_identifier(id, "node id", 128)?;
    if !stats.ids.insert(id.to_string()) {
        return Err(format!("duplicate node id: {id}"));
    }
    match node {
        UiNode::Panel {
            title,
            padding,
            max_width,
            children,
            ..
        } => {
            if let Some(padding) = padding {
                if *padding > 64 {
                    return Err("panel padding must be 0..=64".into());
                }
            }
            if let Some(max_width) = max_width {
                if !(1..=2048).contains(max_width) {
                    return Err("panel max_width must be 1..=2048".into());
                }
            }
            if let Some(title) = title {
                if title.is_empty() {
                    return Err("panel title must not be empty when present".into());
                }
                validate_text(title, "panel title", 160, false)?;
                add_text(stats, title)?;
            }
            for child in children {
                validate_node(child, depth + 1, in_overlay, stats)?;
            }
        }
        UiNode::Row { gap, children, .. } | UiNode::Column { gap, children, .. } => {
            validate_gap(*gap, "row/column")?;
            for child in children {
                validate_node(child, depth + 1, in_overlay, stats)?;
            }
        }
        UiNode::Grid {
            columns, children, ..
        } => {
            if !(1..=4).contains(columns) {
                return Err("grid columns must be 1..=4".into());
            }
            for child in children {
                validate_node(child, depth + 1, in_overlay, stats)?;
            }
        }
        UiNode::Text { text, .. } => {
            validate_text(text, "text", MAX_NODE_TEXT_BYTES, true)?;
            add_text(stats, text)?;
        }
        UiNode::Markdown {
            text,
            reasoning,
            reasoning_ms,
            ..
        } => {
            validate_markdown_text(text, "markdown text", MAX_MARKDOWN_BYTES)?;
            add_text(stats, text)?;
            if let Some(reasoning) = reasoning {
                validate_markdown_text(
                    reasoning,
                    "markdown reasoning",
                    MAX_MARKDOWN_REASONING_BYTES,
                )?;
                add_text(stats, reasoning)?;
            }
            if let Some(reasoning_ms) = reasoning_ms {
                if *reasoning_ms > 3_600_000 {
                    return Err("markdown reasoning_ms must be <= 3600000".into());
                }
            }
        }
        UiNode::Badge { text, .. } => {
            if text.is_empty() {
                return Err("badge text must not be empty".into());
            }
            validate_text(text, "badge text", 120, false)?;
            add_text(stats, text)?;
        }
        UiNode::KeyValue { label, value, .. } => {
            if label.is_empty() {
                return Err("key-value label must not be empty".into());
            }
            validate_text(label, "key-value label", 120, false)?;
            validate_text(value, "key-value value", MAX_NODE_TEXT_BYTES, true)?;
            add_text(stats, label)?;
            add_text(stats, value)?;
        }
        UiNode::Button {
            label,
            action,
            payload,
            ..
        } => {
            if label.is_empty() {
                return Err("button label must not be empty".into());
            }
            validate_text(label, "button label", 160, false)?;
            validate_identifier(action, "button action", 64)?;
            if let Some(payload) = payload {
                validate_payload(payload, "button payload")?;
            }
            add_text(stats, label)?;
        }
        UiNode::Select {
            label,
            detail,
            action,
            payload,
            max_width,
            ..
        } => {
            if label.is_empty() {
                return Err("select label must not be empty".into());
            }
            validate_text(label, "select label", 160, false)?;
            if let Some(detail) = detail {
                if detail.is_empty() {
                    return Err("select detail must not be empty when present".into());
                }
                validate_text(detail, "select detail", 80, false)?;
                add_text(stats, detail)?;
            }
            validate_identifier(action, "select action", 64)?;
            if let Some(payload) = payload {
                validate_payload(payload, "select payload")?;
            }
            if let Some(max_width) = max_width {
                if !(40..=1024).contains(max_width) {
                    return Err("select max_width must be 40..=1024".into());
                }
            }
            add_text(stats, label)?;
        }
        UiNode::TextInput {
            label,
            placeholder,
            value,
            action,
            change_action,
            payload,
            escape_action,
            image_paste_action,
            live_change,
            ..
        } => {
            if let Some(label) = label {
                if label.is_empty() {
                    return Err("text input label must not be empty when present".into());
                }
                validate_text(label, "text input label", 160, false)?;
                add_text(stats, label)?;
            }
            if let Some(placeholder) = placeholder {
                if placeholder.is_empty() {
                    return Err("text input placeholder must not be empty when present".into());
                }
                validate_text(placeholder, "text input placeholder", 240, false)?;
                add_text(stats, placeholder)?;
            }
            if let Some(value) = value {
                validate_text_input_value(value)?;
                add_text(stats, value)?;
            }
            validate_identifier(action, "text input action", 64)?;
            if let Some(change_action) = change_action {
                validate_identifier(change_action, "text input change action", 64)?;
            }
            if *live_change && change_action.is_none() {
                return Err(format!(
                    "text input node {id}: live_change requires change_action"
                ));
            }
            if let Some(escape_action) = escape_action {
                validate_identifier(escape_action, "text input escape action", 64)?;
            }
            if let Some(image_paste_action) = image_paste_action {
                validate_identifier(image_paste_action, "text input image paste action", 64)?;
            }
            if let Some(payload) = payload {
                validate_payload(payload, "text input payload")?;
            }
        }
        UiNode::ListItem {
            title,
            subtitle,
            badge,
            action,
            payload,
            depth,
            ..
        } => {
            if title.is_empty() {
                return Err("list item title must not be empty".into());
            }
            validate_text(title, "list item title", 120, false)?;
            add_text(stats, title)?;
            if let Some(subtitle) = subtitle {
                if subtitle.is_empty() {
                    return Err("list item subtitle must not be empty when present".into());
                }
                validate_text(subtitle, "list item subtitle", 160, false)?;
                add_text(stats, subtitle)?;
            }
            if let Some(badge) = badge {
                if badge.is_empty() {
                    return Err("list item badge must not be empty when present".into());
                }
                validate_text(badge, "list item badge", 32, false)?;
                add_text(stats, badge)?;
            }
            validate_identifier(action, "list item action", 64)?;
            if let Some(payload) = payload {
                validate_payload(payload, "list item payload")?;
            }
            if let Some(depth) = depth {
                if *depth > 8 {
                    return Err("list item depth must be 0..=8".into());
                }
            }
        }
        UiNode::Graph { nodes, edges, .. } => {
            if nodes.len() > 64 {
                return Err("graph exceeds max 64 nodes".into());
            }
            if edges.len() > 128 {
                return Err("graph exceeds max 128 edges".into());
            }
            let mut graph_ids = HashSet::new();
            for node in nodes {
                stats.nodes = stats.nodes.saturating_add(1);
                if stats.nodes > MAX_NODES {
                    return Err(format!("contribution exceeds max node count {MAX_NODES}"));
                }
                validate_identifier(&node.id, "graph node id", 128)?;
                if !stats.ids.insert(node.id.clone()) {
                    return Err(format!("duplicate node id: {}", node.id));
                }
                if node.label.is_empty() {
                    return Err("graph node label must not be empty".into());
                }
                validate_text(&node.label, "graph node label", 120, false)?;
                add_text(stats, &node.label)?;
                if let Some(subtitle) = &node.subtitle {
                    if subtitle.is_empty() {
                        return Err("graph node subtitle must not be empty when present".into());
                    }
                    validate_text(subtitle, "graph node subtitle", 160, false)?;
                    add_text(stats, subtitle)?;
                }
                if let Some(badge) = &node.badge {
                    if badge.is_empty() {
                        return Err("graph node badge must not be empty when present".into());
                    }
                    validate_text(badge, "graph node badge", 32, false)?;
                    add_text(stats, badge)?;
                }
                validate_identifier(&node.action, "graph node action", 64)?;
                if let Some(payload) = &node.payload {
                    validate_payload(payload, "graph node payload")?;
                }
                graph_ids.insert(node.id.as_str());
            }
            for edge in edges {
                validate_identifier(&edge.from, "graph edge from", 128)?;
                validate_identifier(&edge.to, "graph edge to", 128)?;
                if edge.from == edge.to {
                    return Err(format!("graph edge cannot be a self-loop: {}", edge.from));
                }
                if !graph_ids.contains(edge.from.as_str()) || !graph_ids.contains(edge.to.as_str())
                {
                    return Err(format!(
                        "graph edge references unknown node: {} -> {}",
                        edge.from, edge.to
                    ));
                }
                if let Some(label) = &edge.label {
                    if label.is_empty() {
                        return Err("graph edge label must not be empty when present".into());
                    }
                    validate_text(label, "graph edge label", 120, false)?;
                    add_text(stats, label)?;
                }
            }
        }
        UiNode::Divider { .. } => {}
        UiNode::Spacer { size, .. } => {
            if let Some(size) = size {
                if !(1..=12).contains(size) {
                    return Err("spacer size must be 1..=12".into());
                }
            }
        }
        UiNode::Image {
            src,
            alt,
            fit,
            width,
            height,
            action,
            payload,
            ..
        } => {
            validate_media_node(
                id,
                UiMediaKind::Png,
                "image",
                src,
                alt.as_deref(),
                *fit,
                *width,
                *height,
                action.as_deref(),
                payload.as_ref(),
                stats,
            )?;
        }
        UiNode::Svg {
            src,
            alt,
            fit,
            width,
            height,
            action,
            payload,
            ..
        } => {
            validate_media_node(
                id,
                UiMediaKind::Svg,
                "svg",
                src,
                alt.as_deref(),
                *fit,
                *width,
                *height,
                action.as_deref(),
                payload.as_ref(),
                stats,
            )?;
        }
        UiNode::Overlay {
            id,
            x,
            y,
            width,
            height,
            z,
            scale,
            opacity,
            action,
            payload,
            animation,
            motion,
            follow,
            dismiss_action,
            backdrop,
            children,
            ..
        } => {
            if in_overlay {
                return Err(format!(
                    "overlay node {id} cannot be nested inside another overlay"
                ));
            }
            for (name, coord) in [("x", x), ("y", y)] {
                if let Some(coord) = coord {
                    if !(-MAX_OVERLAY_COORD..=MAX_OVERLAY_COORD).contains(coord) {
                        return Err(format!(
                            "overlay node {id}: {name} must be within ±{MAX_OVERLAY_COORD}"
                        ));
                    }
                }
            }
            if !(1..=MAX_OVERLAY_SIZE).contains(width) || !(1..=MAX_OVERLAY_SIZE).contains(height) {
                return Err(format!(
                    "overlay node {id}: width/height must be 1..={MAX_OVERLAY_SIZE}"
                ));
            }
            if !(-MAX_OVERLAY_Z..=MAX_OVERLAY_Z).contains(z) {
                return Err(format!(
                    "overlay node {id}: z must be within ±{MAX_OVERLAY_Z}"
                ));
            }
            if let Some(scale) = scale {
                if !scale.is_finite() || !(MIN_OVERLAY_SCALE..=MAX_OVERLAY_SCALE).contains(scale) {
                    return Err(format!(
                        "overlay node {id}: scale must be {MIN_OVERLAY_SCALE}..={MAX_OVERLAY_SCALE}"
                    ));
                }
            }
            if let Some(opacity) = opacity {
                if !opacity.is_finite() || !(0.0..=1.0).contains(opacity) {
                    return Err(format!("overlay node {id}: opacity must be 0.0..=1.0"));
                }
            }
            if let Some(action) = action {
                validate_identifier(action, "overlay action", 64)?;
            }
            if let Some(payload) = payload {
                validate_payload(payload, "overlay payload")?;
            }
            if let Some(follow) = follow {
                validate_identifier(follow, "overlay follow", 64)?;
                if follow == id {
                    return Err(format!(
                        "overlay node {id}: follow must not reference itself"
                    ));
                }
                if backdrop.is_some() {
                    // A follow overlay is positioned beside another overlay
                    // and is not draggable, so its own box never swallows
                    // mouse-down; with a backdrop every click on the box
                    // would hit the scrim and dismiss the modal. The two
                    // features are mutually exclusive.
                    return Err(format!(
                        "overlay node {id}: follow and backdrop are mutually exclusive"
                    ));
                }
            }
            if let Some(dismiss_action) = dismiss_action {
                validate_identifier(dismiss_action, "overlay dismiss action", 64)?;
            }
            if let Some(backdrop) = backdrop {
                if !backdrop.opacity.is_finite()
                    || !(0.0..=MAX_OVERLAY_BACKDROP_OPACITY).contains(&backdrop.opacity)
                {
                    return Err(format!(
                        "overlay node {id}: backdrop opacity must be 0.0..={MAX_OVERLAY_BACKDROP_OPACITY}"
                    ));
                }
            }
            if let Some(animation) = animation {
                if !(1..=10_000).contains(&animation.duration_ms) {
                    return Err(format!(
                        "overlay node {id}: animation duration_ms must be 1..=10000"
                    ));
                }
            }
            if let Some(motion) = motion {
                if !(1..=10_000).contains(&motion.duration_ms) {
                    return Err(format!(
                        "overlay node {id}: motion duration_ms must be 1..=10000"
                    ));
                }
                for (name, delta) in [("dx", motion.dx), ("dy", motion.dy)] {
                    if !(-512..=512).contains(&delta) {
                        return Err(format!(
                            "overlay node {id}: motion {name} must be -512..=512"
                        ));
                    }
                }
                if let Some(delta) = motion.scale_delta {
                    if !delta.is_finite() || !(-0.5..=0.5).contains(&delta) {
                        return Err(format!(
                            "overlay node {id}: motion scale_delta must be -0.5..=0.5"
                        ));
                    }
                }
            }
            for child in children {
                validate_node(child, depth + 1, true, stats)?;
            }
        }
        UiNode::Scroll { axis, children, .. } => {
            match axis {
                UiScrollAxis::Vertical | UiScrollAxis::Horizontal | UiScrollAxis::Both => {}
            }
            for child in children {
                validate_node(child, depth + 1, in_overlay, stats)?;
            }
        }
        UiNode::Icon {
            size,
            action,
            payload,
            ..
        } => {
            if let Some(size) = size {
                if !(8..=96).contains(size) {
                    return Err("icon size must be 8..=96".into());
                }
            }
            if let Some(action) = action {
                validate_identifier(action, "icon action", 64)?;
            }
            if let Some(payload) = payload {
                validate_payload(payload, "icon payload")?;
            }
        }
        UiNode::IconButton {
            label,
            action,
            payload,
            size,
            ..
        } => {
            if label.is_empty() {
                return Err("icon button label must not be empty".into());
            }
            validate_text(label, "icon button label", 160, false)?;
            add_text(stats, label)?;
            validate_identifier(action, "icon button action", 64)?;
            if let Some(payload) = payload {
                validate_payload(payload, "icon button payload")?;
            }
            if let Some(size) = size {
                if !(16..=96).contains(size) {
                    return Err("icon button size must be 16..=96".into());
                }
            }
        }
        UiNode::Avatar {
            src,
            initials,
            size,
            action,
            payload,
            ..
        } => {
            if let Some(src) = src {
                decode_media_data_uri(src, UiMediaKind::Png)
                    .map_err(|err| format!("avatar node {id}: {err}"))?;
            }
            if let Some(initials) = initials {
                if initials.is_empty() || initials.chars().count() > 3 {
                    return Err("avatar initials must be 1..=3 characters".into());
                }
                validate_text(initials, "avatar initials", 12, false)?;
                add_text(stats, initials)?;
            }
            if src.is_none() && initials.is_none() {
                return Err("avatar requires src or initials".into());
            }
            if let Some(size) = size {
                if !(16..=128).contains(size) {
                    return Err("avatar size must be 16..=128".into());
                }
            }
            if let Some(action) = action {
                validate_identifier(action, "avatar action", 64)?;
            }
            if let Some(payload) = payload {
                validate_payload(payload, "avatar payload")?;
            }
        }
        UiNode::SectionHeader {
            title,
            trailing,
            action,
            payload,
            ..
        } => {
            if title.is_empty() {
                return Err("section header title must not be empty".into());
            }
            validate_text(title, "section header title", 120, false)?;
            add_text(stats, title)?;
            if let Some(trailing) = trailing {
                if trailing.is_empty() {
                    return Err("section header trailing must not be empty when present".into());
                }
                validate_text(trailing, "section header trailing", 80, false)?;
                add_text(stats, trailing)?;
            }
            if let Some(action) = action {
                validate_identifier(action, "section header action", 64)?;
            }
            if let Some(payload) = payload {
                validate_payload(payload, "section header payload")?;
            }
        }
        UiNode::ListRow {
            title,
            subtitle,
            trailing,
            action,
            payload,
            depth,
            ..
        } => {
            if title.is_empty() {
                return Err("list row title must not be empty".into());
            }
            validate_text(title, "list row title", 120, false)?;
            add_text(stats, title)?;
            if let Some(subtitle) = subtitle {
                if subtitle.is_empty() {
                    return Err("list row subtitle must not be empty when present".into());
                }
                validate_text(subtitle, "list row subtitle", 160, false)?;
                add_text(stats, subtitle)?;
            }
            if let Some(trailing) = trailing {
                if trailing.is_empty() {
                    return Err("list row trailing must not be empty when present".into());
                }
                validate_text(trailing, "list row trailing", 80, false)?;
                add_text(stats, trailing)?;
            }
            validate_identifier(action, "list row action", 64)?;
            if let Some(payload) = payload {
                validate_payload(payload, "list row payload")?;
            }
            if let Some(depth) = depth {
                if *depth > 8 {
                    return Err("list row depth must be 0..=8".into());
                }
            }
        }
        UiNode::Toolbar { gap, children, .. } => {
            validate_gap(*gap, "toolbar")?;
            for child in children {
                validate_node(child, depth + 1, in_overlay, stats)?;
            }
        }
        UiNode::Tabs { tabs, .. } => {
            if tabs.len() > 8 {
                return Err("tabs exceed max 8 entries".into());
            }
            for tab in tabs {
                stats.nodes = stats.nodes.saturating_add(1);
                if stats.nodes > MAX_NODES {
                    return Err(format!("contribution exceeds max node count {MAX_NODES}"));
                }
                validate_identifier(&tab.id, "tab id", 64)?;
                // Tab ids share the global element-id namespace with node ids:
                // renderers key interactive elements by the tab id directly.
                if !stats.ids.insert(tab.id.clone()) {
                    return Err(format!("duplicate tab id: {}", tab.id));
                }
                if tab.label.is_empty() {
                    return Err("tab label must not be empty".into());
                }
                validate_text(&tab.label, "tab label", 80, false)?;
                add_text(stats, &tab.label)?;
                validate_identifier(&tab.action, "tab action", 64)?;
                if let Some(payload) = &tab.payload {
                    validate_payload(payload, "tab payload")?;
                }
                if let Some(badge) = &tab.badge {
                    if badge.is_empty() {
                        return Err("tab badge must not be empty when present".into());
                    }
                    validate_text(badge, "tab badge", 32, false)?;
                    add_text(stats, badge)?;
                }
            }
        }
        UiNode::Card {
            title,
            subtitle,
            padding,
            max_width,
            action,
            payload,
            children,
            ..
        } => {
            if let Some(padding) = padding {
                if *padding > 64 {
                    return Err("card padding must be 0..=64".into());
                }
            }
            if let Some(max_width) = max_width {
                if !(1..=2048).contains(max_width) {
                    return Err("card max_width must be 1..=2048".into());
                }
            }
            if let Some(title) = title {
                if title.is_empty() {
                    return Err("card title must not be empty when present".into());
                }
                validate_text(title, "card title", 160, false)?;
                add_text(stats, title)?;
            }
            if let Some(subtitle) = subtitle {
                if subtitle.is_empty() {
                    return Err("card subtitle must not be empty when present".into());
                }
                validate_text(subtitle, "card subtitle", 200, false)?;
                add_text(stats, subtitle)?;
            }
            if let Some(action) = action {
                validate_identifier(action, "card action", 64)?;
            }
            if let Some(payload) = payload {
                validate_payload(payload, "card payload")?;
            }
            for child in children {
                validate_node(child, depth + 1, in_overlay, stats)?;
            }
        }
        UiNode::CodeBlock {
            code,
            language,
            max_lines,
            ..
        } => {
            if code.is_empty() {
                return Err("code block must not be empty".into());
            }
            validate_text(code, "code block", MAX_NODE_TEXT_BYTES, true)?;
            add_text(stats, code)?;
            if let Some(language) = language {
                if language.is_empty() {
                    return Err("code block language must not be empty when present".into());
                }
                validate_text(language, "code block language", 40, false)?;
                add_text(stats, language)?;
            }
            if let Some(max_lines) = max_lines {
                if !(1..=64).contains(max_lines) {
                    return Err("code block max_lines must be 1..=64".into());
                }
            }
        }
        UiNode::ToolCallCard {
            name,
            summary,
            duration_ms,
            detail,
            action,
            payload,
            ..
        } => {
            if name.is_empty() {
                return Err("tool call name must not be empty".into());
            }
            validate_text(name, "tool call name", 120, false)?;
            add_text(stats, name)?;
            validate_text(summary, "tool call summary", MAX_NODE_TEXT_BYTES, true)?;
            add_text(stats, summary)?;
            if let Some(duration_ms) = duration_ms {
                if *duration_ms > 3_600_000 {
                    return Err("tool call duration_ms must be <= 3600000".into());
                }
            }
            if let Some(detail) = detail {
                validate_text(detail, "tool call detail", MAX_NODE_TEXT_BYTES, true)?;
                add_text(stats, detail)?;
            }
            if let Some(action) = action {
                validate_identifier(action, "tool call action", 64)?;
            }
            if let Some(payload) = payload {
                validate_payload(payload, "tool call payload")?;
            }
        }
        UiNode::EmptyState {
            title,
            description,
            action_label,
            action,
            payload,
            ..
        } => {
            if title.is_empty() {
                return Err("empty state title must not be empty".into());
            }
            validate_text(title, "empty state title", 160, false)?;
            add_text(stats, title)?;
            if let Some(description) = description {
                validate_text(description, "empty state description", 480, false)?;
                add_text(stats, description)?;
            }
            if let Some(action_label) = action_label {
                if action_label.is_empty() {
                    return Err("empty state action label must not be empty when present".into());
                }
                validate_text(action_label, "empty state action label", 80, false)?;
                add_text(stats, action_label)?;
            }
            // The renderer only draws the button when both label and action
            // are present, while the snapshot collects the action whenever it
            // is set; require the pair so no phantom action element is emitted.
            match (action_label.is_some(), action.is_some()) {
                (true, false) => {
                    return Err(format!(
                        "empty state node {id}: action label requires an action"
                    ));
                }
                (false, true) => {
                    return Err(format!(
                        "empty state node {id}: action requires an action label"
                    ));
                }
                _ => {}
            }
            if let Some(action) = action {
                validate_identifier(action, "empty state action", 64)?;
            }
            if let Some(payload) = payload {
                validate_payload(payload, "empty state payload")?;
            }
        }
        UiNode::Spinner { size, .. } => {
            if let Some(size) = size {
                if !(8..=96).contains(size) {
                    return Err("spinner size must be 8..=96".into());
                }
            }
        }
        UiNode::Composer {
            model,
            hint,
            children,
            ..
        } => {
            if let Some(model) = model {
                if model.is_empty() {
                    return Err("composer model must not be empty when present".into());
                }
                validate_text(model, "composer model", 80, false)?;
                add_text(stats, model)?;
            }
            if let Some(hint) = hint {
                if hint.is_empty() {
                    return Err("composer hint must not be empty when present".into());
                }
                validate_text(hint, "composer hint", 120, false)?;
                add_text(stats, hint)?;
            }
            for child in children {
                validate_node(child, depth + 1, in_overlay, stats)?;
            }
        }
        UiNode::Pane {
            padding,
            padding_bottom,
            gap,
            children,
            ..
        } => {
            if let Some(padding) = padding {
                if *padding > 64 {
                    return Err("pane padding must be 0..=64".into());
                }
            }
            if let Some(padding_bottom) = padding_bottom {
                if *padding_bottom > 240 {
                    return Err("pane padding_bottom must be 0..=240".into());
                }
            }
            if let Some(gap) = gap {
                if *gap > 12 {
                    return Err("pane gap must be 0..=12".into());
                }
            }
            for child in children {
                validate_node(child, depth + 1, in_overlay, stats)?;
            }
        }
        UiNode::Component { .. } | UiNode::Each { .. } | UiNode::If { .. } => {
            return Err(format!(
                "node {} uses a template primitive (component/each/if) that must be expanded before validation",
                node.id()
            ));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn validate_media_node(
    id: &str,
    kind: UiMediaKind,
    label: &str,
    src: &str,
    alt: Option<&str>,
    fit: UiImageFit,
    width: Option<u16>,
    height: Option<u16>,
    action: Option<&str>,
    payload: Option<&Value>,
    stats: &mut NodeStats,
) -> Result<(), String> {
    decode_media_data_uri(src, kind).map_err(|err| format!("{label} node {id}: {err}"))?;
    match fit {
        UiImageFit::Contain | UiImageFit::Cover | UiImageFit::Fill => {}
    }
    if let Some(alt) = alt {
        if alt.is_empty() {
            return Err(format!(
                "{label} node {id}: alt must not be empty when present"
            ));
        }
        validate_text(alt, &format!("{label} alt"), 240, false)
            .map_err(|err| format!("{label} node {id}: {err}"))?;
        add_text(stats, alt)?;
    }
    for (name, dimension) in [("width", width), ("height", height)] {
        if let Some(dimension) = dimension {
            if !(1..=MAX_OVERLAY_SIZE).contains(&dimension) {
                return Err(format!(
                    "{label} node {id}: {name} must be 1..={MAX_OVERLAY_SIZE}"
                ));
            }
        }
    }
    if let Some(action) = action {
        validate_identifier(action, &format!("{label} action"), 64)?;
    }
    if let Some(payload) = payload {
        validate_payload(payload, &format!("{label} payload"))?;
    }
    Ok(())
}

/// Validates an action callback payload and any returned surface update.
pub fn validate_action_callback_response(
    response: &crate::api::ActionCallbackResponse,
    expected_surface_id: &str,
) -> Result<(), String> {
    if let Some(updated) = &response.updated {
        if updated.surface_id != expected_surface_id {
            return Err(format!(
                "action callback updated surface {} instead of {expected_surface_id}",
                updated.surface_id
            ));
        }
        validate_contribution(updated)?;
    }
    Ok(())
}
