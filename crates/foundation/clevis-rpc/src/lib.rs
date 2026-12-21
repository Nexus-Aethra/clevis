pub use serde;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

pub const RPC_VERSION: u32 = 1;

/// Permission grants keyed by caller/plugin id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionStore {
    pub grants: HashMap<String, Vec<String>>,
}

impl PermissionStore {
    pub fn grant(&mut self, plugin_id: impl Into<String>, service: impl Into<String>) {
        let service = service.into();
        let entries = self.grants.entry(plugin_id.into()).or_default();
        if !entries.iter().any(|item| item == &service) {
            entries.push(service);
        }
    }

    pub fn revoke(&mut self, plugin_id: &str, service: &str) -> bool {
        let Some(entries) = self.grants.get_mut(plugin_id) else {
            return false;
        };
        let before = entries.len();
        entries.retain(|item| item != service);
        let removed = entries.len() != before;
        if entries.is_empty() {
            self.grants.remove(plugin_id);
        }
        removed
    }

    pub fn allows(&self, plugin_id: &str, service: &str) -> bool {
        self.grants
            .get(plugin_id)
            .map(|items| items.iter().any(|item| item == service))
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionRequest {
    pub plugin_id: String,
    pub service: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    pub version: u32,
    pub id: u64,
    pub service: String,
    pub method: String,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub version: u32,
    pub id: u64,
    pub ok: bool,
    pub payload: Vec<u8>,
    pub error: Option<RpcError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

impl RpcError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InterfaceDescriptor {
    pub path: String,
    pub version: u32,
    pub methods: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReloadRequest {
    pub plugin_id: String,
    pub services: Vec<String>,
    pub library_path: String,
    pub config: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReloadReport {
    pub plugin_id: String,
    pub old_generation: u64,
    pub new_generation: u64,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenerationInfo {
    pub id: u64,
    pub plugin_id: String,
    pub state: String,
    pub active_calls: usize,
    pub services: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeStatus {
    pub current: Vec<GenerationInfo>,
    pub retired: Vec<GenerationInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestMethodInfo {
    pub name: String,
    pub input: String,
    pub output: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportInfo {
    pub path: String,
    pub version: u32,
    pub methods: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProvideInfo {
    pub path: String,
    pub version: u32,
    pub methods: Vec<ManifestMethodInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifestInfo {
    pub plugin_id: String,
    pub version: String,
    pub imports: Vec<ImportInfo>,
    pub provides: Vec<ProvideInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginSnapshot {
    pub plugin_id: String,
    pub version: String,
    pub path: String,
    pub generation: u64,
    pub state: String,
    pub active_calls: usize,
    pub services: Vec<String>,
    pub manifest: Option<PluginManifestInfo>,
    pub grants: Vec<String>,
    pub retired: Vec<GenerationInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlSnapshot {
    pub backend: String,
    pub plugins: Vec<PluginSnapshot>,
}

/// Encodes a structured RPC request/response payload.
///
/// Structured methods use a fixed bincode layout; raw byte methods keep using
/// the payload bytes directly for backward compatibility.
pub fn encode_typed<T: Serialize>(value: &T) -> Result<Vec<u8>, RpcError> {
    bincode::serialize(value).map_err(|error| RpcError::new("ENCODE", error.to_string()))
}

/// Decodes a structured RPC request/response payload.
pub fn decode_typed<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, RpcError> {
    bincode::deserialize(bytes).map_err(|error| RpcError::new("DECODE", error.to_string()))
}

pub fn encode_request(request: &RpcRequest) -> Result<Vec<u8>, bincode::Error> {
    bincode::serialize(request)
}

pub fn decode_request(bytes: &[u8]) -> Result<RpcRequest, bincode::Error> {
    bincode::deserialize(bytes)
}

pub fn encode_response(response: &RpcResponse) -> Result<Vec<u8>, bincode::Error> {
    bincode::serialize(response)
}

pub fn decode_response(bytes: &[u8]) -> Result<RpcResponse, bincode::Error> {
    bincode::deserialize(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Echo {
        message: String,
        count: u32,
        tags: Vec<String>,
    }

    #[test]
    fn typed_payload_roundtrip() {
        let value = Echo {
            message: "hello".into(),
            count: 7,
            tags: vec!["a".into(), "b".into()],
        };
        let bytes = encode_typed(&value).unwrap();
        let decoded: Echo = decode_typed(&bytes).unwrap();
        assert_eq!(decoded, value);
    }

    #[test]
    fn rpc_roundtrip() {
        let request = RpcRequest {
            version: RPC_VERSION,
            id: 7,
            service: "/demo/a".into(),
            method: "ping".into(),
            payload: b"hello".to_vec(),
        };
        let bytes = encode_request(&request).unwrap();
        let decoded = decode_request(&bytes).unwrap();
        assert_eq!(decoded.id, 7);
        assert_eq!(decoded.service, "/demo/a");
        assert_eq!(decoded.payload, b"hello");
    }
}
