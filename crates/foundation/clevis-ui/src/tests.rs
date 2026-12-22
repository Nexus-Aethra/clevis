use crate::*;
use serde_json::json;

fn button(id: &str, action: &str) -> UiNode {
    UiNode::Button {
        id: id.into(),
        label: "Run".into(),
        action: action.into(),
        payload: Some(json!({"plugin_id": "plugin-a"})),
        tone: UiTone::Info,
        selected: false,
        disabled: false,
        compact: false,
    }
}

fn contribution(slot: UiSlot, children: Vec<UiNode>) -> UiContribution {
    UiContribution {
        protocol: UI_PROTOCOL_VERSION,
        surface_id: "panel".into(),
        title: Some("Panel".into()),
        window: "main".into(),
        category: None,
        slot,
        order: 0,
        root: UiNode::Panel {
            id: "root".into(),
            title: Some("Root".into()),
            tone: None,
            grow: false,
            children,
        },
    }
}

#[test]
fn contribution_round_trips_and_rejects_unknown_fields() {
    let doc = contribution(
        UiSlot::Right,
        vec![UiNode::Text {
            id: "hello".into(),
            text: "hello\nworld".into(),
            style: UiTextStyle::Small,
        }],
    );
    validate_contribution(&doc).unwrap();
    let encoded = serde_json::to_vec(&doc).unwrap();
    let decoded: UiContribution = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(decoded, doc);

    let mut raw = serde_json::to_value(&doc).unwrap();
    raw["owner"] = json!("plugin-b");
    let error = serde_json::from_value::<UiContribution>(raw).unwrap_err();
    assert!(error.to_string().contains("unknown field"));
}

#[test]
fn duplicate_node_ids_and_bad_actions_are_rejected() {
    let mut doc = contribution(
        UiSlot::Center,
        vec![button("same", "ok"), button("same", "ok")],
    );
    assert!(validate_contribution(&doc)
        .unwrap_err()
        .contains("duplicate node id"));
    doc.root = UiNode::Column {
        id: "root".into(),
        gap: None,
        children: vec![button("btn", "bad action!")],
    };
    assert!(validate_contribution(&doc)
        .unwrap_err()
        .contains("button action"));
}

#[test]
fn validates_control_characters_and_limits() {
    let doc = contribution(
        UiSlot::Top,
        vec![UiNode::Text {
            id: "bad".into(),
            text: "x\u{0007}".into(),
            style: UiTextStyle::Body,
        }],
    );
    assert!(validate_contribution(&doc)
        .unwrap_err()
        .contains("control character"));

    let mut deep = UiNode::Text {
        id: "leaf".into(),
        text: "x".into(),
        style: UiTextStyle::Body,
    };
    for index in 0..(MAX_NODE_DEPTH + 2) {
        deep = UiNode::Column {
            id: format!("n{index}"),
            gap: None,
            children: vec![deep],
        };
    }
    let doc = UiContribution {
        root: deep,
        ..contribution(UiSlot::Center, Vec::new())
    };
    assert!(validate_contribution(&doc)
        .unwrap_err()
        .contains("max depth"));
}

#[test]
fn finds_actions_but_not_non_actionable_nodes() {
    let doc = contribution(
        UiSlot::Center,
        vec![
            UiNode::Text {
                id: "label".into(),
                text: "hi".into(),
                style: UiTextStyle::Body,
            },
            button("go", "plugin.reload"),
            UiNode::ListItem {
                id: "item".into(),
                title: "nexusdb".into(),
                subtitle: Some("/system/nexusdb".into()),
                badge: Some("accepting".into()),
                badge_tone: UiTone::Success,
                icon: Some(UiIcon::FolderOpen),
                action: "admin.select".into(),
                payload: Some(json!({"plugin_id": "nexusdb"})),
                selected: true,
                disabled: false,
                depth: Some(1),
            },
        ],
    );
    validate_contribution(&doc).unwrap();
    assert_eq!(
        doc.root
            .find_action("go")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("plugin.reload", Some(json!({"plugin_id": "plugin-a"}))))
    );
    assert_eq!(
        doc.root
            .find_action("item")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("admin.select", Some(json!({"plugin_id": "nexusdb"}))))
    );
    assert!(doc.root.find_action("label").is_none());
    assert!(doc.root.find_action("missing").is_none());
}

#[test]
fn validates_grids_gaps_and_list_items() {
    let doc = contribution(
        UiSlot::Center,
        vec![UiNode::Grid {
            id: "grid".into(),
            columns: 2,
            children: vec![UiNode::Row {
                id: "row".into(),
                gap: Some(1),
                children: vec![UiNode::Spacer {
                    id: "grow".into(),
                    size: None,
                    grow: true,
                }],
            }],
        }],
    );
    validate_contribution(&doc).unwrap();

    let bad_columns = contribution(
        UiSlot::Center,
        vec![UiNode::Grid {
            id: "grid".into(),
            columns: 5,
            children: Vec::new(),
        }],
    );
    assert!(validate_contribution(&bad_columns)
        .unwrap_err()
        .contains("grid columns"));

    let bad_gap = contribution(
        UiSlot::Center,
        vec![UiNode::Column {
            id: "col".into(),
            gap: Some(13),
            children: Vec::new(),
        }],
    );
    assert!(validate_contribution(&bad_gap).unwrap_err().contains("gap"));

    let bad_item = contribution(
        UiSlot::Left,
        vec![UiNode::ListItem {
            id: "item".into(),
            title: String::new(),
            subtitle: None,
            badge: Some("x".into()),
            badge_tone: UiTone::Neutral,
            icon: None,
            action: "select".into(),
            payload: None,
            selected: false,
            disabled: false,
            depth: None,
        }],
    );
    assert!(validate_contribution(&bad_item)
        .unwrap_err()
        .contains("list item title"));

    let bad_depth = contribution(
        UiSlot::Left,
        vec![UiNode::ListItem {
            id: "item".into(),
            title: "deep".into(),
            subtitle: None,
            badge: None,
            badge_tone: UiTone::Neutral,
            icon: None,
            action: "select".into(),
            payload: None,
            selected: false,
            disabled: false,
            depth: Some(9),
        }],
    );
    assert!(validate_contribution(&bad_depth)
        .unwrap_err()
        .contains("list item depth"));
}

#[test]
fn validates_graph_nodes_edges_and_actions() {
    let graph = || UiNode::Graph {
        id: "graph".into(),
        nodes: vec![
            UiGraphNode {
                id: "provider".into(),
                label: "plugin-b".into(),
                subtitle: Some("/demo/b".into()),
                badge: Some("accepting".into()),
                badge_tone: UiTone::Success,
                action: "admin.select".into(),
                payload: Some(json!({"plugin_id": "plugin-b"})),
                selected: false,
                disabled: false,
            },
            UiGraphNode {
                id: "consumer".into(),
                label: "plugin-a".into(),
                subtitle: Some("/demo/a".into()),
                badge: None,
                badge_tone: UiTone::Neutral,
                action: "admin.select".into(),
                payload: Some(json!({"plugin_id": "plugin-a"})),
                selected: false,
                disabled: false,
            },
        ],
        edges: vec![UiGraphEdge {
            from: "consumer".into(),
            to: "provider".into(),
            label: Some("/demo/b".into()),
        }],
    };
    let doc = contribution(UiSlot::Center, vec![graph()]);
    validate_contribution(&doc).unwrap();
    assert_eq!(
        doc.root
            .find_action("consumer")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("admin.select", Some(json!({"plugin_id": "plugin-a"}))))
    );

    let bad_edge = contribution(
        UiSlot::Center,
        vec![UiNode::Graph {
            id: "graph".into(),
            nodes: Vec::new(),
            edges: vec![UiGraphEdge {
                from: "a".into(),
                to: "b".into(),
                label: None,
            }],
        }],
    );
    assert!(validate_contribution(&bad_edge)
        .unwrap_err()
        .contains("unknown node"));

    let self_loop = contribution(
        UiSlot::Center,
        vec![UiNode::Graph {
            id: "graph".into(),
            nodes: vec![UiGraphNode {
                id: "only".into(),
                label: "only".into(),
                subtitle: None,
                badge: None,
                badge_tone: UiTone::Neutral,
                action: "admin.select".into(),
                payload: None,
                selected: false,
                disabled: false,
            }],
            edges: vec![UiGraphEdge {
                from: "only".into(),
                to: "only".into(),
                label: None,
            }],
        }],
    );
    assert!(validate_contribution(&self_loop)
        .unwrap_err()
        .contains("self-loop"));
}

#[test]
fn snapshot_ordering_is_deterministic() {
    let make = |owner: &str, slot: UiSlot, order: i32, surface_id: &str| UiSurface {
        owner: owner.into(),
        seq: 1,
        contribution: UiContribution {
            surface_id: surface_id.into(),
            slot,
            order,
            ..contribution(slot, Vec::new())
        },
    };
    let mut surfaces = vec![
        make("plugin-b", UiSlot::Right, 1, "b"),
        make("plugin-a", UiSlot::Left, 5, "a"),
        make("plugin-a", UiSlot::Center, 2, "c"),
        make("plugin-c", UiSlot::Center, 1, "d"),
    ];
    sort_surfaces(&mut surfaces);
    let ordered: Vec<(&str, &str)> = surfaces
        .iter()
        .map(|surface| (surface.contribution.slot.as_str(), surface.owner.as_str()))
        .collect();
    assert_eq!(
        ordered,
        vec![
            ("left", "plugin-a"),
            ("center", "plugin-c"),
            ("center", "plugin-a"),
            ("right", "plugin-b")
        ]
    );
}

#[test]
fn settings_category_is_optional_and_defaults_to_core() {
    let legacy = contribution(UiSlot::Center, Vec::new());
    assert_eq!(legacy.category, None);
    assert_eq!(legacy.category_or_default(), DEFAULT_SETTINGS_CATEGORY);
    let encoded = serde_json::to_value(&legacy).unwrap();
    assert!(encoded.get("category").is_none());
    validate_contribution(&legacy).unwrap();

    let legacy_json = json!({
        "protocol": 1,
        "surface_id": "legacy",
        "window": "settings",
        "slot": "center",
        "order": 0,
        "root": { "type": "text", "id": "legacy.text", "text": "hi" }
    });
    let decoded: UiContribution = serde_json::from_value(legacy_json).unwrap();
    assert_eq!(decoded.category, None);
    assert_eq!(decoded.category_or_default(), "core");
    validate_contribution(&decoded).unwrap();

    let mut categorized = legacy.clone();
    categorized.category = Some("plugins".into());
    validate_contribution(&categorized).unwrap();
    let encoded = serde_json::to_value(&categorized).unwrap();
    assert_eq!(encoded["category"], json!("plugins"));
    let decoded: UiContribution = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, categorized);
    assert_eq!(decoded.category_or_default(), "plugins");

    let mut invalid = legacy;
    invalid.category = Some("bad category".into());
    assert!(validate_contribution(&invalid)
        .unwrap_err()
        .contains("category"));
    invalid.category = Some(String::new());
    assert!(validate_contribution(&invalid)
        .unwrap_err()
        .contains("category"));
}

#[test]
fn snapshot_ordering_groups_settings_categories() {
    let make = |category: Option<&str>, owner: &str| UiSurface {
        owner: owner.into(),
        seq: 1,
        contribution: UiContribution {
            window: "settings".into(),
            category: category.map(str::to_string),
            surface_id: owner.into(),
            ..contribution(UiSlot::Center, Vec::new())
        },
    };
    let mut surfaces = vec![
        make(Some("zeta"), "z"),
        make(None, "legacy"),
        make(Some("alpha"), "a"),
        make(Some("core"), "explicit"),
    ];
    sort_surfaces(&mut surfaces);
    let ordered: Vec<&str> = surfaces
        .iter()
        .map(|surface| surface.owner.as_str())
        .collect();
    assert_eq!(ordered, vec!["a", "explicit", "legacy", "z"]);
}

#[test]
fn sync_request_supports_cursor_and_strict_requests() {
    let request: SyncRequest =
        serde_json::from_value(json!({"bridge_id": "abc", "since_seq": 3})).unwrap();
    assert_eq!(request.bridge_id.as_deref(), Some("abc"));
    assert_eq!(request.since_seq, Some(3));
    let empty: SyncRequest = serde_json::from_value(json!({})).unwrap();
    assert_eq!(empty.bridge_id, None);
    assert!(serde_json::from_value::<SyncRequest>(json!({"owner": "plugin-a"})).is_err());
}
