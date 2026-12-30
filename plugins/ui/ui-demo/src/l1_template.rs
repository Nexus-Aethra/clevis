//! Example L1 custom component templates published by `ui-demo` when granted
//! `/ui/custom-components`. Demonstrates custom component definitions,
//! prop defaults and overrides, nested component composition, `Each`, `If` and
//! typed payload interpolation, plus callback-driven template updates.

use clevis_rpc::RpcError;
use clevis_ui::{
    ActionCallbackRequest, UiComponentDef, UiContribution, UiNode, UiSlot, UiTextStyle, UiTone,
    UI_PROTOCOL_VERSION,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(crate) const L1_SURFACE_ID: &str = "demo.l1";
pub(crate) const L1_SETTINGS_CATEGORY: &str = "components";

pub(crate) fn build_l1_contribution(l1_clicks: u64) -> UiContribution {
    let counter_card = UiComponentDef {
        name: "CounterCard".into(),
        description: Some("Custom metric card template owned by ui-demo".into()),
        props: BTreeMap::from([
            ("title".into(), json!("默认标题卡片")),
            ("value".into(), json!(0)),
            ("hint".into(), Value::Null),
        ]),
        root: Box::new(UiNode::Panel {
            id: "card".into(),
            title: Some("积木卡片 · ${props.title}".into()),
            tone: Some(UiTone::Info),
            grow: false,
            padding: None,
            max_width: None,
            align: None,
            elevated: false,
            children: vec![UiNode::Column {
                id: "body".into(),
                gap: Some(2),
                children: vec![
                    UiNode::Row {
                        id: "metrics".into(),
                        gap: Some(2),
                        children: vec![
                            UiNode::Badge {
                                id: "value".into(),
                                text: "${props.value}".into(),
                                tone: UiTone::Info,
                            },
                            UiNode::Text {
                                id: "caption".into(),
                                text: "当前计数值".into(),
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
                            text: "${props.hint}".into(),
                            style: UiTextStyle::Small,
                        }],
                    },
                    UiNode::Toolbar {
                        id: "actions".into(),
                        gap: Some(2),
                        children: vec![
                            UiNode::Button {
                                id: "inc".into(),
                                label: "+1 (当前 ${props.value} 次)".into(),
                                action: "l1.increment".into(),
                                payload: Some(json!({
                                    "delta": 1,
                                    "card": "${props.title}"
                                })),
                                tone: UiTone::Info,
                                selected: false,
                                disabled: false,
                                compact: true,
                            },
                            UiNode::Button {
                                id: "reset".into(),
                                label: "重置 (当前 ${props.value})".into(),
                                action: "l1.reset".into(),
                                payload: None,
                                tone: UiTone::Neutral,
                                selected: false,
                                disabled: false,
                                compact: true,
                            },
                        ],
                    },
                ],
            }],
        }),
    };
    let feature_list = UiComponentDef {
        name: "FeatureList".into(),
        description: Some("Renders an array of feature rows via Each and If".into()),
        props: BTreeMap::from([("items".into(), json!([]))]),
        root: Box::new(UiNode::Column {
            id: "list".into(),
            gap: Some(1),
            children: vec![UiNode::Each {
                id: "row_loop".into(),
                items: "props.items".into(),
                var: Some("feat".into()),
                children: vec![UiNode::Panel {
                    id: "row".into(),
                    title: None,
                    tone: None,
                    grow: false,
                    padding: None,
                    max_width: None,
                    align: None,
                    elevated: false,
                    children: vec![UiNode::Row {
                        id: "line".into(),
                        gap: Some(2),
                        children: vec![
                            UiNode::Badge {
                                id: "tag".into(),
                                text: "${feat.tag}".into(),
                                tone: UiTone::Neutral,
                            },
                            UiNode::Text {
                                id: "text".into(),
                                text: "${feat.text} (#${$index})".into(),
                                style: UiTextStyle::Body,
                            },
                            UiNode::If {
                                id: "if_hot".into(),
                                cond: "feat.highlight".into(),
                                equals: Some(json!(true)),
                                children: vec![UiNode::Badge {
                                    id: "hot".into(),
                                    text: "推荐".into(),
                                    tone: UiTone::Success,
                                }],
                            },
                        ],
                    }],
                }],
            }],
        }),
    };

    UiContribution {
        protocol: UI_PROTOCOL_VERSION,
        surface_id: L1_SURFACE_ID.into(),
        title: Some("L1 自定义积木".into()),
        window: "settings".into(),
        category: Some(L1_SETTINGS_CATEGORY.into()),
        slot: UiSlot::Center,
        order: 5,
        chrome: None,
        root: UiNode::Panel {
            id: "l1_root".into(),
            title: Some("插件自定义组件模板（L1）".into()),
            tone: Some(UiTone::Neutral),
            grow: true,
            padding: None,
            max_width: None,
            align: None,
            elevated: false,
            children: vec![UiNode::Column {
                id: "l1_col".into(),
                gap: Some(2),
                children: vec![
                    UiNode::Text {
                        id: "intro".into(),
                        text: "本页组件由 ui-demo 自己在 components 中定义，授权后经 ui-bridge 展开为标准积木渲染。"
                            .into(),
                        style: UiTextStyle::Muted,
                    },
                    UiNode::Component {
                        id: "primary_card".into(),
                        component: "CounterCard".into(),
                        props: Some(json!({
                            "title": "主计数器",
                            "value": l1_clicks,
                            "hint": "点击按钮回传 ui_action，由回调 updated 模板再次展开刷新。"
                        })),
                    },
                    UiNode::Component {
                        id: "secondary_card".into(),
                        component: "CounterCard".into(),
                        props: Some(json!({
                            "title": "十倍展示卡",
                            "value": l1_clicks * 10
                        })),
                    },
                    UiNode::Component {
                        id: "feature_list".into(),
                        component: "FeatureList".into(),
                        props: Some(json!({
                            "items": [
                                {"tag": "props", "text": "参数默认值与覆盖", "highlight": true},
                                {"tag": "Each", "text": "数组循环与 $index 下标", "highlight": false},
                                {"tag": "If", "text": "条件渲染 equals 比较", "highlight": true}
                            ]
                        })),
                    },
                ],
            }],
        },
        components: vec![counter_card, feature_list],
    }
}

pub(crate) fn handle_l1_action(
    clicks: &mut u64,
    request: &ActionCallbackRequest,
) -> Result<serde_json::Value, RpcError> {
    match request.action.as_str() {
        "l1.increment" => {
            let delta = request
                .payload
                .as_ref()
                .and_then(|p| p.get("delta"))
                .and_then(|v| v.as_u64())
                .unwrap_or(1);
            *clicks = clicks.saturating_add(delta);
            let card = request
                .payload
                .as_ref()
                .and_then(|p| p.get("card"))
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            Ok(json!({"l1_clicks": *clicks, "card": card}))
        }
        "l1.reset" => {
            *clicks = 0;
            Ok(json!({"l1_clicks": *clicks}))
        }
        other => Err(RpcError::new(
            "BAD_REQUEST",
            format!("unknown ui-demo L1 action {other}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_ui::{expand_contribution, validate_contribution};

    #[test]
    fn l1_demo_expands_to_valid_builtin_tree_and_updates_counts() {
        let c = build_l1_contribution(2);
        assert!(
            validate_contribution(&c).is_err(),
            "raw template is not a plain tree"
        );
        let expanded = expand_contribution(&c).unwrap();
        validate_contribution(&expanded).unwrap();
        assert!(expanded.components.is_empty());
        assert_eq!(expanded.category.as_deref(), Some("components"));

        // Two counter instances plus feature list rows are all present with unique ids.
        let out = serde_json::to_string(&expanded.root).unwrap();
        assert!(out.contains("积木卡片 · 主计数器"), "{out}");
        assert!(out.contains("积木卡片 · 十倍展示卡"), "{out}");
        assert!(out.contains("+1 (当前 2 次)"));
        assert!(out.contains("+1 (当前 20 次)"));
        // counter_a hint present; secondary card hint default Null -> omitted.
        assert!(out.contains("点击按钮回传 ui_action"));
        assert!(out.contains("数组循环与 $index 下标 (#1)"));
        assert!(out.contains("推荐"));

        fn find_id_suffix<'a>(node: &'a UiNode, suffix: &str) -> Option<&'a str> {
            if node.id().ends_with(suffix) {
                return Some(node.id());
            }
            node.children()
                .iter()
                .find_map(|c| find_id_suffix(c, suffix))
        }
        let inc_id = find_id_suffix(&expanded.root, "primary_card.card.body.actions.inc")
            .expect("expanded increment button id suffix exists");
        assert!(inc_id.contains("primary_card"));
        let inc_action = expanded.root.find_action(inc_id);
        let (action, payload) =
            inc_action.expect("expanded increment button findable by action id");
        assert_eq!(action, "l1.increment");
        let payload = payload.unwrap();
        assert_eq!(payload["delta"], json!(1));
        assert_eq!(payload["card"], json!("主计数器"));

        // Simulate plugin state update via l1_action -> callback updated tree.
        let mut clicks = 2;
        let req = ActionCallbackRequest {
            surface_id: L1_SURFACE_ID.into(),
            seq: 1,
            node_id: "primary_card.card.body.actions.inc".into(),
            action: "l1.increment".into(),
            payload: Some(json!({"delta": 1, "card": "主计数器"})),
            value: None,
        };
        let result = handle_l1_action(&mut clicks, &req).unwrap();
        assert_eq!(clicks, 3);
        assert_eq!(result["card"], json!("主计数器"));
        let next = expand_contribution(&build_l1_contribution(clicks)).unwrap();
        assert!(serde_json::to_string(&next.root)
            .unwrap()
            .contains("+1 (当前 3 次)"));
    }
}
