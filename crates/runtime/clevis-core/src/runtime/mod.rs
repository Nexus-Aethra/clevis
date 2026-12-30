use arc_swap::ArcSwap;
use clevis_manifest::{is_path_within, normalize_path};
use clevis_rpc::{
    GenerationInfo, InterfaceCatalogEntry, PermissionStore, ReloadReport, ReloadRequest, RpcError,
    RpcRequest, RpcResponse, RuntimeStatus, StreamHandle, StreamInfo, TaskHandle, UnloadReport,
    RPC_VERSION,
};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::backend::{BackendKind, CapabilityAuthority, CapabilityToken, DEFAULT_TOKEN_TTL_MS};
use crate::events::{EventBus, EventBusStats};
use crate::library_cache::LibraryCache;
use crate::loader::{NativeLoader, PluginInstance};
use crate::regions::{RegionStats, SharedRegionManager};
use crate::tasks::{error_response, TaskManager, TaskState};
use crate::{rpc_error_from_core, CoreError, PluginSpec, StateStore};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum GenerationState {
    Preparing = 0,
    Accepting = 1,
    Draining = 2,
    Retired = 3,
    Unloaded = 4,
    ResidentRetired = 5,
}

impl GenerationState {
    fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Preparing,
            1 => Self::Accepting,
            2 => Self::Draining,
            3 => Self::Retired,
            4 => Self::Unloaded,
            5 => Self::ResidentRetired,
            _ => Self::ResidentRetired,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Preparing => "preparing",
            Self::Accepting => "accepting",
            Self::Draining => "draining",
            Self::Retired => "retired",
            Self::Unloaded => "unloaded",
            Self::ResidentRetired => "resident_retired",
        }
    }
}

struct GenerationPool {
    idle: Mutex<Vec<PluginInstance>>,
    available: Condvar,
}

struct PooledInstance<'a> {
    pool: &'a GenerationPool,
    instance: Option<PluginInstance>,
}

impl Drop for PooledInstance<'_> {
    fn drop(&mut self) {
        if let Some(instance) = self.instance.take() {
            let mut idle = self.pool.idle.lock().unwrap_or_else(|e| e.into_inner());
            idle.push(instance);
            drop(idle);
            self.pool.available.notify_one();
        }
    }
}

impl GenerationPool {
    fn checkout(&self) -> Result<PooledInstance<'_>, CoreError> {
        let mut idle = self
            .idle
            .lock()
            .map_err(|_| CoreError::Poisoned("generation instance pool poisoned".into()))?;
        loop {
            if let Some(instance) = idle.pop() {
                return Ok(PooledInstance {
                    pool: self,
                    instance: Some(instance),
                });
            }
            idle = self
                .available
                .wait(idle)
                .map_err(|_| CoreError::Poisoned("generation instance pool poisoned".into()))?;
        }
    }
}

pub(crate) trait VirtualPluginHandler: Send + Sync {
    fn invoke(
        &self,
        plugin_id: &str,
        caller_id: &str,
        request: RpcRequest,
    ) -> Result<Vec<u8>, RpcError>;
}

enum GenerationExecution {
    Local {
        pool: GenerationPool,
        // Shared with the process/kernel LibraryCache; dropping this Arc only
        // releases the generation's reference, the cache owns dlopen teardown.
        library: Mutex<Option<Arc<crate::library_cache::LibraryEntry>>>,
    },
    Remote {
        client: clevis_bridge_protocol::BridgeClient,
        plugin_id: String,
        generation_id: u64,
        group: String,
    },
    Virtual {
        handler: Arc<dyn VirtualPluginHandler>,
    },
}

pub struct Generation {
    pub id: u64,
    pub plugin_id: String,
    pub version: String,
    pub artifact_path: PathBuf,
    pub artifact_hash: String,
    pub interface_hash: u64,
    pub state_schema: u32,
    pub priority: u32,
    pub(crate) concurrency: usize,
    pub declared_mount: Option<String>,
    pub system: bool,
    pub layer: clevis_manifest::Layer,
    pub backend: BackendKind,
    pub capabilities: u64,
    pub capability_token: CapabilityToken,
    pub logical_services: Vec<String>,
    pub imports: Vec<String>,
    interfaces: RwLock<Vec<InterfaceCatalogEntry>>,
    config: Vec<u8>,
    services: RwLock<Vec<String>>,
    mount: RwLock<Option<String>>,
    state: AtomicU8,
    active_calls: AtomicUsize,
    close_notified: AtomicBool,
    rollback_pinned: AtomicBool,
    execution: GenerationExecution,
}

pub(super) enum CloseNotification {
    NotDeclared,
    AlreadyNotified,
    Completed,
    TimedOut,
    Failed(String),
}

pub(super) enum InitialNotification {
    NotDeclared,
    Completed,
    TimedOut,
    Failed(String),
}

impl Generation {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: u64,
        spec: &PluginSpec,
        artifact_path: PathBuf,
        artifact_hash: String,
        config: Vec<u8>,
        instances: Vec<PluginInstance>,
        library: Arc<crate::library_cache::LibraryEntry>,
        backend: BackendKind,
        capabilities: u64,
        capability_token: CapabilityToken,
    ) -> Self {
        Self {
            id,
            plugin_id: spec.id.clone(),
            version: spec.version.clone(),
            artifact_path,
            artifact_hash,
            interface_hash: spec.interface_hash,
            state_schema: spec.state_schema,
            priority: spec.priority,
            concurrency: spec.concurrency,
            declared_mount: spec.declared_mount.clone(),
            system: spec.system,
            layer: spec.layer,
            backend,
            capabilities,
            capability_token,
            logical_services: normalized_logical_services(spec),
            imports: spec.imports.clone(),
            interfaces: RwLock::new(spec.interfaces.clone()),
            config,
            services: RwLock::new(spec.services.clone()),
            mount: RwLock::new(spec.mount.clone()),
            state: AtomicU8::new(GenerationState::Preparing as u8),
            active_calls: AtomicUsize::new(0),
            close_notified: AtomicBool::new(false),
            rollback_pinned: AtomicBool::new(false),
            execution: GenerationExecution::Local {
                pool: GenerationPool {
                    idle: Mutex::new(instances),
                    available: Condvar::new(),
                },
                library: Mutex::new(Some(library)),
            },
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn new_remote(
        id: u64,
        spec: &PluginSpec,
        artifact_path: PathBuf,
        artifact_hash: String,
        config: Vec<u8>,
        backend: BackendKind,
        capabilities: u64,
        capability_token: CapabilityToken,
        client: clevis_bridge_protocol::BridgeClient,
        group: String,
    ) -> Self {
        Self {
            id,
            plugin_id: spec.id.clone(),
            version: spec.version.clone(),
            artifact_path,
            artifact_hash,
            interface_hash: spec.interface_hash,
            state_schema: spec.state_schema,
            priority: spec.priority,
            concurrency: spec.concurrency,
            declared_mount: spec.declared_mount.clone(),
            system: spec.system,
            layer: spec.layer,
            backend,
            capabilities,
            capability_token,
            logical_services: normalized_logical_services(spec),
            imports: spec.imports.clone(),
            interfaces: RwLock::new(spec.interfaces.clone()),
            config,
            services: RwLock::new(spec.services.clone()),
            mount: RwLock::new(spec.mount.clone()),
            state: AtomicU8::new(GenerationState::Preparing as u8),
            active_calls: AtomicUsize::new(0),
            close_notified: AtomicBool::new(false),
            rollback_pinned: AtomicBool::new(false),
            execution: GenerationExecution::Remote {
                client,
                plugin_id: spec.id.clone(),
                generation_id: id,
                group,
            },
        }
    }

    fn new_virtual(
        id: u64,
        spec: &PluginSpec,
        handler: Arc<dyn VirtualPluginHandler>,
        capabilities: u64,
        capability_token: CapabilityToken,
    ) -> Self {
        Self {
            id,
            plugin_id: spec.id.clone(),
            version: spec.version.clone(),
            artifact_path: PathBuf::new(),
            artifact_hash: format!("kernel-virtual:{}", spec.id),
            interface_hash: spec.interface_hash,
            state_schema: spec.state_schema,
            priority: spec.priority,
            concurrency: spec.concurrency,
            declared_mount: spec.declared_mount.clone(),
            system: spec.system,
            layer: spec.layer,
            backend: BackendKind::Native,
            capabilities,
            capability_token,
            logical_services: normalized_logical_services(spec),
            imports: spec.imports.clone(),
            interfaces: RwLock::new(spec.interfaces.clone()),
            config: b"{}".to_vec(),
            services: RwLock::new(spec.services.clone()),
            mount: RwLock::new(spec.mount.clone()),
            state: AtomicU8::new(GenerationState::Preparing as u8),
            active_calls: AtomicUsize::new(0),
            close_notified: AtomicBool::new(false),
            rollback_pinned: AtomicBool::new(false),
            execution: GenerationExecution::Virtual { handler },
        }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self.execution, GenerationExecution::Remote { .. })
    }

    pub fn remote_group(&self) -> Option<String> {
        match &self.execution {
            GenerationExecution::Remote { group, .. } => Some(group.clone()),
            GenerationExecution::Local { .. } | GenerationExecution::Virtual { .. } => None,
        }
    }

    pub fn config(&self) -> &[u8] {
        &self.config
    }

    pub fn state(&self) -> GenerationState {
        GenerationState::from_u8(self.state.load(Ordering::Acquire))
    }

    fn set_state(&self, state: GenerationState) {
        self.state.store(state as u8, Ordering::Release);
    }

    pub fn active_calls(&self) -> usize {
        self.active_calls.load(Ordering::Acquire)
    }

    fn reset_close_notified(&self) {
        self.close_notified.store(false, Ordering::Release);
    }

    fn pin_rollback(&self) -> bool {
        self.rollback_pinned
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn unpin_rollback(&self) {
        self.rollback_pinned.store(false, Ordering::Release);
    }

    fn is_rollback_pinned(&self) -> bool {
        self.rollback_pinned.load(Ordering::Acquire)
    }

    fn has_standard_initial_hook(&self) -> bool {
        let service = format!("/common/initial/{}", self.plugin_id);
        self.interfaces().iter().any(|entry| {
            (entry.path == service || entry.logical_path == service)
                && entry.methods.iter().any(|method| {
                    method.name == "initial"
                        && method.kind == "rpc"
                        && method.input == "bytes"
                        && method.output == "bytes"
                })
        })
    }

    pub fn services(&self) -> Vec<String> {
        self.services
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn interfaces(&self) -> Vec<InterfaceCatalogEntry> {
        self.interfaces
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub(super) fn set_interfaces(
        &self,
        interfaces: Vec<InterfaceCatalogEntry>,
    ) -> Result<(), CoreError> {
        *self
            .interfaces
            .write()
            .map_err(|_| CoreError::Poisoned("generation interfaces lock poisoned".into()))? =
            interfaces;
        Ok(())
    }

    pub fn mount(&self) -> Option<String> {
        self.mount.read().ok().and_then(|guard| guard.clone())
    }

    fn with_instance<R>(
        &self,
        call: impl FnOnce(&mut PluginInstance) -> Result<R, CoreError>,
    ) -> Result<R, CoreError> {
        let GenerationExecution::Local { pool, .. } = &self.execution else {
            return Err(CoreError::Plugin(format!(
                "plugin {} is executed in a worker, not locally",
                self.plugin_id
            )));
        };
        let mut lease = pool.checkout()?;
        let instance = lease
            .instance
            .as_mut()
            .ok_or_else(|| CoreError::Plugin("instance pool lease missing".into()))?;
        call(instance)
    }

    fn current_remote_caller() -> String {
        crate::host_api::current_invocation_caller().unwrap_or_else(|| "host".to_string())
    }

    fn invoke(&self, request: RpcRequest) -> Result<RpcResponse, CoreError> {
        match &self.execution {
            GenerationExecution::Local { .. } => {
                self.with_instance(|instance| instance.invoke(request))
            }
            GenerationExecution::Remote {
                client,
                plugin_id,
                generation_id,
                ..
            } => {
                let caller = Self::current_remote_caller();
                client
                    .invoke(plugin_id, *generation_id, &caller, request)
                    .map_err(|error| bridge_to_core_error(error, plugin_id))
            }
            GenerationExecution::Virtual { handler } => {
                let request_id = request.id;
                let caller = Self::current_remote_caller();
                let result = handler.invoke(&self.plugin_id, &caller, request);
                Ok(match result {
                    Ok(payload) => RpcResponse {
                        version: RPC_VERSION,
                        id: request_id,
                        ok: true,
                        payload,
                        error: None,
                    },
                    Err(error) => RpcResponse {
                        version: RPC_VERSION,
                        id: request_id,
                        ok: false,
                        payload: Vec::new(),
                        error: Some(error),
                    },
                })
            }
        }
    }

    fn stream(&self, request: RpcRequest) -> Result<Vec<Vec<u8>>, CoreError> {
        match &self.execution {
            GenerationExecution::Local { .. } => {
                self.with_instance(|instance| instance.stream(request))
            }
            GenerationExecution::Remote {
                client,
                plugin_id,
                generation_id,
                ..
            } => {
                let caller = Self::current_remote_caller();
                client
                    .stream(plugin_id, *generation_id, &caller, request)
                    .map_err(|error| bridge_to_core_error(error, plugin_id))
            }
            GenerationExecution::Virtual { .. } => Err(CoreError::NotSupported(format!(
                "virtual plugin {} does not support streams",
                self.plugin_id
            ))),
        }
    }

    fn migrate_state(
        &self,
        from_schema: u32,
        to_schema: u32,
        snapshot: &[u8],
    ) -> Result<Vec<u8>, CoreError> {
        match &self.execution {
            GenerationExecution::Local { .. } => self
                .with_instance(|instance| instance.migrate_state(from_schema, to_schema, snapshot)),
            GenerationExecution::Remote {
                client,
                plugin_id,
                generation_id,
                ..
            } => client
                .migrate_state(plugin_id, *generation_id, from_schema, to_schema, snapshot)
                .map_err(|error| bridge_to_core_error(error, plugin_id)),
            GenerationExecution::Virtual { .. } => Err(CoreError::NotSupported(format!(
                "virtual plugin {} has no state migration handler",
                self.plugin_id
            ))),
        }
    }

    fn health(&self) -> Result<(), CoreError> {
        match &self.execution {
            GenerationExecution::Local { pool, .. } => {
                let mut idle = pool
                    .idle
                    .lock()
                    .map_err(|_| CoreError::Poisoned("generation instance pool poisoned".into()))?;
                let mut result = Ok(());
                for instance in idle.iter_mut() {
                    if result.is_ok() {
                        if let Err(error) = instance.health() {
                            result = Err(error);
                        }
                    }
                }
                result
            }
            GenerationExecution::Remote {
                client,
                plugin_id,
                generation_id,
                ..
            } => client
                .health(plugin_id, *generation_id)
                .map_err(|error| bridge_to_core_error(error, plugin_id)),
            GenerationExecution::Virtual { .. } => Ok(()),
        }
    }

    /// Sends the manifest `close` lifecycle signal to every pooled instance
    /// (local) or to the worker-hosted plugin generation (remote), and waits
    /// up to `timeout` for the plugin-defined handler to finish.
    pub(super) fn notify_close(&self, reason: &str, timeout: Duration) -> CloseNotification {
        let service = format!("/common/close/{}", self.plugin_id);
        let declared = self
            .services()
            .iter()
            .any(|candidate| normalize_path(candidate).as_deref() == Some(service.as_str()));
        if !declared {
            return CloseNotification::NotDeclared;
        }
        if self
            .close_notified
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return CloseNotification::AlreadyNotified;
        }
        let payload = serde_json::to_vec(&serde_json::json!({
            "plugin_id": self.plugin_id,
            "reason": reason,
            "timeout_ms": timeout.as_millis() as u64,
        }))
        .unwrap_or_default();
        match &self.execution {
            GenerationExecution::Remote {
                client,
                plugin_id,
                generation_id,
                ..
            } => {
                let client = client.clone();
                let plugin_id = plugin_id.clone();
                let generation_id = *generation_id;
                let reason = reason.to_string();
                let (tx, rx) = std::sync::mpsc::channel();
                let spawn = std::thread::Builder::new()
                    .name(format!("clevis-close-{}", self.plugin_id))
                    .spawn(move || {
                        let result = client
                            .close(&plugin_id, generation_id, &reason, payload)
                            .map_err(|error| error.to_string());
                        let _ = tx.send(result);
                    });
                if let Err(error) = spawn {
                    return CloseNotification::Failed(format!("spawn close worker: {error}"));
                }
                match rx.recv_timeout(timeout) {
                    Ok(Ok(())) => CloseNotification::Completed,
                    Ok(Err(error)) => CloseNotification::Failed(error),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => CloseNotification::TimedOut,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        CloseNotification::Failed("close worker disconnected".into())
                    }
                }
            }
            GenerationExecution::Local { pool, .. } => {
                let mut instances: Vec<PluginInstance> = {
                    let mut idle = match pool.idle.lock() {
                        Ok(guard) => guard,
                        Err(_) => {
                            return CloseNotification::Failed("instance pool poisoned".into())
                        }
                    };
                    idle.drain(..).collect()
                };
                if instances.is_empty() {
                    return CloseNotification::Completed;
                }
                let service_path = service;
                let (tx, rx) = std::sync::mpsc::channel();
                let spawn = std::thread::Builder::new()
                    .name(format!("clevis-close-{}", self.plugin_id))
                    .spawn(move || {
                        let _caller_scope = crate::host_api::enter_invocation_caller("host");
                        let mut first_error: Option<String> = None;
                        for instance in instances.iter_mut() {
                            let request = RpcRequest {
                                version: RPC_VERSION,
                                id: 1,
                                service: service_path.clone(),
                                method: "close".into(),
                                payload: payload.clone(),
                            };
                            match instance.invoke(request) {
                                Ok(response) if response.ok => {}
                                Ok(response) => {
                                    if first_error.is_none() {
                                        first_error = Some(
                                            response
                                                .error
                                                .map(|error| error.to_string())
                                                .unwrap_or_else(|| {
                                                    "close handler returned an error".into()
                                                }),
                                        );
                                    }
                                }
                                Err(error) => {
                                    if first_error.is_none() {
                                        first_error = Some(error.to_string());
                                    }
                                }
                            }
                        }
                        let _ = tx.send((first_error, instances));
                    });
                if let Err(error) = spawn {
                    return CloseNotification::Failed(format!("spawn close worker: {error}"));
                }
                match rx.recv_timeout(timeout) {
                    Ok((None, instances)) => {
                        if let Ok(mut idle) = pool.idle.lock() {
                            idle.extend(instances);
                            pool.available.notify_all();
                        }
                        CloseNotification::Completed
                    }
                    Ok((Some(error), instances)) => {
                        if let Ok(mut idle) = pool.idle.lock() {
                            idle.extend(instances);
                            pool.available.notify_all();
                        }
                        CloseNotification::Failed(error)
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => CloseNotification::TimedOut,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        CloseNotification::Failed("close worker disconnected".into())
                    }
                }
            }
            GenerationExecution::Virtual { .. } => CloseNotification::NotDeclared,
        }
    }

    /// Sends the standard manifest `initial` restore hook
    /// (`/common/initial/<plugin_id>::initial`) to every pooled local instance
    /// or to the remote worker generation and waits up to `timeout`. Plugins
    /// that only declare custom initialization methods are left untouched.
    pub(super) fn notify_initial(
        &self,
        reason: &str,
        previous_version: Option<&str>,
        timeout: Duration,
    ) -> InitialNotification {
        if !self.has_standard_initial_hook() {
            return InitialNotification::NotDeclared;
        }
        let service = format!("/common/initial/{}", self.plugin_id);
        let payload = serde_json::to_vec(&serde_json::json!({
            "plugin_id": self.plugin_id,
            "reason": reason,
            "version": self.version,
            "previous_version": previous_version,
            "timeout_ms": timeout.as_millis() as u64,
        }))
        .unwrap_or_default();
        match &self.execution {
            GenerationExecution::Remote {
                client,
                plugin_id,
                generation_id,
                ..
            } => {
                let client = client.clone();
                let plugin_id = plugin_id.clone();
                let generation_id = *generation_id;
                let (tx, rx) = std::sync::mpsc::channel();
                let spawn = std::thread::Builder::new()
                    .name(format!("clevis-initial-{}", self.plugin_id))
                    .spawn(move || {
                        let request = RpcRequest {
                            version: RPC_VERSION,
                            id: 1,
                            service,
                            method: "initial".into(),
                            payload,
                        };
                        let result = match client.invoke(&plugin_id, generation_id, "host", request)
                        {
                            Ok(response) if response.ok => Ok(()),
                            Ok(response) => Err(response
                                .error
                                .map(|error| error.to_string())
                                .unwrap_or_else(|| "initial handler returned an error".into())),
                            Err(error) => Err(error.to_string()),
                        };
                        let _ = tx.send(result);
                    });
                if let Err(error) = spawn {
                    return InitialNotification::Failed(format!("spawn initial worker: {error}"));
                }
                match rx.recv_timeout(timeout) {
                    Ok(Ok(())) => InitialNotification::Completed,
                    Ok(Err(error)) => InitialNotification::Failed(error),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        InitialNotification::TimedOut
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        InitialNotification::Failed("initial worker disconnected".into())
                    }
                }
            }
            GenerationExecution::Local { pool, .. } => {
                let mut instances: Vec<PluginInstance> = {
                    let mut idle = match pool.idle.lock() {
                        Ok(guard) => guard,
                        Err(_) => {
                            return InitialNotification::Failed("instance pool poisoned".into())
                        }
                    };
                    idle.drain(..).collect()
                };
                if instances.is_empty() {
                    return InitialNotification::Failed(
                        "no idle plugin instances available for initial hook".into(),
                    );
                }
                let (tx, rx) = std::sync::mpsc::channel();
                let spawn = std::thread::Builder::new()
                    .name(format!("clevis-initial-{}", self.plugin_id))
                    .spawn(move || {
                        let _caller_scope = crate::host_api::enter_invocation_caller("host");
                        let mut first_error: Option<String> = None;
                        for instance in instances.iter_mut() {
                            let request = RpcRequest {
                                version: RPC_VERSION,
                                id: 1,
                                service: service.clone(),
                                method: "initial".into(),
                                payload: payload.clone(),
                            };
                            match instance.invoke(request) {
                                Ok(response) if response.ok => {}
                                Ok(response) => {
                                    if first_error.is_none() {
                                        first_error = Some(
                                            response
                                                .error
                                                .map(|error| error.to_string())
                                                .unwrap_or_else(|| {
                                                    "initial handler returned an error".into()
                                                }),
                                        );
                                    }
                                }
                                Err(error) => {
                                    if first_error.is_none() {
                                        first_error = Some(error.to_string());
                                    }
                                }
                            }
                        }
                        let _ = tx.send((first_error, instances));
                    });
                if let Err(error) = spawn {
                    return InitialNotification::Failed(format!("spawn initial worker: {error}"));
                }
                match rx.recv_timeout(timeout) {
                    Ok((None, instances)) => {
                        if let Ok(mut idle) = pool.idle.lock() {
                            idle.extend(instances);
                            pool.available.notify_all();
                        }
                        InitialNotification::Completed
                    }
                    Ok((Some(error), instances)) => {
                        if let Ok(mut idle) = pool.idle.lock() {
                            idle.extend(instances);
                            pool.available.notify_all();
                        }
                        InitialNotification::Failed(error)
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        InitialNotification::TimedOut
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        InitialNotification::Failed("initial worker disconnected".into())
                    }
                }
            }
            GenerationExecution::Virtual { .. } => InitialNotification::NotDeclared,
        }
    }

    fn close_all(&self) -> Result<(), CoreError> {
        match &self.execution {
            GenerationExecution::Remote {
                client,
                plugin_id,
                generation_id,
                ..
            } => client
                .remove_remote(plugin_id, *generation_id)
                .map_err(|error| bridge_to_core_error(error, plugin_id)),
            GenerationExecution::Local { pool, library } => {
                let instances: Vec<PluginInstance> = {
                    let mut idle = pool.idle.lock().map_err(|_| {
                        CoreError::Poisoned("generation instance pool poisoned".into())
                    })?;
                    idle.drain(..).collect()
                };
                let mut first_error = None;
                for mut instance in instances {
                    if let Err(error) = instance.close() {
                        if first_error.is_none() {
                            first_error = Some(error);
                        }
                    }
                }
                // Drop this generation's strong reference to the cached
                // library entry even if an instance close reported an error.
                // The process/kernel LibraryCache owns the dlopen handle and
                // closes it once the last reference (and any loaded instances)
                // is gone; do not Arc::try_unwrap/close here.
                let _entry = {
                    let mut library = library.lock().map_err(|_| {
                        CoreError::Poisoned("generation library lock poisoned".into())
                    })?;
                    library.take()
                };
                if let Some(error) = first_error {
                    return Err(error);
                }
                Ok(())
            }
            GenerationExecution::Virtual { .. } => Ok(()),
        }
    }
}

#[cfg(test)]
impl Generation {
    pub(super) fn test_stub(
        id: u64,
        plugin_id: &str,
        services: Vec<String>,
        logical_services: Vec<String>,
        interfaces: Vec<InterfaceCatalogEntry>,
    ) -> Self {
        let authority = CapabilityAuthority::new();
        let capability_token =
            authority.issue(plugin_id, id, BackendKind::Native, 0, DEFAULT_TOKEN_TTL_MS);
        Self {
            id,
            plugin_id: plugin_id.to_string(),
            version: "test".into(),
            artifact_path: PathBuf::new(),
            artifact_hash: String::new(),
            interface_hash: 0,
            state_schema: 1,
            priority: 0,
            concurrency: 1,
            declared_mount: None,
            system: false,
            layer: clevis_manifest::Layer::VKernel,
            backend: BackendKind::Native,
            capabilities: 0,
            capability_token,
            logical_services,
            imports: Vec::new(),
            interfaces: RwLock::new(interfaces),
            config: Vec::new(),
            services: RwLock::new(services),
            mount: RwLock::new(None),
            state: AtomicU8::new(GenerationState::Accepting as u8),
            active_calls: AtomicUsize::new(0),
            close_notified: AtomicBool::new(false),
            rollback_pinned: AtomicBool::new(false),
            execution: GenerationExecution::Local {
                pool: GenerationPool {
                    idle: Mutex::new(Vec::new()),
                    available: Condvar::new(),
                },
                library: Mutex::new(None),
            },
        }
    }
}

#[derive(Clone)]
struct RouteTarget {
    generation: Arc<Generation>,
    logical_path: String,
}

#[derive(Default, Clone)]
struct RegistrySnapshot {
    routes: HashMap<String, Vec<RouteTarget>>,
    logical_routes: HashMap<String, Vec<RouteTarget>>,
}

struct Lease {
    _snapshot: Arc<RegistrySnapshot>,
    generation: Arc<Generation>,
    logical_path: String,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.generation.active_calls.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone)]
struct PluginMeta {
    current: Arc<Generation>,
    services: Vec<String>,
    logical_services: Vec<String>,
    mount: Option<String>,
    reloadable: bool,
    persist_config: bool,
}

struct StreamEntry {
    caller_id: String,
    generation_id: u64,
    service: String,
    method: String,
    chunks: VecDeque<Vec<u8>>,
    _lease: Option<Lease>,
    cancelled: bool,
}

pub(crate) fn bridge_to_core_error(error: clevis_rpc::RpcError, plugin_id: &str) -> CoreError {
    match error.code.as_str() {
        "NOT_FOUND" => CoreError::NotFound(format!("{plugin_id}: {}", error.message)),
        "GENERATION_RETIRED" => {
            CoreError::GenerationRetired(format!("{plugin_id}: {}", error.message))
        }
        "PERMISSION_DENIED" | "POLICY_DENIED" => {
            CoreError::Policy(format!("{plugin_id}: {}", error.message))
        }
        "TIMEOUT" => CoreError::Timeout(format!("{plugin_id}: {}", error.message)),
        "CANCELLED" => CoreError::Cancelled(format!("{plugin_id}: {}", error.message)),
        _ => CoreError::Plugin(format!("bridge {}: {}", error.code, error.message)),
    }
}

struct PendingRemoteGuard<'a> {
    runtime: &'a Runtime,
    plugin_id: String,
    generation_id: u64,
}

impl Drop for PendingRemoteGuard<'_> {
    fn drop(&mut self) {
        self.runtime
            .pending_remote
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&(self.plugin_id.clone(), self.generation_id));
    }
}

type RemoteGenerationKey = (String, u64);
type BridgeCallKey = (String, u64, u64, u64);

pub struct Runtime {
    current: ArcSwap<RegistrySnapshot>,
    permissions: ArcSwap<PermissionStore>,
    inherited_permissions: ArcSwap<PermissionStore>,
    permission_update: Mutex<()>,
    plugin_mounts: ArcSwap<HashMap<String, String>>,
    pub(crate) state_store: Option<Arc<dyn StateStore>>,
    plugins: Mutex<HashMap<String, PluginMeta>>,
    /// Imports of plugins that are still loading, so their create path is
    /// governed by the same declaration check as loaded plugins.
    pending_imports: Mutex<HashMap<String, Vec<String>>>,
    retired: Mutex<Vec<Arc<Generation>>>,
    /// Generations currently quiescing for a synchronized reload handoff.
    /// Requests that resolve to one of these generations wait until the
    /// handoff finishes (commit or abort) instead of failing or racing close.
    handoff: Mutex<HashSet<u64>>,
    handoff_cv: Condvar,
    reaper_gate: Mutex<()>,
    next_generation: AtomicU64,
    retire_delay: Duration,
    drain_timeout: Duration,
    events: EventBus,
    regions: SharedRegionManager,
    tasks: TaskManager,
    streams: Mutex<HashMap<u64, StreamEntry>>,
    next_stream: AtomicU64,
    capability_authority: CapabilityAuthority,
    library_cache: Arc<LibraryCache>,
    pub(crate) kernel_core: Option<Arc<crate::kernel::KernelCore>>,
    pub(crate) vkernel_id: Option<clevis_kernel_api::VKernelId>,
    bridge_client: RwLock<Option<clevis_bridge_protocol::BridgeClient>>,
    pending_remote: Mutex<HashSet<(String, u64)>>,
    remote_epochs: Mutex<HashMap<RemoteGenerationKey, u64>>,
    bridge_call_cache: Mutex<HashMap<BridgeCallKey, Vec<u8>>>,
}

mod events;
mod gateway;
mod invoke;
mod lifecycle;

pub(crate) use permissions::PendingImportsGuard;
mod migration;
mod permissions;
mod retire;
mod routing;
mod status;

use routing::*;
