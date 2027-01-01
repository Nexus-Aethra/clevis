#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{RpcError, RpcRequest};
use clevis_ui::{
    svg_data_uri, ActionCallbackRequest, ActionCallbackResponse, PublishRequest, UiAnchor,
    UiAnimation, UiChrome, UiContribution, UiEasing, UiImageFit, UiMotion, UiNode, UiSlot,
    UiTextStyle, UiTone, UI_PROTOCOL_VERSION,
};
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const SURFACE_ID: &str = "demo.panel";
const FIXTURE_LEFT: &str = "demo.codex.left";
const FIXTURE_CENTER: &str = "demo.codex.center";
const FIXTURE_RIGHT: &str = "demo.codex.right";
const FIXTURE_PET: &str = "demo.pet";

mod codex_page;
mod l1_template;

use l1_template::{build_l1_contribution, handle_l1_action, L1_SURFACE_ID};
const FIXTURE_SURFACES: [&str; 4] = [FIXTURE_LEFT, FIXTURE_CENTER, FIXTURE_RIGHT, FIXTURE_PET];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputKind {
    Submit,
    Change,
}

impl InputKind {
    fn label(self) -> &'static str {
        match self {
            Self::Submit => "submit",
            Self::Change => "change",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InputRecord {
    kind: InputKind,
    text: String,
}

impl InputRecord {
    fn display(&self) -> String {
        format!("{}: {}", self.kind.label(), self.text)
    }
}

struct UiDemo {
    host: HostContext,
    instance_token: String,
    clicks: u64,
    published: bool,
    last_error: Option<String>,
    last_input: Option<InputRecord>,
    fixture: bool,
    pet_clicks: u64,
    last_media: Option<String>,
    l1_clicks: u64,
    l1_published: bool,
}

impl UiDemo {
    fn contribution(&self) -> UiContribution {
        build_contribution(
            self.clicks,
            self.published,
            self.last_error.as_deref(),
            self.last_input.as_ref(),
        )
    }

    /// Contributions published together for the media e2e fixture. The legacy
    /// `demo.panel` surface is always first so non-fixture behaviour is intact.
    fn contributions(&self) -> Vec<UiContribution> {
        let mut contributions = vec![self.contribution()];
        if self.fixture {
            contributions.push(build_codex_left());
            contributions.push(build_codex_center());
            contributions.push(build_codex_right(self.last_media.as_deref()));
            contributions.push(build_pet(self.pet_clicks));
        }
        contributions
    }

    fn fixture_contribution(&self, surface_id: &str) -> Option<UiContribution> {
        match surface_id {
            FIXTURE_LEFT => Some(build_codex_left()),
            FIXTURE_CENTER => Some(build_codex_center()),
            FIXTURE_RIGHT => Some(build_codex_right(self.last_media.as_deref())),
            FIXTURE_PET => Some(build_pet(self.pet_clicks)),
            _ => None,
        }
    }
}

fn build_contribution(
    clicks: u64,
    published: bool,
    last_error: Option<&str>,
    last_input: Option<&InputRecord>,
) -> UiContribution {
    let status = if published {
        "Published through /ui/bridge".to_string()
    } else {
        format!(
            "Not published yet: {}",
            last_error.unwrap_or("waiting for permission")
        )
    };
    let input_result = last_input
        .map(InputRecord::display)
        .unwrap_or_else(|| "(none)".to_string());
    UiContribution {
            protocol: UI_PROTOCOL_VERSION,
            surface_id: SURFACE_ID.into(),
            title: Some("UI Demo".into()),
            window: "settings".into(),
            category: None,
            chrome: None,
            slot: UiSlot::Right,
            order: 10,
            root: UiNode::Panel {
                id: "ui-demo.root".into(),
                title: Some("REMOTE SURFACE // ui-demo".into()),
                tone: Some(UiTone::Neutral),
                grow: false,
                padding: None,
                max_width: None,
                align: None,
                elevated: false,
                children: vec![UiNode::Column {
                    id: "ui-demo.body".into(),
                    gap: Some(2),
                    children: vec![
                        UiNode::Row {
                            id: "ui-demo.badges".into(),
                            gap: Some(1),
                            children: vec![
                                UiNode::Badge {
                                    id: "ui-demo.badge.owner".into(),
                                    text: "ui-demo".into(),
                                    tone: UiTone::Info,
                                },
                                UiNode::Badge {
                                    id: "ui-demo.badge.transport".into(),
                                    text: "via ui-bridge".into(),
                                    tone: UiTone::Neutral,
                                },
                            ],
                        },
                        UiNode::Text {
                            id: "ui-demo.desc".into(),
                            text: "Another plugin can drop its own surface into the same window without owning the renderer.".into(),
                            style: UiTextStyle::Muted,
                        },
                        UiNode::Markdown {
                            id: "ui-demo.markdown".into(),
                            text: "# Markdown fixture\n\nRestricted **bold**, *italic*, `inline code` and a [safe link](https://example.com/docs).\n\n- first item\n  - nested item\n1. ordered item\n\n> quoted line\n\n```rust\nfn main() { println!(\"ok\"); }\n```\n\n---".into(),
                            compact: true,
                            reasoning: Some("real reasoning content only shows when provided".into()),
                            reasoning_ms: Some(1250),
                        },
                        UiNode::Divider {
                            id: "ui-demo.divider".into(),
                        },
                        UiNode::KeyValue {
                            id: "ui-demo.clicks".into(),
                            label: "Clicks".into(),
                            value: clicks.to_string(),
                            tone: UiTone::Info,
                        },
                        UiNode::KeyValue {
                            id: "ui-demo.status".into(),
                            label: "Bridge".into(),
                            value: status,
                            tone: UiTone::Neutral,
                        },
                        UiNode::TextInput {
                            id: "ui-demo.query".into(),
                            label: Some("Message".into()),
                            placeholder: Some("Type and press Enter".into()),
                            value: None,
                            action: "query.submit".into(),
                            change_action: Some("query.change".into()),
                            payload: Some(json!({"source": "ui-demo"})),
                            disabled: false,
                            autofocus: false,
                            escape_action: None,
                            image_paste_action: None,
                            live_change: false,
                        },
                        UiNode::KeyValue {
                            id: "ui-demo.input_result".into(),
                            label: "Last input".into(),
                            value: input_result,
                            tone: UiTone::Info,
                        },
                        UiNode::Row {
                            id: "ui-demo.actions".into(),
                            gap: Some(2),
                            children: vec![
                                UiNode::Button {
                                    id: "ui-demo.increment".into(),
                                    label: "Increment".into(),
                                    action: "increment".into(),
                                    payload: Some(json!({"delta": 1})),
                                    tone: UiTone::Info,
                                    selected: false,
                                    disabled: false,
                                    compact: false,
                                },
                                UiNode::Button {
                                    id: "ui-demo.reset".into(),
                                    label: "Reset".into(),
                                    action: "reset".into(),
                                    payload: None,
                                    tone: UiTone::Neutral,
                                    selected: false,
                                    disabled: false,
                                    compact: false,
                                },
                            ],
                        },
                        UiNode::Text {
                            id: "ui-demo.hint".into(),
                            text: "Actions are relayed by ui-bridge to /ui/ui-demo (ui_action); the callback returns an updated surface.".into(),
                            style: UiTextStyle::Small,
                        },
                    ],
                }],
            },
            components: Vec::new(),
        }
}

fn fixture_contribution(
    surface_id: &str,
    slot: UiSlot,
    order: i32,
    root: UiNode,
) -> UiContribution {
    UiContribution {
        protocol: UI_PROTOCOL_VERSION,
        surface_id: surface_id.into(),
        title: Some("UI Demo Media Fixture".into()),
        window: "home".into(),
        category: None,
        chrome: Some(UiChrome::Plain),
        slot,
        order,
        root,
        components: Vec::new(),
    }
}

fn build_codex_left() -> UiContribution {
    fixture_contribution(FIXTURE_LEFT, UiSlot::Left, 0, codex_page::left())
}
fn build_codex_center() -> UiContribution {
    fixture_contribution(FIXTURE_CENTER, UiSlot::Center, 0, codex_page::center())
}
fn build_codex_right(last_media: Option<&str>) -> UiContribution {
    fixture_contribution(
        FIXTURE_RIGHT,
        UiSlot::Right,
        0,
        codex_page::right(last_media),
    )
}
fn build_pet(pet_clicks: u64) -> UiContribution {
    fixture_contribution(
        FIXTURE_PET,
        UiSlot::Center,
        99,
        UiNode::Overlay {
            id: "demo.pet.overlay".into(),
            x: Some(48),
            y: Some(96),
            width: 120,
            height: 128,
            anchor: UiAnchor::BottomRight,
            z: 50,
            scale: None,
            opacity: None,
            action: Some("pet.click".into()),
            payload: Some(json!({"pet": "banana"})),
            animation: Some(UiAnimation {
                duration_ms: 350,
                easing: UiEasing::EaseOut,
            }),
            motion: Some(UiMotion {
                dx: 6,
                dy: -8,
                scale_delta: Some(0.04),
                duration_ms: 1600,
                easing: UiEasing::EaseInOut,
            }),
            follow: None,
            dismiss_action: None,
            backdrop: None,
            children: vec![
                UiNode::Svg {
                    id: "demo.pet.image".into(),
                    src: svg_data_uri(include_bytes!("../assets/pet.svg")),
                    alt: Some("Floating banana pet".into()),
                    fit: UiImageFit::Contain,
                    width: Some(96),
                    height: Some(96),
                    action: None,
                    payload: None,
                },
                UiNode::Text {
                    id: "demo.pet.clicks".into(),
                    text: format!("clicks: {pet_clicks}"),
                    style: UiTextStyle::Small,
                },
            ],
        },
    )
}

impl UiDemo {
    fn publish(&mut self) -> Result<(), RpcError> {
        let previous = self.published;
        self.published = true;
        let mut result = Ok(());
        for contribution in self.contributions() {
            let request = PublishRequest {
                contribution,
                instance_token: Some(self.instance_token.clone()),
            };
            let outcome = serde_json::to_vec(&request)
                .map_err(|error| RpcError::new("ENCODE", error.to_string()))
                .and_then(|payload| {
                    self.host.invoke(
                        rpc::imports::ui_bridge::PATH,
                        rpc::imports::ui_bridge::PUBLISH,
                        payload,
                    )
                });
            if let Err(error) = outcome {
                result = Err(error);
                break;
            }
        }
        match result {
            Ok(_) => {
                self.last_error = None;
                Ok(())
            }
            Err(error) => {
                // Fixture publications are all-or-nothing from the plugin's
                // point of view: mark unpublished so health() retries.
                self.published = if self.fixture { false } else { previous };
                self.last_error = Some(error.to_string());
                Err(error)
            }
        }
    }

    fn publish_best_effort(&mut self) {
        if let Err(error) = self.publish() {
            self.last_error = Some(error.to_string());
        }
    }

    /// Publishes the L1 custom component example surface. Without the granted
    /// `/ui/custom-components` permission ui-bridge answers
    /// PERMISSION_DENIED; in that case keep only the standard demo surface and
    /// remove any previously published template surface.
    fn sync_l1(&mut self) {
        let request = PublishRequest {
            contribution: build_l1_contribution(self.l1_clicks),
            instance_token: Some(self.instance_token.clone()),
        };
        let outcome = serde_json::to_vec(&request)
            .map_err(|error| RpcError::new("ENCODE", error.to_string()))
            .and_then(|payload| {
                self.host.invoke(
                    rpc::imports::ui_bridge::PATH,
                    rpc::imports::ui_bridge::PUBLISH,
                    payload,
                )
            });
        match outcome {
            Ok(_) => {
                self.l1_published = true;
            }
            Err(_) => {
                let was_published = self.l1_published;
                if was_published {
                    self.remove_l1();
                }
                self.l1_published = false;
            }
        }
    }

    fn remove_l1(&mut self) {
        let request = clevis_ui::RemoveRequest {
            surface_id: L1_SURFACE_ID.into(),
            instance_token: Some(self.instance_token.clone()),
        };
        if let Ok(payload) = serde_json::to_vec(&request) {
            let _ = self.host.invoke(
                rpc::imports::ui_bridge::PATH,
                rpc::imports::ui_bridge::REMOVE,
                payload,
            );
        }
    }

    fn remove_best_effort(&mut self) {
        if !self.published && !self.fixture {
            return;
        }
        let mut surface_ids: Vec<&str> = vec![SURFACE_ID];
        if self.fixture {
            surface_ids.extend(FIXTURE_SURFACES);
        }
        for surface_id in surface_ids {
            let request = clevis_ui::RemoveRequest {
                surface_id: surface_id.into(),
                instance_token: Some(self.instance_token.clone()),
            };
            let Ok(payload) = serde_json::to_vec(&request) else {
                continue;
            };
            let _ = self.host.invoke(
                rpc::imports::ui_bridge::PATH,
                rpc::imports::ui_bridge::REMOVE,
                payload,
            );
        }
        self.published = false;
    }

    fn handle_action(&mut self, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        let request: ActionCallbackRequest = serde_json::from_slice(payload)
            .map_err(|error| RpcError::new("BAD_REQUEST", error.to_string()))?;
        let (result, updated) = match request.surface_id.as_str() {
            SURFACE_ID => {
                let result = match (request.node_id.as_str(), request.action.as_str()) {
                    ("ui-demo.query", "query.submit") => {
                        let text = required_input_value(&request)?;
                        self.last_input = Some(InputRecord {
                            kind: InputKind::Submit,
                            text: text.clone(),
                        });
                        json!({
                            "action": "query.submit",
                            "value": text,
                            "payload": request.payload.clone(),
                        })
                    }
                    ("ui-demo.query", "query.change") => {
                        let text = required_input_value(&request)?;
                        self.last_input = Some(InputRecord {
                            kind: InputKind::Change,
                            text: text.clone(),
                        });
                        json!({"changed": text})
                    }
                    ("ui-demo.increment", "increment") => {
                        let delta = request
                            .payload
                            .as_ref()
                            .and_then(|payload| payload.get("delta"))
                            .and_then(|delta| delta.as_u64())
                            .unwrap_or(1);
                        self.clicks = self.clicks.saturating_add(delta);
                        json!({"clicks": self.clicks})
                    }
                    ("ui-demo.reset", "reset") => {
                        self.clicks = 0;
                        json!({"clicks": self.clicks})
                    }
                    _ => {
                        return Err(RpcError::new(
                            "BAD_REQUEST",
                            format!(
                                "unknown ui-demo action {} for node {}",
                                request.action, request.node_id
                            ),
                        ))
                    }
                };
                (result, self.contribution())
            }
            FIXTURE_CENTER if self.fixture => {
                let result = match request.action.as_str() {
                    "codex.send" | "codex.new" => json!({"ok": true}),
                    _ => {
                        return Err(RpcError::new(
                            "BAD_REQUEST",
                            format!(
                                "unknown ui-demo action {} for node {}",
                                request.action, request.node_id
                            ),
                        ))
                    }
                };
                (
                    result,
                    self.fixture_contribution(&request.surface_id)
                        .expect("center fixture"),
                )
            }
            FIXTURE_RIGHT if self.fixture => {
                let result = match request.action.as_str() {
                    "media.png" => {
                        self.last_media = Some("png".into());
                        json!({"media": "png"})
                    }
                    "media.svg" => {
                        self.last_media = Some("svg".into());
                        json!({"media": "svg"})
                    }
                    _ => {
                        return Err(RpcError::new(
                            "BAD_REQUEST",
                            format!(
                                "unknown ui-demo action {} for node {}",
                                request.action, request.node_id
                            ),
                        ))
                    }
                };
                (
                    result,
                    self.fixture_contribution(&request.surface_id)
                        .expect("right fixture"),
                )
            }
            FIXTURE_PET if self.fixture => {
                let result = match request.action.as_str() {
                    "pet.click" => {
                        self.pet_clicks = self.pet_clicks.saturating_add(1);
                        json!({"clicks": self.pet_clicks})
                    }
                    _ => {
                        return Err(RpcError::new(
                            "BAD_REQUEST",
                            format!(
                                "unknown ui-demo action {} for node {}",
                                request.action, request.node_id
                            ),
                        ))
                    }
                };
                (
                    result,
                    self.fixture_contribution(&request.surface_id)
                        .expect("pet fixture"),
                )
            }
            L1_SURFACE_ID => {
                let result = handle_l1_action(&mut self.l1_clicks, &request)?;
                (result, build_l1_contribution(self.l1_clicks))
            }
            _ => {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!("unknown ui-demo surface: {}", request.surface_id),
                ))
            }
        };
        let response = ActionCallbackResponse {
            result: Some(result),
            updated: Some(updated),
        };
        serde_json::to_vec(&response).map_err(|error| RpcError::new("ENCODE", error.to_string()))
    }
}

impl Plugin for UiDemo {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        let fixture = matches!(
            std::env::var("CLEVIS_UI_DEMO_FIXTURE").as_deref(),
            Ok("media") | Ok("1")
        );
        let mut plugin = Self {
            host,
            instance_token: generate_instance_token(),
            clicks: 0,
            published: false,
            last_error: None,
            last_input: None,
            fixture,
            pet_clicks: 0,
            last_media: None,
            l1_clicks: 0,
            l1_published: false,
        };
        // Allow startup before an administrator grants ui-demo -> /ui/bridge.
        plugin.publish_best_effort();
        plugin.sync_l1();
        Ok(plugin)
    }

    fn health(&mut self) -> Result<(), RpcError> {
        if !self.published {
            self.publish_best_effort();
        }
        Ok(())
    }

    fn deactivate(&mut self) {
        self.remove_best_effort();
        self.remove_l1();
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        if request.service == rpc::provides::ui_ui_demo::PATH {
            return match request.method.as_str() {
                method if method == rpc::provides::ui_ui_demo::PING => Ok(b"pong ui-demo".to_vec()),
                method if method == rpc::provides::ui_ui_demo::REPUBLISH => {
                    self.publish()?;
                    self.sync_l1();
                    serde_json::to_vec(&self.contribution())
                        .map_err(|error| RpcError::new("ENCODE", error.to_string()))
                }
                method if method == rpc::provides::ui_ui_demo::UI_ACTION => {
                    self.handle_action(&request.payload)
                }
                _ => Err(RpcError::new("NOT_FOUND", "unknown ui-demo method")),
            };
        }
        Err(RpcError::new("NOT_FOUND", "unknown ui-demo interface"))
    }
}

fn required_input_value(request: &ActionCallbackRequest) -> Result<String, RpcError> {
    match request.value.as_ref() {
        Some(serde_json::Value::String(text)) => Ok(text.clone()),
        Some(_) => Err(RpcError::new(
            "BAD_REQUEST",
            "text input action value must be a string",
        )),
        None => Err(RpcError::new(
            "BAD_REQUEST",
            "text input action requires a string value",
        )),
    }
}

fn generate_instance_token() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!(
        "{nanos:x}-{:x}-{:x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

export_plugin!(UiDemo, "ui-demo", "0.1.0");

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_ui::UiScrollAxis;

    fn find_node<'a>(node: &'a UiNode, id: &str) -> Option<&'a UiNode> {
        if node.id() == id {
            return Some(node);
        }
        node.children()
            .iter()
            .find_map(|child| find_node(child, id))
    }

    #[test]
    fn demo_contribution_is_a_valid_protocol_document() {
        let contribution = build_contribution(2, true, None, None);
        clevis_ui::validate_contribution(&contribution).unwrap();
        assert_eq!(contribution.slot, UiSlot::Right);
        // Legacy surfaces omit category and default to the core settings category.
        assert_eq!(contribution.category, None);
        assert_eq!(contribution.category_or_default(), "core");
    }

    #[test]
    fn demo_contribution_declares_text_input_and_result_nodes() {
        let contribution = build_contribution(0, true, None, None);
        clevis_ui::validate_contribution(&contribution).unwrap();

        let input = contribution
            .root
            .find_text_input("ui-demo.query")
            .expect("query text input node");
        assert_eq!(input.action, "query.submit");
        assert_eq!(input.change_action, Some("query.change"));
        assert_eq!(input.payload, Some(&json!({"source": "ui-demo"})));
        assert_eq!(input.value, None);

        match find_node(&contribution.root, "ui-demo.query").expect("query node") {
            UiNode::TextInput {
                id,
                label,
                placeholder,
                value,
                action,
                change_action,
                payload,
                disabled,
                autofocus,
                escape_action: _,
                image_paste_action: _,
                live_change: _,
            } => {
                assert!(!autofocus);
                assert_eq!(id, "ui-demo.query");
                assert_eq!(label.as_deref(), Some("Message"));
                assert_eq!(placeholder.as_deref(), Some("Type and press Enter"));
                assert_eq!(value.as_deref(), None);
                assert_eq!(action, "query.submit");
                assert_eq!(change_action.as_deref(), Some("query.change"));
                assert_eq!(payload, &Some(json!({"source": "ui-demo"})));
                assert!(!*disabled);
            }
            other => panic!("expected text input node, got {other:?}"),
        }

        match find_node(&contribution.root, "ui-demo.input_result").expect("result node") {
            UiNode::KeyValue {
                id,
                label,
                value,
                tone,
            } => {
                assert_eq!(id, "ui-demo.input_result");
                assert_eq!(label, "Last input");
                assert_eq!(value, "(none)");
                assert_eq!(*tone, UiTone::Info);
            }
            other => panic!("expected key value node, got {other:?}"),
        }
    }

    #[test]
    fn demo_contribution_renders_last_text_input() {
        let submitted = InputRecord {
            kind: InputKind::Submit,
            text: "hello input".into(),
        };
        let contribution = build_contribution(1, true, None, Some(&submitted));
        clevis_ui::validate_contribution(&contribution).unwrap();
        match find_node(&contribution.root, "ui-demo.input_result").unwrap() {
            UiNode::KeyValue { value, .. } => assert_eq!(value, "submit: hello input"),
            other => panic!("expected key value node, got {other:?}"),
        }

        let changed = InputRecord {
            kind: InputKind::Change,
            text: "draft text".into(),
        };
        let contribution = build_contribution(1, true, None, Some(&changed));
        clevis_ui::validate_contribution(&contribution).unwrap();
        match find_node(&contribution.root, "ui-demo.input_result").unwrap() {
            UiNode::KeyValue { value, .. } => assert_eq!(value, "change: draft text"),
            other => panic!("expected key value node, got {other:?}"),
        }
    }

    #[test]
    fn text_input_value_requires_a_string() {
        let request = |value: Option<serde_json::Value>| ActionCallbackRequest {
            surface_id: SURFACE_ID.into(),
            seq: 1,
            node_id: "ui-demo.query".into(),
            action: "query.submit".into(),
            payload: None,
            value,
        };
        assert_eq!(
            required_input_value(&request(Some(json!("hello")))).unwrap(),
            "hello"
        );
        assert_eq!(
            required_input_value(&request(None)).unwrap_err().code,
            "BAD_REQUEST"
        );
        assert_eq!(
            required_input_value(&request(Some(json!(42))))
                .unwrap_err()
                .code,
            "BAD_REQUEST"
        );
    }

    #[test]
    fn fixture_contributions_are_valid_plain_home_surfaces() {
        let left = build_codex_left();
        let center = build_codex_center();
        let right = build_codex_right(None);
        let right_png = build_codex_right(Some("png"));
        let pet = build_pet(0);

        for contribution in [&left, &center, &right, &right_png, &pet] {
            clevis_ui::validate_contribution(contribution).unwrap();
            assert_eq!(contribution.window, "home");
            assert_eq!(contribution.category, None);
            assert_eq!(contribution.chrome, Some(UiChrome::Plain));
            assert_eq!(contribution.protocol, UI_PROTOCOL_VERSION);
        }

        assert_eq!(left.surface_id, FIXTURE_LEFT);
        assert_eq!(left.slot, UiSlot::Left);
        assert_eq!(left.order, 0);
        assert_eq!(center.surface_id, FIXTURE_CENTER);
        assert_eq!(center.slot, UiSlot::Center);
        assert_eq!(center.order, 0);
        assert_eq!(right.surface_id, FIXTURE_RIGHT);
        assert_eq!(right.slot, UiSlot::Right);
        assert_eq!(right.order, 0);
        assert_eq!(pet.surface_id, FIXTURE_PET);
        assert_eq!(pet.slot, UiSlot::Center);
        assert_eq!(pet.order, 99);

        match find_node(&right.root, "codex.png").expect("png node") {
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
                assert!(src.starts_with("data:image/png;base64,"));
                assert_eq!(alt.as_deref(), Some("PNG test fixture"));
                assert_eq!(*fit, UiImageFit::Contain);
                assert_eq!((*width, *height), (Some(96), Some(96)));
                assert_eq!(action.as_deref(), Some("media.png"));
                assert_eq!(payload, &Some(json!({"asset": "png"})));
            }
            other => panic!("expected image node, got {other:?}"),
        }
        match find_node(&right.root, "codex.svg").expect("svg node") {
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
                assert!(src.starts_with("data:image/svg+xml;base64,"));
                assert_eq!(alt.as_deref(), Some("SVG test fixture"));
                assert_eq!(*fit, UiImageFit::Contain);
                assert_eq!((*width, *height), (Some(96), Some(96)));
                assert_eq!(action.as_deref(), Some("media.svg"));
                assert_eq!(payload, &Some(json!({"asset": "svg"})));
            }
            other => panic!("expected svg node, got {other:?}"),
        }
        match find_node(&right.root, "codex.kv.last_media").expect("last media node") {
            UiNode::KeyValue { value, .. } => assert_eq!(value, "(none)"),
            other => panic!("expected key value node, got {other:?}"),
        }
        match find_node(&right_png.root, "codex.kv.last_media").expect("last media node") {
            UiNode::KeyValue { value, tone, .. } => {
                assert_eq!(value, "png");
                assert_eq!(*tone, UiTone::Info);
            }
            other => panic!("expected key value node, got {other:?}"),
        }

        match find_node(&center.root, "codex.messages").expect("scroll node") {
            UiNode::Scroll {
                axis,
                grow,
                children,
                ..
            } => {
                assert_eq!(*axis, UiScrollAxis::Vertical);
                assert!(*grow);
                assert!(matches!(
                    children.as_slice(),
                    [UiNode::Column { id, .. }] if id == "codex.messages.col"
                ));
            }
            other => panic!("expected scroll node, got {other:?}"),
        }
        for index in 1..=8 {
            let id = format!("codex.msg.{index}");
            assert!(find_node(&center.root, &id).is_some(), "missing {id}");
        }
        match find_node(&center.root, "codex.msg.2.text").expect("long message text") {
            UiNode::Text { text, .. } => {
                assert!(text.len() > 400, "long message is {} bytes", text.len())
            }
            other => panic!("expected text node, got {other:?}"),
        }
        match find_node(&center.root, "codex.composer").expect("composer node") {
            UiNode::TextInput {
                placeholder,
                action,
                change_action,
                value,
                ..
            } => {
                assert_eq!(placeholder.as_deref(), Some("Message Banana…"));
                assert_eq!(action, "codex.send");
                assert_eq!(*change_action, None);
                assert_eq!(*value, None);
            }
            other => panic!("expected text input node, got {other:?}"),
        }

        match find_node(&pet.root, "demo.pet.overlay").expect("overlay node") {
            UiNode::Overlay {
                anchor,
                z,
                x,
                y,
                width,
                height,
                action,
                payload,
                animation,
                motion,
                ..
            } => {
                assert_eq!(*anchor, UiAnchor::BottomRight);
                assert_eq!((*x, *y), (Some(48), Some(96)));
                assert_eq!((*width, *height), (120, 128));
                assert_eq!(*z, 50);
                assert_eq!(action.as_deref(), Some("pet.click"));
                assert_eq!(payload, &Some(json!({"pet": "banana"})));
                assert_eq!(
                    *animation,
                    Some(UiAnimation {
                        duration_ms: 350,
                        easing: UiEasing::EaseOut,
                    })
                );
                assert_eq!(
                    *motion,
                    Some(UiMotion {
                        dx: 6,
                        dy: -8,
                        scale_delta: Some(0.04),
                        duration_ms: 1600,
                        easing: UiEasing::EaseInOut,
                    })
                );
            }
            other => panic!("expected overlay node, got {other:?}"),
        }
        match find_node(&pet.root, "demo.pet.image").expect("pet image node") {
            UiNode::Svg { src, action, .. } => {
                assert!(src.starts_with("data:image/svg+xml;base64,"));
                assert_eq!(*action, None);
            }
            other => panic!("expected svg node, got {other:?}"),
        }
    }

    #[test]
    fn fixture_pet_clicks_update_rendered_label() {
        let initial = build_pet(0);
        clevis_ui::validate_contribution(&initial).unwrap();
        match find_node(&initial.root, "demo.pet.clicks").unwrap() {
            UiNode::Text { text, style, .. } => {
                assert_eq!(text, "clicks: 0");
                assert_eq!(*style, UiTextStyle::Small);
            }
            other => panic!("expected text node, got {other:?}"),
        }

        let clicked = build_pet(1);
        clevis_ui::validate_contribution(&clicked).unwrap();
        match find_node(&clicked.root, "demo.pet.clicks").unwrap() {
            UiNode::Text { text, .. } => assert_eq!(text, "clicks: 1"),
            other => panic!("expected text node, got {other:?}"),
        }
        assert_ne!(initial.root, clicked.root);
    }
}
