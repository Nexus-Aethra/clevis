use clevis_rpc::{InterfaceCatalogEntry, RpcError};
use std::collections::HashMap;
use std::sync::Mutex;
use thiserror::Error;

mod backend;
pub mod direct;
mod events;
mod host_api;
pub(crate) mod instance;
mod invocation;
pub mod kernel;
mod library_cache;
mod loader;
mod regions;
mod runtime;
mod tasks;
pub mod test_harness;
pub mod vkernel;

pub use backend::{
    plugin_backends, BackendKind, CapabilityAuthority, CapabilityToken, PluginBackendInfo,
    CAPABILITY_TOKEN_VERSION, DEFAULT_TOKEN_TTL_MS,
};
pub use clevis_kernel_api::VKernelId;
pub use direct::{
    validate_direct_policy, validate_direct_policy_with_options, DirectError, DirectExecution,
    DirectLoadOptions, DirectMetrics, DirectPlugin, DirectRegistry, DirectServiceHandle,
    ResolvedImport,
};
pub use events::{EventBus, EventBusStats};
pub use invocation::{
    current_invocation_caller, current_invocation_scope, current_invocation_vkernel,
    enter_invocation_scope, resolve_vkernel, InvocationScope, InvocationScopeGuard,
};
pub use kernel::context::{CallOrigin, KernelCallContext};
pub use kernel::{
    AuditEntry, BindingInfo, DataGcPlan, DataGcSummary, Kernel, KernelLibraryCacheStatus,
    KernelOptions, KernelPluginLoadReport, KernelRepositoryStatus, KernelServiceStatus,
    KernelStoreStats, VKernelBackup, VKernelHandle, VKernelSpec,
};
pub use library_cache::{LibraryCache, LibraryCacheKey, LibraryEntry};
pub use loader::{inspect_library, plugin_library_path, LibraryInfo};
pub use regions::{RegionStats, SharedRegionManager};
pub use runtime::{Generation, GenerationState, Runtime};
pub use tasks::TaskState;
pub use test_harness::{KernelHarness, VKernelClient};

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
    #[error("unsupported protocol version: {0}")]
    UnsupportedProtocol(u32),
    #[error("not supported: {0}")]
    NotSupported(String),
    #[error("timeout: {0}")]
    Timeout(String),
    #[error("cancelled: {0}")]
    Cancelled(String),
    #[error("state migration failed: {0}")]
    StateMigration(String),
    #[error("lock poisoned: {0}")]
    Poisoned(String),
    #[error("{code}: {message}")]
    Kernel { code: String, message: String },
}

impl CoreError {
    pub fn kernel(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Kernel {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn kernel_code(&self) -> Option<&str> {
        match self {
            Self::Kernel { code, .. } => Some(code.as_str()),
            _ => None,
        }
    }
}

impl From<clevis_repo::profile::ProfileError> for CoreError {
    fn from(error: clevis_repo::profile::ProfileError) -> Self {
        Self::kernel(error.code, error.message)
    }
}

/// KV key prefix for a plugin's configuration snapshot.
pub fn config_key(plugin_id: &str) -> Vec<u8> {
    let mut full = Vec::with_capacity(8 + plugin_id.len());
    full.extend_from_slice(b"config\0");
    full.extend_from_slice(plugin_id.as_bytes());
    full
}

/// KV key prefix for a plugin's durable state namespace.
pub fn state_prefix(plugin_id: &str) -> Vec<u8> {
    let mut full = Vec::with_capacity(7 + plugin_id.len());
    full.extend_from_slice(b"state\0");
    full.extend_from_slice(plugin_id.as_bytes());
    full.push(0);
    full
}

pub fn rpc_error_from_core(error: &CoreError) -> RpcError {
    match error {
        CoreError::Kernel { code, message } => RpcError::new(code.clone(), message.clone()),
        CoreError::PermissionDenied { .. } => RpcError::new("PERMISSION_DENIED", error.to_string()),
        CoreError::NotFound(_) => RpcError::new("NOT_FOUND", error.to_string()),
        CoreError::GenerationRetired(_) => RpcError::new("GENERATION_RETIRED", error.to_string()),
        CoreError::UnsupportedProtocol(_) => {
            RpcError::new("UNSUPPORTED_VERSION", error.to_string())
        }
        CoreError::NotSupported(_) => RpcError::new("NOT_SUPPORTED", error.to_string()),
        CoreError::Timeout(_) => RpcError::new("TIMEOUT", error.to_string()),
        CoreError::Cancelled(_) => RpcError::new("CANCELLED", error.to_string()),
        CoreError::StateMigration(_) => RpcError::new("STATE_MIGRATION", error.to_string()),
        CoreError::Policy(_) => RpcError::new("POLICY_DENIED", error.to_string()),
        CoreError::AbiMismatch(_) => RpcError::new("ABI_MISMATCH", error.to_string()),
        CoreError::Load(_) => RpcError::new("LOAD_ERROR", error.to_string()),
        CoreError::Plugin(_) => RpcError::new("PLUGIN_ERROR", error.to_string()),
        _ => RpcError::new("CORE_ERROR", error.to_string()),
    }
}

pub use clevis_rpc::PermissionStore;

#[derive(Debug, Clone)]
pub struct PluginSpec {
    pub id: String,
    pub version: String,
    /// Effective routed services after applying the mount mapping.
    pub services: Vec<String>,
    /// Manifest-declared interface paths (logical routes used by imports).
    pub logical_services: Vec<String>,
    /// Manifest-declared `import` paths this plugin may call. Calls outside
    /// this set are rejected by the runtime.
    pub imports: Vec<String>,
    /// Interface catalog entries provided by this plugin, with effective paths.
    pub interfaces: Vec<InterfaceCatalogEntry>,
    pub declared_mount: Option<String>,
    pub mount: Option<String>,
    pub interface_hash: u64,
    pub state_schema: u32,
    pub priority: u32,
    pub concurrency: usize,
    pub system: bool,
    /// Manifest execution layer (`layer` directive; defaults to v-kernel).
    pub layer: clevis_manifest::Layer,
    /// Selected runtime backend (native/process/wasm).
    pub backend: String,
    /// Whether the runtime may replace this plugin with a new generation.
    pub reloadable: bool,
    /// Whether plugin config should be persisted in the host state store.
    pub persist_config: bool,
    /// Previous state schema when loading an existing plugin whose durable
    /// state must be migrated before the new generation is committed.
    pub migrate_from_schema: Option<u32>,
}

impl PluginSpec {
    pub fn new(id: impl Into<String>, services: Vec<String>) -> Self {
        let logical_services = services.clone();
        Self {
            id: id.into(),
            version: String::new(),
            services,
            logical_services,
            imports: Vec::new(),
            interfaces: Vec::new(),
            declared_mount: None,
            mount: None,
            interface_hash: 0,
            state_schema: 1,
            priority: 0,
            concurrency: 1,
            system: false,
            layer: clevis_manifest::Layer::VKernel,
            backend: "native".into(),
            reloadable: true,
            persist_config: true,
            migrate_from_schema: None,
        }
    }
}

/// Host-owned durable state backend. Keys are namespaced by the runtime before
/// reaching the backend, so implementations only need raw key/value semantics.
pub trait StateStore: Send + Sync {
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, String>;
    fn set(&self, key: &[u8], value: &[u8]) -> Result<(), String>;
    fn delete(&self, key: &[u8]) -> Result<bool, String>;
    fn list_prefix(&self, prefix: &[u8]) -> Result<Vec<Vec<u8>>, String>;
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

    fn list_prefix(&self, prefix: &[u8]) -> Result<Vec<Vec<u8>>, String> {
        let data = self
            .data
            .lock()
            .map_err(|_| "state store lock poisoned".to_string())?;
        let mut keys: Vec<Vec<u8>> = data
            .keys()
            .filter(|key| key.starts_with(prefix))
            .cloned()
            .collect();
        keys.sort();
        Ok(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_state_store_roundtrip_and_prefix_list() {
        let store = MemoryStateStore::default();
        assert_eq!(store.get(b"state\0a\0x").unwrap(), None);
        store.set(b"state\0a\0x", b"1").unwrap();
        store.set(b"state\0a\0y", b"2").unwrap();
        store.set(b"state\0b\0x", b"3").unwrap();
        assert_eq!(store.get(b"state\0a\0x").unwrap(), Some(b"1".to_vec()));
        let keys = store.list_prefix(b"state\0a\0").unwrap();
        assert_eq!(keys, vec![b"state\0a\0x".to_vec(), b"state\0a\0y".to_vec()]);
        assert!(store.delete(b"state\0a\0x").unwrap());
        assert!(!store.delete(b"state\0a\0x").unwrap());
        assert_eq!(store.list_prefix(b"state\0a\0").unwrap().len(), 1);
    }

    #[test]
    fn plugin_spec_defaults_track_logical_services() {
        let spec = PluginSpec::new("demo", vec!["/demo".into()]);
        assert_eq!(spec.logical_services, vec!["/demo"]);
        assert_eq!(spec.concurrency, 1);
        assert!(spec.reloadable);
    }

    #[test]
    fn runtime_permissions_match_subtrees_and_guard_system_paths() {
        let runtime = Runtime::new(PermissionStore::default());
        runtime.grant("plugin-a", "/team/alpha");
        assert!(runtime.allows("plugin-a", "/team/alpha"));
        assert!(runtime.allows("plugin-a", "/team/alpha/a"));
        assert!(!runtime.allows("plugin-a", "/team/alpha2/a"));

        // Even a directly injected system grant cannot bypass the runtime
        // guard for an ordinary (not loaded as system) caller.
        runtime.grant("plugin-a", "/system/secret");
        assert!(!runtime.allows("plugin-a", "/system/secret"));
        runtime.grant("host", "/system/secret");
        assert!(runtime.allows("host", "/system/secret"));

        let mut inherited = PermissionStore::default();
        inherited.grant("plugin-b", "/team/alpha");
        inherited.grant("plugin-b", "/system/forbidden");
        runtime.replace_inherited_permissions(inherited);
        assert!(runtime.allows("plugin-b", "/team/alpha/b/ping"));
        assert!(!runtime.allows("plugin-b", "/system/forbidden"));
        assert_eq!(
            runtime.inherited_grants("plugin-b"),
            vec!["/system/forbidden".to_string(), "/team/alpha".to_string()]
        );
        assert!(runtime
            .effective_permissions()
            .allows("plugin-a", "/team/alpha/a"));
    }
}
