use super::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn base_contribution(root: UiNode, components: Vec<UiComponentDef>) -> UiContribution {
    UiContribution {
        protocol: UI_PROTOCOL_VERSION,
        surface_id: "test.components".into(),
        title: Some("Custom components".into()),
        window: "settings".into(),
        category: Some("components".into()),
        slot: UiSlot::Center,
        order: 0,
        chrome: None,
        root,
        components,
    }
}

fn metric_component() -> UiComponentDef {
    let mut props = BTreeMap::new();
    props.insert("title".into(), json!("Default title"));
    props.insert("value".into(), json!(0));
    props.insert("hint".into(), Value::Null);
    props.insert("unit".into(), json!("ops"));
    UiComponentDef {
        name: "MetricCard".into(),
        description: Some("A metric card with an optional hint".into()),
        props,
        root: Box::new(UiNode::Column {
            id: "card".into(),
            gap: Some(2),
            children: vec![
                UiNode::Text {
                    id: "title".into(),
                    text: "${props.title}".into(),
                    style: UiTextStyle::Strong,
                },
                UiNode::Row {
                    id: "values".into(),
                    gap: Some(1),
                    children: vec![
                        UiNode::Badge {
                            id: "value".into(),
                            text: "${props.value}".into(),
                            tone: UiTone::Info,
                        },
                        UiNode::Text {
                            id: "unit".into(),
                            text: "${props.unit}".into(),
                            style: UiTextStyle::Muted,
                        },
                    ],
                },
                UiNode::If {
                    id: "if_hint".into(),
                    cond: "props.hint".into(),
                    equals: None,
                    children: vec![UiNode::Text {
                        id: "hint".into(),
                        text: "Hint: ${props.hint}".into(),
                        style: UiTextStyle::Small,
                    }],
                },
                UiNode::Button {
                    id: "bump".into(),
                    label: "Bump ${props.title}".into(),
                    action: "demo.bump".into(),
                    payload: Some(json!({"title": "${props.title}", "count": "${props.value}"})),
                    tone: UiTone::Neutral,
                    selected: false,
                    disabled: false,
                    compact: true,
                },
            ],
        }),
    }
}

fn all_node_ids(node: &UiNode) -> Vec<&str> {
    let mut ids = vec![node.id()];
    for child in node.children() {
        ids.extend(all_node_ids(child));
    }
    ids
}

#[test]
fn legacy_contribution_without_components_deserializes_and_roundtrips_unchanged() {
    let legacy_json = json!({
        "protocol": 1,
        "surface_id": "legacy.surface",
        "window": "settings",
        "root": {"type": "text", "id": "t", "text": "hello"}
    })
    .to_string();
    let c: UiContribution = serde_json::from_str(&legacy_json).unwrap();
    assert!(c.components.is_empty());
    assert!(!has_component_templates(&c));
    let out = expand_contribution(&c).unwrap();
    assert_eq!(out, c);
    let encoded = serde_json::to_value(&out).unwrap();
    assert!(
        encoded.get("components").is_none(),
        "wire compatibility preserved"
    );
    validate_contribution(&out).unwrap();
}

#[test]
fn unexpanded_templates_are_rejected_by_validate_contribution() {
    let root = UiNode::Component {
        id: "c1".into(),
        component: "MetricCard".into(),
        props: None,
    };
    let c = base_contribution(root, vec![metric_component()]);
    assert!(has_component_templates(&c));
    assert!(validate_contribution(&c).is_err());
}

#[test]
fn component_instances_apply_overrides_defaults_and_if_visibility() {
    let root = UiNode::Row {
        id: "row".into(),
        gap: Some(2),
        children: vec![
            UiNode::Component {
                id: "first".into(),
                component: "MetricCard".into(),
                props: Some(json!({"title": "Alpha", "value": 3, "hint": "Watch memory"})),
            },
            UiNode::Component {
                id: "second".into(),
                component: "MetricCard".into(),
                props: Some(json!({"value": 9})),
            },
        ],
    };
    let c = base_contribution(root, vec![metric_component()]);
    let expanded = expand_contribution(&c).unwrap();
    validate_contribution(&expanded).unwrap();
    assert!(expanded.components.is_empty());

    let expanded_json = serde_json::to_string(&expanded.root).unwrap();
    assert!(expanded_json.contains("Alpha"));
    assert!(expanded_json.contains("Bump Alpha"));
    assert!(expanded_json.contains("Hint: Watch memory"));
    assert!(expanded_json.contains("Default title"));
    assert!(!expanded_json.contains("type\":\"if\""));
    assert!(!expanded_json.contains("\"type\":\"component\""));

    let ids = all_node_ids(&expanded.root);
    assert!(
        ids.iter().any(|id| *id == "row.first.card.title"),
        "{ids:?}"
    );
    assert!(
        ids.iter().any(|id| *id == "row.second.card.title"),
        "{ids:?}"
    );
    // second instance has hint = null default so its If branch is not emitted.
    assert!(
        !ids.iter().any(|id| *id == "row.second.card.if_hint.hint"),
        "{ids:?}"
    );
    assert!(
        ids.iter().any(|id| *id == "row.first.card.if_hint.hint"),
        "{ids:?}"
    );
}

#[test]
fn each_and_nested_component_preserve_typed_payload_and_outer_scope() {
    let row_def = UiComponentDef {
        name: "RowBadge".into(),
        description: None,
        props: BTreeMap::from([("label".into(), json!("none")), ("meta".into(), json!({}))]),
        root: Box::new(UiNode::Button {
            id: "btn".into(),
            label: "${props.label} (row ${$index})".into(),
            action: "demo.select".into(),
            payload: Some(json!({
                "meta": "${props.meta}",
                "outer_id": "${item.id}",
                "index": "${$index}"
            })),
            tone: UiTone::Neutral,
            selected: false,
            disabled: false,
            compact: true,
        }),
    };
    // Each iterates over top-level props array passed into a wrapper component.
    let wrapper = UiComponentDef {
        name: "ServerList".into(),
        description: None,
        props: BTreeMap::from([("items".into(), json!([]))]),
        root: Box::new(UiNode::Column {
            id: "list".into(),
            gap: Some(1),
            children: vec![UiNode::Each {
                id: "loop".into(),
                items: "props.items".into(),
                var: None,
                children: vec![UiNode::Component {
                    id: "item_card".into(),
                    component: "RowBadge".into(),
                    props: Some(json!({"label": "${item.name}", "meta": "${item}"})),
                }],
            }],
        }),
    };

    let root = UiNode::Component {
        id: "servers".into(),
        component: "ServerList".into(),
        props: Some(json!({
            "items": [
                {"id": "n-1", "name": "node-a"},
                {"id": "n-2", "name": "node-b"}
            ]
        })),
    };
    let c = base_contribution(root, vec![row_def, wrapper]);
    let wire = serde_json::to_string(&c).unwrap();
    let decoded: UiContribution = serde_json::from_str(&wire).unwrap();
    let expanded = expand_contribution(&decoded).unwrap();
    validate_contribution(&expanded).unwrap();

    let buttons: Vec<(&str, Option<&Value>)> = find_buttons(&expanded.root, "demo.select");
    assert_eq!(buttons.len(), 2);
    let (_, p0) = buttons[0];
    let p0 = p0.unwrap();
    assert_eq!(p0["meta"]["name"], json!("node-a"));
    assert_eq!(p0["outer_id"], json!("n-1"));
    assert_eq!(
        p0["index"],
        json!(0),
        "$index inside nested component resolves to loop index"
    );
    // $index inside child component body itself is not in scope unless inherited from loop frame:
    // child scope pushed {"props": ...} so lookup of "$index" falls back to outer loop frame. Verify label text:
    let labels: Vec<&str> = find_texts(&expanded.root, "demo.select");
    assert_eq!(labels, vec!["node-a (row 0)", "node-b (row 1)"]);
}

fn find_buttons<'a>(node: &'a UiNode, action: &str) -> Vec<(&'a str, Option<&'a Value>)> {
    let mut out = Vec::new();
    if let UiNode::Button {
        action: a, payload, ..
    } = node
    {
        if a == action {
            out.push((node.id(), payload.as_ref()));
        }
    }
    for child in node.children() {
        out.extend(find_buttons(child, action));
    }
    out
}

fn find_texts<'a>(node: &'a UiNode, action: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    if let UiNode::Button {
        action: a, label, ..
    } = node
    {
        if a == action {
            out.push(label.as_str());
        }
    }
    for child in node.children() {
        out.extend(find_texts(child, action));
    }
    out
}

#[test]
fn if_equals_compares_typed_values_and_false_branch_is_not_expanded() {
    let holder = UiComponentDef {
        name: "Holder".into(),
        description: None,
        props: BTreeMap::from([("status".into(), json!("ready"))]),
        root: Box::new(UiNode::Column {
            id: "holder_col".into(),
            gap: Some(1),
            children: vec![
                UiNode::If {
                    id: "eq".into(),
                    cond: "props.status".into(),
                    equals: Some(json!("ready")),
                    children: vec![UiNode::Text {
                        id: "ok".into(),
                        text: "ready!".into(),
                        style: UiTextStyle::Body,
                    }],
                },
                UiNode::If {
                    id: "neq".into(),
                    cond: "props.status".into(),
                    equals: Some(json!("offline")),
                    children: vec![UiNode::Text {
                        id: "no".into(),
                        text: "should-not-appear".into(),
                        style: UiTextStyle::Body,
                    }],
                },
                UiNode::If {
                    id: "missing".into(),
                    cond: "props.nonexistent".into(),
                    equals: None,
                    children: vec![UiNode::Text {
                        id: "nm".into(),
                        text: "missing-should-not-appear".into(),
                        style: UiTextStyle::Body,
                    }],
                },
            ],
        }),
    };
    let c = base_contribution(
        UiNode::Component {
            id: "h".into(),
            component: "Holder".into(),
            props: None,
        },
        vec![holder],
    );
    let expanded = expand_contribution(&c).unwrap();
    let out = serde_json::to_string(&expanded.root).unwrap();
    assert!(out.contains("ready!"));
    assert!(!out.contains("should-not-appear"));
    assert!(!out.contains("missing-should-not-appear"));
}

#[test]
fn template_validation_errors_are_clear_and_safe() {
    let base = |root, defs| base_contribution(root, defs);

    // 1. Unknown component reference.
    let err = expand_contribution(&base(
        UiNode::Component {
            id: "c".into(),
            component: "Ghost".into(),
            props: None,
        },
        vec![metric_component()],
    ))
    .unwrap_err();
    assert!(err.contains("Ghost"), "{err}");

    // 2. Duplicate component names.
    let m = metric_component();
    let err = expand_contribution(&base(
        UiNode::Component {
            id: "c".into(),
            component: "MetricCard".into(),
            props: None,
        },
        vec![m.clone(), m],
    ))
    .unwrap_err();
    assert!(err.contains("duplicate component"), "{err}");

    // 3. Unknown prop rejected.
    let err = expand_contribution(&base(
        UiNode::Component {
            id: "c".into(),
            component: "MetricCard".into(),
            props: Some(json!({"typo_prop": 1})),
        },
        vec![metric_component()],
    ))
    .unwrap_err();
    assert!(err.contains("unknown prop 'typo_prop'"), "{err}");

    // 4. Non-object instance props rejected (even if validated upfront).
    let err = expand_contribution(&base(
        UiNode::Component {
            id: "c".into(),
            component: "MetricCard".into(),
            props: Some(json!([1, 2])),
        },
        vec![metric_component()],
    ))
    .unwrap_err();
    assert!(err.contains("props must be"), "{err}");

    // 5. Each items not an array.
    let each = UiNode::Each {
        id: "e".into(),
        items: "props.value".into(),
        var: None,
        children: vec![UiNode::Text {
            id: "t".into(),
            text: "x".into(),
            style: UiTextStyle::Body,
        }],
    };
    let err = expand_contribution(&base(each, vec![metric_component()])).unwrap_err();
    assert!(err.contains("was not found"), "{err}");

    // 6. Too many loop items (201 > MAX_EACH_ITEMS).
    let big: Vec<Value> = (0..201).map(|i| json!(i)).collect();
    let list_def = UiComponentDef {
        name: "BigList".into(),
        description: None,
        props: BTreeMap::from([("rows".into(), Value::Array(big))]),
        root: Box::new(UiNode::Each {
            id: "e".into(),
            items: "props.rows".into(),
            var: None,
            children: vec![UiNode::Text {
                id: "t".into(),
                text: "${item}".into(),
                style: UiTextStyle::Body,
            }],
        }),
    };
    let err = expand_contribution(&base(
        UiNode::Component {
            id: "b".into(),
            component: "BigList".into(),
            props: None,
        },
        vec![list_def],
    ))
    .unwrap_err();
    assert!(err.contains("max is"), "{err}");

    // 7. Unclosed interpolation.
    let err = expand_contribution(&base(
        UiNode::Component {
            id: "c".into(),
            component: "MetricCard".into(),
            props: Some(json!({"title": "bad ${props.title"})),
        },
        vec![metric_component()],
    ))
    .unwrap_err();
    assert!(err.contains("unclosed"), "{err}");
}

#[test]
fn recursive_components_hit_recursion_limit_instead_of_overflowing_stack() {
    let self_loop = UiComponentDef {
        name: "SelfLoop".into(),
        description: None,
        props: BTreeMap::new(),
        root: Box::new(UiNode::Component {
            id: "inner".into(),
            component: "SelfLoop".into(),
            props: None,
        }),
    };
    let err = expand_contribution(&base_contribution(
        UiNode::Component {
            id: "s".into(),
            component: "SelfLoop".into(),
            props: None,
        },
        vec![self_loop],
    ))
    .unwrap_err();
    assert!(err.contains("recursion exceeds"), "{err}");
}

#[test]
fn explosive_loops_abort_on_intermediate_node_budget() {
    // 200 x 200 nested iterations would try to create 40,000 nodes; budget stops it early.
    let rows: Vec<Value> = (0..MAX_EACH_ITEMS).map(|i| json!(i)).collect();
    let def = UiComponentDef {
        name: "Explode".into(),
        description: None,
        props: BTreeMap::from([("rows".into(), Value::Array(rows))]),
        root: Box::new(UiNode::Each {
            id: "outer".into(),
            items: "props.rows".into(),
            var: Some("row".into()),
            children: vec![UiNode::Each {
                id: "inner".into(),
                items: "props.rows".into(),
                var: Some("col".into()),
                children: vec![UiNode::Text {
                    id: "cell".into(),
                    text: "${row}:${col}".into(),
                    style: UiTextStyle::Body,
                }],
            }],
        }),
    };
    let err = expand_contribution(&base_contribution(
        UiNode::Component {
            id: "e".into(),
            component: "Explode".into(),
            props: None,
        },
        vec![def],
    ))
    .unwrap_err();
    assert!(err.contains("intermediate nodes"), "{err}");
}

#[test]
fn expanded_output_above_protocol_max_nodes_is_rejected() {
    // 200 rows * 7 nodes per row = 1400 output nodes > MAX_NODES (1024), < 2048 intermediate cap.
    let rows: Vec<Value> = (0..MAX_EACH_ITEMS).map(|i| json!(i)).collect();
    let def = UiComponentDef {
        name: "BigOut".into(),
        description: None,
        props: BTreeMap::from([("rows".into(), Value::Array(rows))]),
        root: Box::new(UiNode::Each {
            id: "rows".into(),
            items: "props.rows".into(),
            var: None,
            children: vec![UiNode::Column {
                id: "c".into(),
                gap: Some(1),
                children: vec![
                    UiNode::Text {
                        id: "t1".into(),
                        text: "${item}".into(),
                        style: UiTextStyle::Body,
                    },
                    UiNode::Text {
                        id: "t2".into(),
                        text: "${item}".into(),
                        style: UiTextStyle::Body,
                    },
                    UiNode::Text {
                        id: "t3".into(),
                        text: "${item}".into(),
                        style: UiTextStyle::Body,
                    },
                    UiNode::Text {
                        id: "t4".into(),
                        text: "${item}".into(),
                        style: UiTextStyle::Body,
                    },
                    UiNode::Text {
                        id: "t5".into(),
                        text: "${item}".into(),
                        style: UiTextStyle::Body,
                    },
                ],
            }],
        }),
    };
    let err = expand_contribution(&base_contribution(
        UiNode::Component {
            id: "b".into(),
            component: "BigOut".into(),
            props: None,
        },
        vec![def],
    ))
    .unwrap_err();
    assert!(err.contains("max node count"), "{err}");
}

#[test]
fn long_generated_ids_stay_within_protocol_limit() {
    let long_name = "p".repeat(60);
    let def = UiComponentDef {
        name: long_name.clone(),
        description: None,
        props: BTreeMap::new(),
        root: Box::new(UiNode::Text {
            id: format!("{}", "x".repeat(60)),
            text: "long".into(),
            style: UiTextStyle::Body,
        }),
    };
    let root = UiNode::Component {
        id: format!("instance_{}", "a".repeat(50)),
        component: long_name,
        props: None,
    };
    let expanded = expand_contribution(&base_contribution(root, vec![def])).unwrap();
    for id in all_node_ids(&expanded.root) {
        assert!(id.len() <= 128, "id too long: {id}");
        assert!(id.as_bytes()[0].is_ascii_alphanumeric());
    }
    validate_contribution(&expanded).unwrap();
}

#[test]
fn long_compressed_ids_pass_identifier_validation_and_do_not_collide() {
    let shared_prefix = format!("prefix_{}", "k".repeat(52));
    assert_eq!(shared_prefix.len(), 59);
    let inst_a = format!("{shared_prefix}_aa"); // 61 chars, valid identifier
    let inst_b = format!("{shared_prefix}_bb"); // 61 chars, differs only after byte 100 once prefixed
    let deep_surface = format!("surf_{}", "s".repeat(40)); // 45 chars -> root prefix ~50, plus 61 + child = >120

    let def = UiComponentDef {
        name: "WrapText".into(),
        description: None,
        props: BTreeMap::new(),
        root: Box::new(UiNode::Text {
            id: "txt".into(),
            text: "ok".into(),
            style: UiTextStyle::Body,
        }),
    };
    let root = UiNode::Column {
        id: format!("w{}", "w".repeat(55)), // 56 chars so root + inst_a + child > 120 bytes
        gap: Some(2),
        children: vec![
            UiNode::Component {
                id: inst_a,
                component: "WrapText".into(),
                props: None,
            },
            UiNode::Component {
                id: inst_b,
                component: "WrapText".into(),
                props: None,
            },
        ],
    };

    let mut c = base_contribution(root, vec![def]);
    c.surface_id = deep_surface;
    let expanded = expand_contribution(&c).expect("expand long ids");
    validate_contribution(&expanded).expect("compressed ids pass validate_contribution");
    fn text_ids(node: &UiNode, out: &mut Vec<String>) {
        if let UiNode::Text { id, .. } = node {
            out.push(id.clone());
        }
        for ch in node.children() {
            text_ids(ch, out);
        }
    }
    let mut tids = Vec::new();
    text_ids(&expanded.root, &mut tids);
    assert_eq!(tids.len(), 2, "expected 2 expanded Text nodes: {tids:?}");
    assert!(
        tids.iter().all(|id| !id.contains('~') && id.len() <= 117),
        "compressed ids invalid: {tids:?}"
    );
    assert_ne!(
        tids[0], tids[1],
        "distinct instance prefixes must not collide: {tids:?}"
    );
}
