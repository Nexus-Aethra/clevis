use arc_swap::ArcSwap;
use clevis_rpc::{
    GenerationInfo, PermissionStore, ReloadReport, ReloadRequest, RpcRequest, RpcResponse,
    RuntimeStatus,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use crate::loader::{config_key, NativeLoader, PluginInstance};
use crate::{CoreError, PluginSpec, StateStore};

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

pub struct Generation {
    pub id: u64,
    pub plugin_id: String,
    pub artifact_path: PathBuf,
    pub services: Vec<String>,
    config: Vec<u8>,
    state: AtomicU8,
    active_calls: AtomicUsize,
    instance: Mutex<PluginInstance>,
}

impl Generation {
    fn new(
        id: u64,
        plugin_id: String,
        artifact_path: PathBuf,
        services: Vec<String>,
        config: Vec<u8>,
        instance: PluginInstance,
    ) -> Self {
        Self {
            id,
            plugin_id,
            artifact_path,
            services,
            config,
            state: AtomicU8::new(GenerationState::Preparing as u8),
            active_calls: AtomicUsize::new(0),
            instance: Mutex::new(instance),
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

    fn lock_instance(&self) -> Result<MutexGuard<'_, PluginInstance>, CoreError> {
        self.instance
            .lock()
            .map_err(|_| CoreError::Poisoned("plugin instance lock poisoned".into()))
    }
}

#[derive(Default, Clone)]
struct RegistrySnapshot {
    routes: HashMap<String, Arc<Generation>>,
}

struct Lease {
    _snapshot: Arc<RegistrySnapshot>,
    generation: Arc<Generation>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.generation.active_calls.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone)]
struct PluginMeta {
    current_generation: u64,
    services: Vec<String>,
    reloadable: bool,
    persist_config: bool,
}

pub(crate) struct HostCallContext {
    pub(crate) runtime: Weak<Runtime>,
    pub(crate) caller_id: String,
}

pub struct Runtime {
    current: ArcSwap<RegistrySnapshot>,
    permissions: ArcSwap<PermissionStore>,
    permission_update: Mutex<()>,
    plugin_mounts: ArcSwap<HashMap<String, String>>,
    pub(crate) state_store: Option<Arc<dyn StateStore>>,
    plugins: Mutex<HashMap<String, PluginMeta>>,
    retired: Mutex<Vec<Arc<Generation>>>,
    next_generation: AtomicU64,
    retire_delay: Duration,
    drain_timeout: Duration,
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
            permission_update: Mutex::new(()),
            plugin_mounts: ArcSwap::from_pointee(HashMap::new()),
            state_store: None,
            plugins: Mutex::new(HashMap::new()),
            retired: Mutex::new(Vec::new()),
            next_generation: AtomicU64::new(1),
            retire_delay,
            drain_timeout,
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
        self.permissions.load().allows(plugin_id, service)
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
            if let Ok(Some(value)) = store.get(&config_key(plugin_id)) {
                return (value, false);
            }
        }
        (b"{}".to_vec(), true)
    }

    fn persist_config(&self, plugin_id: &str, config: &[u8]) {
        if let Some(store) = &self.state_store {
            if let Err(error) = store.set(&config_key(plugin_id), config) {
                eprintln!("persist config for {plugin_id} failed: {error}");
            }
        }
    }

    pub fn load_plugin(
        self: &Arc<Self>,
        path: impl AsRef<Path>,
        spec: PluginSpec,
        config: &[u8],
    ) -> Result<(), CoreError> {
        let (config, config_is_new) = self.resolve_config(&spec.id, config);
        let generation = self.load_generation(path, &spec, &config)?;
        generation.set_state(GenerationState::Accepting);

        let mut snapshot = (*self.current.load_full()).clone();
        for service in &spec.services {
            if snapshot.routes.contains_key(service) {
                return Err(CoreError::Plugin(format!("duplicate service: {service}")));
            }
            snapshot.routes.insert(service.clone(), generation.clone());
        }
        self.current.store(Arc::new(snapshot));
        self.plugins.lock().map_err(lock_error)?.insert(
            spec.id.clone(),
            PluginMeta {
                current_generation: generation.id,
                services: spec.services.clone(),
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
        let mut spec = PluginSpec {
            id: request.plugin_id.clone(),
            services: request.services.clone(),
            reloadable: true,
            persist_config: true,
        };
        if spec.services.is_empty() {
            return Err(CoreError::Plugin(
                "reload requires at least one service".into(),
            ));
        }
        let old_generation_id = {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            let meta = plugins
                .get(&spec.id)
                .ok_or_else(|| CoreError::NotFound(spec.id.clone()))?;
            if !same_services(&meta.services, &spec.services) {
                return Err(CoreError::Plugin(
                    "reload services do not match current plugin".into(),
                ));
            }
            if !meta.reloadable {
                return Err(CoreError::Plugin(format!(
                    "plugin {} is not reloadable",
                    spec.id
                )));
            }
            spec.reloadable = meta.reloadable;
            spec.persist_config = meta.persist_config;
            meta.current_generation
        };

        let old_config = {
            let current = self.current.load_full();
            current
                .routes
                .get(&spec.services[0])
                .map(|generation| generation.config().to_vec())
                .unwrap_or_default()
        };
        let config_explicit = !request.config.is_empty();
        let config = if config_explicit {
            request.config.clone()
        } else {
            old_config
        };
        let candidate = self.load_generation(&request.library_path, &spec, &config)?;
        {
            let mut instance = candidate.lock_instance()?;
            instance.health()?;
        }
        candidate.set_state(GenerationState::Accepting);

        let old_generation = {
            let current = self.current.load_full();
            current
                .routes
                .get(&spec.services[0])
                .cloned()
                .ok_or_else(|| CoreError::NotFound(spec.id.clone()))?
        };
        if old_generation.id != old_generation_id {
            return Err(CoreError::Plugin(
                "current generation metadata mismatch".into(),
            ));
        }

        let mut snapshot = (*self.current.load_full()).clone();
        for service in &spec.services {
            snapshot.routes.insert(service.clone(), candidate.clone());
        }
        self.current.store(Arc::new(snapshot));
        self.plugins.lock().map_err(lock_error)?.insert(
            spec.id.clone(),
            PluginMeta {
                current_generation: candidate.id,
                services: spec.services.clone(),
                reloadable: spec.reloadable,
                persist_config: spec.persist_config,
            },
        );

        old_generation.set_state(GenerationState::Draining);
        self.retired
            .lock()
            .map_err(lock_error)?
            .push(old_generation.clone());
        self.spawn_reaper(old_generation.clone());
        if spec.persist_config && config_explicit {
            self.persist_config(&spec.id, &config);
        }

        Ok(ReloadReport {
            plugin_id: spec.id,
            old_generation: old_generation.id,
            new_generation: candidate.id,
            status: "committed".into(),
        })
    }

    pub fn rollback_plugin(self: &Arc<Self>, plugin_id: &str) -> Result<(), CoreError> {
        let previous = {
            let retired = self.retired.lock().map_err(lock_error)?;
            retired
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
                .ok_or_else(|| CoreError::Plugin("no rollback generation available".into()))?
        };

        let current_generation = {
            let current = self.current.load_full();
            current
                .routes
                .get(&previous.services[0])
                .cloned()
                .ok_or_else(|| CoreError::NotFound(plugin_id.into()))?
        };
        if current_generation.id == previous.id {
            return Ok(());
        }

        let mut snapshot = (*self.current.load_full()).clone();
        for service in &previous.services {
            snapshot.routes.insert(service.clone(), previous.clone());
        }
        self.current.store(Arc::new(snapshot));
        previous.set_state(GenerationState::Accepting);
        self.retired
            .lock()
            .map_err(lock_error)?
            .retain(|generation| generation.id != previous.id);
        current_generation.set_state(GenerationState::Draining);
        let (reloadable, persist_config) = self
            .plugins
            .lock()
            .map_err(lock_error)?
            .get(plugin_id)
            .map(|meta| (meta.reloadable, meta.persist_config))
            .unwrap_or((true, true));
        self.plugins.lock().map_err(lock_error)?.insert(
            plugin_id.into(),
            PluginMeta {
                current_generation: previous.id,
                services: previous.services.clone(),
                reloadable,
                persist_config,
            },
        );
        self.retired
            .lock()
            .map_err(lock_error)?
            .push(current_generation.clone());
        self.spawn_reaper(current_generation);
        if persist_config {
            self.persist_config(plugin_id, previous.config());
        }
        Ok(())
    }

    pub fn invoke(&self, caller_id: &str, request: RpcRequest) -> Result<RpcResponse, CoreError> {
        if !self.allows(caller_id, &request.service) {
            return Err(CoreError::PermissionDenied {
                caller: caller_id.to_string(),
                service: request.service.clone(),
            });
        }
        let lease = self.acquire(&request.service)?;
        let mut instance = lease.generation.lock_instance()?;
        instance.invoke(request)
    }

    fn acquire(&self, service: &str) -> Result<Lease, CoreError> {
        loop {
            let snapshot = self.current.load_full();
            let generation = snapshot
                .routes
                .get(service)
                .cloned()
                .ok_or_else(|| CoreError::NotFound(service.into()))?;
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
            });
        }
    }

    pub fn services(&self) -> Vec<String> {
        let mut services: Vec<String> = self.current.load().routes.keys().cloned().collect();
        services.sort();
        services
    }

    pub fn status(&self) -> Result<RuntimeStatus, CoreError> {
        let mut current = HashMap::new();
        for generation in self.current.load().routes.values() {
            current.insert(generation.id, generation.clone());
        }
        let retired = self.retired.lock().map_err(lock_error)?.clone();
        Ok(RuntimeStatus {
            current: generation_infos(current.into_values().collect()),
            retired: generation_infos(retired),
        })
    }

    fn load_generation(
        self: &Arc<Self>,
        path: impl AsRef<Path>,
        spec: &PluginSpec,
        config: &[u8],
    ) -> Result<Arc<Generation>, CoreError> {
        let path = path.as_ref().to_path_buf();
        let instance = NativeLoader::load(&path, spec, self, config)?;
        let id = self.next_generation.fetch_add(1, Ordering::AcqRel);
        Ok(Arc::new(Generation::new(
            id,
            spec.id.clone(),
            path,
            spec.services.clone(),
            config.to_vec(),
            instance,
        )))
    }

    fn spawn_reaper(self: &Arc<Self>, generation: Arc<Generation>) {
        let delay = self.retire_delay;
        let timeout = self.drain_timeout;
        std::thread::spawn(move || {
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            let start = Instant::now();
            while generation.active_calls() > 0 {
                if generation.state() != GenerationState::Draining {
                    return;
                }
                if start.elapsed() >= timeout {
                    generation.set_state(GenerationState::ResidentRetired);
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            if generation.state() != GenerationState::Draining {
                return;
            }
            generation.set_state(GenerationState::Retired);
            let mut instance = match generation.lock_instance() {
                Ok(instance) => instance,
                Err(_) => {
                    generation.set_state(GenerationState::ResidentRetired);
                    return;
                }
            };
            if let Err(error) = instance.close() {
                generation.set_state(GenerationState::ResidentRetired);
                eprintln!("reaper: failed to close {}: {error}", generation.plugin_id);
                return;
            }
            generation.set_state(GenerationState::Unloaded);
        });
    }
}

fn generation_infos(generations: Vec<Arc<Generation>>) -> Vec<GenerationInfo> {
    let mut infos: Vec<GenerationInfo> = generations
        .into_iter()
        .map(|generation| GenerationInfo {
            id: generation.id,
            plugin_id: generation.plugin_id.clone(),
            state: generation.state().as_str().into(),
            active_calls: generation.active_calls(),
            services: generation.services.clone(),
        })
        .collect();
    infos.sort_by_key(|info| info.id);
    infos
}

fn same_services(left: &[String], right: &[String]) -> bool {
    let left: HashSet<&str> = left.iter().map(String::as_str).collect();
    let right: HashSet<&str> = right.iter().map(String::as_str).collect();
    left == right
}

fn lock_error<T>(error: std::sync::PoisonError<T>) -> CoreError {
    CoreError::Poisoned(error.to_string())
}
