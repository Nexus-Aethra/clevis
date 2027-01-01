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
        chrome: None,
        slot,
        order: 0,
        root: UiNode::Panel {
            id: "root".into(),
            title: Some("Root".into()),
            tone: None,
            grow: false,
            padding: None,
            max_width: None,
            align: None,
            elevated: false,
            children,
        },
        components: Vec::new(),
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
        components: Vec::new(),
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
            tone: UiTone::Danger,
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
                tone: UiTone::Neutral,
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
                tone: UiTone::Neutral,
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
            components: Vec::new(),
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
            components: Vec::new(),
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

fn text_input(id: &str, action: &str) -> UiNode {
    UiNode::TextInput {
        id: id.into(),
        label: Some("Query".into()),
        placeholder: Some("Type a query".into()),
        value: Some("initial".into()),
        action: action.into(),
        change_action: Some("query.change".into()),
        payload: Some(json!({"scope": "all"})),
        disabled: false,
        autofocus: false,
        escape_action: None,
        image_paste_action: None,
        live_change: false,
    }
}

#[test]
fn text_input_round_trips_validates_and_resolves_actions() {
    let doc = contribution(
        UiSlot::Center,
        vec![
            UiNode::Column {
                id: "col".into(),
                gap: Some(1),
                children: vec![text_input("q", "query.submit")],
            },
            button("go", "plugin.reload"),
        ],
    );
    validate_contribution(&doc).unwrap();

    let encoded = serde_json::to_value(&doc).unwrap();
    let input = &encoded["root"]["children"][0]["children"][0];
    assert_eq!(input["type"], json!("text_input"));
    assert_eq!(input["id"], json!("q"));
    assert_eq!(input["action"], json!("query.submit"));
    assert_eq!(input["change_action"], json!("query.change"));
    assert_eq!(input["payload"], json!({"scope": "all"}));
    assert_eq!(input["disabled"], json!(false));

    let decoded: UiContribution = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, doc);

    let payload = json!({"scope": "all"});
    assert_eq!(
        decoded.root.find_text_input("q"),
        Some(UiTextInputRef {
            action: "query.submit",
            change_action: Some("query.change"),
            payload: Some(&payload),
            value: Some("initial"),
        })
    );
    assert!(decoded.root.find_text_input("go").is_none());
    assert!(decoded.root.find_text_input("missing").is_none());
    assert_eq!(
        decoded
            .root
            .find_action("q")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("query.submit", Some(payload)))
    );
    assert_eq!(
        decoded
            .root
            .find_action("go")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("plugin.reload", Some(json!({"plugin_id": "plugin-a"}))))
    );
}

#[test]
fn minimal_text_input_passes_validation_and_defaults() {
    let node: UiNode =
        serde_json::from_value(json!({"type": "text_input", "id": "q", "action": "submit"}))
            .unwrap();
    assert_eq!(
        node,
        UiNode::TextInput {
            id: "q".into(),
            label: None,
            placeholder: None,
            value: None,
            action: "submit".into(),
            change_action: None,
            payload: None,
            disabled: false,
            autofocus: false,
            escape_action: None,
            image_paste_action: None,
            live_change: false,
        }
    );
    let doc = contribution(UiSlot::Center, vec![node]);
    validate_contribution(&doc).unwrap();

    let encoded = serde_json::to_value(&doc).unwrap();
    let input = &encoded["root"]["children"][0];
    assert_eq!(input["type"], json!("text_input"));
    assert!(input.get("label").is_none());
    assert!(input.get("placeholder").is_none());
    assert!(input.get("value").is_none());
    assert!(input.get("change_action").is_none());
    assert!(input.get("payload").is_none());
    assert!(doc.root.find_text_input("q").is_some());
    assert_eq!(
        doc.root
            .find_text_input("q")
            .map(|input| (input.action, input.change_action, input.value)),
        Some(("submit", None, None))
    );
}

#[test]
fn legacy_documents_without_text_input_are_compatible() {
    let legacy_json = json!({
        "protocol": 1,
        "surface_id": "legacy",
        "window": "main",
        "slot": "left",
        "order": 3,
        "root": {
            "type": "column",
            "id": "root",
            "gap": 1,
            "children": [
                {
                    "type": "button",
                    "id": "go",
                    "label": "Go",
                    "action": "go",
                    "payload": {"step": 1},
                    "tone": "info",
                    "selected": false,
                    "disabled": false,
                    "compact": false
                },
                {
                    "type": "list_item",
                    "id": "item",
                    "title": "Item",
                    "subtitle": null,
                    "badge": null,
                    "badge_tone": "neutral",
                    "icon": null,
                    "action": "select",
                    "payload": null,
                    "selected": false,
                    "disabled": false,
                    "depth": null
                }
            ]
        }
    });
    let decoded: UiContribution = serde_json::from_value(legacy_json).unwrap();
    validate_contribution(&decoded).unwrap();
    let encoded = serde_json::to_value(&decoded).unwrap();
    let expected = json!({
        "protocol": 1,
        "surface_id": "legacy",
        "title": null,
        "window": "main",
        "slot": "left",
        "order": 3,
        "root": {
            "type": "column",
            "id": "root",
            "gap": 1,
            "children": [
                {
                    "type": "button",
                    "id": "go",
                    "label": "Go",
                    "action": "go",
                    "payload": {"step": 1},
                    "tone": "info",
                    "selected": false,
                    "disabled": false,
                    "compact": false
                },
                {
                    "type": "list_item",
                    "id": "item",
                    "title": "Item",
                    "subtitle": null,
                    "badge": null,
                    "badge_tone": "neutral",
                    "icon": null,
                    "action": "select",
                    "payload": null,
                    "selected": false,
                    "disabled": false,
                    "depth": null
                }
            ]
        }
    });
    assert_eq!(encoded, expected);
    let redecoded: UiContribution = serde_json::from_value(encoded).unwrap();
    assert_eq!(redecoded, decoded);
    assert_eq!(
        decoded
            .root
            .find_action("go")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("go", Some(json!({"step": 1}))))
    );
    assert_eq!(
        decoded
            .root
            .find_action("item")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("select", None))
    );
    assert!(decoded.root.find_text_input("go").is_none());
}

#[test]
fn text_input_rejects_unknown_fields() {
    let raw = json!({"type": "text_input", "id": "q", "action": "submit", "bogus": 1});
    let error = serde_json::from_value::<UiNode>(raw).unwrap_err();
    assert!(error.to_string().contains("unknown field"));

    let raw = json!({
        "type": "text_input",
        "id": "q",
        "action": "submit",
        "placeholder": "hint",
        "extra": true
    });
    let error = serde_json::from_value::<UiNode>(raw).unwrap_err();
    assert!(error.to_string().contains("unknown field"));
}

#[test]
fn validates_text_input_fields_and_errors() {
    // Multiple text inputs in one contribution must also pass.
    let doc = contribution(UiSlot::Center, vec![text_input("q", "query.submit")]);
    validate_contribution(&doc).unwrap();

    let with_input = |node: UiNode| contribution(UiSlot::Center, vec![node]);

    let mut empty_label = text_input("q", "query.submit");
    if let UiNode::TextInput { label, .. } = &mut empty_label {
        *label = Some(String::new());
    }
    assert!(validate_contribution(&with_input(empty_label))
        .unwrap_err()
        .contains("text input label"));

    let mut bad_label = text_input("q", "query.submit");
    if let UiNode::TextInput { label, .. } = &mut bad_label {
        *label = Some("x".repeat(161));
    }
    assert!(validate_contribution(&with_input(bad_label))
        .unwrap_err()
        .contains("text input label"));

    let mut empty_placeholder = text_input("q", "query.submit");
    if let UiNode::TextInput { placeholder, .. } = &mut empty_placeholder {
        *placeholder = Some(String::new());
    }
    assert!(validate_contribution(&with_input(empty_placeholder))
        .unwrap_err()
        .contains("text input placeholder"));

    let mut long_placeholder = text_input("q", "query.submit");
    if let UiNode::TextInput { placeholder, .. } = &mut long_placeholder {
        *placeholder = Some("p".repeat(241));
    }
    assert!(validate_contribution(&with_input(long_placeholder))
        .unwrap_err()
        .contains("text input placeholder"));

    let bad_action = text_input("q", "bad action!");
    assert!(validate_contribution(&with_input(bad_action))
        .unwrap_err()
        .contains("text input action"));

    let mut bad_change_action = text_input("q", "query.submit");
    if let UiNode::TextInput { change_action, .. } = &mut bad_change_action {
        *change_action = Some("bad change!".into());
    }
    assert!(validate_contribution(&with_input(bad_change_action))
        .unwrap_err()
        .contains("text input change action"));

    let mut bad_payload = text_input("q", "query.submit");
    if let UiNode::TextInput { payload, .. } = &mut bad_payload {
        *payload = Some(json!({"blob": "x".repeat(MAX_ACTION_PAYLOAD_BYTES + 1)}));
    }
    assert!(validate_contribution(&with_input(bad_payload))
        .unwrap_err()
        .contains("text input payload"));

    for bad_value in ["line\nbreak", "tab\there", "nul\0byte", "bell\u{0007}"] {
        let mut node = text_input("q", "query.submit");
        if let UiNode::TextInput { value, .. } = &mut node {
            *value = Some(bad_value.into());
        }
        let error = validate_contribution(&with_input(node)).unwrap_err();
        assert!(error.contains("text input value"));
        assert!(error.contains("control character"));
    }

    let mut overlong = text_input("q", "query.submit");
    if let UiNode::TextInput { value, .. } = &mut overlong {
        *value = Some("x".repeat(MAX_INPUT_VALUE_BYTES + 1));
    }
    assert!(validate_contribution(&with_input(overlong))
        .unwrap_err()
        .contains("text input value"));

    let duplicate = contribution(
        UiSlot::Center,
        vec![text_input("same", "query.submit"), button("same", "go")],
    );
    assert!(validate_contribution(&duplicate)
        .unwrap_err()
        .contains("duplicate node id"));

    let mut bad_id = text_input("bad id!", "query.submit");
    if let UiNode::TextInput { id, .. } = &mut bad_id {
        *id = "bad id!".into();
    }
    assert!(validate_contribution(&with_input(bad_id))
        .unwrap_err()
        .contains("node id"));
}

#[test]
fn live_change_requires_change_action() {
    let mut input = text_input("q", "query.submit");
    if let UiNode::TextInput {
        live_change,
        change_action,
        ..
    } = &mut input
    {
        *live_change = true;
        *change_action = None;
    }
    let error =
        validate_contribution(&contribution(UiSlot::Center, vec![input.clone()])).unwrap_err();
    assert!(error.contains("live_change"), "{error}");
    assert!(error.contains("change_action"), "{error}");
    assert!(error.contains("q"), "{error}");

    // live_change with a declared change_action is valid.
    if let UiNode::TextInput {
        live_change,
        change_action,
        ..
    } = &mut input
    {
        *live_change = true;
        *change_action = Some("query.change".into());
    }
    validate_contribution(&contribution(UiSlot::Center, vec![input])).unwrap();

    // live_change=false without change_action stays valid (submit-only input).
    let mut submit_only = text_input("q2", "query.submit");
    if let UiNode::TextInput {
        live_change,
        change_action,
        ..
    } = &mut submit_only
    {
        *live_change = false;
        *change_action = None;
    }
    validate_contribution(&contribution(UiSlot::Center, vec![submit_only])).unwrap();
}

#[test]
fn validate_text_input_value_checks_size_and_control_characters() {
    validate_text_input_value("").unwrap();
    assert!(validate_text_input_value("hello\tnot allowed")
        .unwrap_err()
        .contains("control character"));
    validate_text_input_value(&"a".repeat(MAX_INPUT_VALUE_BYTES)).unwrap();
    let too_long = "a".repeat(MAX_INPUT_VALUE_BYTES + 1);
    let error = validate_text_input_value(&too_long).unwrap_err();
    assert!(error.contains("text input value"));
    assert!(error.contains(&MAX_INPUT_VALUE_BYTES.to_string()));
    for bad in ["\n", "\t", "\r", "\0", "\u{0007}"] {
        let error = validate_text_input_value(&format!("x{bad}y")).unwrap_err();
        assert!(error.contains("text input value"));
        assert!(error.contains("control character"));
    }
}

#[test]
fn nested_text_input_ids_are_discoverable() {
    let doc = contribution(
        UiSlot::Center,
        vec![UiNode::Panel {
            id: "nested".into(),
            title: None,
            tone: None,
            grow: false,
            padding: None,
            max_width: None,
            align: None,
            elevated: false,
            children: vec![UiNode::Row {
                id: "row".into(),
                gap: None,
                children: vec![UiNode::Grid {
                    id: "grid".into(),
                    columns: 1,
                    children: vec![
                        text_input("deep.input", "search.run"),
                        button("deep.button", "search.clear"),
                    ],
                }],
            }],
        }],
    );
    validate_contribution(&doc).unwrap();
    let input = doc.root.find_text_input("deep.input").unwrap();
    assert_eq!(input.action, "search.run");
    assert_eq!(input.change_action, Some("query.change"));
    assert_eq!(input.value, Some("initial"));
    assert_eq!(
        doc.root
            .find_action("deep.input")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("search.run", Some(json!({"scope": "all"}))))
    );
    assert_eq!(
        doc.root
            .find_action("deep.button")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("search.clear", Some(json!({"plugin_id": "plugin-a"}))))
    );
    // Container ids are not text inputs or actions.
    assert!(doc.root.find_text_input("grid").is_none());
    assert!(doc.root.find_action("grid").is_none());
}

fn test_crc32(chunk_type: &[u8], data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in chunk_type.iter().chain(data.iter()) {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn build_png(width: u32, height: u32, idat_len: usize) -> Vec<u8> {
    fn push_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(chunk_type);
        out.extend_from_slice(data);
        out.extend_from_slice(&test_crc32(chunk_type, data).to_be_bytes());
    }
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    push_chunk(&mut png, b"IHDR", &ihdr);
    push_chunk(&mut png, b"IDAT", &vec![0u8; idat_len]);
    push_chunk(&mut png, b"IEND", &[]);
    png
}

fn sample_png_uri() -> String {
    png_data_uri(&build_png(1, 1, 4))
}

fn sample_svg_uri() -> String {
    svg_data_uri(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#334155"/></svg>"##)
}

fn image_node(id: &str) -> UiNode {
    UiNode::Image {
        id: id.into(),
        src: sample_png_uri(),
        alt: Some("preview".into()),
        fit: UiImageFit::Cover,
        width: Some(64),
        height: Some(32),
        action: Some("media.open".into()),
        payload: Some(json!({"kind": "png"})),
    }
}

fn svg_node(id: &str) -> UiNode {
    UiNode::Svg {
        id: id.into(),
        src: sample_svg_uri(),
        alt: Some("glyph".into()),
        fit: UiImageFit::Fill,
        width: Some(48),
        height: None,
        action: Some("svg.open".into()),
        payload: Some(json!({"kind": "svg"})),
    }
}

fn overlay_node(id: &str, children: Vec<UiNode>) -> UiNode {
    UiNode::Overlay {
        id: id.into(),
        x: Some(-100),
        y: Some(200),
        width: 320,
        height: 180,
        anchor: UiAnchor::BottomRight,
        z: 10,
        scale: Some(1.5),
        opacity: Some(0.75),
        action: Some("overlay.click".into()),
        payload: Some(json!({"slot": 1})),
        animation: Some(UiAnimation {
            duration_ms: 240,
            easing: UiEasing::EaseInOut,
        }),
        follow: None,
        dismiss_action: None,
        backdrop: None,
        motion: Some(UiMotion {
            dx: 4,
            dy: -6,
            scale_delta: Some(0.25),
            duration_ms: 1200,
            easing: UiEasing::Linear,
        }),
        children,
    }
}

#[test]
fn legacy_documents_omit_chrome_and_new_fields() {
    let legacy_json = json!({
        "protocol": 1,
        "surface_id": "legacy",
        "window": "main",
        "slot": "center",
        "order": 0,
        "root": { "type": "text", "id": "legacy.text", "text": "hi" }
    });
    let decoded: UiContribution = serde_json::from_value(legacy_json).unwrap();
    assert_eq!(decoded.chrome, None);
    validate_contribution(&decoded).unwrap();
    let encoded = serde_json::to_value(&decoded).unwrap();
    assert!(encoded.get("chrome").is_none());
    let redecoded: UiContribution = serde_json::from_value(encoded).unwrap();
    assert_eq!(redecoded, decoded);

    let mut with_chrome = decoded.clone();
    with_chrome.chrome = Some(UiChrome::Plain);
    validate_contribution(&with_chrome).unwrap();
    let encoded = serde_json::to_value(&with_chrome).unwrap();
    assert_eq!(encoded["chrome"], json!("plain"));
    let decoded_plain: UiContribution = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded_plain.chrome, Some(UiChrome::Plain));
    assert_eq!(decoded_plain, with_chrome);

    let mut invalid = serde_json::to_value(&decoded).unwrap();
    invalid["chrome"] = json!("fancy");
    assert!(serde_json::from_value::<UiContribution>(invalid).is_err());
}

#[test]
fn image_and_svg_nodes_validate_and_round_trip() {
    let doc = UiContribution {
        chrome: Some(UiChrome::Plain),
        components: Vec::new(),
        ..contribution(UiSlot::Center, vec![image_node("pic"), svg_node("glyph")])
    };
    validate_contribution(&doc).unwrap();

    let encoded = serde_json::to_value(&doc).unwrap();
    let image = &encoded["root"]["children"][0];
    assert_eq!(image["type"], json!("image"));
    assert_eq!(image["fit"], json!("cover"));
    assert_eq!(image["alt"], json!("preview"));
    assert_eq!(image["width"], json!(64));
    assert_eq!(image["height"], json!(32));
    assert_eq!(image["action"], json!("media.open"));
    assert_eq!(image["payload"], json!({"kind": "png"}));
    let svg = &encoded["root"]["children"][1];
    assert_eq!(svg["type"], json!("svg"));
    assert_eq!(svg["fit"], json!("fill"));
    assert!(svg.get("height").is_none());

    let decoded: UiContribution = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, doc);

    let minimal: UiNode = serde_json::from_value(json!({
        "type": "image",
        "id": "tiny",
        "src": sample_png_uri()
    }))
    .unwrap();
    assert_eq!(
        minimal,
        UiNode::Image {
            id: "tiny".into(),
            src: sample_png_uri(),
            alt: None,
            fit: UiImageFit::Contain,
            width: None,
            height: None,
            action: None,
            payload: None,
        }
    );
    let encoded_minimal = serde_json::to_value(&minimal).unwrap();
    assert_eq!(encoded_minimal["fit"], json!("contain"));
    for omitted in ["alt", "width", "height", "action", "payload"] {
        assert!(
            encoded_minimal.get(omitted).is_none(),
            "{omitted} was serialized"
        );
    }
    validate_contribution(&contribution(UiSlot::Center, vec![minimal])).unwrap();
}

#[test]
fn media_nodes_reject_invalid_sources_and_fields() {
    let with_node = |node: UiNode| contribution(UiSlot::Center, vec![node]);

    let bad_image = |src: &str| UiNode::Image {
        id: "pic".into(),
        src: src.into(),
        alt: None,
        fit: UiImageFit::Contain,
        width: None,
        height: None,
        action: None,
        payload: None,
    };
    for bad_src in [
        "http://example.com/a.png",
        "https://example.com/a.png",
        "file:///etc/passwd",
        "/etc/passwd",
        "relative/a.png",
        "data:image/jpeg;base64,AAAA",
        "data:image/png;base64,AAAA",
        "data:image/png;base64,not base64!!",
        "data:image/png;base64, Zg==",
        "data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=",
    ] {
        let error = validate_contribution(&with_node(bad_image(bad_src))).unwrap_err();
        assert!(
            error.contains("image node pic"),
            "unexpected error: {error}"
        );
    }

    // Oversized data URI.
    let too_long = format!(
        "data:image/png;base64,{}",
        "A".repeat(MAX_MEDIA_DATA_URI_BYTES)
    );
    let error = validate_contribution(&with_node(bad_image(&too_long))).unwrap_err();
    assert!(error.contains("image node pic"));
    assert!(error.contains("exceeds"));

    // Corrupted PNG payloads.
    let valid_png = build_png(1, 1, 4);
    let mut bad_signature = valid_png.clone();
    bad_signature[1] = b'X';
    let mut bad_crc = valid_png.clone();
    let last = bad_crc.len();
    bad_crc[last - 1] ^= 0xFF;
    let without_iend = valid_png[..valid_png.len() - 12].to_vec();
    let oversized_dims = build_png(MAX_MEDIA_DIMENSION + 1, 1, 4);
    for corrupt in [bad_signature, bad_crc, without_iend, oversized_dims] {
        let uri = png_data_uri(&corrupt);
        let error = validate_contribution(&with_node(bad_image(&uri))).unwrap_err();
        assert!(
            error.contains("image node pic"),
            "unexpected error: {error}"
        );
    }

    // SVG kind must reject PNG data and unsafe SVG content.
    let png_in_svg = UiNode::Svg {
        id: "svg".into(),
        src: sample_png_uri(),
        alt: None,
        fit: UiImageFit::Contain,
        width: None,
        height: None,
        action: None,
        payload: None,
    };
    assert!(validate_contribution(&with_node(png_in_svg))
        .unwrap_err()
        .contains("svg node svg"));
    for bad_svg in [
        r#"<svg><script>alert(1)</script></svg>"#,
        r#"<svg onload="alert(1)"></svg>"#,
        r#"<svg><a href="javascript:alert(1)">x</a></svg>"#,
        r#"<svg><a href="https://example.com/x">x</a></svg>"#,
        r#"<!DOCTYPE svg><svg></svg>"#,
        r##"<svg><image href="#a"/></svg>"##,
        r#"<svg><rect fill="url(http://evil/x)"/></svg>"#,
    ] {
        let uri = svg_data_uri(bad_svg.as_bytes());
        let node = UiNode::Svg {
            id: "svg".into(),
            src: uri,
            alt: None,
            fit: UiImageFit::Contain,
            width: None,
            height: None,
            action: None,
            payload: None,
        };
        let error = validate_contribution(&with_node(node)).unwrap_err();
        assert!(error.contains("svg node svg"), "unexpected error: {error}");
    }

    // Field constraints on image/svg nodes.
    let mut node = image_node("pic");
    if let UiNode::Image { alt, .. } = &mut node {
        *alt = Some(String::new());
    }
    assert!(validate_contribution(&with_node(node))
        .unwrap_err()
        .contains("alt"));

    let mut node = image_node("pic");
    if let UiNode::Image { alt, .. } = &mut node {
        *alt = Some("line\nbreak".into());
    }
    assert!(validate_contribution(&with_node(node))
        .unwrap_err()
        .contains("control character"));

    let mut node = image_node("pic");
    if let UiNode::Image { alt, .. } = &mut node {
        *alt = Some("a".repeat(241));
    }
    assert!(validate_contribution(&with_node(node))
        .unwrap_err()
        .contains("alt"));

    for (width, height) in [
        (Some(0), Some(32)),
        (Some(MAX_OVERLAY_SIZE + 1), None),
        (None, Some(0)),
    ] {
        let mut node = image_node("pic");
        if let UiNode::Image {
            width: w,
            height: h,
            ..
        } = &mut node
        {
            *w = width;
            *h = height;
        }
        assert!(validate_contribution(&with_node(node))
            .unwrap_err()
            .contains("image node pic"));
    }

    let mut node = image_node("pic");
    if let UiNode::Image { action, .. } = &mut node {
        *action = Some("bad action!".into());
    }
    assert!(validate_contribution(&with_node(node))
        .unwrap_err()
        .contains("image action"));

    let mut node = image_node("pic");
    if let UiNode::Image { payload, .. } = &mut node {
        *payload = Some(json!({"blob": "x".repeat(MAX_ACTION_PAYLOAD_BYTES + 1)}));
    }
    assert!(validate_contribution(&with_node(node))
        .unwrap_err()
        .contains("image payload"));

    // Media src bytes are not counted toward the text budget.
    let large_png = png_data_uri(&build_png(1, 1, 90 * 1024));
    assert!(large_png.len() > MAX_TEXT_BYTES);
    let large_image = UiNode::Image {
        id: "large".into(),
        src: large_png,
        alt: None,
        fit: UiImageFit::Contain,
        width: None,
        height: None,
        action: None,
        payload: None,
    };
    validate_contribution(&with_node(large_image)).unwrap();
}

#[test]
fn overlay_backdrop_is_optional_and_validated() {
    let node: UiNode = serde_json::from_value(json!({
        "type": "overlay",
        "id": "modal",
        "width": 200,
        "height": 100,
        "backdrop": {}
    }))
    .unwrap();
    match &node {
        UiNode::Overlay {
            backdrop: Some(backdrop),
            ..
        } => {
            assert!((backdrop.opacity - 0.35).abs() < 1e-6);
            assert!(backdrop.dismiss_on_click);
        }
        other => panic!("expected overlay with backdrop, got {other:?}"),
    }
    validate_contribution(&contribution(UiSlot::Center, vec![node])).unwrap();

    let custom: UiNode = serde_json::from_value(json!({
        "type": "overlay",
        "id": "modal2",
        "width": 200,
        "height": 100,
        "backdrop": {"opacity": 0.5, "dismiss_on_click": false}
    }))
    .unwrap();
    match &custom {
        UiNode::Overlay {
            backdrop: Some(backdrop),
            ..
        } => {
            assert_eq!(backdrop.opacity, 0.5);
            assert!(!backdrop.dismiss_on_click);
        }
        other => panic!("expected overlay with custom backdrop, got {other:?}"),
    }
    validate_contribution(&contribution(UiSlot::Center, vec![custom])).unwrap();

    // JSON cannot encode NaN/Infinity (serde_json turns them into null and
    // f32 deserialization rejects null outright), so out-of-range coverage
    // uses finite values; the is_finite guard remains defensive for callers
    // that construct nodes in Rust.
    for bad in [1.5f32, -0.1] {
        let node: UiNode = serde_json::from_value(json!({
            "type": "overlay",
            "id": "modal3",
            "width": 200,
            "height": 100,
            "backdrop": {"opacity": bad}
        }))
        .unwrap();
        let error = validate_contribution(&contribution(UiSlot::Center, vec![node]))
            .expect_err(&format!("backdrop opacity {bad} must be rejected"));
        assert!(error.contains("backdrop opacity"), "{error}");
    }

    // follow and backdrop are mutually exclusive.
    let both: UiNode = serde_json::from_value(json!({
        "type": "overlay",
        "id": "modal4",
        "width": 200,
        "height": 100,
        "follow": "other",
        "backdrop": {}
    }))
    .unwrap();
    let error = validate_contribution(&contribution(UiSlot::Center, vec![both]))
        .expect_err("follow + backdrop must be rejected");
    assert!(format!("{error}").contains("mutually exclusive"), "{error}");
}
#[test]
fn overlay_nodes_validate_round_trip_and_reject_bad_values() {
    let doc = contribution(
        UiSlot::Center,
        vec![overlay_node("float", vec![button("inside", "inner.click")])],
    );
    validate_contribution(&doc).unwrap();

    let encoded = serde_json::to_value(&doc).unwrap();
    let overlay = &encoded["root"]["children"][0];
    assert_eq!(overlay["type"], json!("overlay"));
    assert_eq!(overlay["anchor"], json!("bottom_right"));
    assert_eq!(overlay["animation"]["duration_ms"], json!(240));
    assert_eq!(overlay["animation"]["easing"], json!("ease_in_out"));
    assert_eq!(overlay["motion"]["scale_delta"], json!(0.25));
    assert_eq!(overlay["children"][0]["id"], json!("inside"));

    let decoded: UiContribution = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, doc);

    // Defaults and animation duration default.
    let minimal: UiNode = serde_json::from_value(json!({
        "type": "overlay",
        "id": "min",
        "width": 10,
        "height": 20,
        "animation": {}
    }))
    .unwrap();
    assert_eq!(
        minimal,
        UiNode::Overlay {
            id: "min".into(),
            x: None,
            y: None,
            width: 10,
            height: 20,
            anchor: UiAnchor::TopLeft,
            z: 0,
            scale: None,
            opacity: None,
            action: None,
            payload: None,
            animation: Some(UiAnimation {
                duration_ms: 240,
                easing: UiEasing::EaseOut,
            }),
            motion: None,
            follow: None,
            dismiss_action: None,
            backdrop: None,
            children: Vec::new(),
        }
    );
    validate_contribution(&contribution(UiSlot::Center, vec![minimal])).unwrap();

    let with_overlay = |node: UiNode| contribution(UiSlot::Center, vec![node]);

    for (x, y) in [
        (Some(MAX_OVERLAY_COORD + 1), None),
        (Some(-MAX_OVERLAY_COORD - 1), None),
        (None, Some(MAX_OVERLAY_COORD + 1)),
        (None, Some(-MAX_OVERLAY_COORD - 1)),
    ] {
        let mut node = overlay_node("float", Vec::new());
        if let UiNode::Overlay { x: nx, y: ny, .. } = &mut node {
            *nx = x;
            *ny = y;
        }
        let error = validate_contribution(&with_overlay(node)).unwrap_err();
        assert!(error.contains("overlay node float"), "{error}");
    }

    for (width, height) in [
        (0, 10),
        (10, 0),
        (MAX_OVERLAY_SIZE + 1, 10),
        (10, MAX_OVERLAY_SIZE + 1),
    ] {
        let mut node = overlay_node("float", Vec::new());
        if let UiNode::Overlay {
            width: w,
            height: h,
            ..
        } = &mut node
        {
            *w = width;
            *h = height;
        }
        let error = validate_contribution(&with_overlay(node)).unwrap_err();
        assert!(error.contains("width/height"), "{error}");
    }

    for z in [MAX_OVERLAY_Z + 1, -MAX_OVERLAY_Z - 1] {
        let mut node = overlay_node("float", Vec::new());
        if let UiNode::Overlay { z: nz, .. } = &mut node {
            *nz = z;
        }
        let error = validate_contribution(&with_overlay(node)).unwrap_err();
        assert!(error.contains("z must be"), "{error}");
    }

    for scale in [
        MIN_OVERLAY_SCALE - 0.01,
        MAX_OVERLAY_SCALE + 0.01,
        f32::NAN,
        f32::INFINITY,
    ] {
        let mut node = overlay_node("float", Vec::new());
        if let UiNode::Overlay { scale: ns, .. } = &mut node {
            *ns = Some(scale);
        }
        let error = validate_contribution(&with_overlay(node)).unwrap_err();
        assert!(error.contains("scale must be"), "{error}");
    }

    for opacity in [-0.01, 1.01, f32::NAN, f32::INFINITY] {
        let mut node = overlay_node("float", Vec::new());
        if let UiNode::Overlay { opacity: no, .. } = &mut node {
            *no = Some(opacity);
        }
        let error = validate_contribution(&with_overlay(node)).unwrap_err();
        assert!(error.contains("opacity must be"), "{error}");
    }

    let mut node = overlay_node("float", Vec::new());
    if let UiNode::Overlay { action, .. } = &mut node {
        *action = Some("bad action!".into());
    }
    assert!(validate_contribution(&with_overlay(node))
        .unwrap_err()
        .contains("overlay action"));

    let mut node = overlay_node("float", Vec::new());
    if let UiNode::Overlay { payload, .. } = &mut node {
        *payload = Some(json!({"blob": "x".repeat(MAX_ACTION_PAYLOAD_BYTES + 1)}));
    }
    assert!(validate_contribution(&with_overlay(node))
        .unwrap_err()
        .contains("overlay payload"));

    // Nested overlays are rejected, directly and through wrappers.
    let nested = overlay_node("outer", vec![overlay_node("inner", Vec::new())]);
    assert!(validate_contribution(&with_overlay(nested))
        .unwrap_err()
        .contains("nested"));
    let nested_via_column = overlay_node(
        "outer",
        vec![UiNode::Column {
            id: "col".into(),
            gap: None,
            children: vec![overlay_node("inner", Vec::new())],
        }],
    );
    assert!(validate_contribution(&with_overlay(nested_via_column))
        .unwrap_err()
        .contains("nested"));

    // Animation duration bounds.
    for duration_ms in [0, 10_001] {
        let mut node = overlay_node("float", Vec::new());
        if let UiNode::Overlay { animation, .. } = &mut node {
            *animation = Some(UiAnimation {
                duration_ms,
                easing: UiEasing::EaseOut,
            });
        }
        let error = validate_contribution(&with_overlay(node)).unwrap_err();
        assert!(error.contains("animation duration_ms"), "{error}");
    }

    // Motion bounds.
    for (dx, dy, scale_delta) in [
        (513, 0, None),
        (-513, 0, None),
        (0, 513, None),
        (0, -513, None),
        (0, 0, Some(0.51)),
        (0, 0, Some(-0.51)),
        (0, 0, Some(f32::NAN)),
    ] {
        let mut node = overlay_node("float", Vec::new());
        if let UiNode::Overlay { motion, .. } = &mut node {
            *motion = Some(UiMotion {
                dx,
                dy,
                scale_delta,
                duration_ms: 500,
                easing: UiEasing::Linear,
            });
        }
        let error = validate_contribution(&with_overlay(node)).unwrap_err();
        assert!(error.contains("motion"), "{error}");
    }
    for duration_ms in [0, 10_001] {
        let mut node = overlay_node("float", Vec::new());
        if let UiNode::Overlay { motion, .. } = &mut node {
            *motion = Some(UiMotion {
                dx: 0,
                dy: 0,
                scale_delta: None,
                duration_ms,
                easing: UiEasing::Linear,
            });
        }
        let error = validate_contribution(&with_overlay(node)).unwrap_err();
        assert!(error.contains("motion duration_ms"), "{error}");
    }
    assert!(serde_json::from_value::<UiMotion>(json!({"dx": 1})).is_err());
    assert!(serde_json::from_value::<UiAnimation>(json!({"bogus": 1})).is_err());
}

#[test]
fn scroll_nodes_validate_count_and_enforce_depth() {
    let doc = contribution(
        UiSlot::Center,
        vec![UiNode::Scroll {
            id: "list".into(),
            axis: UiScrollAxis::Both,
            grow: true,
            children: vec![
                button("row.button", "row.click"),
                UiNode::Column {
                    id: "col".into(),
                    gap: Some(1),
                    children: vec![UiNode::Text {
                        id: "row.text".into(),
                        text: "scroll".into(),
                        style: UiTextStyle::Body,
                    }],
                },
            ],
        }],
    );
    validate_contribution(&doc).unwrap();
    let encoded = serde_json::to_value(&doc).unwrap();
    let scroll = &encoded["root"]["children"][0];
    assert_eq!(scroll["type"], json!("scroll"));
    assert_eq!(scroll["axis"], json!("both"));
    assert_eq!(scroll["grow"], json!(true));
    assert_eq!(scroll["children"].as_array().unwrap().len(), 2);
    let decoded: UiContribution = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, doc);

    let minimal: UiNode = serde_json::from_value(json!({
        "type": "scroll",
        "id": "scroller",
        "children": []
    }))
    .unwrap();
    assert_eq!(
        minimal,
        UiNode::Scroll {
            id: "scroller".into(),
            axis: UiScrollAxis::Vertical,
            grow: false,
            children: Vec::new(),
        }
    );
    validate_contribution(&contribution(UiSlot::Center, vec![minimal])).unwrap();

    // Deep nesting through Scroll hits the depth limit.
    let mut deep = UiNode::Text {
        id: "leaf".into(),
        text: "x".into(),
        style: UiTextStyle::Body,
    };
    for index in 0..(MAX_NODE_DEPTH + 2) {
        deep = UiNode::Scroll {
            id: format!("scroll{index}"),
            axis: UiScrollAxis::Vertical,
            grow: false,
            children: vec![deep],
        };
    }
    let error = validate_contribution(&contribution(UiSlot::Center, vec![deep])).unwrap_err();
    assert!(error.contains("max depth"));

    // Node count includes Scroll descendants.
    let children: Vec<UiNode> = (0..MAX_NODES)
        .map(|index| UiNode::Text {
            id: format!("n{index}"),
            text: "x".into(),
            style: UiTextStyle::Body,
        })
        .collect();
    let too_many = contribution(
        UiSlot::Center,
        vec![UiNode::Scroll {
            id: "scroll".into(),
            axis: UiScrollAxis::Horizontal,
            grow: false,
            children,
        }],
    );
    let error = validate_contribution(&too_many).unwrap_err();
    assert!(error.contains("max node count"));
}

#[test]
fn new_nodes_expose_actions_and_children() {
    let doc = contribution(
        UiSlot::Center,
        vec![
            image_node("pic"),
            svg_node("glyph"),
            UiNode::Svg {
                id: "plain.svg".into(),
                src: sample_svg_uri(),
                alt: None,
                fit: UiImageFit::Contain,
                width: None,
                height: None,
                action: None,
                payload: None,
            },
            overlay_node("float", vec![button("inside", "inner.click")]),
            UiNode::Scroll {
                id: "list".into(),
                axis: UiScrollAxis::Both,
                grow: true,
                children: vec![
                    button("scrolled", "scroll.click"),
                    UiNode::Text {
                        id: "row.text".into(),
                        text: "scroll".into(),
                        style: UiTextStyle::Body,
                    },
                ],
            },
        ],
    );
    validate_contribution(&doc).unwrap();

    assert_eq!(
        doc.root
            .find_action("pic")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("media.open", Some(json!({"kind": "png"}))))
    );
    assert_eq!(
        doc.root
            .find_action("glyph")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("svg.open", Some(json!({"kind": "svg"}))))
    );
    assert_eq!(
        doc.root
            .find_action("float")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("overlay.click", Some(json!({"slot": 1}))))
    );
    assert!(doc.root.find_action("plain.svg").is_none());
    assert!(doc.root.find_action("missing").is_none());
    assert_eq!(
        doc.root
            .find_action("inside")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("inner.click", Some(json!({"plugin_id": "plugin-a"}))))
    );
    assert_eq!(
        doc.root
            .find_action("scrolled")
            .map(|(action, payload)| (action, payload.cloned())),
        Some(("scroll.click", Some(json!({"plugin_id": "plugin-a"}))))
    );

    assert_eq!(doc.root.children().len(), 5);
    assert!(doc.root.children()[0].children().is_empty());
    assert!(doc.root.children()[1].children().is_empty());
    let overlay = &doc.root.children()[3];
    assert_eq!(overlay.children().len(), 1);
    assert_eq!(overlay.children()[0].id(), "inside");
    let scroll = &doc.root.children()[4];
    assert_eq!(scroll.children().len(), 2);
    assert_eq!(scroll.children()[0].id(), "scrolled");
    assert_eq!(scroll.children()[1].id(), "row.text");
}

#[test]
fn contribution_total_bytes_limit_is_enforced() {
    let large_png = png_data_uri(&build_png(1, 1, 90 * 1024));
    assert!(large_png.len() <= MAX_MEDIA_DATA_URI_BYTES);
    let images: Vec<UiNode> = (0..3)
        .map(|index| UiNode::Image {
            id: format!("pic{index}"),
            src: large_png.clone(),
            alt: None,
            fit: UiImageFit::Contain,
            width: None,
            height: None,
            action: None,
            payload: None,
        })
        .collect();
    let doc = contribution(UiSlot::Center, images);
    let error = validate_contribution(&doc).unwrap_err();
    assert!(error.contains("contribution exceeds"), "{error}");

    // Two large images remain within the contribution budget.
    let two = contribution(
        UiSlot::Center,
        vec![
            UiNode::Image {
                id: "pic0".into(),
                src: large_png.clone(),
                alt: None,
                fit: UiImageFit::Contain,
                width: None,
                height: None,
                action: None,
                payload: None,
            },
            UiNode::Image {
                id: "pic1".into(),
                src: large_png,
                alt: None,
                fit: UiImageFit::Contain,
                width: None,
                height: None,
                action: None,
                payload: None,
            },
        ],
    );
    validate_contribution(&two).unwrap();
}

#[test]
fn design_system_nodes_validate_round_trip_and_reject_invalid_values() {
    let doc = contribution(
        UiSlot::Center,
        vec![
            UiNode::Icon {
                id: "icon.send".into(),
                icon: UiIcon::Send,
                size: Some(16),
                tone: UiTone::Info,
                action: Some("send".into()),
                payload: None,
            },
            UiNode::IconButton {
                id: "send".into(),
                icon: UiIcon::Send,
                label: "Send".into(),
                action: "send".into(),
                payload: None,
                tone: UiTone::Info,
                size: Some(34),
                shape: UiButtonShape::Circle,
                selected: false,
                disabled: false,
            },
            UiNode::Avatar {
                id: "avatar".into(),
                src: None,
                initials: Some("BA".into()),
                size: Some(28),
                tone: UiTone::Info,
                status: Some(UiTone::Success),
                action: None,
                payload: None,
            },
            UiNode::SectionHeader {
                id: "header".into(),
                title: "Sessions".into(),
                icon: Some(UiIcon::Chat),
                trailing: Some("3".into()),
                action: None,
                payload: None,
            },
            UiNode::ListRow {
                id: "row".into(),
                title: "Design review".into(),
                subtitle: Some("banana-singleton".into()),
                icon: Some(UiIcon::Chat),
                trailing: Some("active".into()),
                trailing_tone: UiTone::Success,
                status: None,
                action: "select".into(),
                payload: None,
                selected: true,
                disabled: false,
                depth: None,
            },
            UiNode::Toolbar {
                id: "toolbar".into(),
                gap: Some(4),
                children: vec![],
            },
            UiNode::Tabs {
                id: "tabs".into(),
                tabs: vec![UiTab {
                    id: "tab.session".into(),
                    label: "Session".into(),
                    icon: Some(UiIcon::Chat),
                    action: "tab.session".into(),
                    payload: None,
                    selected: true,
                    badge: Some("2".into()),
                    badge_tone: UiTone::Info,
                }],
            },
            UiNode::Card {
                id: "card".into(),
                title: Some("Session".into()),
                subtitle: None,
                tone: None,
                padding: Some(12),
                elevation: UiElevation::Low,
                max_width: None,
                align: None,
                selected: false,
                action: None,
                payload: None,
                children: vec![],
            },
            UiNode::CodeBlock {
                id: "code".into(),
                code: "clevis call /ui/bridge sync".into(),
                language: Some("shell".into()),
                max_lines: Some(4),
            },
            UiNode::ToolCallCard {
                id: "tool.call".into(),
                name: "click".into(),
                summary: "clicked banana.send".into(),
                status: UiToolStatus::Success,
                duration_ms: Some(120),
                detail: None,
                action: None,
                payload: None,
            },
            UiNode::EmptyState {
                id: "empty".into(),
                icon: Some(UiIcon::Check),
                title: "No pending confirmations".into(),
                description: None,
                action_label: None,
                action: None,
                payload: None,
            },
            UiNode::Spinner {
                id: "spinner".into(),
                size: Some(16),
            },
            UiNode::Composer {
                id: "composer".into(),
                model: Some("person-deepseek-v4-1-flash".into()),
                hint: Some("Enter to send".into()),
                children: vec![],
            },
        ],
    );
    validate_contribution(&doc).unwrap();
    let encoded = serde_json::to_vec(&doc).unwrap();
    let decoded: UiContribution = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(decoded, doc);
    assert_eq!(
        doc.root.find_action("tab.session"),
        Some(("tab.session", None))
    );
    assert_eq!(doc.root.find_action("send"), Some(("send", None)));
    assert_eq!(doc.root.find_action("row"), Some(("select", None)));

    // An avatar needs either an inline PNG or initials.
    let anonymous = contribution(
        UiSlot::Center,
        vec![UiNode::Avatar {
            id: "avatar".into(),
            src: None,
            initials: None,
            size: None,
            tone: UiTone::Neutral,
            status: None,
            action: None,
            payload: None,
        }],
    );
    let error = validate_contribution(&anonymous).unwrap_err();
    assert!(error.contains("avatar requires"), "{error}");

    // Duplicate tab ids are rejected.
    let tab = UiTab {
        id: "tab.dup".into(),
        label: "Session".into(),
        icon: None,
        action: "tab.session".into(),
        payload: None,
        selected: false,
        badge: None,
        badge_tone: UiTone::Neutral,
    };
    let duplicates = contribution(
        UiSlot::Center,
        vec![UiNode::Tabs {
            id: "tabs".into(),
            tabs: vec![tab.clone(), tab],
        }],
    );
    let error = validate_contribution(&duplicates).unwrap_err();
    assert!(error.contains("duplicate tab id"), "{error}");
}

fn sample_tab(id: &str) -> UiTab {
    UiTab {
        id: id.into(),
        label: "Tab".into(),
        icon: None,
        action: format!("{id}.action"),
        payload: None,
        selected: false,
        badge: None,
        badge_tone: UiTone::Neutral,
    }
}

fn tabs_node(id: &str, tab_ids: &[&str]) -> UiNode {
    UiNode::Tabs {
        id: id.into(),
        tabs: tab_ids.iter().map(|tab_id| sample_tab(tab_id)).collect(),
    }
}

#[test]
fn tab_ids_share_global_element_id_namespace() {
    // Distinct ids across separate Tabs strips are accepted.
    let doc = contribution(
        UiSlot::Center,
        vec![
            tabs_node("tabs.a", &["tab.a1", "tab.a2"]),
            tabs_node("tabs.b", &["tab.b1"]),
        ],
    );
    validate_contribution(&doc).unwrap();

    // The same tab id in two different Tabs nodes is rejected.
    let cross_tabs = contribution(
        UiSlot::Center,
        vec![
            tabs_node("tabs.a", &["tab.shared"]),
            tabs_node("tabs.b", &["tab.shared"]),
        ],
    );
    let error = validate_contribution(&cross_tabs).unwrap_err();
    assert!(error.contains("duplicate tab id"), "{error}");
    assert!(error.contains("tab.shared"), "{error}");

    // A tab id colliding with a sibling node id is rejected.
    let collides_with_node = contribution(
        UiSlot::Center,
        vec![button("shared", "ok"), tabs_node("tabs.c", &["shared"])],
    );
    let error = validate_contribution(&collides_with_node).unwrap_err();
    assert!(error.contains("duplicate tab id"), "{error}");
    assert!(error.contains("shared"), "{error}");

    // A tab id colliding with its own Tabs container id is rejected too.
    let collides_with_container =
        contribution(UiSlot::Center, vec![tabs_node("tabs.dup", &["tabs.dup"])]);
    let error = validate_contribution(&collides_with_container).unwrap_err();
    assert!(error.contains("duplicate tab id"), "{error}");
    assert!(error.contains("tabs.dup"), "{error}");

    // A later node reusing an earlier tab id is rejected as a node duplicate.
    let node_after_tab = contribution(
        UiSlot::Center,
        vec![tabs_node("tabs.d", &["taken"]), button("taken", "ok")],
    );
    let error = validate_contribution(&node_after_tab).unwrap_err();
    assert!(error.contains("duplicate node id"), "{error}");
    assert!(error.contains("taken"), "{error}");
}

fn empty_state_node(id: &str, action_label: Option<&str>, action: Option<&str>) -> UiNode {
    UiNode::EmptyState {
        id: id.into(),
        icon: None,
        title: "Nothing here".into(),
        description: None,
        action_label: action_label.map(str::to_string),
        action: action.map(str::to_string),
        payload: None,
    }
}

#[test]
fn empty_state_action_and_label_must_be_paired() {
    // Neither label nor action: static empty state is valid.
    validate_contribution(&contribution(
        UiSlot::Center,
        vec![empty_state_node("empty.none", None, None)],
    ))
    .unwrap();

    // Both label and action: actionable empty state is valid.
    validate_contribution(&contribution(
        UiSlot::Center,
        vec![empty_state_node(
            "empty.both",
            Some("Review"),
            Some("review"),
        )],
    ))
    .unwrap();

    // Label without action is rejected.
    let label_only = contribution(
        UiSlot::Center,
        vec![empty_state_node("empty.label", Some("Review"), None)],
    );
    let error = validate_contribution(&label_only).unwrap_err();
    assert!(error.contains("action label requires an action"), "{error}");

    // Action without label renders no button but the snapshot still collects
    // the action, so the phantom element is rejected at validation time.
    let action_only = contribution(
        UiSlot::Center,
        vec![empty_state_node("empty.action", None, Some("review"))],
    );
    let error = validate_contribution(&action_only).unwrap_err();
    assert!(error.contains("action requires an action label"), "{error}");
    assert!(error.contains("empty.action"), "{error}");
}

#[test]
fn full_bleed_pane_nodes_validate_round_trip_and_reject_invalid_values() {
    let mut doc = contribution(
        UiSlot::Left,
        vec![UiNode::Pane {
            id: "pane".into(),
            padding: Some(20),
            padding_bottom: Some(64),
            gap: Some(2),
            grow: true,
            children: vec![UiNode::Text {
                id: "pane.text".into(),
                text: "bleed".into(),
                style: UiTextStyle::Small,
            }],
        }],
    );
    doc.chrome = Some(UiChrome::Bleed);
    validate_contribution(&doc).unwrap();
    let encoded = serde_json::to_value(&doc).unwrap();
    assert_eq!(encoded["chrome"], json!("bleed"));
    assert_eq!(encoded["root"]["children"][0]["type"], json!("pane"));
    assert_eq!(encoded["root"]["children"][0]["padding_bottom"], json!(64));
    assert_eq!(encoded["root"]["children"][0]["grow"], json!(true));
    let decoded: UiContribution = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, doc);

    let minimal: UiNode = serde_json::from_value(json!({
        "type": "pane",
        "id": "bare"
    }))
    .unwrap();
    assert_eq!(
        minimal,
        UiNode::Pane {
            id: "bare".into(),
            padding: None,
            padding_bottom: None,
            gap: None,
            grow: false,
            children: vec![],
        }
    );

    for (node, needle) in [
        (
            UiNode::Pane {
                id: "pane".into(),
                padding: Some(65),
                padding_bottom: None,
                gap: None,
                grow: false,
                children: vec![],
            },
            "pane padding",
        ),
        (
            UiNode::Pane {
                id: "pane".into(),
                padding: None,
                padding_bottom: Some(241),
                gap: None,
                grow: false,
                children: vec![],
            },
            "pane padding_bottom",
        ),
        (
            UiNode::Pane {
                id: "pane".into(),
                padding: None,
                padding_bottom: None,
                gap: Some(13),
                grow: false,
                children: vec![],
            },
            "pane gap",
        ),
    ] {
        let mut invalid = doc.clone();
        invalid.root = node;
        let error = validate_contribution(&invalid).unwrap_err();
        assert!(error.contains(needle), "{error}");
    }
}

#[test]
fn markdown_node_validates_round_trips_and_rejects_unsafe_content() {
    let markdown = |text: &str| UiNode::Markdown {
        id: "md".into(),
        text: text.into(),
        compact: false,
        reasoning: Some("checked the renderer".into()),
        reasoning_ms: Some(1250),
    };
    let valid = contribution(
        UiSlot::Center,
        vec![UiNode::Markdown {
            id: "md".into(),
            text: "# Title\n\n- item\n\n```rust\nfn main() {}\n```".into(),
            compact: true,
            reasoning: Some("thinking...".into()),
            reasoning_ms: Some(420),
        }],
    );
    validate_contribution(&valid).unwrap();
    let encoded = serde_json::to_value(&valid).unwrap();
    assert_eq!(encoded["root"]["children"][0]["type"], json!("markdown"));
    assert_eq!(encoded["root"]["children"][0]["compact"], json!(true));
    assert_eq!(encoded["root"]["children"][0]["reasoning_ms"], json!(420));
    let decoded: UiContribution = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, valid);
    assert_eq!(valid.root.children()[0].id(), "md");

    // Overlong markdown source is rejected.
    let overlong = contribution(
        UiSlot::Center,
        vec![markdown(&"a".repeat(MAX_MARKDOWN_BYTES + 1))],
    );
    let error = validate_contribution(&overlong).unwrap_err();
    assert!(error.contains("markdown text exceeds"), "{error}");

    // Control characters are rejected (newlines and tabs stay allowed).
    let control = contribution(UiSlot::Center, vec![markdown("ok\u{0007}bad")]);
    let error = validate_contribution(&control).unwrap_err();
    assert!(error.contains("control character"), "{error}");

    // Raw HTML injection is rejected in both source and reasoning.
    for injected in [
        "<script>alert(1)</script>",
        "<img src=x onerror=alert(1)>",
        "<b>bold</b>",
    ] {
        let html = contribution(UiSlot::Center, vec![markdown(injected)]);
        let error = validate_contribution(&html).unwrap_err();
        assert!(error.contains("raw HTML"), "{error}");
    }
    let reasoning_html = contribution(
        UiSlot::Center,
        vec![UiNode::Markdown {
            id: "md".into(),
            text: "safe".into(),
            compact: false,
            reasoning: Some("<iframe src=evil></iframe>".into()),
            reasoning_ms: None,
        }],
    );
    let error = validate_contribution(&reasoning_html).unwrap_err();
    assert!(error.contains("raw HTML"), "{error}");

    // Overlong reasoning and oversized duration are rejected.
    let reasoning_long = contribution(
        UiSlot::Center,
        vec![UiNode::Markdown {
            id: "md".into(),
            text: "safe".into(),
            compact: false,
            reasoning: Some("r".repeat(MAX_MARKDOWN_REASONING_BYTES + 1)),
            reasoning_ms: None,
        }],
    );
    let error = validate_contribution(&reasoning_long).unwrap_err();
    assert!(error.contains("markdown reasoning exceeds"), "{error}");
    let bad_ms = contribution(
        UiSlot::Center,
        vec![UiNode::Markdown {
            id: "md".into(),
            text: "safe".into(),
            compact: false,
            reasoning: None,
            reasoning_ms: Some(3_600_001),
        }],
    );
    let error = validate_contribution(&bad_ms).unwrap_err();
    assert!(error.contains("reasoning_ms"), "{error}");
}

#[test]
fn select_node_is_a_backward_compatible_menu_trigger() {
    let doc = contribution(
        UiSlot::Center,
        vec![UiNode::Select {
            id: "model.selector".into(),
            label: "magpie/opencode-go/deepseek-v4.1-flash-free".into(),
            detail: Some("max".into()),
            action: "model.menu.toggle".into(),
            payload: None,
            selected: false,
            disabled: false,
            max_width: Some(280),
        }],
    );
    validate_contribution(&doc).unwrap();
    assert_eq!(
        doc.root.find_action("model.selector"),
        Some(("model.menu.toggle", None))
    );
    let raw = serde_json::to_value(&doc).unwrap();
    assert_eq!(raw["root"]["children"][0]["type"], "select");
    assert_eq!(raw["root"]["children"][0]["detail"], "max");
    let minimal: UiNode = serde_json::from_value(json!({
        "type": "select",
        "id": "minimal",
        "label": "model",
        "action": "open"
    }))
    .unwrap();
    assert!(matches!(
        minimal,
        UiNode::Select {
            detail: None,
            selected: false,
            disabled: false,
            max_width: None,
            ..
        }
    ));
    let empty_detail = contribution(
        UiSlot::Center,
        vec![UiNode::Select {
            id: "bad".into(),
            label: "model".into(),
            detail: Some(String::new()),
            action: "open".into(),
            payload: None,
            selected: false,
            disabled: false,
            max_width: None,
        }],
    );
    assert!(validate_contribution(&empty_detail)
        .unwrap_err()
        .contains("select detail"));
    let narrow = contribution(
        UiSlot::Center,
        vec![UiNode::Select {
            id: "bad".into(),
            label: "model".into(),
            detail: None,
            action: "open".into(),
            payload: None,
            selected: false,
            disabled: false,
            max_width: Some(10),
        }],
    );
    assert!(validate_contribution(&narrow)
        .unwrap_err()
        .contains("select max_width"));
}
