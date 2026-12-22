use crate::protocol::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishRequest {
    pub contribution: UiContribution,
    /// Opaque per-instance token. A later `remove` carrying an older token is
    /// ignored, so a retiring generation cannot delete a replacement surface.
    #[serde(default)]
    pub instance_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MountCheckRequest {
    pub contribution: UiContribution,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountConflict {
    pub owner: String,
    pub surface_id: String,
    pub window: String,
    pub slot: UiSlot,
    pub order: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountCheckResponse {
    pub owner: String,
    pub surface_id: String,
    pub ok: bool,
    pub conflict: Option<MountConflict>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishResponse {
    pub owner: String,
    pub surface_id: String,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveRequest {
    pub surface_id: String,
    #[serde(default)]
    pub instance_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveResponse {
    pub removed: bool,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncRequest {
    #[serde(default)]
    pub bridge_id: Option<String>,
    #[serde(default)]
    pub since_seq: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncResponse {
    pub protocol: u32,
    pub bridge_id: String,
    pub seq: u64,
    pub changed: bool,
    #[serde(default)]
    pub surfaces: Vec<UiSurface>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionRequest {
    pub bridge_id: String,
    pub owner: String,
    pub surface_id: String,
    pub seq: u64,
    pub node_id: String,
    pub action: String,
    #[serde(default)]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionResponse {
    pub ok: bool,
    pub seq: u64,
    #[serde(default)]
    pub result: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionCallbackRequest {
    pub surface_id: String,
    pub seq: u64,
    pub node_id: String,
    pub action: String,
    #[serde(default)]
    pub payload: Option<Value>,
    #[serde(default)]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ActionCallbackResponse {
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub updated: Option<UiContribution>,
}
