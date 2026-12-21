use arc_swap::ArcSwap;
use clevis_manifest::{is_path_within, normalize_path};
use clevis_rpc::{
    GenerationInfo, PermissionStore, ReloadReport, ReloadRequest, RpcRequest, RpcResponse,
    RuntimeStatus, StreamHandle, StreamInfo, TaskHandle, UnloadReport, RPC_VERSION,
};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::backend::{BackendKind, CapabilityAuthority, CapabilityToken, DEFAULT_TOKEN_TTL_MS};
use crate::events::{EventBus, EventBusStats};
use crate::loader::{NativeLoader, PluginInstance, SharedLibrary};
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

pub struct Generation {
    pub id: u64,
    pub plugin_id: String,
    pub version: String,
    pub artifact_path: PathBuf,
    pub artifact_hash: String,
    pub interface_hash: u64,
    pub state_schema: u32,
    pub priority: u32,
    pub declared_mount: Option<String>,
    pub system: bool,
    pub backend: BackendKind,
    pub capabilities: u64,
    pub capability_token: CapabilityToken,
    pub logical_services: Vec<String>,
    config: Vec<u8>,
    services: RwLock<Vec<String>>,
    mount: RwLock<Option<String>>,
    state: AtomicU8,
    active_calls: AtomicUsize,
    pool: GenerationPool,
    library: Mutex<Option<Arc<SharedLibrary>>>,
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
        library: Arc<SharedLibrary>,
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
            declared_mount: spec.declared_mount.clone(),
            system: spec.system,
            backend,
            capabilities,
            capability_token,
            logical_services: normalized_logical_services(spec),
            config,
            services: RwLock::new(spec.services.clone()),
            mount: RwLock::new(spec.mount.clone()),
            state: AtomicU8::new(GenerationState::Preparing as u8),
            active_calls: AtomicUsize::new(0),
            pool: GenerationPool {
                idle: Mutex::new(instances),
                available: Condvar::new(),
            },
            library: Mutex::new(Some(library)),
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

    pub fn services(&self) -> Vec<String> {
        self.services
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn mount(&self) -> Option<String> {
        self.mount.read().ok().and_then(|guard| guard.clone())
    }

    fn with_instance<R>(
        &self,
        call: impl FnOnce(&mut PluginInstance) -> Result<R, CoreError>,
    ) -> Result<R, CoreError> {
        let mut lease = self.pool.checkout()?;
        let instance = lease
            .instance
            .as_mut()
            .ok_or_else(|| CoreError::Plugin("instance pool lease missing".into()))?;
        call(instance)
    }

    fn invoke(&self, request: RpcRequest) -> Result<RpcResponse, CoreError> {
        self.with_instance(|instance| instance.invoke(request))
    }

    fn stream(&self, request: RpcRequest) -> Result<Vec<Vec<u8>>, CoreError> {
        self.with_instance(|instance| instance.stream(request))
    }

    fn migrate_state(
        &self,
        from_schema: u32,
        to_schema: u32,
        snapshot: &[u8],
    ) -> Result<Vec<u8>, CoreError> {
        self.with_instance(|instance| instance.migrate_state(from_schema, to_schema, snapshot))
    }

    fn health(&self) -> Result<(), CoreError> {
        let mut idle = self
            .pool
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

    fn close_all(&self) -> Result<(), CoreError> {
        let instances: Vec<PluginInstance> = {
            let mut idle = self
                .pool
                .idle
                .lock()
                .map_err(|_| CoreError::Poisoned("generation instance pool poisoned".into()))?;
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
        if let Some(error) = first_error {
            return Err(error);
        }
        let shared = {
            let mut library = self
                .library
                .lock()
                .map_err(|_| CoreError::Poisoned("generation library lock poisoned".into()))?;
            library.take()
        };
        if let Some(shared) = shared {
            match Arc::try_unwrap(shared) {
                Ok(library) => library.close()?,
                Err(shared) => {
                    drop(shared);
                    return Err(CoreError::Load("shared library still referenced".into()));
                }
            }
        }
        Ok(())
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
    service: String,
    method: String,
    chunks: VecDeque<Vec<u8>>,
    _lease: Option<Lease>,
    cancelled: bool,
}

pub struct Runtime {
    current: ArcSwap<RegistrySnapshot>,
    permissions: ArcSwap<PermissionStore>,
    inherited_permissions: ArcSwap<PermissionStore>,
    permission_update: Mutex<()>,
    plugin_mounts: ArcSwap<HashMap<String, String>>,
    pub(crate) state_store: Option<Arc<dyn StateStore>>,
    plugins: Mutex<HashMap<String, PluginMeta>>,
    retired: Mutex<Vec<Arc<Generation>>>,
    next_generation: AtomicU64,
    retire_delay: Duration,
    drain_timeout: Duration,
    events: EventBus,
    regions: SharedRegionManager,
    tasks: TaskManager,
    streams: Mutex<HashMap<u64, StreamEntry>>,
    next_stream: AtomicU64,
    capability_authority: CapabilityAuthority,
}

impl Runtime {
    pub fn new(permissions: PermissionStore) -> Self {
        Self::with_policy(permissions, Duration::from_secs(5), Duration::from_secs(5))
    }

    pub fn with_policy(
        permissions: PermissionStore,
        retire_delay: Duration,
        drain_timeout: Duration,
    ) -> Self {
        Self {
            current: ArcSwap::from_pointee(RegistrySnapshot::default()),
            permissions: ArcSwap::from_pointee(permissions),
            inherited_permissions: ArcSwap::from_pointee(PermissionStore::default()),
            permission_update: Mutex::new(()),
            plugin_mounts: ArcSwap::from_pointee(HashMap::new()),
            state_store: None,
            plugins: Mutex::new(HashMap::new()),
            retired: Mutex::new(Vec::new()),
            next_generation: AtomicU64::new(1),
            retire_delay,
            drain_timeout,
            events: EventBus::new(1024),
            regions: SharedRegionManager::new(),
            tasks: TaskManager::new(),
            streams: Mutex::new(HashMap::new()),
            next_stream: AtomicU64::new(1),
            capability_authority: CapabilityAuthority::new(),
        }
    }

    pub fn with_state_store(mut self, store: Arc<dyn StateStore>) -> Self {
        self.state_store = Some(store);
        self
    }

    pub fn permissions(&self) -> PermissionStore {
        (*self.permissions.load_full()).clone()
    }

    pub fn allows(&self, plugin_id: &str, service: &str) -> bool {
        let Some(service) = clevis_manifest::normalize_path(service) else {
            return false;
        };
        if clevis_rpc::is_system_path(&service) && !self.is_system_identity(plugin_id) {
            return false;
        }
        self.permissions.load().allows(plugin_id, &service)
            || self
                .inherited_permissions
                .load()
                .allows(plugin_id, &service)
    }

    /// Internal identities plus plugins admitted into the system trust class
    /// are the only callers allowed to reach `/system/**`.
    pub fn is_system_identity(&self, plugin_id: &str) -> bool {
        if matches!(plugin_id, "host" | "cli") {
            return true;
        }
        self.plugins
            .lock()
            .ok()
            .and_then(|plugins| plugins.get(plugin_id).map(|meta| meta.current.system))
            .unwrap_or(false)
    }

    pub fn replace_inherited_permissions(&self, permissions: PermissionStore) {
        self.inherited_permissions.store(Arc::new(permissions));
    }

    pub fn inherited_grants(&self, plugin_id: &str) -> Vec<String> {
        self.inherited_permissions.load().direct_grants(plugin_id)
    }

    /// Explicit grants plus grants inherited from aggregate scope policies.
    pub fn effective_permissions(&self) -> PermissionStore {
        let mut merged = (*self.permissions.load_full()).clone();
        let inherited = self.inherited_permissions.load_full();
        for (plugin_id, services) in &inherited.grants {
            for service in services {
                merged.grant(plugin_id.clone(), service.clone());
            }
        }
        merged
    }

    pub fn plugin_mounts(&self) -> HashMap<String, String> {
        (*self.plugin_mounts.load_full()).clone()
    }

    pub fn replace_plugin_mounts(&self, mounts: HashMap<String, String>) {
        self.plugin_mounts.store(Arc::new(mounts));
    }

    pub fn replace_permissions(&self, permissions: PermissionStore) {
        let _guard = self
            .permission_update
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.permissions.store(Arc::new(permissions));
    }

    pub fn grant(&self, plugin_id: impl Into<String>, service: impl Into<String>) {
        let _guard = self
            .permission_update
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut next = (*self.permissions.load_full()).clone();
        next.grant(plugin_id, service);
        self.permissions.store(Arc::new(next));
    }

    pub fn revoke(&self, plugin_id: &str, service: &str) -> bool {
        let _guard = self
            .permission_update
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut next = (*self.permissions.load_full()).clone();
        let removed = next.revoke(plugin_id, service);
        self.permissions.store(Arc::new(next));
        removed
    }

    /// Returns (effective config, whether it should be written back to the store).
    /// Explicit config is always persisted; inherited config is reused untouched.
    fn resolve_config(&self, plugin_id: &str, config: &[u8]) -> (Vec<u8>, bool) {
        if !config.is_empty() {
            return (config.to_vec(), true);
        }
        if let Some(store) = &self.state_store {
            if let Ok(Some(value)) = store.get(&crate::config_key(plugin_id)) {
                return (value, false);
            }
        }
        (b"{}".to_vec(), true)
    }

    fn persist_config(&self, plugin_id: &str, config: &[u8]) {
        if let Some(store) = &self.state_store {
            if let Err(error) = store.set(&crate::config_key(plugin_id), config) {
                eprintln!("persist config for {plugin_id} failed: {error}");
            }
        }
    }

    fn load_generation_arc(
        self: &Arc<Self>,
        path: impl AsRef<Path>,
        spec: &PluginSpec,
        config: &[u8],
    ) -> Result<Arc<Generation>, CoreError> {
        let path = path.as_ref().to_path_buf();
        let backend = BackendKind::parse(&spec.backend)?;
        if !backend.runtime_supported() {
            return Err(CoreError::NotSupported(format!(
                "backend {} is not available in this host build; capability token policy is defined but execution requires Stage 3 backend runtime",
                backend.as_str()
            )));
        }
        let id = self.next_generation.fetch_add(1, Ordering::AcqRel);
        let loaded = NativeLoader::load(&path, spec, self, config, id)?;
        let capabilities = loaded.info.capabilities;
        let token = self.capability_authority.issue(
            &spec.id,
            id,
            backend,
            capabilities,
            DEFAULT_TOKEN_TTL_MS,
        );
        Ok(Arc::new(Generation::new(
            id,
            spec,
            path,
            loaded.info.artifact_hash.clone(),
            config.to_vec(),
            loaded.instances,
            loaded.library,
            backend,
            capabilities,
            token,
        )))
    }

    pub fn load_plugin(
        self: &Arc<Self>,
        path: impl AsRef<Path>,
        spec: PluginSpec,
        config: &[u8],
    ) -> Result<(), CoreError> {
        {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            if plugins.contains_key(&spec.id) {
                return Err(CoreError::Plugin(format!(
                    "plugin {} is already loaded",
                    spec.id
                )));
            }
        }
        let spec = normalize_spec(spec);
        let (config, config_is_new) = self.resolve_config(&spec.id, config);
        let generation = self.load_generation_arc(&path, &spec, &config)?;
        generation.health()?;

        let mut snapshot = (*self.current.load_full()).clone();
        {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            validate_spec_against_plugins(&spec, &plugins, &snapshot)?;
        }
        insert_plugin_routes(
            &mut snapshot,
            &generation,
            &spec.services,
            &spec.logical_services,
        )?;
        // Run state migration only after all routing/conflict validation
        // succeeded, so a rejected candidate cannot migrate durable state.
        if let Some(from_schema) = spec.migrate_from_schema {
            self.migrate_state_for_candidate(from_schema, &spec, &generation)?;
        }
        generation.set_state(GenerationState::Accepting);
        self.current.store(Arc::new(snapshot));
        self.plugins.lock().map_err(lock_error)?.insert(
            spec.id.clone(),
            PluginMeta {
                current: generation,
                services: spec.services.clone(),
                logical_services: spec.logical_services.clone(),
                mount: spec.mount.clone(),
                reloadable: spec.reloadable,
                persist_config: spec.persist_config,
            },
        );
        if spec.persist_config && config_is_new {
            self.persist_config(&spec.id, &config);
        }
        Ok(())
    }

    pub fn reload_plugin(
        self: &Arc<Self>,
        request: ReloadRequest,
    ) -> Result<ReloadReport, CoreError> {
        if request.services.is_empty() {
            return Err(CoreError::Plugin(
                "reload requires at least one service".into(),
            ));
        }
        let (old_generation, old_services, old_schema, reloadable, persist_config) = {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            let meta = plugins
                .get(&request.plugin_id)
                .ok_or_else(|| CoreError::NotFound(request.plugin_id.clone()))?;
            if !meta.reloadable {
                return Err(CoreError::Plugin(format!(
                    "plugin {} is not reloadable",
                    request.plugin_id
                )));
            }
            (
                meta.current.clone(),
                meta.services.clone(),
                meta.current.state_schema,
                meta.reloadable,
                meta.persist_config,
            )
        };
        let _ = old_services;

        let mut spec = PluginSpec {
            id: request.plugin_id.clone(),
            version: if request.version.is_empty() {
                old_generation.version.clone()
            } else {
                request.version.clone()
            },
            services: request.services.clone(),
            logical_services: if request.logical_services.is_empty() {
                request.services.clone()
            } else {
                request.logical_services.clone()
            },
            declared_mount: request.declared_mount.clone(),
            mount: request.mount.clone(),
            interface_hash: request.interface_hash,
            state_schema: if request.state_schema == 0 {
                old_generation.state_schema
            } else {
                request.state_schema
            },
            priority: request.priority,
            concurrency: if request.concurrency == 0 {
                1
            } else {
                request.concurrency
            },
            system: request.system,
            backend: if request.backend.is_empty() {
                old_generation.backend.as_str().to_string()
            } else {
                request.backend.clone()
            },
            reloadable,
            persist_config,
            migrate_from_schema: None,
        };
        // Preserve the old declared/effective mount when the caller omitted it.
        if spec.declared_mount.is_none() {
            spec.declared_mount = old_generation.declared_mount.clone();
        }
        if spec.mount.is_none() {
            spec.mount = old_generation.mount();
        }
        if spec.system == false && old_generation.system {
            spec.system = true;
        }
        let mut spec = normalize_spec(spec);
        if spec.state_schema != old_schema {
            spec.migrate_from_schema = Some(old_schema);
        }

        let config_explicit = !request.config.is_empty();
        let config = if config_explicit {
            request.config.clone()
        } else {
            old_generation.config().to_vec()
        };
        let candidate = self.load_generation_arc(&request.library_path, &spec, &config)?;
        candidate.health()?;

        let mut snapshot = (*self.current.load_full()).clone();
        remove_plugin_routes(&mut snapshot, &spec.id);
        {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            validate_spec_against_plugins(&spec, &plugins, &snapshot)?;
        }
        insert_plugin_routes(
            &mut snapshot,
            &candidate,
            &spec.services,
            &spec.logical_services,
        )?;
        // Migrate durable state only after validation and route construction
        // for the candidate succeeded; the old generation remains untouched
        // on any migration failure.
        if let Some(from_schema) = spec.migrate_from_schema {
            self.migrate_state_for_candidate(from_schema, &spec, &candidate)?;
        }
        candidate.set_state(GenerationState::Accepting);
        self.current.store(Arc::new(snapshot));
        self.plugins.lock().map_err(lock_error)?.insert(
            spec.id.clone(),
            PluginMeta {
                current: candidate.clone(),
                services: spec.services.clone(),
                logical_services: spec.logical_services.clone(),
                mount: spec.mount.clone(),
                reloadable: spec.reloadable,
                persist_config: spec.persist_config,
            },
        );

        old_generation.set_state(GenerationState::Draining);
        self.retired
            .lock()
            .map_err(lock_error)?
            .push(old_generation.clone());
        self.spawn_reaper(old_generation.clone(), self.retire_delay);
        if spec.persist_config && config_explicit {
            self.persist_config(&spec.id, &config);
        }

        Ok(ReloadReport {
            plugin_id: spec.id.clone(),
            old_generation: old_generation.id,
            new_generation: candidate.id,
            status: "committed".into(),
            services: spec.services.clone(),
            version: spec.version.clone(),
        })
    }

    pub fn rollback_plugin(self: &Arc<Self>, plugin_id: &str) -> Result<(), CoreError> {
        let (previous, current_generation, reloadable, persist_config) = {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            let meta = plugins
                .get(plugin_id)
                .ok_or_else(|| CoreError::NotFound(plugin_id.into()))?;
            let retired = self.retired.lock().map_err(lock_error)?;
            let previous = retired
                .iter()
                .rev()
                .find(|generation| {
                    generation.plugin_id == plugin_id
                        && matches!(
                            generation.state(),
                            GenerationState::Draining | GenerationState::Retired
                        )
                })
                .cloned()
                .ok_or_else(|| CoreError::Plugin("no rollback generation available".into()))?;
            (
                previous,
                meta.current.clone(),
                meta.reloadable,
                meta.persist_config,
            )
        };
        if current_generation.id == previous.id {
            return Ok(());
        }
        if previous.system || current_generation.system {
            return Err(CoreError::Policy(
                "system plugin trust class cannot be rolled back".into(),
            ));
        }

        let previous_services = previous.services();
        let previous_logical = previous.logical_services.clone();
        let previous_mount = previous.mount();
        let spec = PluginSpec {
            id: plugin_id.into(),
            version: previous.version.clone(),
            services: previous_services.clone(),
            logical_services: previous_logical.clone(),
            declared_mount: previous.declared_mount.clone(),
            mount: previous_mount.clone(),
            interface_hash: previous.interface_hash,
            state_schema: previous.state_schema,
            priority: previous.priority,
            concurrency: 1,
            system: previous.system,
            backend: previous.backend.as_str().to_string(),
            reloadable,
            persist_config,
            migrate_from_schema: None,
        };
        let mut snapshot = (*self.current.load_full()).clone();
        remove_plugin_routes(&mut snapshot, plugin_id);
        {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            validate_spec_against_plugins(&spec, &plugins, &snapshot)?;
        }
        insert_plugin_routes(
            &mut snapshot,
            &previous,
            &previous_services,
            &previous_logical,
        )?;
        self.current.store(Arc::new(snapshot));
        previous.set_state(GenerationState::Accepting);
        self.retired
            .lock()
            .map_err(lock_error)?
            .retain(|generation| generation.id != previous.id);
        current_generation.set_state(GenerationState::Draining);
        self.plugins.lock().map_err(lock_error)?.insert(
            plugin_id.into(),
            PluginMeta {
                current: previous.clone(),
                services: previous_services,
                logical_services: previous_logical,
                mount: previous_mount,
                reloadable,
                persist_config,
            },
        );
        self.retired
            .lock()
            .map_err(lock_error)?
            .push(current_generation.clone());
        self.spawn_reaper(current_generation, self.retire_delay);
        if persist_config {
            self.persist_config(plugin_id, previous.config());
        }
        Ok(())
    }

    pub fn remount_plugin(
        &self,
        plugin_id: &str,
        new_mount: Option<String>,
        new_services: Vec<String>,
    ) -> Result<(), CoreError> {
        let (generation, logical_services, declared_mount, reloadable, persist_config) = {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            let meta = plugins
                .get(plugin_id)
                .ok_or_else(|| CoreError::NotFound(plugin_id.into()))?;
            (
                meta.current.clone(),
                meta.logical_services.clone(),
                generation_declared_mount(&meta.current),
                meta.reloadable,
                meta.persist_config,
            )
        };
        if new_services.len() != logical_services.len() {
            return Err(CoreError::Plugin(format!(
                "remount service count mismatch for {plugin_id}: {} vs {}",
                new_services.len(),
                logical_services.len()
            )));
        }
        let spec = normalize_spec(PluginSpec {
            id: plugin_id.into(),
            version: generation.version.clone(),
            services: new_services.clone(),
            logical_services,
            declared_mount,
            mount: new_mount.clone(),
            interface_hash: generation.interface_hash,
            state_schema: generation.state_schema,
            priority: generation.priority,
            concurrency: 1,
            system: generation.system,
            backend: generation.backend.as_str().to_string(),
            reloadable,
            persist_config,
            migrate_from_schema: None,
        });
        let mut snapshot = (*self.current.load_full()).clone();
        remove_plugin_routes(&mut snapshot, plugin_id);
        {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            validate_spec_against_plugins(&spec, &plugins, &snapshot)?;
        }
        insert_plugin_routes(
            &mut snapshot,
            &generation,
            &spec.services,
            &spec.logical_services,
        )?;
        *generation
            .services
            .write()
            .map_err(|_| CoreError::Poisoned("generation services lock poisoned".into()))? =
            spec.services.clone();
        *generation
            .mount
            .write()
            .map_err(|_| CoreError::Poisoned("generation mount lock poisoned".into()))? =
            spec.mount.clone();
        self.current.store(Arc::new(snapshot));
        if let Some(meta) = self.plugins.lock().map_err(lock_error)?.get_mut(plugin_id) {
            meta.services = spec.services;
            meta.mount = spec.mount;
        }
        Ok(())
    }

    pub fn unload_plugin(
        self: &Arc<Self>,
        plugin_id: &str,
        force: bool,
    ) -> Result<UnloadReport, CoreError> {
        let (generation, timeout) = {
            let mut plugins = self.plugins.lock().map_err(lock_error)?;
            let meta = plugins
                .remove(plugin_id)
                .ok_or_else(|| CoreError::NotFound(plugin_id.into()))?;
            let timeout = if force {
                Duration::ZERO
            } else {
                self.drain_timeout
            };
            (meta.current, timeout)
        };
        let mut snapshot = (*self.current.load_full()).clone();
        remove_plugin_routes(&mut snapshot, plugin_id);
        self.current.store(Arc::new(snapshot));
        generation.set_state(GenerationState::Draining);
        self.retired
            .lock()
            .map_err(lock_error)?
            .push(generation.clone());

        let start = Instant::now();
        while generation.active_calls() > 0 {
            if generation.state() != GenerationState::Draining {
                break;
            }
            if start.elapsed() >= timeout {
                generation.set_state(GenerationState::ResidentRetired);
                self.events.unsubscribe_generation(generation.id);
                self.regions.release_generation(generation.id);
                let remaining = self
                    .retired
                    .lock()
                    .map_err(lock_error)?
                    .iter()
                    .filter(|item| item.plugin_id == plugin_id)
                    .count();
                return Ok(UnloadReport {
                    plugin_id: plugin_id.into(),
                    generation: Some(generation.id),
                    status: "resident_retired".into(),
                    active_calls: generation.active_calls(),
                    remaining_generations: remaining,
                });
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let status = match self.finish_generation(&generation) {
            Ok(()) => "unloaded".to_string(),
            Err(error) => {
                eprintln!("unload {plugin_id}: {error}");
                "resident_retired".to_string()
            }
        };
        let remaining = self
            .retired
            .lock()
            .map_err(lock_error)?
            .iter()
            .filter(|item| item.plugin_id == plugin_id)
            .count();
        Ok(UnloadReport {
            plugin_id: plugin_id.into(),
            generation: Some(generation.id),
            status,
            active_calls: generation.active_calls(),
            remaining_generations: remaining,
        })
    }

    fn finish_generation(&self, generation: &Arc<Generation>) -> Result<(), CoreError> {
        self.events.unsubscribe_generation(generation.id);
        self.regions.release_generation(generation.id);
        generation.set_state(GenerationState::Retired);
        match generation.close_all() {
            Ok(()) => {
                generation.set_state(GenerationState::Unloaded);
                Ok(())
            }
            Err(error) => {
                generation.set_state(GenerationState::ResidentRetired);
                Err(error)
            }
        }
    }

    pub fn invoke(&self, caller_id: &str, request: RpcRequest) -> Result<RpcResponse, CoreError> {
        validate_request_version(&request)?;
        let requested_service = request.service.clone();
        if !self.allows(caller_id, &requested_service) {
            return Err(CoreError::PermissionDenied {
                caller: caller_id.to_string(),
                service: requested_service,
            });
        }
        let lease = self.acquire(&requested_service)?;
        let mut request = request;
        request.service = lease.logical_path.clone();
        lease.generation.invoke(request)
    }

    pub fn invoke_async(
        self: &Arc<Self>,
        caller_id: &str,
        request: RpcRequest,
    ) -> Result<TaskHandle, CoreError> {
        validate_request_version(&request)?;
        let requested_service = request.service.clone();
        if !self.allows(caller_id, &requested_service) {
            return Err(CoreError::PermissionDenied {
                caller: caller_id.to_string(),
                service: requested_service,
            });
        }
        let lease = self.acquire(&requested_service)?;
        let mut request = request;
        request.service = lease.logical_path.clone();
        let (task_id, cancel) = self
            .tasks
            .allocate(caller_id, &requested_service, &request.method);
        let runtime = Arc::clone(self);
        let request_id = request.id;
        let thread_cancel = cancel.clone();
        let spawn = std::thread::Builder::new()
            .name(format!("clevis-task-{task_id}"))
            .spawn(move || {
                if !runtime.tasks.try_start(task_id, &thread_cancel) {
                    runtime.tasks.complete(
                        task_id,
                        error_response(request_id, "CANCELLED", "task cancelled before start"),
                        false,
                        true,
                    );
                    return;
                }
                let result = runtime.invoke_with_lease(lease, request);
                let cancelled = thread_cancel.load(Ordering::Acquire);
                let failed = result.is_err();
                let response = match result {
                    Ok(response) => response,
                    Err(error) => {
                        let rpc_error = rpc_error_from_core(&error);
                        error_response(request_id, &rpc_error.code, &rpc_error.message)
                    }
                };
                runtime.tasks.complete(task_id, response, failed, cancelled);
            });
        if let Err(error) = spawn {
            self.tasks.complete(
                task_id,
                error_response(request_id, "SPAWN_FAILED", &error.to_string()),
                true,
                false,
            );
            return Err(CoreError::Plugin(format!("spawn async task: {error}")));
        }
        Ok(task_id)
    }

    fn invoke_with_lease(
        &self,
        lease: Lease,
        request: RpcRequest,
    ) -> Result<RpcResponse, CoreError> {
        lease.generation.invoke(request)
    }

    pub fn await_task(
        &self,
        caller_id: &str,
        task_id: TaskHandle,
    ) -> Result<RpcResponse, CoreError> {
        match self.tasks.owner(task_id) {
            Some(owner) if owner == caller_id => {}
            _ => return Err(CoreError::NotFound(format!("task {task_id}"))),
        }
        self.tasks.await_task(task_id, None)
    }

    pub fn await_task_timeout(
        &self,
        caller_id: &str,
        task_id: TaskHandle,
        timeout: Duration,
    ) -> Result<RpcResponse, CoreError> {
        match self.tasks.owner(task_id) {
            Some(owner) if owner == caller_id => {}
            _ => return Err(CoreError::NotFound(format!("task {task_id}"))),
        }
        self.tasks.await_task(task_id, Some(timeout))
    }

    pub fn task_status(&self, caller_id: &str, task_id: TaskHandle) -> Option<TaskState> {
        match self.tasks.owner(task_id) {
            Some(owner) if owner == caller_id => self.tasks.state(task_id),
            _ => None,
        }
    }

    pub fn cancel_task(&self, caller_id: &str, task_id: TaskHandle) -> Option<bool> {
        match self.tasks.owner(task_id) {
            Some(owner) if owner == caller_id => self.tasks.cancel(task_id),
            _ => None,
        }
    }

    pub fn open_stream(
        &self,
        caller_id: &str,
        mut request: RpcRequest,
    ) -> Result<StreamHandle, CoreError> {
        validate_request_version(&request)?;
        let requested_service = request.service.clone();
        if !self.allows(caller_id, &requested_service) {
            return Err(CoreError::PermissionDenied {
                caller: caller_id.to_string(),
                service: requested_service,
            });
        }
        let lease = self.acquire(&requested_service)?;
        let method = request.method.clone();
        request.service = lease.logical_path.clone();
        let chunks = lease.generation.stream(request)?;
        let id = self.next_stream.fetch_add(1, Ordering::Relaxed);
        let entry = StreamEntry {
            caller_id: caller_id.to_string(),
            service: requested_service,
            method,
            chunks: chunks.into(),
            _lease: Some(lease),
            cancelled: false,
        };
        self.streams.lock().map_err(lock_error)?.insert(id, entry);
        Ok(id)
    }

    pub fn peek_stream(
        &self,
        caller_id: &str,
        stream_id: StreamHandle,
    ) -> Result<Option<Vec<u8>>, CoreError> {
        let mut streams = self.streams.lock().map_err(lock_error)?;
        let Some(entry) = streams.get(&stream_id) else {
            return Ok(None);
        };
        if entry.caller_id != caller_id {
            return Err(CoreError::PermissionDenied {
                caller: caller_id.into(),
                service: format!("stream {stream_id}"),
            });
        }
        if entry.cancelled {
            return Err(CoreError::Cancelled(format!("stream {stream_id}")));
        }
        if let Some(chunk) = entry.chunks.front() {
            return Ok(Some(chunk.clone()));
        }
        let removed = streams.remove(&stream_id);
        drop(streams);
        drop(removed);
        Ok(None)
    }

    pub fn advance_stream(
        &self,
        caller_id: &str,
        stream_id: StreamHandle,
    ) -> Result<(), CoreError> {
        let removed = {
            let mut streams = self.streams.lock().map_err(lock_error)?;
            let Some(entry) = streams.get_mut(&stream_id) else {
                return Ok(());
            };
            if entry.caller_id != caller_id {
                return Err(CoreError::PermissionDenied {
                    caller: caller_id.into(),
                    service: format!("stream {stream_id}"),
                });
            }
            let _ = entry.chunks.pop_front();
            if entry.chunks.is_empty() {
                streams.remove(&stream_id)
            } else {
                None
            }
        };
        drop(removed);
        Ok(())
    }

    pub fn stream_next(
        &self,
        caller_id: &str,
        stream_id: StreamHandle,
    ) -> Result<Option<Vec<u8>>, CoreError> {
        let chunk = self.peek_stream(caller_id, stream_id)?;
        if chunk.is_some() {
            self.advance_stream(caller_id, stream_id)?;
        }
        Ok(chunk)
    }

    pub fn cancel_stream(
        &self,
        caller_id: &str,
        stream_id: StreamHandle,
    ) -> Result<bool, CoreError> {
        let removed = {
            let mut streams = self.streams.lock().map_err(lock_error)?;
            let Some(entry) = streams.get(&stream_id) else {
                return Ok(false);
            };
            if entry.caller_id != caller_id {
                return Err(CoreError::PermissionDenied {
                    caller: caller_id.into(),
                    service: format!("stream {stream_id}"),
                });
            }
            streams.remove(&stream_id)
        };
        drop(removed);
        Ok(true)
    }

    fn acquire(&self, service: &str) -> Result<Lease, CoreError> {
        loop {
            let snapshot = self.current.load_full();
            let (generation, logical_path) = resolve_provider(&snapshot, service)?;
            if generation.state() != GenerationState::Accepting {
                return Err(CoreError::GenerationRetired(service.into()));
            }
            generation.active_calls.fetch_add(1, Ordering::AcqRel);
            if generation.state() != GenerationState::Accepting {
                generation.active_calls.fetch_sub(1, Ordering::AcqRel);
                continue;
            }
            return Ok(Lease {
                _snapshot: snapshot,
                generation,
                logical_path,
            });
        }
    }

    pub fn services(&self) -> Vec<String> {
        let snapshot = self.current.load();
        let mut services: Vec<String> = snapshot
            .routes
            .iter()
            .filter(|(_, targets)| {
                targets
                    .iter()
                    .any(|target| target.generation.state() == GenerationState::Accepting)
            })
            .map(|(path, _)| path.clone())
            .collect();
        services.sort();
        services
    }

    pub fn status(&self) -> Result<RuntimeStatus, CoreError> {
        let current: Vec<Arc<Generation>> = {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            let mut values: Vec<_> = plugins.values().map(|meta| meta.current.clone()).collect();
            values.sort_by_key(|generation| generation.id);
            values
        };
        let retired = self.retired.lock().map_err(lock_error)?.clone();
        let streams = {
            let streams = self.streams.lock().map_err(lock_error)?;
            let mut infos: Vec<StreamInfo> = streams
                .iter()
                .map(|(id, entry)| StreamInfo {
                    id: *id,
                    caller_id: entry.caller_id.clone(),
                    service: entry.service.clone(),
                    method: entry.method.clone(),
                    remaining_chunks: entry.chunks.len(),
                })
                .collect();
            infos.sort_by_key(|info| info.id);
            infos
        };
        Ok(RuntimeStatus {
            current: generation_infos(current),
            retired: generation_infos(retired),
            tasks: self.tasks.infos(),
            streams,
        })
    }

    fn spawn_reaper(self: &Arc<Self>, generation: Arc<Generation>, delay: Duration) {
        // Hold only a weak reference so a sleeping rollback window never keeps
        // the whole runtime (and its system plugins/DB handles) alive.
        let runtime = Arc::downgrade(self);
        let drain_timeout = self.drain_timeout;
        std::thread::spawn(move || {
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            let start = Instant::now();
            while generation.active_calls() > 0 {
                if generation.state() != GenerationState::Draining {
                    return;
                }
                if start.elapsed() >= drain_timeout {
                    if let Some(runtime) = runtime.upgrade() {
                        runtime.events.unsubscribe_generation(generation.id);
                        runtime.regions.release_generation(generation.id);
                    }
                    generation.set_state(GenerationState::ResidentRetired);
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            if generation.state() != GenerationState::Draining {
                return;
            }
            if let Some(runtime) = runtime.upgrade() {
                if let Err(error) = runtime.finish_generation(&generation) {
                    eprintln!("reaper: failed to close {}: {error}", generation.plugin_id);
                }
            } else {
                generation.set_state(GenerationState::Retired);
                match generation.close_all() {
                    Ok(()) => generation.set_state(GenerationState::Unloaded),
                    Err(_) => generation.set_state(GenerationState::ResidentRetired),
                }
            }
        });
    }

    fn migrate_state_for_candidate(
        &self,
        from_schema: u32,
        spec: &PluginSpec,
        candidate: &Arc<Generation>,
    ) -> Result<(), CoreError> {
        if from_schema == spec.state_schema || from_schema == 0 {
            return Ok(());
        }
        if spec.state_schema < from_schema {
            return Err(CoreError::StateMigration(format!(
                "state schema downgrade {} -> {} for {} is not supported",
                from_schema, spec.state_schema, spec.id
            )));
        }
        let Some(store) = &self.state_store else {
            return Err(CoreError::StateMigration(
                "state store is required for schema migration".into(),
            ));
        };
        let prefix = state_prefix(&spec.id);
        let keys = store.list_prefix(&prefix).map_err(CoreError::Plugin)?;
        let mut entries: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        for key in &keys {
            let value = store
                .get(key)
                .map_err(CoreError::Plugin)?
                .unwrap_or_default();
            let local = key
                .strip_prefix(prefix.as_slice())
                .unwrap_or(key.as_slice())
                .to_vec();
            entries.push((local, value));
        }
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        if entries.is_empty() {
            return Ok(());
        }
        let input = bincode::serialize(&entries)?;
        let output = candidate.migrate_state(from_schema, spec.state_schema, &input)?;
        let migrated: Vec<(Vec<u8>, Vec<u8>)> = bincode::deserialize(&output)?;
        let mut seen = HashSet::new();
        for (key, _) in &migrated {
            if key.is_empty() || !seen.insert(key.clone()) {
                return Err(CoreError::StateMigration(
                    "migration produced an empty or duplicate key".into(),
                ));
            }
        }
        let old_snapshot: Vec<(Vec<u8>, Vec<u8>)> = keys
            .iter()
            .filter_map(|key| {
                store
                    .get(key)
                    .ok()
                    .flatten()
                    .map(|value| (key.clone(), value))
            })
            .collect();
        let outcome = (|| -> Result<(), CoreError> {
            for key in &keys {
                store.delete(key).map_err(CoreError::Plugin)?;
            }
            for (local, value) in &migrated {
                let full = state_full_key(&spec.id, local);
                store.set(&full, value).map_err(CoreError::Plugin)?;
            }
            Ok(())
        })();
        if let Err(error) = outcome {
            for key in &keys {
                let _ = store.delete(key);
            }
            for (local, _) in &migrated {
                let _ = store.delete(&state_full_key(&spec.id, local));
            }
            for (key, value) in &old_snapshot {
                let _ = store.set(key, value);
            }
            return Err(CoreError::StateMigration(format!(
                "apply migrated state: {error}"
            )));
        }
        Ok(())
    }

    pub fn publish_event(
        &self,
        caller_id: &str,
        topic: &str,
        payload: &[u8],
    ) -> Result<usize, CoreError> {
        let Some(topic) = normalize_path(topic) else {
            return Err(CoreError::Policy(format!("invalid event topic: {topic}")));
        };
        if !self.event_allowed(caller_id, &topic) {
            return Err(CoreError::Policy(format!(
                "event publish denied: {caller_id} -> {topic}"
            )));
        }
        Ok(self.events.publish(&topic, payload))
    }

    pub fn subscribe_event(
        &self,
        caller_id: &str,
        generation_id: Option<u64>,
        topic: &str,
    ) -> Result<u64, CoreError> {
        let Some(topic) = normalize_path(topic) else {
            return Err(CoreError::Policy(format!(
                "invalid subscription topic: {topic}"
            )));
        };
        if !self.event_allowed(caller_id, &topic) {
            return Err(CoreError::Policy(format!(
                "event subscribe denied: {caller_id} -> {topic}"
            )));
        }
        self.events
            .subscribe(caller_id, generation_id, &topic)
            .ok_or_else(|| CoreError::Policy(format!("invalid subscription topic: {topic}")))
    }

    pub fn peek_event(
        &self,
        caller_id: &str,
        subscription_id: u64,
        timeout: Duration,
    ) -> Result<Option<Vec<u8>>, CoreError> {
        match self.events.owner_of(subscription_id) {
            Some((owner, _)) if owner == caller_id => {}
            Some(_) => {
                return Err(CoreError::PermissionDenied {
                    caller: caller_id.into(),
                    service: format!("subscription {subscription_id}"),
                })
            }
            None => {
                return Err(CoreError::NotFound(format!(
                    "subscription {subscription_id}"
                )))
            }
        }
        Ok(self.events.peek(subscription_id, timeout))
    }

    pub fn advance_event(&self, caller_id: &str, subscription_id: u64) -> Result<(), CoreError> {
        match self.events.owner_of(subscription_id) {
            Some((owner, _)) if owner == caller_id => {}
            _ => {
                return Err(CoreError::PermissionDenied {
                    caller: caller_id.into(),
                    service: format!("subscription {subscription_id}"),
                })
            }
        }
        let _ = self.events.pop(subscription_id);
        Ok(())
    }

    pub fn unsubscribe_event(
        &self,
        caller_id: &str,
        subscription_id: u64,
    ) -> Result<bool, CoreError> {
        match self.events.owner_of(subscription_id) {
            Some((owner, _)) if owner == caller_id => Ok(self.events.unsubscribe(subscription_id)),
            Some(_) => Ok(false),
            None => Ok(false),
        }
    }

    fn event_allowed(&self, caller_id: &str, topic: &str) -> bool {
        if matches!(caller_id, "host" | "cli" | "cli-control") {
            return true;
        }
        self.allows(caller_id, topic)
    }

    pub fn create_region(
        &self,
        caller_id: &str,
        generation_id: u64,
        size: usize,
    ) -> Result<u64, CoreError> {
        self.regions.create(caller_id, generation_id, size)
    }

    pub fn map_region(
        &self,
        region_id: u64,
        caller_id: &str,
        generation_id: u64,
    ) -> Result<(*mut u8, usize), CoreError> {
        self.regions.map(region_id, caller_id, generation_id)
    }

    pub fn unmap_region(&self, region_id: u64, caller_id: &str, generation_id: u64) -> bool {
        self.regions.unmap(region_id, caller_id, generation_id)
    }

    /// Returns the capability token bound to the active generation of a plugin.
    pub fn capability_token(&self, plugin_id: &str) -> Option<CapabilityToken> {
        let plugins = self.plugins.lock().ok()?;
        plugins
            .get(plugin_id)
            .map(|meta| meta.current.capability_token.clone())
    }

    /// Verifies a capability token against the active generation binding and MAC.
    pub fn verify_capability_token(
        &self,
        plugin_id: &str,
        token: &CapabilityToken,
    ) -> Result<(), CoreError> {
        let plugins = self.plugins.lock().map_err(lock_error)?;
        let meta = plugins
            .get(plugin_id)
            .ok_or_else(|| CoreError::NotFound(plugin_id.into()))?;
        self.capability_authority
            .verify(token, plugin_id, meta.current.id, meta.current.backend)
    }

    pub fn event_stats(&self) -> EventBusStats {
        self.events.stats()
    }

    pub fn region_stats(&self) -> RegionStats {
        self.regions.stats()
    }
}

fn validate_request_version(request: &RpcRequest) -> Result<(), CoreError> {
    if request.version != RPC_VERSION {
        return Err(CoreError::UnsupportedProtocol(request.version));
    }
    Ok(())
}

fn normalize_spec(mut spec: PluginSpec) -> PluginSpec {
    if spec.concurrency == 0 {
        spec.concurrency = 1;
    }
    if spec.state_schema == 0 {
        spec.state_schema = 1;
    }
    if spec.logical_services.is_empty() {
        spec.logical_services = spec.services.clone();
    }
    spec
}

fn normalized_logical_services(spec: &PluginSpec) -> Vec<String> {
    if spec.logical_services.is_empty() {
        spec.services.clone()
    } else {
        spec.logical_services.clone()
    }
}

fn generation_declared_mount(generation: &Generation) -> Option<String> {
    generation.declared_mount.clone()
}

fn validate_spec_against_plugins(
    spec: &PluginSpec,
    plugins: &HashMap<String, PluginMeta>,
    _snapshot: &RegistrySnapshot,
) -> Result<(), CoreError> {
    if spec.id.trim().is_empty() {
        return Err(CoreError::Policy("plugin id is empty".into()));
    }
    let logical = normalized_logical_services(spec);
    if logical.len() != spec.services.len() {
        return Err(CoreError::Policy(format!(
            "plugin {} has {} logical services but {} effective services",
            spec.id,
            logical.len(),
            spec.services.len()
        )));
    }
    let mut seen_services = HashSet::new();
    let mut seen_logical = HashSet::new();
    for service in &spec.services {
        let Some(normalized) = normalize_path(service) else {
            return Err(CoreError::Policy(format!(
                "invalid service path for {}: {service}",
                spec.id
            )));
        };
        if !seen_services.insert(normalized.clone()) {
            return Err(CoreError::Policy(format!(
                "duplicate service path for {}: {service}",
                spec.id
            )));
        }
        if !spec.system && (normalized == "/system" || normalized.starts_with("/system/")) {
            return Err(CoreError::Policy(format!(
                "plugin {} cannot mount system service {normalized}",
                spec.id
            )));
        }
    }
    for service in &logical {
        let Some(normalized) = normalize_path(service) else {
            return Err(CoreError::Policy(format!(
                "invalid logical service path for {}: {service}",
                spec.id
            )));
        };
        if !spec.system && (normalized == "/system" || normalized.starts_with("/system/")) {
            return Err(CoreError::Policy(format!(
                "plugin {} cannot register system logical service {normalized}",
                spec.id
            )));
        }
        if !seen_logical.insert(normalized) {
            return Err(CoreError::Policy(format!(
                "duplicate logical service path for {}: {service}",
                spec.id
            )));
        }
    }

    let mount = match &spec.mount {
        Some(mount) => Some(
            normalize_path(mount)
                .ok_or_else(|| CoreError::Policy(format!("invalid mount path: {mount}")))?,
        ),
        None => None,
    };
    if let Some(mount) = &mount {
        if spec.system {
            if mount != "/system" && !mount.starts_with("/system/") {
                return Err(CoreError::Policy(format!(
                    "system plugin {} requires a /system mount, got {mount}",
                    spec.id
                )));
            }
        } else if mount == "/system" || mount.starts_with("/system/") {
            return Err(CoreError::Policy(format!(
                "ordinary plugin {} cannot mount {mount}",
                spec.id
            )));
        }
    } else if !spec.system && !spec.services.is_empty() {
        return Err(CoreError::Policy(format!(
            "plugin {} requires a mount grant for its services",
            spec.id
        )));
    }
    for service in &spec.services {
        let normalized = normalize_path(service).unwrap();
        if spec.system {
            if normalized != "/system" && !normalized.starts_with("/system/") && normalized != "/" {
                return Err(CoreError::Policy(format!(
                    "system plugin {} service outside /system: {normalized}",
                    spec.id
                )));
            }
        } else if let Some(mount) = &mount {
            if !is_path_within(mount, &normalized) {
                return Err(CoreError::Policy(format!(
                    "plugin {} service {normalized} is outside mount grant {mount}",
                    spec.id
                )));
            }
        }
    }
    if let Some(mount) = &mount {
        for (other_id, meta) in plugins {
            if other_id == &spec.id {
                continue;
            }
            let Some(other_mount) = meta.mount.as_deref() else {
                continue;
            };
            let Some(other_mount) = normalize_path(other_mount) else {
                continue;
            };
            if is_path_within(mount, &other_mount) || is_path_within(&other_mount, mount) {
                return Err(CoreError::Policy(format!(
                    "mount conflict between {} ({}) and {} ({})",
                    spec.id, mount, other_id, other_mount
                )));
            }
        }
    }
    Ok(())
}

fn insert_plugin_routes(
    snapshot: &mut RegistrySnapshot,
    generation: &Arc<Generation>,
    services: &[String],
    logical_services: &[String],
) -> Result<(), CoreError> {
    for (index, service) in services.iter().enumerate() {
        let logical = logical_services
            .get(index)
            .cloned()
            .unwrap_or_else(|| service.clone());
        insert_route(
            &mut snapshot.routes,
            service,
            RouteTarget {
                generation: generation.clone(),
                logical_path: logical,
            },
        )?;
    }
    for (index, logical) in logical_services.iter().enumerate() {
        let _ = index;
        insert_route(
            &mut snapshot.logical_routes,
            logical,
            RouteTarget {
                generation: generation.clone(),
                logical_path: logical.clone(),
            },
        )?;
    }
    Ok(())
}

fn insert_route(
    routes: &mut HashMap<String, Vec<RouteTarget>>,
    path: &str,
    target: RouteTarget,
) -> Result<(), CoreError> {
    let entries = routes.entry(path.to_string()).or_default();
    for existing in entries.iter() {
        if existing.generation.plugin_id != target.generation.plugin_id
            && existing.generation.priority == target.generation.priority
        {
            return Err(CoreError::Policy(format!(
                "provider conflict for {path}: {} and {} both use priority {}; configure explicit priority",
                existing.generation.plugin_id, target.generation.plugin_id, target.generation.priority
            )));
        }
    }
    entries.push(target);
    entries.sort_by(|left, right| {
        Reverse(left.generation.priority)
            .cmp(&Reverse(right.generation.priority))
            .then_with(|| Reverse(left.generation.id).cmp(&Reverse(right.generation.id)))
    });
    Ok(())
}

fn remove_plugin_routes(snapshot: &mut RegistrySnapshot, plugin_id: &str) {
    for routes in [&mut snapshot.routes, &mut snapshot.logical_routes] {
        for entries in routes.values_mut() {
            entries.retain(|target| target.generation.plugin_id != plugin_id);
        }
        routes.retain(|_, entries| !entries.is_empty());
    }
}

fn resolve_provider(
    snapshot: &RegistrySnapshot,
    service: &str,
) -> Result<(Arc<Generation>, String), CoreError> {
    for routes in [&snapshot.routes, &snapshot.logical_routes] {
        if let Some(entries) = routes.get(service) {
            if let Some(target) = entries
                .iter()
                .find(|target| target.generation.state() == GenerationState::Accepting)
            {
                return Ok((target.generation.clone(), target.logical_path.clone()));
            }
            return Err(CoreError::GenerationRetired(service.into()));
        }
    }
    Err(CoreError::NotFound(service.into()))
}

fn generation_infos(generations: Vec<Arc<Generation>>) -> Vec<GenerationInfo> {
    let mut infos: Vec<GenerationInfo> = generations
        .into_iter()
        .map(|generation| GenerationInfo {
            id: generation.id,
            plugin_id: generation.plugin_id.clone(),
            version: generation.version.clone(),
            artifact_hash: generation.artifact_hash.clone(),
            state: generation.state().as_str().into(),
            active_calls: generation.active_calls(),
            services: generation.services(),
            logical_services: generation.logical_services.clone(),
            mount: generation.mount(),
            state_schema: generation.state_schema,
            priority: generation.priority,
            trust_class: if generation.system {
                clevis_rpc::TRUST_SYSTEM.into()
            } else {
                clevis_rpc::TRUST_ORDINARY.into()
            },
        })
        .collect();
    infos.sort_by_key(|info| info.id);
    infos
}

fn lock_error<T>(error: std::sync::PoisonError<T>) -> CoreError {
    CoreError::Poisoned(error.to_string())
}

fn state_prefix(plugin_id: &str) -> Vec<u8> {
    let mut prefix = Vec::with_capacity(7 + plugin_id.len());
    prefix.extend_from_slice(b"state\0");
    prefix.extend_from_slice(plugin_id.as_bytes());
    prefix.push(0);
    prefix
}

fn state_full_key(plugin_id: &str, key: &[u8]) -> Vec<u8> {
    let mut full = state_prefix(plugin_id);
    full.extend_from_slice(key);
    full
}
