use std::collections::HashMap;
use std::sync::Mutex;
use thiserror::Error;

mod loader;
mod runtime;

pub use loader::plugin_library_path;
pub use runtime::{Generation, GenerationState, Runtime};

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("bincode error: {0}")]
    Bincode(#[from] bincode::Error),
    #[error("plugin load failed: {0}")]
    Load(String),
    #[error("ABI mismatch: {0}")]
    AbiMismatch(String),
    #[error("permission denied: {caller} -> {service}")]
    PermissionDenied { caller: String, service: String },
    #[error("service not found: {0}")]
    NotFound(String),
    #[error("generation retired: {0}")]
    GenerationRetired(String),
    #[error("plugin error: {0}")]
    Plugin(String),
    #[error("policy denied: {0}")]
    Policy(String),
    #[error("lock poisoned: {0}")]
    Poisoned(String),
}

pub use clevis_rpc::PermissionStore;

#[derive(Debug, Clone)]
pub struct PluginSpec {
    pub id: String,
    pub services: Vec<String>,
    /// Whether the runtime may replace this plugin with a new generation.
    pub reloadable: bool,
    /// Whether plugin config should be persisted in the host state store.
    /// System/bootstrap plugins and derived configs set this to false so they
    /// do not overwrite authoritative DB config on every startup.
    pub persist_config: bool,
}

/// Host-owned durable state backend. Keys are namespaced by the runtime before
/// reaching the backend, so implementations only need raw key/value semantics.
pub trait StateStore: Send + Sync {
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, String>;
    fn set(&self, key: &[u8], value: &[u8]) -> Result<(), String>;
    fn delete(&self, key: &[u8]) -> Result<bool, String>;
}

#[derive(Default)]
pub struct MemoryStateStore {
    data: Mutex<HashMap<Vec<u8>, Vec<u8>>>,
}

impl StateStore for MemoryStateStore {
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, String> {
        Ok(self
            .data
            .lock()
            .map_err(|_| "state store lock poisoned".to_string())?
            .get(key)
            .cloned())
    }

    fn set(&self, key: &[u8], value: &[u8]) -> Result<(), String> {
        self.data
            .lock()
            .map_err(|_| "state store lock poisoned".to_string())?
            .insert(key.to_vec(), value.to_vec());
        Ok(())
    }

    fn delete(&self, key: &[u8]) -> Result<bool, String> {
        Ok(self
            .data
            .lock()
            .map_err(|_| "state store lock poisoned".to_string())?
            .remove(key)
            .is_some())
    }
}
