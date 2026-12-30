//! Shared UI node builders for the kernel settings surfaces.

use crate::admin::AdminView;
use crate::i18n;
use clevis_ui::{
    UiContribution, UiIcon, UiNode, UiSlot, UiSurface, UiTextStyle, UiTone, UI_PROTOCOL_VERSION,
};
use serde_json::Value;

pub(super) fn safe_display(value: &str, max_chars: usize) -> String {
    let cleaned: String = value
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }
    let mut clipped: String = cleaned.chars().take(max_chars.saturating_sub(3)).collect();
    clipped.push_str("...");
    clipped
}

pub(super) fn node_id_part(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push('x');
    }
    out
}

pub(super) fn text(id: &str, value: impl Into<String>, style: UiTextStyle) -> UiNode {
    UiNode::Text {
        id: id.into(),
        text: i18n::localize(&value.into()),
        style,
    }
}

pub(super) fn raw_text(id: &str, value: impl Into<String>, style: UiTextStyle) -> UiNode {
    UiNode::Text {
        id: id.into(),
        text: safe_display(&value.into(), 900),
        style,
    }
}

pub(super) fn badge(id: &str, value: impl Into<String>, tone: UiTone) -> UiNode {
    UiNode::Badge {
        id: id.into(),
        text: safe_display(&i18n::localize(&value.into()), 110),
        tone,
    }
}

pub(super) fn badge_raw(id: &str, value: impl Into<String>, tone: UiTone) -> UiNode {
    UiNode::Badge {
        id: id.into(),
        text: safe_display(&value.into(), 110),
        tone,
    }
}

pub(super) fn key_value(
    id: &str,
    label: impl Into<String>,
    value: impl Into<String>,
    tone: UiTone,
) -> UiNode {
    UiNode::KeyValue {
        id: id.into(),
        label: safe_display(&i18n::localize(&label.into()), 110),
        value: safe_display(&value.into(), 900),
        tone,
    }
}

pub(super) fn mono_field(id: &str, label: &str, value: &str) -> UiNode {
    UiNode::Column {
        id: id.into(),
        gap: Some(1),
        children: vec![
            UiNode::Text {
                id: format!("{id}.label"),
                text: i18n::localize(label),
                style: UiTextStyle::Small,
            },
            UiNode::Text {
                id: format!("{id}.value"),
                text: safe_display(value, 500),
                style: UiTextStyle::Mono,
            },
        ],
    }
}

pub(super) fn button(
    id: &str,
    label: impl Into<String>,
    action: &str,
    payload: Option<serde_json::Value>,
    tone: UiTone,
    selected: bool,
    disabled: bool,
    compact: bool,
) -> UiNode {
    UiNode::Button {
        id: id.into(),
        label: safe_display(&i18n::localize(&label.into()), 150),
        action: action.into(),
        payload,
        tone,
        selected,
        disabled,
        compact,
    }
}

pub(super) fn button_raw(
    id: &str,
    label: impl Into<String>,
    action: &str,
    payload: Option<serde_json::Value>,
    tone: UiTone,
    selected: bool,
    disabled: bool,
    compact: bool,
) -> UiNode {
    UiNode::Button {
        id: id.into(),
        label: safe_display(&label.into(), 150),
        action: action.into(),
        payload,
        tone,
        selected,
        disabled,
        compact,
    }
}

pub(super) fn row(id: &str, gap: u8, children: Vec<UiNode>) -> UiNode {
    UiNode::Row {
        id: id.into(),
        gap: Some(gap),
        children,
    }
}

pub(super) fn column(id: &str, gap: u8, children: Vec<UiNode>) -> UiNode {
    UiNode::Column {
        id: id.into(),
        gap: Some(gap),
        children,
    }
}

pub(super) fn panel(
    id: &str,
    tone: Option<UiTone>,
    title: Option<&str>,
    children: Vec<UiNode>,
) -> UiNode {
    UiNode::Panel {
        id: id.into(),
        title: title.map(i18n::localize),
        tone,
        grow: false,
        padding: None,
        max_width: None,
        align: None,
        elevated: false,
        children,
    }
}

pub(super) fn text_input(
    id: &str,
    label: &str,
    placeholder: &str,
    action: &str,
    autofocus: bool,
) -> UiNode {
    UiNode::TextInput {
        id: id.into(),
        label: Some(i18n::localize(label)),
        placeholder: Some(i18n::localize(placeholder)),
        value: None,
        action: action.into(),
        change_action: None,
        payload: None,
        disabled: false,
        autofocus,
        escape_action: None,
        image_paste_action: None,
        live_change: false,
    }
}

pub(super) fn surface(category: &str, surface_id: &str, root: UiNode) -> UiSurface {
    surface_in_slot(category, UiSlot::Center, 0, surface_id, root)
}

pub(super) fn surface_in_slot(
    category: &str,
    slot: UiSlot,
    order: i32,
    surface_id: &str,
    root: UiNode,
) -> UiSurface {
    UiSurface {
        owner: "renderer".into(),
        seq: 0,
        contribution: UiContribution {
            protocol: UI_PROTOCOL_VERSION,
            surface_id: surface_id.into(),
            title: Some("Clevis Control".into()),
            window: "settings".into(),
            category: Some(category.into()),
            chrome: None,
            slot,
            order,
            root,
        },
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn list_item(
    id: &str,
    title: &str,
    subtitle: Option<String>,
    badge_text: Option<String>,
    badge_tone: UiTone,
    icon: Option<UiIcon>,
    action: &str,
    payload: Option<Value>,
    selected: bool,
    disabled: bool,
    depth: Option<u8>,
) -> UiNode {
    UiNode::ListItem {
        id: id.into(),
        title: safe_display(title, 110),
        subtitle: subtitle.map(|value| safe_display(&value, 140)),
        badge: badge_text.map(|value| safe_display(&value, 28)),
        badge_tone,
        icon,
        action: action.into(),
        payload,
        selected,
        disabled,
        depth,
    }
}

pub(super) fn notice_row(view: &AdminView<'_>) -> Option<UiNode> {
    let notice = view.notice?;
    let (badge_label, tone) = match notice.tone {
        UiTone::Danger => ("ERROR", UiTone::Danger),
        UiTone::Warning => ("NOTICE", UiTone::Warning),
        UiTone::Success => ("OK", UiTone::Success),
        UiTone::Info => ("INFO", UiTone::Info),
        UiTone::Neutral => ("INFO", UiTone::Neutral),
    };
    Some(panel(
        "clevis.kernel.notice",
        Some(tone),
        None,
        vec![
            row(
                "clevis.kernel.notice.row",
                2,
                vec![badge("clevis.kernel.notice.badge", badge_label, tone)],
            ),
            raw_text(
                "clevis.kernel.notice.text",
                &notice.text,
                UiTextStyle::Small,
            ),
        ],
    ))
}
