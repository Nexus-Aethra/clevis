use crate::model::ActionOrigin;
use clevis_ui::{UiNode, UiSlot, UiSurface};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InteractiveElement {
    pub id: String,
    pub node_id: String,
    pub kind: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    pub selected: bool,
    pub disabled: bool,
    pub origin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    pub slot: String,
    pub order: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escape_action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editable: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextInputError {
    NotFound(String),
    NotEditable(String),
    Disabled(String),
    Unsupported(String),
    Rejected(String),
    Timeout(String),
    NotRunning(String),
}

impl TextInputError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "ELEMENT_NOT_FOUND",
            Self::NotEditable(_) => "ELEMENT_NOT_EDITABLE",
            Self::Disabled(_) => "ELEMENT_DISABLED",
            Self::Unsupported(_) => "UNSUPPORTED",
            Self::Rejected(_) => "BAD_REQUEST",
            Self::Timeout(_) => "TIMEOUT",
            Self::NotRunning(_) => "UNAVAILABLE",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::NotFound(message)
            | Self::NotEditable(message)
            | Self::Disabled(message)
            | Self::Unsupported(message)
            | Self::Rejected(message)
            | Self::Timeout(message)
            | Self::NotRunning(message) => message,
        }
    }
}

impl std::fmt::Display for TextInputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for TextInputError {}

pub struct TextInputCommand {
    pub id: String,
    pub text: String,
    pub respond: SyncSender<Result<InteractiveElement, TextInputError>>,
}

pub struct ClickCommand {
    pub id: String,
    pub respond: SyncSender<Result<(), String>>,
}

pub struct ActivationCommand {
    pub respond: SyncSender<Result<(), String>>,
}

#[derive(Default)]
pub struct InteractionState {
    pub elements: Vec<InteractiveElement>,
    pub pending_clicks: Vec<ClickCommand>,
    pub pending_activations: Vec<ActivationCommand>,
    pub pending_text_inputs: Vec<TextInputCommand>,
    pub render_generation: u64,
}

pub type SharedInteraction = Arc<Mutex<InteractionState>>;

pub fn collect_surface_elements(
    surface: &UiSurface,
    origin: &ActionOrigin,
    elements: &mut Vec<InteractiveElement>,
) {
    let (origin_kind, owner, surface_id, seq) = match origin {
        ActionOrigin::Local => ("local".to_string(), None, None, None),
        ActionOrigin::Remote {
            owner,
            surface_id,
            seq,
        } => (
            "remote".to_string(),
            Some(owner.clone()),
            Some(surface_id.clone()),
            Some(*seq),
        ),
    };
    walk(
        &surface.contribution.root,
        &origin_kind,
        owner.as_deref(),
        surface_id.as_deref(),
        seq,
        slot_name(surface.contribution.slot),
        surface.contribution.order,
        elements,
    );
}

pub fn sort_elements(elements: &mut [InteractiveElement]) {
    elements.sort_by(|left, right| {
        slot_rank(&left.slot)
            .cmp(&slot_rank(&right.slot))
            .then_with(|| left.order.cmp(&right.order))
            .then_with(|| left.origin.cmp(&right.origin))
            .then_with(|| left.id.cmp(&right.id))
    });
}

fn slot_rank(slot: &str) -> u8 {
    match slot {
        "top" => 0,
        "left" => 1,
        "center" => 2,
        "right" => 3,
        "bottom" => 4,
        _ => 5,
    }
}

fn slot_name(slot: UiSlot) -> &'static str {
    match slot {
        UiSlot::Top => "top",
        UiSlot::Left => "left",
        UiSlot::Center => "center",
        UiSlot::Right => "right",
        UiSlot::Bottom => "bottom",
    }
}

#[allow(clippy::too_many_arguments)]
fn push_action_element(
    elements: &mut Vec<InteractiveElement>,
    origin_kind: &str,
    owner: Option<&str>,
    surface_id: Option<&str>,
    seq: Option<u64>,
    slot: &str,
    order: i32,
    node_id: &str,
    kind: &str,
    label: String,
    subtitle: Option<String>,
    action: &str,
    payload: Option<&serde_json::Value>,
    selected: bool,
    disabled: bool,
) {
    elements.push(InteractiveElement {
        id: element_key(origin_kind, owner, surface_id, node_id),
        node_id: node_id.to_string(),
        kind: kind.to_string(),
        label,
        subtitle,
        action: action.to_string(),
        payload: payload.cloned(),
        selected,
        disabled,
        origin: origin_kind.to_string(),
        owner: owner.map(str::to_string),
        surface_id: surface_id.map(str::to_string),
        seq,
        slot: slot.to_string(),
        order,
        depth: None,
        value: None,
        change_action: None,
        escape_action: None,
        editable: None,
    });
}

#[allow(clippy::too_many_arguments)]
fn walk(
    node: &UiNode,
    origin_kind: &str,
    owner: Option<&str>,
    surface_id: Option<&str>,
    seq: Option<u64>,
    slot: &str,
    order: i32,
    elements: &mut Vec<InteractiveElement>,
) {
    match node {
        UiNode::Button {
            id,
            label,
            action,
            payload,
            selected,
            disabled,
            ..
        } => {
            elements.push(InteractiveElement {
                id: element_key(origin_kind, owner, surface_id, id),
                node_id: id.clone(),
                kind: "button".to_string(),
                label: label.clone(),
                subtitle: None,
                action: action.clone(),
                payload: payload.clone(),
                selected: *selected,
                disabled: *disabled,
                origin: origin_kind.to_string(),
                owner: owner.map(str::to_string),
                surface_id: surface_id.map(str::to_string),
                seq,
                slot: slot.to_string(),
                order,
                depth: None,
                value: None,
                change_action: None,
                escape_action: None,
                editable: None,
            });
        }
        UiNode::Select {
            id,
            label,
            detail,
            action,
            payload,
            selected,
            disabled,
            ..
        } => {
            let label = match detail.as_deref() {
                Some(detail) if !detail.is_empty() => format!("{label} · {detail}"),
                _ => label.clone(),
            };
            elements.push(InteractiveElement {
                id: element_key(origin_kind, owner, surface_id, id),
                node_id: id.clone(),
                kind: "button".to_string(),
                label,
                subtitle: None,
                action: action.clone(),
                payload: payload.clone(),
                selected: *selected,
                disabled: *disabled,
                origin: origin_kind.to_string(),
                owner: owner.map(str::to_string),
                surface_id: surface_id.map(str::to_string),
                seq,
                slot: slot.to_string(),
                order,
                depth: None,
                value: None,
                change_action: None,
                escape_action: None,
                editable: None,
            });
        }
        UiNode::ListItem {
            id,
            title,
            subtitle,
            action,
            payload,
            selected,
            disabled,
            depth,
            ..
        } => {
            elements.push(InteractiveElement {
                id: element_key(origin_kind, owner, surface_id, id),
                node_id: id.clone(),
                kind: "list_item".to_string(),
                label: title.clone(),
                subtitle: subtitle.clone(),
                action: action.clone(),
                payload: payload.clone(),
                selected: *selected,
                disabled: *disabled,
                origin: origin_kind.to_string(),
                owner: owner.map(str::to_string),
                surface_id: surface_id.map(str::to_string),
                seq,
                slot: slot.to_string(),
                order,
                depth: *depth,
                value: None,
                change_action: None,
                escape_action: None,
                editable: None,
            });
        }
        UiNode::TextInput {
            id,
            label,
            placeholder,
            value,
            action,
            change_action,
            escape_action,
            payload,
            disabled,
            ..
        } => {
            elements.push(InteractiveElement {
                id: element_key(origin_kind, owner, surface_id, id),
                node_id: id.clone(),
                kind: "text_input".to_string(),
                label: label
                    .clone()
                    .or_else(|| placeholder.clone())
                    .unwrap_or_default(),
                subtitle: None,
                action: action.clone(),
                payload: payload.clone(),
                selected: false,
                disabled: *disabled,
                origin: origin_kind.to_string(),
                owner: owner.map(str::to_string),
                surface_id: surface_id.map(str::to_string),
                seq,
                slot: slot.to_string(),
                order,
                depth: None,
                value: value.clone(),
                change_action: change_action.clone(),
                escape_action: escape_action.clone(),
                editable: Some(!*disabled),
            });
        }
        UiNode::Graph { nodes, .. } => {
            for graph_node in nodes {
                elements.push(InteractiveElement {
                    id: element_key(origin_kind, owner, surface_id, &graph_node.id),
                    node_id: graph_node.id.clone(),
                    kind: "graph_node".to_string(),
                    label: graph_node.label.clone(),
                    subtitle: graph_node.subtitle.clone(),
                    action: graph_node.action.clone(),
                    payload: graph_node.payload.clone(),
                    selected: graph_node.selected,
                    disabled: graph_node.disabled,
                    origin: origin_kind.to_string(),
                    owner: owner.map(str::to_string),
                    surface_id: surface_id.map(str::to_string),
                    seq,
                    slot: slot.to_string(),
                    order,
                    depth: None,
                    value: None,
                    change_action: None,
                    escape_action: None,
                    editable: None,
                });
            }
        }
        UiNode::Image {
            id,
            alt,
            action: Some(action),
            payload,
            ..
        } => {
            elements.push(InteractiveElement {
                id: element_key(origin_kind, owner, surface_id, id),
                node_id: id.clone(),
                kind: "image".to_string(),
                label: alt.clone().unwrap_or_else(|| id.clone()),
                subtitle: None,
                action: action.clone(),
                payload: payload.clone(),
                selected: false,
                disabled: false,
                origin: origin_kind.to_string(),
                owner: owner.map(str::to_string),
                surface_id: surface_id.map(str::to_string),
                seq,
                slot: slot.to_string(),
                order,
                depth: None,
                value: None,
                change_action: None,
                escape_action: None,
                editable: None,
            });
        }
        UiNode::Svg {
            id,
            alt,
            action: Some(action),
            payload,
            ..
        } => {
            elements.push(InteractiveElement {
                id: element_key(origin_kind, owner, surface_id, id),
                node_id: id.clone(),
                kind: "svg".to_string(),
                label: alt.clone().unwrap_or_else(|| id.clone()),
                subtitle: None,
                action: action.clone(),
                payload: payload.clone(),
                selected: false,
                disabled: false,
                origin: origin_kind.to_string(),
                owner: owner.map(str::to_string),
                surface_id: surface_id.map(str::to_string),
                seq,
                slot: slot.to_string(),
                order,
                depth: None,
                value: None,
                change_action: None,
                escape_action: None,
                editable: None,
            });
        }
        UiNode::Overlay {
            id,
            action: Some(action),
            payload,
            ..
        } => {
            elements.push(InteractiveElement {
                id: element_key(origin_kind, owner, surface_id, id),
                node_id: id.clone(),
                kind: "overlay".to_string(),
                label: id.clone(),
                subtitle: None,
                action: action.clone(),
                payload: payload.clone(),
                selected: false,
                disabled: false,
                origin: origin_kind.to_string(),
                owner: owner.map(str::to_string),
                surface_id: surface_id.map(str::to_string),
                seq,
                slot: slot.to_string(),
                order,
                depth: None,
                value: None,
                change_action: None,
                escape_action: None,
                editable: None,
            });
        }
        UiNode::Icon {
            id,
            action: Some(action),
            payload,
            ..
        } => push_action_element(
            elements,
            origin_kind,
            owner,
            surface_id,
            seq,
            slot,
            order,
            id,
            "icon",
            id.clone(),
            None,
            action,
            payload.as_ref(),
            false,
            false,
        ),
        UiNode::IconButton {
            id,
            label,
            action,
            payload,
            selected,
            disabled,
            ..
        } => push_action_element(
            elements,
            origin_kind,
            owner,
            surface_id,
            seq,
            slot,
            order,
            id,
            "icon_button",
            label.clone(),
            None,
            action,
            payload.as_ref(),
            *selected,
            *disabled,
        ),
        UiNode::Avatar {
            id,
            action: Some(action),
            payload,
            ..
        } => push_action_element(
            elements,
            origin_kind,
            owner,
            surface_id,
            seq,
            slot,
            order,
            id,
            "avatar",
            id.clone(),
            None,
            action,
            payload.as_ref(),
            false,
            false,
        ),
        UiNode::SectionHeader {
            id,
            title,
            action: Some(action),
            payload,
            ..
        } => push_action_element(
            elements,
            origin_kind,
            owner,
            surface_id,
            seq,
            slot,
            order,
            id,
            "section_header",
            title.clone(),
            None,
            action,
            payload.as_ref(),
            false,
            false,
        ),
        UiNode::ListRow {
            id,
            title,
            subtitle,
            action,
            payload,
            selected,
            disabled,
            ..
        } => push_action_element(
            elements,
            origin_kind,
            owner,
            surface_id,
            seq,
            slot,
            order,
            id,
            "list_row",
            title.clone(),
            subtitle.clone(),
            action,
            payload.as_ref(),
            *selected,
            *disabled,
        ),
        UiNode::Card {
            id,
            title,
            subtitle,
            action: Some(action),
            payload,
            selected,
            ..
        } => push_action_element(
            elements,
            origin_kind,
            owner,
            surface_id,
            seq,
            slot,
            order,
            id,
            "card",
            title.clone().unwrap_or_else(|| id.clone()),
            subtitle.clone(),
            action,
            payload.as_ref(),
            *selected,
            false,
        ),
        UiNode::ToolCallCard {
            id,
            name,
            summary,
            action: Some(action),
            payload,
            ..
        } => push_action_element(
            elements,
            origin_kind,
            owner,
            surface_id,
            seq,
            slot,
            order,
            id,
            "tool_call_card",
            name.clone(),
            Some(summary.clone()),
            action,
            payload.as_ref(),
            false,
            false,
        ),
        UiNode::EmptyState {
            id,
            title,
            description,
            action: Some(action),
            payload,
            ..
        } => push_action_element(
            elements,
            origin_kind,
            owner,
            surface_id,
            seq,
            slot,
            order,
            id,
            "empty_state",
            title.clone(),
            description.clone(),
            action,
            payload.as_ref(),
            false,
            false,
        ),
        UiNode::Tabs { id, tabs } => {
            for tab in tabs {
                push_action_element(
                    elements,
                    origin_kind,
                    owner,
                    surface_id,
                    seq,
                    slot,
                    order,
                    &tab.id,
                    "tab",
                    tab.label.clone(),
                    Some(id.clone()),
                    &tab.action,
                    tab.payload.as_ref(),
                    tab.selected,
                    false,
                );
            }
        }
        _ => {}
    }
    for child in node.children() {
        walk(
            child,
            origin_kind,
            owner,
            surface_id,
            seq,
            slot,
            order,
            elements,
        );
    }
}

fn element_key(
    origin_kind: &str,
    owner: Option<&str>,
    surface_id: Option<&str>,
    node_id: &str,
) -> String {
    match (owner, surface_id) {
        (Some(owner), Some(surface_id)) if origin_kind == "remote" => {
            format!("remote:{owner}/{surface_id}:{node_id}")
        }
        _ => format!("local:{node_id}"),
    }
}

pub(crate) fn element_key_for(origin: &ActionOrigin, node_id: &str) -> String {
    match origin {
        ActionOrigin::Local => element_key("local", None, None, node_id),
        ActionOrigin::Remote {
            owner, surface_id, ..
        } => element_key("remote", Some(owner), Some(surface_id), node_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_ui::{UiContribution, UiElevation, UiTextStyle, UiTone, UI_PROTOCOL_VERSION};
    use serde_json::json;

    #[test]
    fn collects_and_sorts_interactive_elements() {
        let root = UiNode::Column {
            id: "root".into(),
            gap: None,
            children: vec![
                UiNode::Button {
                    id: "refresh".into(),
                    label: "Refresh".into(),
                    action: "admin.refresh".into(),
                    payload: None,
                    tone: UiTone::Neutral,
                    selected: false,
                    disabled: false,
                    compact: false,
                },
                UiNode::ListItem {
                    id: "tab".into(),
                    title: "Services".into(),
                    subtitle: None,
                    badge: None,
                    badge_tone: UiTone::Neutral,
                    icon: None,
                    action: "admin.page".into(),
                    payload: Some(json!({"page": "services"})),
                    selected: true,
                    disabled: false,
                    depth: Some(1),
                },
                UiNode::Text {
                    id: "label".into(),
                    text: "hi".into(),
                    style: UiTextStyle::Body,
                },
            ],
        };
        let surface = UiSurface {
            owner: "ui-demo".into(),
            seq: 3,
            contribution: UiContribution {
                protocol: UI_PROTOCOL_VERSION,
                surface_id: "demo.panel".into(),
                title: None,
                window: "main".into(),
                category: None,
                chrome: None,
                slot: UiSlot::Right,
                order: 10,
                root,
                components: Vec::new(),
            },
        };
        let mut elements = Vec::new();
        collect_surface_elements(
            &surface,
            &ActionOrigin::Remote {
                owner: "ui-demo".into(),
                surface_id: "demo.panel".into(),
                seq: 3,
            },
            &mut elements,
        );
        assert_eq!(elements.len(), 2);
        assert_eq!(elements[0].id, "remote:ui-demo/demo.panel:refresh");
        assert_eq!(elements[1].id, "remote:ui-demo/demo.panel:tab");
        assert_eq!(elements[1].depth, Some(1));
        assert!(elements[1].selected);
        sort_elements(&mut elements);
        assert_eq!(elements[0].slot, "right");
    }

    #[test]
    fn collects_select_trigger_as_button_element() {
        let root = UiNode::Select {
            id: "model.selector".into(),
            label: "magpie/model".into(),
            detail: Some("max".into()),
            action: "model.menu.toggle".into(),
            payload: Some(json!({"open": true})),
            selected: true,
            disabled: false,
            max_width: Some(280),
        };
        let surface = UiSurface {
            owner: "agent-banana".into(),
            seq: 4,
            contribution: UiContribution {
                protocol: UI_PROTOCOL_VERSION,
                surface_id: "banana.home".into(),
                title: None,
                window: "home".into(),
                category: None,
                chrome: None,
                slot: UiSlot::Center,
                order: 10,
                root,
                components: Vec::new(),
            },
        };
        let mut elements = Vec::new();
        collect_surface_elements(
            &surface,
            &ActionOrigin::Remote {
                owner: "agent-banana".into(),
                surface_id: "banana.home".into(),
                seq: 4,
            },
            &mut elements,
        );
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].kind, "button");
        assert_eq!(
            elements[0].id,
            "remote:agent-banana/banana.home:model.selector"
        );
        assert_eq!(elements[0].label, "magpie/model · max");
        assert_eq!(elements[0].action, "model.menu.toggle");
        assert!(elements[0].selected);
    }

    #[test]
    fn collects_card_subtitle_and_empty_state_description() {
        let root = UiNode::Column {
            id: "root".into(),
            gap: None,
            children: vec![
                UiNode::Card {
                    id: "card.sub".into(),
                    title: Some("Session".into()),
                    subtitle: Some("Active workspace".into()),
                    tone: None,
                    padding: Some(12),
                    elevation: UiElevation::Low,
                    max_width: None,
                    align: None,
                    selected: false,
                    action: Some("card.open".into()),
                    payload: None,
                    children: vec![],
                },
                UiNode::Card {
                    id: "card.plain".into(),
                    title: Some("Plain".into()),
                    subtitle: None,
                    tone: None,
                    padding: None,
                    elevation: UiElevation::Flat,
                    max_width: None,
                    align: None,
                    selected: true,
                    action: Some("card.plain.open".into()),
                    payload: None,
                    children: vec![],
                },
                UiNode::EmptyState {
                    id: "empty.desc".into(),
                    icon: None,
                    title: "Nothing here".into(),
                    description: Some("Create one to get started.".into()),
                    action_label: Some("Create".into()),
                    action: Some("empty.create".into()),
                    payload: None,
                },
                UiNode::EmptyState {
                    id: "empty.bare".into(),
                    icon: None,
                    title: "No items".into(),
                    description: None,
                    action_label: None,
                    action: Some("empty.refresh".into()),
                    payload: None,
                },
            ],
        };
        let surface = UiSurface {
            owner: "ui-demo".into(),
            seq: 1,
            contribution: UiContribution {
                protocol: UI_PROTOCOL_VERSION,
                surface_id: "demo.panel".into(),
                title: None,
                window: "main".into(),
                category: None,
                chrome: None,
                slot: UiSlot::Center,
                order: 0,
                root,
                components: Vec::new(),
            },
        };
        let mut elements = Vec::new();
        collect_surface_elements(&surface, &ActionOrigin::Local, &mut elements);
        assert_eq!(elements.len(), 4);

        let card = elements
            .iter()
            .find(|element| element.node_id == "card.sub")
            .unwrap();
        assert_eq!(card.kind, "card");
        assert_eq!(card.label, "Session");
        assert_eq!(card.subtitle.as_deref(), Some("Active workspace"));

        let plain = elements
            .iter()
            .find(|element| element.node_id == "card.plain")
            .unwrap();
        assert_eq!(plain.subtitle, None);
        assert!(plain.selected);
        // Missing secondary text stays absent from the JSON snapshot.
        let plain_json = serde_json::to_value(plain).unwrap();
        assert!(plain_json.get("subtitle").is_none());

        let empty = elements
            .iter()
            .find(|element| element.node_id == "empty.desc")
            .unwrap();
        assert_eq!(empty.kind, "empty_state");
        assert_eq!(empty.label, "Nothing here");
        assert_eq!(
            empty.subtitle.as_deref(),
            Some("Create one to get started.")
        );

        let bare = elements
            .iter()
            .find(|element| element.node_id == "empty.bare")
            .unwrap();
        assert_eq!(bare.subtitle, None);
        let bare_json = serde_json::to_value(bare).unwrap();
        assert!(bare_json.get("subtitle").is_none());
    }

    #[test]
    fn collects_graph_nodes_as_interactive_elements() {
        let root = UiNode::Graph {
            id: "graph".into(),
            nodes: vec![clevis_ui::UiGraphNode {
                id: "node-a".into(),
                label: "plugin-a".into(),
                subtitle: Some("/demo/a".into()),
                badge: Some("accepting".into()),
                badge_tone: UiTone::Success,
                action: "admin.select".into(),
                payload: Some(json!({"plugin_id": "plugin-a"})),
                selected: false,
                disabled: false,
            }],
            edges: Vec::new(),
        };
        let surface = UiSurface {
            owner: "renderer".into(),
            seq: 0,
            contribution: UiContribution {
                protocol: UI_PROTOCOL_VERSION,
                surface_id: "clevis.map".into(),
                title: None,
                window: "main".into(),
                category: None,
                chrome: None,
                slot: UiSlot::Center,
                order: 0,
                root,
                components: Vec::new(),
            },
        };
        let mut elements = Vec::new();
        collect_surface_elements(&surface, &ActionOrigin::Local, &mut elements);
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].id, "local:node-a");
        assert_eq!(elements[0].kind, "graph_node");
        assert_eq!(elements[0].label, "plugin-a");
        assert_eq!(elements[0].action, "admin.select");
    }

    #[test]
    fn collects_text_input_elements_with_value_and_change_action() {
        let root = UiNode::Column {
            id: "root".into(),
            gap: None,
            children: vec![
                UiNode::Button {
                    id: "go".into(),
                    label: "Go".into(),
                    action: "query.submit".into(),
                    payload: None,
                    tone: UiTone::Neutral,
                    selected: false,
                    disabled: false,
                    compact: false,
                },
                UiNode::TextInput {
                    id: "q".into(),
                    label: Some("Query".into()),
                    placeholder: Some("Type here".into()),
                    value: Some("draft".into()),
                    action: "query.submit".into(),
                    change_action: Some("query.change".into()),
                    escape_action: None,
                    image_paste_action: None,
                    live_change: false,
                    payload: Some(json!({"scope": "all"})),
                    disabled: false,
                    autofocus: false,
                },
                UiNode::TextInput {
                    id: "locked".into(),
                    label: None,
                    placeholder: Some("Disabled field".into()),
                    value: None,
                    action: "locked.submit".into(),
                    change_action: None,
                    escape_action: None,
                    image_paste_action: None,
                    live_change: false,
                    payload: None,
                    disabled: true,
                    autofocus: false,
                },
            ],
        };
        let surface = UiSurface {
            owner: "ui-demo".into(),
            seq: 7,
            contribution: UiContribution {
                protocol: UI_PROTOCOL_VERSION,
                surface_id: "demo.panel".into(),
                title: None,
                window: "main".into(),
                category: None,
                chrome: None,
                slot: UiSlot::Center,
                order: 0,
                root,
                components: Vec::new(),
            },
        };
        let origin = ActionOrigin::Remote {
            owner: "ui-demo".into(),
            surface_id: "demo.panel".into(),
            seq: 7,
        };
        let mut elements = Vec::new();
        collect_surface_elements(&surface, &origin, &mut elements);
        assert_eq!(elements.len(), 3);

        // Existing button nodes keep the new optional fields absent.
        let button = &elements[0];
        assert_eq!(button.kind, "button");
        assert_eq!(button.value, None);
        assert_eq!(button.change_action, None);
        assert_eq!(button.editable, None);
        let button_json = serde_json::to_value(button).unwrap();
        let object = button_json.as_object().unwrap();
        assert!(!object.contains_key("value"));
        assert!(!object.contains_key("change_action"));
        assert!(!object.contains_key("editable"));

        let input = &elements[1];
        assert_eq!(input.id, "remote:ui-demo/demo.panel:q");
        assert_eq!(input.node_id, "q");
        assert_eq!(input.kind, "text_input");
        assert_eq!(input.label, "Query");
        assert_eq!(input.action, "query.submit");
        assert_eq!(input.value.as_deref(), Some("draft"));
        assert_eq!(input.change_action.as_deref(), Some("query.change"));
        assert_eq!(input.editable, Some(true));
        assert_eq!(input.disabled, false);
        assert_eq!(input.seq, Some(7));
        assert_eq!(input.depth, None);

        let locked = &elements[2];
        assert_eq!(locked.label, "Disabled field");
        assert_eq!(locked.disabled, true);
        assert_eq!(locked.editable, Some(false));
        assert_eq!(locked.value, None);
        assert_eq!(locked.change_action, None);

        // Round-trip old payloads without the new fields still works.
        let legacy = serde_json::from_value::<InteractiveElement>(json!({
            "id": "local:go",
            "node_id": "go",
            "kind": "button",
            "label": "Go",
            "action": "admin.refresh",
            "selected": false,
            "disabled": false,
            "origin": "local",
            "slot": "left",
            "order": 0
        }))
        .unwrap();
        assert_eq!(legacy.value, None);
        assert_eq!(legacy.change_action, None);
        assert_eq!(legacy.editable, None);
    }

    #[test]
    fn collects_media_and_overlay_elements_and_overlay_children() {
        let root = UiNode::Column {
            id: "root".into(),
            gap: None,
            children: vec![
                UiNode::Image {
                    id: "pic".into(),
                    src: "data:image/png;base64,".into(),
                    alt: Some("Diagram".into()),
                    fit: clevis_ui::UiImageFit::Contain,
                    width: None,
                    height: None,
                    action: Some("media.open".into()),
                    payload: Some(json!({"kind": "png"})),
                },
                UiNode::Svg {
                    id: "vector".into(),
                    src: "data:image/svg+xml;base64,".into(),
                    alt: None,
                    fit: clevis_ui::UiImageFit::Cover,
                    width: None,
                    height: None,
                    action: Some("media.svg".into()),
                    payload: Some(json!({"kind": "svg"})),
                },
                UiNode::Overlay {
                    id: "layer".into(),
                    x: None,
                    y: None,
                    width: 100,
                    height: 50,
                    anchor: clevis_ui::UiAnchor::TopLeft,
                    z: 1,
                    scale: None,
                    opacity: None,
                    action: Some("overlay.open".into()),
                    payload: Some(json!({"layer": 1})),
                    animation: None,
                    motion: None,
                    follow: None,
                    dismiss_action: None,
                    backdrop: None,
                    children: vec![UiNode::Button {
                        id: "inside".into(),
                        label: "Inside".into(),
                        action: "layer.inside".into(),
                        payload: Some(json!({"inner": true})),
                        tone: UiTone::Info,
                        selected: false,
                        disabled: false,
                        compact: false,
                    }],
                },
                UiNode::Image {
                    id: "decor".into(),
                    src: "data:image/png;base64,".into(),
                    alt: None,
                    fit: clevis_ui::UiImageFit::Fill,
                    width: None,
                    height: None,
                    action: None,
                    payload: None,
                },
                UiNode::Svg {
                    id: "decor-svg".into(),
                    src: "data:image/svg+xml;base64,".into(),
                    alt: Some("Just decoration".into()),
                    fit: clevis_ui::UiImageFit::Contain,
                    width: None,
                    height: None,
                    action: None,
                    payload: None,
                },
            ],
        };
        let surface = UiSurface {
            owner: "ui-demo".into(),
            seq: 9,
            contribution: UiContribution {
                protocol: UI_PROTOCOL_VERSION,
                surface_id: "demo.panel".into(),
                title: None,
                window: "main".into(),
                category: None,
                chrome: None,
                slot: UiSlot::Center,
                order: 0,
                root,
                components: Vec::new(),
            },
        };
        let origin = ActionOrigin::Remote {
            owner: "ui-demo".into(),
            surface_id: "demo.panel".into(),
            seq: 9,
        };
        let mut elements = Vec::new();
        collect_surface_elements(&surface, &origin, &mut elements);
        assert_eq!(elements.len(), 4);

        let image = &elements[0];
        assert_eq!(image.id, "remote:ui-demo/demo.panel:pic");
        assert_eq!(image.node_id, "pic");
        assert_eq!(image.kind, "image");
        assert_eq!(image.label, "Diagram");
        assert_eq!(image.action, "media.open");
        assert_eq!(image.payload, Some(json!({"kind": "png"})));
        assert!(!image.selected);
        assert!(!image.disabled);
        assert_eq!(image.depth, None);
        assert_eq!(image.value, None);
        assert_eq!(image.change_action, None);
        assert_eq!(image.editable, None);

        let svg = &elements[1];
        assert_eq!(svg.id, "remote:ui-demo/demo.panel:vector");
        assert_eq!(svg.kind, "svg");
        // Missing alt falls back to the node id.
        assert_eq!(svg.label, "vector");
        assert_eq!(svg.action, "media.svg");
        assert_eq!(svg.payload, Some(json!({"kind": "svg"})));

        let overlay = &elements[2];
        assert_eq!(overlay.id, "remote:ui-demo/demo.panel:layer");
        assert_eq!(overlay.kind, "overlay");
        assert_eq!(overlay.label, "layer");
        assert_eq!(overlay.action, "overlay.open");
        assert_eq!(overlay.payload, Some(json!({"layer": 1})));

        let child = &elements[3];
        assert_eq!(child.id, "remote:ui-demo/demo.panel:inside");
        assert_eq!(child.node_id, "inside");
        assert_eq!(child.kind, "button");
        assert_eq!(child.label, "Inside");
        assert_eq!(child.action, "layer.inside");
        assert_eq!(child.payload, Some(json!({"inner": true})));

        // Action-less images and SVGs are not interactive elements.
        assert!(elements.iter().all(|element| element.node_id != "decor"));
        assert!(elements
            .iter()
            .all(|element| element.node_id != "decor-svg"));
    }

    #[test]
    fn element_key_for_matches_walk_keys() {
        assert_eq!(element_key_for(&ActionOrigin::Local, "node"), "local:node");
        let remote = ActionOrigin::Remote {
            owner: "plugin-a".into(),
            surface_id: "panel".into(),
            seq: 4,
        };
        assert_eq!(
            element_key_for(&remote, "node"),
            "remote:plugin-a/panel:node"
        );
        assert_eq!(
            element_key_for(&remote, "node"),
            element_key("remote", Some("plugin-a"), Some("panel"), "node")
        );
    }

    #[test]
    fn text_input_error_codes_and_messages() {
        assert_eq!(
            TextInputError::NotFound("a".into()).code(),
            "ELEMENT_NOT_FOUND"
        );
        assert_eq!(
            TextInputError::NotEditable("a".into()).code(),
            "ELEMENT_NOT_EDITABLE"
        );
        assert_eq!(
            TextInputError::Disabled("a".into()).code(),
            "ELEMENT_DISABLED"
        );
        assert_eq!(
            TextInputError::Unsupported("a".into()).code(),
            "UNSUPPORTED"
        );
        assert_eq!(TextInputError::Rejected("a".into()).code(), "BAD_REQUEST");
        assert_eq!(TextInputError::Timeout("a".into()).code(), "TIMEOUT");
        assert_eq!(TextInputError::NotRunning("a".into()).code(), "UNAVAILABLE");
        assert_eq!(TextInputError::NotFound("a".into()).message(), "a");
        assert_eq!(
            TextInputError::Rejected("bad".into()).to_string(),
            "BAD_REQUEST: bad"
        );
    }
}
