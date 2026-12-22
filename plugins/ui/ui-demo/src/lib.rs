#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{RpcError, RpcRequest};
use clevis_ui::{
    ActionCallbackRequest, ActionCallbackResponse, PublishRequest, UiContribution, UiNode, UiSlot,
    UiTextStyle, UiTone, UI_PROTOCOL_VERSION,
};
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const SURFACE_ID: &str = "demo.panel";

struct UiDemo {
    host: HostContext,
    instance_token: String,
    clicks: u64,
    published: bool,
    last_error: Option<String>,
}

impl UiDemo {
    fn contribution(&self) -> UiContribution {
        build_contribution(self.clicks, self.published, self.last_error.as_deref())
    }
}

fn build_contribution(clicks: u64, published: bool, last_error: Option<&str>) -> UiContribution {
    let status = if published {
        "Published through /ui/bridge".to_string()
    } else {
        format!(
            "Not published yet: {}",
            last_error.unwrap_or("waiting for permission")
        )
    };
    UiContribution {
            protocol: UI_PROTOCOL_VERSION,
            surface_id: SURFACE_ID.into(),
            title: Some("UI Demo".into()),
            window: "settings".into(),
            category: None,
            slot: UiSlot::Right,
            order: 10,
            root: UiNode::Panel {
                id: "ui-demo.root".into(),
                title: Some("REMOTE SURFACE // ui-demo".into()),
                tone: Some(UiTone::Neutral),
                grow: false,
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
        }
}

impl UiDemo {
    fn publish(&mut self) -> Result<(), RpcError> {
        let previous = self.published;
        self.published = true;
        let request = PublishRequest {
            contribution: self.contribution(),
            instance_token: Some(self.instance_token.clone()),
        };
        let result = serde_json::to_vec(&request)
            .map_err(|error| RpcError::new("ENCODE", error.to_string()))
            .and_then(|payload| {
                self.host.invoke(
                    rpc::imports::ui_bridge::PATH,
                    rpc::imports::ui_bridge::PUBLISH,
                    payload,
                )
            });
        match result {
            Ok(_) => {
                self.last_error = None;
                Ok(())
            }
            Err(error) => {
                self.published = previous;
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

    fn remove_best_effort(&mut self) {
        if !self.published {
            return;
        }
        let request = clevis_ui::RemoveRequest {
            surface_id: SURFACE_ID.into(),
            instance_token: Some(self.instance_token.clone()),
        };
        let Ok(payload) = serde_json::to_vec(&request) else {
            return;
        };
        let _ = self.host.invoke(
            rpc::imports::ui_bridge::PATH,
            rpc::imports::ui_bridge::REMOVE,
            payload,
        );
        self.published = false;
    }

    fn handle_action(&mut self, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        let request: ActionCallbackRequest = serde_json::from_slice(payload)
            .map_err(|error| RpcError::new("BAD_REQUEST", error.to_string()))?;
        if request.surface_id != SURFACE_ID {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("unknown ui-demo surface: {}", request.surface_id),
            ));
        }
        let result = match (request.node_id.as_str(), request.action.as_str()) {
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
        let response = ActionCallbackResponse {
            result: Some(result),
            updated: Some(self.contribution()),
        };
        serde_json::to_vec(&response).map_err(|error| RpcError::new("ENCODE", error.to_string()))
    }
}

impl Plugin for UiDemo {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        let mut plugin = Self {
            host,
            instance_token: generate_instance_token(),
            clicks: 0,
            published: false,
            last_error: None,
        };
        // Allow startup before an administrator grants ui-demo -> /ui/bridge.
        plugin.publish_best_effort();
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
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        if request.service == rpc::provides::ui_ui_demo::PATH {
            return match request.method.as_str() {
                method if method == rpc::provides::ui_ui_demo::PING => Ok(b"pong ui-demo".to_vec()),
                method if method == rpc::provides::ui_ui_demo::REPUBLISH => {
                    self.publish()?;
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

    #[test]
    fn demo_contribution_is_a_valid_protocol_document() {
        let contribution = build_contribution(2, true, None);
        clevis_ui::validate_contribution(&contribution).unwrap();
        assert_eq!(contribution.slot, UiSlot::Right);
        // Legacy surfaces omit category and default to the core settings category.
        assert_eq!(contribution.category, None);
        assert_eq!(contribution.category_or_default(), "core");
    }
}
