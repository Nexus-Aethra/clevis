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
                });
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

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_ui::{UiContribution, UiTextStyle, UiTone, UI_PROTOCOL_VERSION};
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
                slot: UiSlot::Right,
                order: 10,
                root,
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
                slot: UiSlot::Center,
                order: 0,
                root,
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
}
