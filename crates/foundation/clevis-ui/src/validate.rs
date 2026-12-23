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
    validate_node(&contribution.root, 0, &mut stats)?;
    Ok(())
}

fn validate_node(node: &UiNode, depth: usize, stats: &mut NodeStats) -> Result<(), String> {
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
            title, children, ..
        } => {
            if let Some(title) = title {
                if title.is_empty() {
                    return Err("panel title must not be empty when present".into());
                }
                validate_text(title, "panel title", 160, false)?;
                add_text(stats, title)?;
            }
            for child in children {
                validate_node(child, depth + 1, stats)?;
            }
        }
        UiNode::Row { gap, children, .. } | UiNode::Column { gap, children, .. } => {
            validate_gap(*gap, "row/column")?;
            for child in children {
                validate_node(child, depth + 1, stats)?;
            }
        }
        UiNode::Grid {
            columns, children, ..
        } => {
            if !(1..=4).contains(columns) {
                return Err("grid columns must be 1..=4".into());
            }
            for child in children {
                validate_node(child, depth + 1, stats)?;
            }
        }
        UiNode::Text { text, .. } => {
            validate_text(text, "text", MAX_NODE_TEXT_BYTES, true)?;
            add_text(stats, text)?;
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
        UiNode::TextInput {
            label,
            placeholder,
            value,
            action,
            change_action,
            payload,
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
