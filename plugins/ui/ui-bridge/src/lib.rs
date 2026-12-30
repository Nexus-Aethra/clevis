#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;
mod state;

use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{RpcError, RpcRequest};
use clevis_ui::{
    expand_contribution, has_component_templates, validate_action_callback_response,
    validate_identifier, ActionCallbackResponse, ActionRequest, MountCheckRequest, PublishRequest,
    RemoveRequest, SyncRequest, MAX_RENDERER_REQUEST_BYTES,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use state::{component_permission_error, BridgeCore};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

struct UiBridge {
    host: HostContext,
    core: BridgeCore,
}

impl UiBridge {
    fn allow_component_templates(&self, plugin_id: &str) -> bool {
        self.host
            .plugin_permission_allowed(Some(plugin_id), clevis_ui::UI_COMPONENT_TEMPLATE_PERMISSION)
            .unwrap_or(false)
    }

    fn handle_publish(&mut self, caller: &str, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        ensure_contributor(caller)?;
        ensure_not_self(caller)?;
        let request: PublishRequest = decode_json(payload)?;
        let allow = self.allow_component_templates(caller);
        let response = self.core.publish_with_permissions(caller, request, allow)?;
        encode_json(&response)
    }

    fn handle_check(&self, caller: &str, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        ensure_contributor(caller)?;
        ensure_not_self(caller)?;
        let request: MountCheckRequest = decode_json(payload)?;
        let mut contribution = request.contribution;
        if has_component_templates(&contribution) {
            if !self.allow_component_templates(caller) {
                return Err(component_permission_error(caller));
            }
            contribution = expand_contribution(&contribution)
                .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
        }
        clevis_ui::validate_contribution(&contribution)
            .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
        encode_json(&self.core.check_mount(caller, &contribution))
    }

    fn handle_remove(&mut self, caller: &str, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        ensure_contributor(caller)?;
        ensure_not_self(caller)?;
        let request: RemoveRequest = decode_json(payload)?;
        let response = self.core.remove(caller, request)?;
        encode_json(&response)
    }

    fn handle_sync(&mut self, caller: &str, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        ensure_renderer(caller)?;
        let payload = if payload.is_empty() {
            b"{}".as_slice()
        } else {
            payload
        };
        let request: SyncRequest = decode_json(payload)?;
        let response = self.core.sync(request);
        encode_json(&response)
    }

    fn handle_action(&mut self, caller: &str, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        ensure_renderer(caller)?;
        let request: ActionRequest = decode_json(payload)?;
        let prepared = self.core.prepare_action(&request)?;
        let callback_path = format!("/ui/{}", prepared.owner);
        if callback_path == rpc::provides::ui_bridge::PATH {
            return Err(RpcError::new(
                "ACTION_UNAVAILABLE",
                "ui-bridge cannot dispatch actions to its own service path",
            ));
        }
        let callback_payload = encode_json(&prepared.callback)?;
        let reply = self
            .host
            .invoke(
                &callback_path,
                rpc::imports::ui::UI_ACTION,
                callback_payload,
            )
            .map_err(|error| {
                if matches!(error.code.as_str(), "NOT_FOUND" | "PERMISSION_DENIED") {
                    RpcError::new(
                        "ACTION_UNAVAILABLE",
                        format!(
                            "action handler {callback_path} is unavailable: {}",
                            error.message
                        ),
                    )
                } else {
                    error
                }
            })?;
        let mut callback: ActionCallbackResponse =
            serde_json::from_slice(&reply).map_err(|error| {
                RpcError::new(
                    "BAD_RESPONSE",
                    format!("decode action callback response: {error}"),
                )
            })?;
        if let Some(updated) = callback.updated.take() {
            if has_component_templates(&updated) {
                if !self.allow_component_templates(&prepared.owner) {
                    return Err(component_permission_error(&prepared.owner));
                }
                let expanded = expand_contribution(&updated)
                    .map_err(|message| RpcError::new("INVALID_RESPONSE", message))?;
                callback.updated = Some(expanded);
            } else {
                callback.updated = Some(updated);
            }
        }
        validate_action_callback_response(&callback, &prepared.surface_id)
            .map_err(|message| RpcError::new("INVALID_RESPONSE", message))?;
        if let Some(updated) = callback.updated {
            self.core
                .apply_callback_update(&prepared.owner, &prepared.surface_id, updated)?;
        }
        let response = self.core.action_response(callback.result);
        encode_json(&response)
    }
}

impl Plugin for UiBridge {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self {
            host,
            core: BridgeCore::new(generate_bridge_id()),
        })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        if request.service != rpc::provides::ui_bridge::PATH {
            return Err(RpcError::new("NOT_FOUND", "unknown ui-bridge interface"));
        }
        if request.payload.len() > MAX_RENDERER_REQUEST_BYTES {
            return Err(RpcError::new(
                "LIMIT_EXCEEDED",
                format!("ui-bridge request exceeds {MAX_RENDERER_REQUEST_BYTES} bytes"),
            ));
        }
        let caller = self
            .host
            .caller_id()
            .map_err(|error| RpcError::new("HOST_ERROR", error.to_string()))?;
        match request.method.as_str() {
            method if method == rpc::provides::ui_bridge::PUBLISH => {
                self.handle_publish(&caller, &request.payload)
            }
            method if method == rpc::provides::ui_bridge::CHECK => {
                self.handle_check(&caller, &request.payload)
            }
            method if method == rpc::provides::ui_bridge::REMOVE => {
                self.handle_remove(&caller, &request.payload)
            }
            method if method == rpc::provides::ui_bridge::SYNC => {
                self.handle_sync(&caller, &request.payload)
            }
            method if method == rpc::provides::ui_bridge::ACTION => {
                self.handle_action(&caller, &request.payload)
            }
            _ => Err(RpcError::new("NOT_FOUND", "unknown ui-bridge method")),
        }
    }
}

fn encode_json<T: Serialize>(value: &T) -> Result<Vec<u8>, RpcError> {
    serde_json::to_vec(value).map_err(|error| RpcError::new("ENCODE", error.to_string()))
}

fn decode_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, RpcError> {
    serde_json::from_slice(bytes).map_err(|error| RpcError::new("BAD_REQUEST", error.to_string()))
}

fn is_renderer_identity(caller: &str) -> bool {
    matches!(caller, "cli" | "host" | "cli-control")
}

fn ensure_contributor(caller: &str) -> Result<(), RpcError> {
    if is_renderer_identity(caller) {
        return Err(RpcError::new(
            "PERMISSION_DENIED",
            "renderer identities cannot publish or remove UI surfaces",
        ));
    }
    validate_identifier(caller, "caller identity", 128)
        .map_err(|message| RpcError::new("PERMISSION_DENIED", message))
}

fn ensure_not_self(caller: &str) -> Result<(), RpcError> {
    if caller == rpc::PLUGIN_ID {
        return Err(RpcError::new(
            "PERMISSION_DENIED",
            "ui-bridge cannot contribute surfaces to itself",
        ));
    }
    Ok(())
}

fn ensure_renderer(caller: &str) -> Result<(), RpcError> {
    if !is_renderer_identity(caller) {
        return Err(RpcError::new(
            "PERMISSION_DENIED",
            "only an authenticated control renderer may sync or submit UI actions",
        ));
    }
    Ok(())
}

fn generate_bridge_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!(
        "{:x}-{:x}-{:x}",
        nanos,
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

export_plugin!(UiBridge, "ui-bridge", "0.1.0");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contributor_and_renderer_roles_are_separated() {
        assert!(ensure_contributor("ui-demo").is_ok());
        assert!(ensure_not_self("ui-demo").is_ok());
        assert_eq!(
            ensure_not_self("ui-bridge").unwrap_err().code,
            "PERMISSION_DENIED"
        );
        assert_eq!(
            ensure_contributor("cli").unwrap_err().code,
            "PERMISSION_DENIED"
        );
        assert!(ensure_renderer("cli").is_ok());
        assert!(ensure_renderer("host").is_ok());
        assert_eq!(
            ensure_renderer("ui-demo").unwrap_err().code,
            "PERMISSION_DENIED"
        );
    }
}
