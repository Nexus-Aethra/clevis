use super::types::{
    make_host_services, DirectError, DirectLoadOptions, DirectMetrics, DirectPlugin,
    DirectServiceHandle, PluginInner, ResolvedImport,
};
use super::validation::{
    decode_id_version, descriptor_symbol, validate_descriptor, validate_direct_policy,
};
use clevis_abi::DIRECT_ABI_VERSION;
use clevis_manifest::Manifest;
use clevis_trust::{artifact_hash_hex, verify_library, TrustMode};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Registry of loaded direct generations, keyed by plugin id. Services are
/// looked up once or resolved at load time; callers retain generation-bound
/// handles instead of re-resolving per call.
pub struct DirectRegistry {
    inner: Mutex<RegistryInner>,
    metrics: Arc<DirectMetrics>,
}

struct RegistryInner {
    plugins: HashMap<String, Arc<DirectPlugin>>,
    next_generation: u64,
}

impl Default for DirectRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl DirectRegistry {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(RegistryInner {
                plugins: HashMap::new(),
                next_generation: 0,
            }),
            metrics: Arc::new(DirectMetrics::default()),
        }
    }

    pub fn metrics(&self) -> &DirectMetrics {
        &self.metrics
    }

    pub fn load_plugin(
        &self,
        path: &Path,
        manifest: &Manifest,
        options: DirectLoadOptions,
    ) -> Result<Arc<DirectPlugin>, DirectError> {
        validate_direct_policy(manifest, &options.execution)?;
        manifest
            .validate()
            .map_err(|error| DirectError::Load(format!("manifest validation failed: {error}")))?;
        for import in &manifest.direct_imports {
            if import.direct_abi_version != DIRECT_ABI_VERSION {
                return Err(DirectError::AbiMismatch(format!(
                    "import {} requests direct ABI {}, host supports {}",
                    import.path, import.direct_abi_version, DIRECT_ABI_VERSION
                )));
            }
        }
        let artifact_hash =
            artifact_hash_hex(path).map_err(|error| DirectError::Io(error.to_string()))?;
        if let Some(expected) = options.expected_artifact_hash.as_deref() {
            if !expected.eq_ignore_ascii_case(&artifact_hash) {
                return Err(DirectError::ArtifactHashMismatch {
                    expected: expected.to_string(),
                    actual: artifact_hash,
                });
            }
        }
        if options.trust_store.is_some() || options.trust_mode == TrustMode::Strict {
            let store = options.trust_store.clone().unwrap_or_default();
            let report = verify_library(
                path,
                manifest,
                &store,
                options.trust_mode,
                options.is_system,
            )
            .map_err(|error| DirectError::TrustDenied(error.to_string()))?;
            if !report.artifact_hash.eq_ignore_ascii_case(&artifact_hash) {
                return Err(DirectError::ArtifactHashMismatch {
                    expected: report.artifact_hash,
                    actual: artifact_hash,
                });
            }
        }

        let symbol = descriptor_symbol(manifest)?;
        let library = unsafe { clevis_platform::fs::open_library(path) }
            .map_err(|error| DirectError::Load(error.to_string()))?;
        // If validation below fails, `library` is dropped/closed on return.
        let (descriptor, services) =
            validate_descriptor(&library, manifest, &artifact_hash, &symbol)?;
        let (plugin_id, version) = decode_id_version(&descriptor)?;

        let mut guard = self.inner.lock().map_err(|_| DirectError::LockPoisoned)?;
        if guard.plugins.contains_key(&plugin_id) {
            return Err(DirectError::Load(format!(
                "plugin {plugin_id} already loaded with an active generation"
            )));
        }
        for service in &services {
            if guard.plugins.values().any(|plugin| {
                plugin
                    .inner
                    .find_service(&service.path, Some(service.api_version))
                    .is_some()
            }) {
                return Err(DirectError::Load(format!(
                    "direct service {} v{} is already provided",
                    service.path, service.api_version
                )));
            }
        }
        guard.next_generation = guard.next_generation.saturating_add(1);
        let generation = guard.next_generation;
        let (host_services, host_ctx, host_metrics, plugin_id_cstr) =
            make_host_services(&plugin_id, generation)?;

        let mut imports = Vec::new();
        for spec in &manifest.direct_imports {
            let found = guard.plugins.values().find_map(|provider| {
                provider
                    .inner
                    .find_service(&spec.path, Some(spec.api_version))
                    .map(|index| (provider.inner.clone(), index))
            });
            let Some((provider_inner, index)) = found else {
                if spec.required {
                    return Err(DirectError::DependencyMissing(format!(
                        "{} v{} (direct ABI {}, required)",
                        spec.path, spec.api_version, spec.direct_abi_version
                    )));
                }
                continue;
            };
            let handle = provider_inner.make_handle(index)?;
            imports.push(ResolvedImport {
                path: spec.path.clone(),
                api_version: spec.api_version,
                required: spec.required,
                provider_plugin_id: provider_inner.plugin_id.clone(),
                provider_generation: provider_inner.generation,
                handle,
            });
        }

        let inner = Arc::new(PluginInner {
            plugin_id: plugin_id.clone(),
            version,
            interface_hash: descriptor.interface_hash,
            artifact_hash: artifact_hash.clone(),
            direct_abi_version: descriptor.direct_abi_version,
            capabilities: descriptor.capabilities,
            generation,
            retired: AtomicBool::new(false),
            active_handles: AtomicU64::new(0),
            services,
            metrics: self.metrics.clone(),
            _library: Mutex::new(Some(library)),
            _host_metrics: host_metrics,
            _host_ctx: host_ctx,
            _host_services: host_services,
            _plugin_id_cstr: plugin_id_cstr,
        });
        let plugin = Arc::new(DirectPlugin { inner, imports });
        guard.plugins.insert(plugin_id, plugin.clone());
        self.metrics.loaded_plugins.fetch_add(1, Ordering::AcqRel);
        Ok(plugin)
    }

    pub fn plugin(&self, plugin_id: &str) -> Result<Arc<DirectPlugin>, DirectError> {
        let guard = self.inner.lock().map_err(|_| DirectError::LockPoisoned)?;
        guard
            .plugins
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| DirectError::NotFound(format!("plugin {plugin_id} is not loaded")))
    }

    pub fn lookup_service(
        &self,
        plugin_id: &str,
        path: &str,
    ) -> Result<DirectServiceHandle, DirectError> {
        let guard = self.inner.lock().map_err(|_| DirectError::LockPoisoned)?;
        let plugin = guard
            .plugins
            .get(plugin_id)
            .ok_or_else(|| DirectError::NotFound(format!("plugin {plugin_id} is not loaded")))?;
        let index = plugin.inner.find_service(path, None).ok_or_else(|| {
            DirectError::NotFound(format!("service {path} not found in {plugin_id}"))
        })?;
        self.metrics.service_lookups.fetch_add(1, Ordering::AcqRel);
        plugin.inner.make_handle(index)
    }

    /// Unloads a generation. Returns `Busy` while any service/import handle is
    /// alive, preventing a stale vtable pointer from outliving its library.
    pub fn unload(&self, plugin_id: &str) -> Result<(), DirectError> {
        let mut guard = self.inner.lock().map_err(|_| DirectError::LockPoisoned)?;
        let Some(plugin) = guard.plugins.get(plugin_id).cloned() else {
            return Err(DirectError::NotFound(format!(
                "plugin {plugin_id} is not loaded"
            )));
        };
        let active = plugin.inner.active_handles.load(Ordering::Acquire);
        if active != 0 {
            return Err(DirectError::Busy(format!(
                "plugin {plugin_id} generation {} has {active} active handle(s)",
                plugin.inner.generation
            )));
        }
        plugin.inner.retired.store(true, Ordering::Release);
        guard.plugins.remove(plugin_id);
        self.metrics.loaded_plugins.fetch_sub(1, Ordering::AcqRel);
        drop(guard);
        drop(plugin);
        Ok(())
    }

    pub fn loaded_generations(&self) -> HashMap<String, u64> {
        self.inner
            .lock()
            .map(|guard| {
                guard
                    .plugins
                    .iter()
                    .map(|(id, plugin)| (id.clone(), plugin.inner.generation))
                    .collect()
            })
            .unwrap_or_default()
    }
}
