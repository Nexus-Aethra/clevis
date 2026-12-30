use clevis_rpc::RpcError;
use clevis_ui::{
    expand_contribution, has_component_templates, sort_surfaces, validate_contribution,
    validate_identifier, validate_text_input_value, ActionCallbackRequest, ActionRequest,
    ActionResponse, MountCheckResponse, MountConflict, PublishRequest, PublishResponse,
    RemoveRequest, RemoveResponse, SyncRequest, SyncResponse, UiContribution, UiNode, UiSurface,
    MAX_SURFACES, UI_COMPONENT_TEMPLATE_PERMISSION, UI_PROTOCOL_VERSION,
};

fn find_text_input_escape_action<'a>(node: &'a UiNode, node_id: &str) -> Option<&'a str> {
    if node.id() == node_id {
        if let UiNode::TextInput {
            escape_action: Some(action),
            ..
        } = node
        {
            return Some(action.as_str());
        }
    }
    node.children()
        .iter()
        .find_map(|child| find_text_input_escape_action(child, node_id))
}

fn find_text_input_image_paste_action<'a>(node: &'a UiNode, node_id: &str) -> Option<&'a str> {
    if node.id() == node_id {
        if let UiNode::TextInput {
            image_paste_action: Some(action),
            ..
        } = node
        {
            return Some(action.as_str());
        }
    }
    node.children()
        .iter()
        .find_map(|child| find_text_input_image_paste_action(child, node_id))
}

fn find_dismiss_action<'a>(node: &'a UiNode, node_id: &str) -> Option<&'a str> {
    if node.id() == node_id {
        if let UiNode::Overlay {
            dismiss_action: Some(action),
            ..
        } = node
        {
            return Some(action.as_str());
        }
    }
    node.children()
        .iter()
        .find_map(|child| find_dismiss_action(child, node_id))
}
use serde_json::Value;
use std::collections::BTreeMap;

pub(crate) fn component_permission_error(caller: &str) -> RpcError {
    RpcError::new(
        "PERMISSION_DENIED",
        format!(
            "component templates for '{caller}' require permission {UI_COMPONENT_TEMPLATE_PERMISSION} (authorize with: clevis vkernel grant <vkernel> {caller} {UI_COMPONENT_TEMPLATE_PERMISSION})"
        ),
    )
}

#[derive(Debug, Clone)]
pub struct StoredSurface {
    pub contribution: UiContribution,
    pub seq: u64,
    pub instance_token: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PreparedAction {
    pub owner: String,
    pub surface_id: String,
    pub callback: ActionCallbackRequest,
}

pub struct BridgeCore {
    bridge_id: String,
    seq: u64,
    surfaces: BTreeMap<(String, String), StoredSurface>,
}

impl BridgeCore {
    pub fn new(bridge_id: String) -> Self {
        Self {
            bridge_id,
            seq: 0,
            surfaces: BTreeMap::new(),
        }
    }

    /// Publish a surface. Template component surfaces are only accepted when
    /// `allow_components` is true (checked by the RPC layer against the runtime
    /// permission store) and are expanded to plain built-in nodes before storage.
    pub fn publish_with_permissions(
        &mut self,
        owner: &str,
        request: PublishRequest,
        allow_components: bool,
    ) -> Result<PublishResponse, RpcError> {
        validate_identifier(owner, "caller identity", 128)
            .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
        let surface_id = request.contribution.surface_id.clone();
        let mut contribution = request.contribution;
        if has_component_templates(&contribution) {
            if !allow_components {
                return Err(component_permission_error(owner));
            }
            contribution = expand_contribution(&contribution)
                .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
        }
        validate_contribution(&contribution)
            .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
        if let Some(token) = &request.instance_token {
            validate_identifier(token, "instance_token", 128)
                .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
        }
        let key = (owner.to_string(), surface_id.clone());
        if !self.surfaces.contains_key(&key) && self.surfaces.len() >= MAX_SURFACES {
            return Err(RpcError::new(
                "LIMIT_EXCEEDED",
                format!("ui-bridge holds at most {MAX_SURFACES} surfaces"),
            ));
        }
        self.ensure_mount_available(&key, &contribution)?;
        if let Some(stored) = self.surfaces.get_mut(&key) {
            if stored.contribution != contribution {
                self.seq = self.seq.saturating_add(1);
                stored.contribution = contribution;
                stored.seq = self.seq;
            }
            // A replacement generation republishes the same content under a
            // new token; the old generation's delayed deactivate must not
            // remove this surface.
            stored.instance_token = request.instance_token;
        } else {
            self.seq = self.seq.saturating_add(1);
            self.surfaces.insert(
                key,
                StoredSurface {
                    contribution,
                    seq: self.seq,
                    instance_token: request.instance_token,
                },
            );
        }
        Ok(PublishResponse {
            owner: owner.to_string(),
            surface_id,
            seq: self.seq,
        })
    }

    pub fn check_mount(&self, owner: &str, contribution: &UiContribution) -> MountCheckResponse {
        let key = (owner.to_string(), contribution.surface_id.clone());
        let conflict = self.mount_conflict(&key, contribution);
        MountCheckResponse {
            owner: owner.to_string(),
            surface_id: contribution.surface_id.clone(),
            ok: conflict.is_none(),
            conflict,
        }
    }

    fn ensure_mount_available(
        &self,
        key: &(String, String),
        contribution: &UiContribution,
    ) -> Result<(), RpcError> {
        if let Some(conflict) = self.mount_conflict(key, contribution) {
            return Err(RpcError::new(
                "MOUNT_CONFLICT",
                format!(
                    "mount conflict at {}/{}:{} order {} is already used by {}/{}",
                    conflict.window,
                    conflict.slot.as_str(),
                    contribution.surface_id,
                    conflict.order,
                    conflict.owner,
                    conflict.surface_id
                ),
            ));
        }
        Ok(())
    }

    fn mount_conflict(
        &self,
        key: &(String, String),
        contribution: &UiContribution,
    ) -> Option<MountConflict> {
        self.surfaces.iter().find_map(|(other_key, stored)| {
            if other_key == key {
                return None;
            }
            let other = &stored.contribution;
            let same_mount = other.window == contribution.window
                && mount_category(other) == mount_category(contribution)
                && other.slot == contribution.slot
                && other.order == contribution.order;
            same_mount.then(|| MountConflict {
                owner: other_key.0.clone(),
                surface_id: other_key.1.clone(),
                window: other.window.clone(),
                slot: other.slot,
                order: other.order,
            })
        })
    }

    pub fn remove(
        &mut self,
        owner: &str,
        request: RemoveRequest,
    ) -> Result<RemoveResponse, RpcError> {
        validate_identifier(&request.surface_id, "surface_id", 64)
            .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
        if let Some(token) = &request.instance_token {
            validate_identifier(token, "instance_token", 128)
                .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
        }
        let key = (owner.to_string(), request.surface_id);
        let matches_token = self
            .surfaces
            .get(&key)
            .map(|stored| stored.instance_token == request.instance_token)
            .unwrap_or(false);
        let removed = matches_token && self.surfaces.remove(&key).is_some();
        if removed {
            self.seq = self.seq.saturating_add(1);
        }
        Ok(RemoveResponse {
            removed,
            seq: self.seq,
        })
    }

    pub fn sync(&self, request: SyncRequest) -> SyncResponse {
        let unchanged = request.bridge_id.as_deref() == Some(self.bridge_id.as_str())
            && request.since_seq == Some(self.seq);
        let surfaces = if unchanged {
            Vec::new()
        } else {
            let mut surfaces: Vec<UiSurface> = self
                .surfaces
                .iter()
                .map(|((owner, _), stored)| UiSurface {
                    owner: owner.clone(),
                    seq: stored.seq,
                    contribution: stored.contribution.clone(),
                })
                .collect();
            sort_surfaces(&mut surfaces);
            surfaces
        };
        SyncResponse {
            protocol: UI_PROTOCOL_VERSION,
            bridge_id: self.bridge_id.clone(),
            seq: self.seq,
            changed: !unchanged,
            surfaces,
        }
    }

    pub fn prepare_action(&self, request: &ActionRequest) -> Result<PreparedAction, RpcError> {
        if request.bridge_id != self.bridge_id {
            return Err(RpcError::new(
                "STALE_BRIDGE",
                "renderer is attached to a different ui-bridge generation",
            ));
        }
        validate_identifier(&request.owner, "owner", 128)
            .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
        validate_identifier(&request.surface_id, "surface_id", 64)
            .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
        let key = (request.owner.clone(), request.surface_id.clone());
        let stored = self
            .surfaces
            .get(&key)
            .ok_or_else(|| RpcError::new("NOT_FOUND", "surface does not exist"))?;
        if stored.seq != request.seq {
            return Err(RpcError::new(
                "STALE_SURFACE",
                format!(
                    "surface changed: renderer has {}, bridge has {}",
                    request.seq, stored.seq
                ),
            ));
        }
        if let Some(input) = stored.contribution.root.find_text_input(&request.node_id) {
            let escape_action =
                find_text_input_escape_action(&stored.contribution.root, &request.node_id);
            let image_paste_action =
                find_text_input_image_paste_action(&stored.contribution.root, &request.node_id);
            let is_image_paste = image_paste_action == Some(request.action.as_str());
            let action_matches = request.action == input.action
                || input.change_action == Some(request.action.as_str())
                || escape_action == Some(request.action.as_str())
                || is_image_paste;
            if !action_matches {
                let message = match input.change_action {
                    Some(change_action) => format!(
                        "node {} declares text input actions {} or {change_action}, not {}",
                        request.node_id, input.action, request.action
                    ),
                    None => format!(
                        "node {} declares text input action {}, not {}",
                        request.node_id, input.action, request.action
                    ),
                };
                return Err(RpcError::new("INVALID_ACTION", message));
            }
            if is_image_paste {
                let value = request.value.clone().ok_or_else(|| {
                    RpcError::new(
                        "BAD_REQUEST",
                        "image paste action requires a storage reference value",
                    )
                })?;
                if !value.is_object() {
                    return Err(RpcError::new(
                        "BAD_REQUEST",
                        "image paste action value must be an object",
                    ));
                }
                return Ok(PreparedAction {
                    owner: request.owner.clone(),
                    surface_id: request.surface_id.clone(),
                    callback: ActionCallbackRequest {
                        surface_id: request.surface_id.clone(),
                        seq: stored.seq,
                        node_id: request.node_id.clone(),
                        action: request.action.clone(),
                        payload: input.payload.cloned(),
                        value: Some(value),
                    },
                });
            }
            let text = match &request.value {
                Some(Value::String(text)) => text,
                Some(_) => {
                    return Err(RpcError::new(
                        "BAD_REQUEST",
                        "text input action value must be a string",
                    ))
                }
                None => {
                    return Err(RpcError::new(
                        "BAD_REQUEST",
                        "text input action requires a string value",
                    ))
                }
            };
            validate_text_input_value(text)
                .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
            return Ok(PreparedAction {
                owner: request.owner.clone(),
                surface_id: request.surface_id.clone(),
                callback: ActionCallbackRequest {
                    surface_id: request.surface_id.clone(),
                    seq: stored.seq,
                    node_id: request.node_id.clone(),
                    action: request.action.clone(),
                    payload: input.payload.cloned(),
                    value: Some(Value::String(text.clone())),
                },
            });
        }
        let found_action = stored.contribution.root.find_action(&request.node_id);
        let dismiss_action = find_dismiss_action(&stored.contribution.root, &request.node_id);
        let (action, payload) = match found_action {
            Some((action, payload)) if action == request.action => (action, payload),
            Some((action, payload)) => {
                if dismiss_action == Some(request.action.as_str()) {
                    (request.action.as_str(), payload)
                } else {
                    return Err(RpcError::new(
                        "INVALID_ACTION",
                        format!(
                            "node {} declares action {action}, not {}",
                            request.node_id, request.action
                        ),
                    ));
                }
            }
            None => match dismiss_action {
                Some(action) if action == request.action => (request.action.as_str(), None),
                Some(action) => {
                    return Err(RpcError::new(
                        "INVALID_ACTION",
                        format!(
                            "node {} declares action {action}, not {}",
                            request.node_id, request.action
                        ),
                    ));
                }
                None => {
                    return Err(RpcError::new(
                        "INVALID_ACTION",
                        "node is not an actionable button or list item",
                    ));
                }
            },
        };
        Ok(PreparedAction {
            owner: request.owner.clone(),
            surface_id: request.surface_id.clone(),
            callback: ActionCallbackRequest {
                surface_id: request.surface_id.clone(),
                seq: stored.seq,
                node_id: request.node_id.clone(),
                action: action.to_string(),
                payload: payload.cloned(),
                value: request.value.clone(),
            },
        })
    }

    pub fn apply_callback_update(
        &mut self,
        owner: &str,
        surface_id: &str,
        updated: UiContribution,
    ) -> Result<u64, RpcError> {
        if updated.surface_id != surface_id {
            return Err(RpcError::new(
                "INVALID_RESPONSE",
                "action callback must keep the same surface_id",
            ));
        }
        validate_contribution(&updated)
            .map_err(|message| RpcError::new("INVALID_RESPONSE", message))?;
        let key = (owner.to_string(), surface_id.to_string());
        if !self.surfaces.contains_key(&key) {
            return Err(RpcError::new(
                "STALE_SURFACE",
                "surface was removed while its action was running",
            ));
        }
        self.ensure_mount_available(&key, &updated)?;
        let stored = self.surfaces.get_mut(&key).expect("checked surface exists");
        self.seq = self.seq.saturating_add(1);
        let surface_seq = self.seq;
        stored.contribution = updated;
        stored.seq = surface_seq;
        Ok(surface_seq)
    }

    pub fn action_response(&self, result: Option<serde_json::Value>) -> ActionResponse {
        ActionResponse {
            ok: true,
            seq: self.seq,
            result,
        }
    }

    #[cfg(test)]
    fn surface_count(&self) -> usize {
        self.surfaces.len()
    }
}

/// Category is part of the mount identity only for settings surfaces; other
/// windows keep the original window/slot/order conflict rule.
fn mount_category(contribution: &UiContribution) -> &str {
    if contribution.window == "settings" {
        contribution.category_or_default()
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_ui::{UiComponentDef, UiNode, UiSlot, UiTone, UI_PROTOCOL_VERSION};

    fn text_node(id: &str, text: &str) -> UiNode {
        UiNode::Text {
            id: id.into(),
            text: text.into(),
            style: clevis_ui::UiTextStyle::Body,
        }
    }

    fn contribution(surface_id: &str, value: &str) -> UiContribution {
        UiContribution {
            protocol: UI_PROTOCOL_VERSION,
            surface_id: surface_id.into(),
            title: Some("Demo".into()),
            window: "main".into(),
            category: None,
            chrome: None,
            slot: UiSlot::Right,
            order: 1,
            root: UiNode::Panel {
                id: "root".into(),
                title: Some("Panel".into()),
                tone: Some(UiTone::Neutral),
                grow: false,
                padding: None,
                max_width: None,
                align: None,
                elevated: false,
                children: vec![
                    text_node("value", value),
                    UiNode::Button {
                        id: "go".into(),
                        label: "Go".into(),
                        action: "increment".into(),
                        payload: Some(serde_json::json!({"step": 1})),
                        tone: UiTone::Info,
                        selected: false,
                        disabled: false,
                        compact: false,
                    },
                ],
            },
            components: Vec::new(),
        }
    }

    fn publish_request(surface_id: &str, value: &str) -> PublishRequest {
        PublishRequest {
            contribution: contribution(surface_id, value),
            instance_token: None,
        }
    }

    fn remove_request(surface_id: &str, token: Option<&str>) -> RemoveRequest {
        RemoveRequest {
            surface_id: surface_id.to_string(),
            instance_token: token.map(str::to_string),
        }
    }

    #[test]
    fn owner_scoped_publish_and_change_tracking() {
        let mut core = BridgeCore::new("bridge-1".into());
        let first = core
            .publish_with_permissions("plugin-a", publish_request("panel", "one"), false)
            .unwrap();
        assert_eq!(first.seq, 1);
        let unchanged = core
            .publish_with_permissions("plugin-a", publish_request("panel", "one"), false)
            .unwrap();
        assert_eq!(unchanged.seq, 1);
        let updated = core
            .publish_with_permissions("plugin-a", publish_request("panel", "two"), false)
            .unwrap();
        assert_eq!(updated.seq, 2);
        // Same surface id under another owner is a separate surface when its mount differs.
        let mut other_request = publish_request("panel", "other");
        other_request.contribution.order = 2;
        let other = core
            .publish_with_permissions("plugin-b", other_request, false)
            .unwrap();
        assert_eq!(other.seq, 3);
        assert_eq!(core.surface_count(), 2);
    }

    #[test]
    fn mount_conflicts_are_rejected_and_preflight_reports_owner() {
        let mut core = BridgeCore::new("bridge-1".into());
        core.publish_with_permissions("plugin-a", publish_request("panel", "one"), false)
            .unwrap();

        let conflicting = contribution("other", "two");
        let check = core.check_mount("plugin-b", &conflicting);
        assert!(!check.ok);
        let conflict = check.conflict.unwrap();
        assert_eq!(conflict.owner, "plugin-a");
        assert_eq!(conflict.surface_id, "panel");
        assert_eq!(conflict.slot, UiSlot::Right);
        assert_eq!(conflict.order, 1);

        let error = core
            .publish_with_permissions("plugin-b", publish_request("other", "two"), false)
            .unwrap_err();
        assert_eq!(error.code, "MOUNT_CONFLICT");
        assert_eq!(core.surface_count(), 1);

        let mut available = conflicting;
        available.order = 2;
        assert!(core.check_mount("plugin-b", &available).ok);
        core.publish_with_permissions(
            "plugin-b",
            PublishRequest {
                contribution: available,
                instance_token: None,
            },
            false,
        )
        .unwrap();
        assert_eq!(core.surface_count(), 2);
    }

    #[test]
    fn settings_mount_conflicts_are_scoped_by_category() {
        let mut core = BridgeCore::new("bridge-1".into());
        let mut first = publish_request("panel", "one");
        first.contribution.window = "settings".into();
        first.contribution.slot = UiSlot::Center;
        first.contribution.order = 0;
        first.contribution.category = Some("tools".into());
        core.publish_with_permissions("plugin-a", first.clone(), false)
            .unwrap();

        // Same window/slot/order in another category is a separate settings page.
        let mut other_category = publish_request("panel", "two");
        other_category.contribution.window = "settings".into();
        other_category.contribution.slot = UiSlot::Center;
        other_category.contribution.order = 0;
        other_category.contribution.category = Some("plugins".into());
        assert!(
            core.check_mount("plugin-b", &other_category.contribution)
                .ok
        );
        core.publish_with_permissions("plugin-b", other_category, false)
            .unwrap();

        // Same category still conflicts.
        let mut same_category = publish_request("other", "three");
        same_category.contribution.window = "settings".into();
        same_category.contribution.slot = UiSlot::Center;
        same_category.contribution.order = 0;
        same_category.contribution.category = Some("tools".into());
        let check = core.check_mount("plugin-c", &same_category.contribution);
        assert!(!check.ok);
        assert_eq!(check.conflict.unwrap().owner, "plugin-a");
        assert_eq!(
            core.publish_with_permissions("plugin-c", same_category, false)
                .unwrap_err()
                .code,
            "MOUNT_CONFLICT"
        );

        // Legacy surfaces omit category and therefore share the core mount.
        let mut explicit_core = publish_request("explicit-core", "four");
        explicit_core.contribution.window = "settings".into();
        explicit_core.contribution.slot = UiSlot::Center;
        explicit_core.contribution.order = 0;
        explicit_core.contribution.category = Some("core".into());
        core.publish_with_permissions("plugin-c", explicit_core, false)
            .unwrap();
        let mut legacy_core = publish_request("legacy", "five");
        legacy_core.contribution.window = "settings".into();
        legacy_core.contribution.slot = UiSlot::Center;
        legacy_core.contribution.order = 0;
        legacy_core.contribution.category = None;
        let check = core.check_mount("plugin-d", &legacy_core.contribution);
        assert!(!check.ok);
        assert_eq!(check.conflict.unwrap().owner, "plugin-c");
        assert_eq!(core.surface_count(), 3);
    }

    #[test]
    fn sync_cursor_and_bridge_generation_reset() {
        let mut core = BridgeCore::new("bridge-1".into());
        let initial = core.sync(SyncRequest {
            bridge_id: None,
            since_seq: None,
        });
        assert!(initial.changed);
        assert!(initial.surfaces.is_empty());
        core.publish_with_permissions("plugin-a", publish_request("panel", "one"), false)
            .unwrap();
        let full = core.sync(SyncRequest {
            bridge_id: Some("bridge-1".into()),
            since_seq: Some(0),
        });
        assert!(full.changed);
        assert_eq!(full.surfaces.len(), 1);
        let noop = core.sync(SyncRequest {
            bridge_id: Some("bridge-1".into()),
            since_seq: Some(1),
        });
        assert!(!noop.changed);
        assert!(noop.surfaces.is_empty());
        let reset = core.sync(SyncRequest {
            bridge_id: Some("bridge-old".into()),
            since_seq: Some(1),
        });
        assert!(reset.changed);
        assert_eq!(reset.surfaces.len(), 1);
    }

    #[test]
    fn remove_is_owner_scoped() {
        let mut core = BridgeCore::new("bridge-1".into());
        core.publish_with_permissions("plugin-a", publish_request("panel", "one"), false)
            .unwrap();
        let wrong = core
            .remove("plugin-b", remove_request("panel", None))
            .unwrap();
        assert!(!wrong.removed);
        assert_eq!(wrong.seq, 1);
        let removed = core
            .remove("plugin-a", remove_request("panel", None))
            .unwrap();
        assert!(removed.removed);
        assert_eq!(removed.seq, 2);
        assert_eq!(core.surface_count(), 0);
    }

    #[test]
    fn stale_generation_token_cannot_remove_replacement_surface() {
        let mut core = BridgeCore::new("bridge-1".into());
        let mut old_publish = publish_request("panel", "one");
        old_publish.instance_token = Some("gen-old".into());
        core.publish_with_permissions("plugin-a", old_publish, false)
            .unwrap();

        // A replacement generation republishes identical content with a new
        // token; the content revision must remain stable.
        let mut new_publish = publish_request("panel", "one");
        new_publish.instance_token = Some("gen-new".into());
        let replacement = core
            .publish_with_permissions("plugin-a", new_publish, false)
            .unwrap();
        assert_eq!(replacement.seq, 1);

        let stale = core
            .remove("plugin-a", remove_request("panel", Some("gen-old")))
            .unwrap();
        assert!(!stale.removed);
        assert_eq!(stale.seq, 1);
        assert_eq!(core.surface_count(), 1);

        let current = core
            .remove("plugin-a", remove_request("panel", Some("gen-new")))
            .unwrap();
        assert!(current.removed);
        assert_eq!(current.seq, 2);
        assert_eq!(core.surface_count(), 0);
    }

    #[test]
    fn action_is_checked_against_stored_surface_and_node() {
        let mut core = BridgeCore::new("bridge-1".into());
        core.publish_with_permissions("plugin-a", publish_request("panel", "one"), false)
            .unwrap();
        let request = ActionRequest {
            bridge_id: "bridge-1".into(),
            owner: "plugin-a".into(),
            surface_id: "panel".into(),
            seq: 1,
            node_id: "go".into(),
            action: "increment".into(),
            value: Some(serde_json::json!(2)),
        };
        let prepared = core.prepare_action(&request).unwrap();
        assert_eq!(prepared.owner, "plugin-a");
        assert_eq!(prepared.callback.action, "increment");
        assert_eq!(
            prepared.callback.payload,
            Some(serde_json::json!({"step": 1}))
        );
        assert_eq!(prepared.callback.value, Some(serde_json::json!(2)));

        let mut stale = request.clone();
        stale.seq = 0;
        assert_eq!(
            core.prepare_action(&stale).unwrap_err().code,
            "STALE_SURFACE"
        );
        let mut wrong_action = request.clone();
        wrong_action.action = "delete_all".into();
        assert_eq!(
            core.prepare_action(&wrong_action).unwrap_err().code,
            "INVALID_ACTION"
        );
        let mut wrong_node = request.clone();
        wrong_node.node_id = "value".into();
        assert_eq!(
            core.prepare_action(&wrong_node).unwrap_err().code,
            "INVALID_ACTION"
        );
        let mut wrong_bridge = request;
        wrong_bridge.bridge_id = "bridge-2".into();
        assert_eq!(
            core.prepare_action(&wrong_bridge).unwrap_err().code,
            "STALE_BRIDGE"
        );

        let new_seq = core
            .apply_callback_update("plugin-a", "panel", contribution("panel", "two"))
            .unwrap();
        assert_eq!(new_seq, 2);
        assert_eq!(
            core.apply_callback_update("plugin-a", "panel", contribution("other", "two"))
                .unwrap_err()
                .code,
            "INVALID_RESPONSE"
        );
    }

    fn text_input_node(id: &str, action: &str, change_action: Option<&str>) -> UiNode {
        UiNode::TextInput {
            id: id.into(),
            label: Some("Query".into()),
            placeholder: Some("Type to filter".into()),
            value: Some("draft".into()),
            action: action.into(),
            change_action: change_action.map(str::to_string),
            payload: Some(serde_json::json!({"scope": "all"})),
            disabled: false,
            autofocus: false,
            escape_action: None,
            image_paste_action: None,
            live_change: false,
        }
    }

    fn text_input_contribution(surface_id: &str, node: UiNode) -> UiContribution {
        UiContribution {
            protocol: UI_PROTOCOL_VERSION,
            surface_id: surface_id.into(),
            title: Some("Demo".into()),
            window: "main".into(),
            category: None,
            chrome: None,
            slot: UiSlot::Center,
            order: 0,
            root: UiNode::Panel {
                id: "root".into(),
                title: Some("Panel".into()),
                tone: Some(UiTone::Neutral),
                grow: false,
                padding: None,
                max_width: None,
                align: None,
                elevated: false,
                children: vec![node],
            },
            components: Vec::new(),
        }
    }

    fn text_input_request(seq: u64, value: Option<serde_json::Value>) -> ActionRequest {
        ActionRequest {
            bridge_id: "bridge-1".into(),
            owner: "plugin-a".into(),
            surface_id: "panel".into(),
            seq,
            node_id: "q".into(),
            action: "query.submit".into(),
            value,
        }
    }

    #[test]
    fn text_input_submit_action_returns_string_value_and_static_payload() {
        let mut core = BridgeCore::new("bridge-1".into());
        let published = core
            .publish_with_permissions(
                "plugin-a",
                PublishRequest {
                    contribution: text_input_contribution(
                        "panel",
                        text_input_node("q", "query.submit", Some("query.change")),
                    ),
                    instance_token: None,
                },
                false,
            )
            .unwrap();
        assert_eq!(published.seq, 1);

        let prepared = core
            .prepare_action(&text_input_request(1, Some(serde_json::json!("hello"))))
            .unwrap();
        assert_eq!(prepared.owner, "plugin-a");
        assert_eq!(prepared.surface_id, "panel");
        assert_eq!(prepared.callback.surface_id, "panel");
        assert_eq!(prepared.callback.seq, 1);
        assert_eq!(prepared.callback.node_id, "q");
        assert_eq!(prepared.callback.action, "query.submit");
        assert_eq!(
            prepared.callback.payload,
            Some(serde_json::json!({"scope": "all"}))
        );
        assert_eq!(prepared.callback.value, Some(serde_json::json!("hello")));
    }

    #[test]
    fn text_input_change_action_is_accepted_when_declared() {
        let mut core = BridgeCore::new("bridge-1".into());
        core.publish_with_permissions(
            "plugin-a",
            PublishRequest {
                contribution: text_input_contribution(
                    "panel",
                    text_input_node("q", "query.submit", Some("query.change")),
                ),
                instance_token: None,
            },
            false,
        )
        .unwrap();
        let mut request = text_input_request(1, Some(serde_json::json!("refreshed")));
        request.action = "query.change".into();
        let prepared = core.prepare_action(&request).unwrap();
        assert_eq!(prepared.callback.action, "query.change");
        assert_eq!(
            prepared.callback.payload,
            Some(serde_json::json!({"scope": "all"}))
        );
        assert_eq!(
            prepared.callback.value,
            Some(serde_json::json!("refreshed"))
        );
    }

    #[test]
    fn text_input_rejects_undeclared_actions() {
        let mut core = BridgeCore::new("bridge-1".into());
        core.publish_with_permissions(
            "plugin-a",
            PublishRequest {
                contribution: text_input_contribution(
                    "panel",
                    text_input_node("q", "query.submit", Some("query.change")),
                ),
                instance_token: None,
            },
            false,
        )
        .unwrap();
        let mut request = text_input_request(1, Some(serde_json::json!("x")));
        request.action = "delete_all".into();
        let error = core.prepare_action(&request).unwrap_err();
        assert_eq!(error.code, "INVALID_ACTION");
        assert!(error.message.contains("query.submit"));
        assert!(error.message.contains("query.change"));

        // A text input without a declared change action rejects change-style actions.
        let mut core = BridgeCore::new("bridge-1".into());
        core.publish_with_permissions(
            "plugin-a",
            PublishRequest {
                contribution: text_input_contribution(
                    "panel",
                    text_input_node("q", "query.submit", None),
                ),
                instance_token: None,
            },
            false,
        )
        .unwrap();
        let mut request = text_input_request(1, Some(serde_json::json!("x")));
        request.action = "query.change".into();
        let error = core.prepare_action(&request).unwrap_err();
        assert_eq!(error.code, "INVALID_ACTION");
        assert!(error.message.contains("query.submit"));
    }

    #[test]
    fn text_input_rejects_missing_invalid_and_oversized_values() {
        let mut core = BridgeCore::new("bridge-1".into());
        core.publish_with_permissions(
            "plugin-a",
            PublishRequest {
                contribution: text_input_contribution(
                    "panel",
                    text_input_node("q", "query.submit", None),
                ),
                instance_token: None,
            },
            false,
        )
        .unwrap();

        let missing = core
            .prepare_action(&text_input_request(1, None))
            .unwrap_err();
        assert_eq!(missing.code, "BAD_REQUEST");
        assert!(missing.message.contains("string value"));

        let non_string = core
            .prepare_action(&text_input_request(1, Some(serde_json::json!(42))))
            .unwrap_err();
        assert_eq!(non_string.code, "BAD_REQUEST");
        assert!(non_string.message.contains("must be a string"));

        for bad in ["line\nbreak", "tab\there", "nul\0byte"] {
            let error = core
                .prepare_action(&text_input_request(1, Some(serde_json::json!(bad))))
                .unwrap_err();
            assert_eq!(error.code, "BAD_REQUEST");
            assert!(error.message.contains("text input value"));
        }

        let too_long = "x".repeat(clevis_ui::MAX_INPUT_VALUE_BYTES + 1);
        let error = core
            .prepare_action(&text_input_request(1, Some(serde_json::json!(too_long))))
            .unwrap_err();
        assert_eq!(error.code, "BAD_REQUEST");
        assert!(error.message.contains("text input value"));
    }

    #[test]
    fn text_input_actions_enforce_bridge_surface_and_owner_checks() {
        let mut core = BridgeCore::new("bridge-1".into());
        core.publish_with_permissions(
            "plugin-a",
            PublishRequest {
                contribution: text_input_contribution(
                    "panel",
                    text_input_node("q", "query.submit", None),
                ),
                instance_token: None,
            },
            false,
        )
        .unwrap();

        let stale_surface = core
            .prepare_action(&text_input_request(0, Some(serde_json::json!("x"))))
            .unwrap_err();
        assert_eq!(stale_surface.code, "STALE_SURFACE");

        let mut stale_bridge = text_input_request(1, Some(serde_json::json!("x")));
        stale_bridge.bridge_id = "bridge-2".into();
        assert_eq!(
            core.prepare_action(&stale_bridge).unwrap_err().code,
            "STALE_BRIDGE"
        );

        let mut missing_surface = text_input_request(1, Some(serde_json::json!("x")));
        missing_surface.surface_id = "missing".into();
        assert_eq!(
            core.prepare_action(&missing_surface).unwrap_err().code,
            "NOT_FOUND"
        );

        let mut wrong_owner = text_input_request(1, Some(serde_json::json!("x")));
        wrong_owner.owner = "plugin-b".into();
        assert_eq!(
            core.prepare_action(&wrong_owner).unwrap_err().code,
            "NOT_FOUND"
        );

        let mut missing_node = text_input_request(1, Some(serde_json::json!("x")));
        missing_node.node_id = "missing".into();
        assert_eq!(
            core.prepare_action(&missing_node).unwrap_err().code,
            "INVALID_ACTION"
        );
    }

    #[test]
    fn button_actions_keep_value_passthrough_and_payload() {
        let mut core = BridgeCore::new("bridge-1".into());
        core.publish_with_permissions("plugin-a", publish_request("panel", "one"), false)
            .unwrap();
        // Buttons still pass arbitrary JSON values through untouched.
        let request = ActionRequest {
            bridge_id: "bridge-1".into(),
            owner: "plugin-a".into(),
            surface_id: "panel".into(),
            seq: 1,
            node_id: "go".into(),
            action: "increment".into(),
            value: Some(serde_json::json!({"by": [1, 2]})),
        };
        let prepared = core.prepare_action(&request).unwrap();
        assert_eq!(prepared.callback.action, "increment");
        assert_eq!(
            prepared.callback.payload,
            Some(serde_json::json!({"step": 1}))
        );
        assert_eq!(
            prepared.callback.value,
            Some(serde_json::json!({"by": [1, 2]}))
        );

        let mut without_value = request;
        without_value.value = None;
        let prepared = core.prepare_action(&without_value).unwrap();
        assert_eq!(prepared.callback.value, None);
    }

    #[test]
    fn template_publish_requires_grant_and_stores_expanded_builtin_tree() {
        let mut props = std::collections::BTreeMap::new();
        props.insert("label".into(), serde_json::json!("default"));
        let tpl = UiComponentDef {
            name: "ActionBox".into(),
            description: None,
            props,
            root: Box::new(UiNode::Panel {
                id: "box".into(),
                title: None,
                tone: Some(UiTone::Info),
                grow: false,
                padding: None,
                max_width: None,
                align: None,
                elevated: false,
                children: vec![UiNode::Button {
                    id: "btn".into(),
                    label: "Run ${props.label}".into(),
                    action: "demo.run".into(),
                    payload: Some(serde_json::json!({"label": "${props.label}"})),
                    tone: UiTone::Info,
                    selected: false,
                    disabled: false,
                    compact: true,
                }],
            }),
        };
        let mut req = publish_request("tpl", "unused");
        req.contribution.root = UiNode::Component {
            id: "inst".into(),
            component: "ActionBox".into(),
            props: Some(serde_json::json!({"label": "hello"})),
        };
        req.contribution.components = vec![tpl];

        // Default publish (no permission) rejects with PERMISSION_DENIED.
        let err = core_err(&mut BridgeCore::new("b".into()), req.clone());
        assert_eq!(err.code, "PERMISSION_DENIED");

        let mut core = BridgeCore::new("bridge-l1".into());
        // Wrong instance_token not set above so retry clean.
        let ok = core
            .publish_with_permissions("plugin-a", req.clone(), true)
            .unwrap();
        assert_eq!(ok.owner, "plugin-a");
        let snap = core.sync(SyncRequest {
            bridge_id: None,
            since_seq: None,
        });
        assert_eq!(snap.surfaces.len(), 1);
        let stored = &snap.surfaces[0].contribution;
        assert!(stored.components.is_empty());
        let (action, payload) = stored
            .root
            .find_action("inst.box.btn")
            .expect("expanded button present in stored surface");
        assert_eq!(action, "demo.run");
        assert_eq!(payload.unwrap()["label"], serde_json::json!("hello"));
        assert!(clevis_ui::validate_contribution(stored).is_ok());

        // Subsequent republish without permission fails and preserves old stored surface.
        let mut updated = req;
        updated.contribution.root = UiNode::Component {
            id: "inst".into(),
            component: "ActionBox".into(),
            props: Some(serde_json::json!({"label": "changed"})),
        };
        let before_seq = core
            .sync(SyncRequest {
                bridge_id: None,
                since_seq: None,
            })
            .seq;
        let err = core
            .publish_with_permissions("plugin-a", updated, false)
            .unwrap_err();
        assert_eq!(err.code, "PERMISSION_DENIED");
        let snap_after = core.sync(SyncRequest {
            bridge_id: None,
            since_seq: None,
        });
        assert_eq!(snap_after.seq, before_seq);
        assert!(serde_json::to_string(&snap_after.surfaces[0].contribution)
            .unwrap()
            .contains("Run hello"));
    }

    fn core_err(core: &mut BridgeCore, req: PublishRequest) -> RpcError {
        core.publish_with_permissions("plugin-a", req, false)
            .unwrap_err()
    }

    #[test]
    fn template_publish_validates_expanded_budget_and_unknown_props() {
        let def = UiComponentDef {
            name: "OnlyA".into(),
            description: None,
            props: BTreeMap::from([("a".into(), serde_json::json!(1))]),
            root: Box::new(text_node("t", "${props.a}")),
        };
        let mut req = publish_request("badtpl", "x");
        req.contribution.root = UiNode::Component {
            id: "c".into(),
            component: "OnlyA".into(),
            props: Some(serde_json::json!({"b": 2})),
        };
        req.contribution.components = vec![def];
        let mut core = BridgeCore::new("b".into());
        let err = core
            .publish_with_permissions("plugin-a", req, true)
            .unwrap_err();
        assert_eq!(err.code, "BAD_REQUEST");
        assert!(err.message.contains("unknown prop"), "{}", err.message);
    }
}
