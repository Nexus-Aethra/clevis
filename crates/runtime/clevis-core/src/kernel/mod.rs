//! Kernel and v-kernel core runtime (P3).
//!
//! One kernel owns the tiny config root/data_dir profile, metadata, mapping
//! registry, opaque stores, library cache, audit log and all v-kernel
//! lifecycles. Each v-kernel is an isolated logical runtime with its own
//! routes/mounts/permissions/plugin pools, while data access is resolved by
//! this kernel from its own call context and mapping registry.

pub(crate) mod admin;
pub(crate) mod apply;
pub(crate) mod audit;
pub(crate) mod bootstrap;
pub(crate) mod catalog;
pub(crate) mod compat;
pub mod context;
pub mod control;
pub(crate) mod control_store;
mod data;
pub(crate) mod fsutil;
pub(crate) mod mapping;
pub(crate) mod meta;
pub(crate) mod repository;
pub(crate) mod schema;
pub(crate) mod scope;
pub(crate) mod services;
pub(crate) mod store;
pub(crate) mod tx;

use clevis_kernel_api::VKernelId;
use clevis_trust::{TrustMode, TrustStore};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crate::library_cache::LibraryCache;
use crate::test_harness::VKernelClient;
use crate::CoreError;

pub use admin::{BackupBlobFile, DataGcPlan, DataGcSummary, VKernelBackup};
pub use audit::AuditEntry;
pub use context::{CallOrigin, KernelCallContext};
pub use repository::{KernelLibraryCacheStatus, KernelPluginLoadReport, KernelRepositoryStatus};
pub use services::KernelServiceStatus;
pub use store::StoreStat as KernelStoreStats;

use catalog::PluginCatalog;
use meta::{
    read_json_file, CurrentMeta, GrantsMeta, KernelMeta, VKernelRecord, KERNEL_META_FORMAT_VERSION,
    VKERNEL_RECORD_FORMAT_VERSION,
};

pub(crate) const DEFAULT_KERNEL_SERVICES: &[&str] = &["nexusdb", "storage-data"];

/// Options for opening the kernel runtime. `plugin_dirs` are legacy/test
/// discovery sources for v-kernel plugins; an initialized kernel repository
/// remains authoritative when present.
#[derive(Debug, Clone, Default)]
pub struct KernelOptions {
    pub plugin_dirs: Vec<PathBuf>,
    pub trust_policy: Option<String>,
    pub trusted_keys: Option<PathBuf>,
    /// When set by the host from a live plugin directory, allow kernel-public
    /// service pins in the kernel control store to follow upgraded plugin artifacts.
    pub allow_service_pin_rebind: bool,
}

impl KernelOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_plugin_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.plugin_dirs.push(dir.into());
        self
    }

    pub fn with_plugin_dirs<I, P>(mut self, dirs: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        self.plugin_dirs.extend(dirs.into_iter().map(Into::into));
        self
    }

    pub fn with_trust_policy(mut self, policy: impl Into<String>) -> Self {
        self.trust_policy = Some(policy.into());
        self
    }

    pub fn with_trusted_keys(mut self, path: impl Into<PathBuf>) -> Self {
        self.trusted_keys = Some(path.into());
        self
    }

    pub fn with_service_pin_rebind(mut self, allow: bool) -> Self {
        self.allow_service_pin_rebind = allow;
        self
    }
}

/// Requested v-kernel control metadata. Contains no plugin config/state and
/// no physical path/store fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VKernelSpec {
    pub id: String,
    pub display_name: Option<String>,
    pub kernel_services: Vec<String>,
    pub plugins: Vec<String>,
    pub enabled: bool,
}

impl VKernelSpec {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            display_name: None,
            kernel_services: Vec::new(),
            plugins: Vec::new(),
            enabled: true,
        }
    }

    pub fn display_name(mut self, name: impl Into<String>) -> Self {
        self.display_name = Some(name.into());
        self
    }

    pub fn kernel_services<I, S>(mut self, services: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.kernel_services = services.into_iter().map(Into::into).collect();
        self
    }

    pub fn plugins<I, S>(mut self, plugins: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.plugins = plugins.into_iter().map(Into::into).collect();
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// Test/admin view of a logical object binding. Never returned to plugins or
/// ordinary control responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingInfo {
    pub vkernel: String,
    pub namespace: String,
    pub logical_table: String,
    pub store_uid: String,
    pub physical_table: String,
    pub schema_version: u32,
}

/// Kernel-issued session handle for direct v-kernel access. Identity is both
/// the v-kernel id and the kernel's session token; combining a token from one
/// v-kernel with another v-kernel id is rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VKernelHandle {
    pub vkernel_id: VKernelId,
    pub token: String,
}

/// Shared kernel data/local core. It owns authoritative mapping, stores,
/// audit, metadata, catalog, trust and the process-wide LibraryCache.
pub struct KernelCore {
    pub allow_service_pin_rebind: bool,
    pub(crate) profile: clevis_repo::profile::Profile,
    pub(crate) plugin_dirs: Mutex<Vec<PathBuf>>,
    pub(crate) library_cache: Arc<LibraryCache>,
    pub(crate) mapping: Mutex<mapping::MappingRegistry>,
    pub(crate) stores: store::StoreManager,
    pub(crate) control: Arc<control_store::ControlStore>,
    pub(crate) audit: Mutex<audit::AuditLog>,
    pub(crate) meta: Mutex<KernelMeta>,
    pub(crate) vkernels: Mutex<BTreeMap<String, VKernelRecord>>,
    pub(crate) grants: Mutex<BTreeMap<String, clevis_rpc::PermissionStore>>,
    pub(crate) current: Mutex<String>,
    pub(crate) catalog: RwLock<PluginCatalog>,
    /// Serializes catalog reloads with dynamic plugin-dir registration so a
    /// concurrently registered directory is never lost by an in-flight reload.
    pub(crate) catalog_update_lock: Mutex<()>,
    pub(crate) trust_policy: TrustMode,
    pub(crate) trust_store: TrustStore,
    pub(crate) services: Mutex<services::KernelServices>,
    pub(crate) active_txs: Mutex<HashMap<tx::TxKey, tx::ActiveTxBinding>>,
    pub(crate) migrations: Mutex<schema::MigrationRegistry>,
    pub(crate) degraded: Mutex<BTreeMap<String, String>>,
    pub(crate) _data_lock: clevis_repo::profile::DataDirLock,
    next_request_id: AtomicU64,
}

impl KernelCore {
    pub fn profile(&self) -> &clevis_repo::profile::Profile {
        &self.profile
    }

    pub(crate) fn next_request_id(&self) -> u64 {
        self.next_request_id.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn vk_record(&self, id: &VKernelId) -> Option<VKernelRecord> {
        self.vkernels
            .lock()
            .ok()
            .and_then(|records| records.get(id.as_str()).cloned())
    }

    pub(crate) fn audit_event(
        &self,
        vkernel: &str,
        actor: &str,
        op: &str,
        object: &str,
        store_uid: Option<&str>,
        physical_table: Option<&str>,
        outcome: &str,
        detail: &str,
    ) -> Result<(), CoreError> {
        let mut audit = self
            .audit
            .lock()
            .map_err(|_| CoreError::kernel("AUDIT_WRITE_FAILED", "audit lock poisoned"))?;
        audit
            .append(
                vkernel,
                actor,
                op,
                object,
                store_uid,
                physical_table,
                outcome,
                detail,
            )
            .map(|_| ())
    }

    pub(crate) fn catalog_entry(&self, plugin_id: &str) -> Option<catalog::CatalogEntry> {
        self.catalog
            .read()
            .ok()
            .and_then(|catalog| catalog.get(plugin_id).cloned())
    }
}

#[derive(Debug, Clone)]
pub(crate) enum VKernelLiveState {
    Stopped,
    Running,
    Failed(String),
}

/// One kernel per host process/data root. Owns N v-kernel runtimes.
pub struct Kernel {
    pub(crate) core: Arc<KernelCore>,
    pub(crate) lifecycle_lock: Mutex<()>,
    pub(crate) runtimes: Mutex<HashMap<String, Arc<crate::vkernel::runtime::VKernelRuntime>>>,
    pub(crate) service_runtimes: Mutex<Vec<Arc<crate::runtime::Runtime>>>,
    pub(crate) sessions: Mutex<HashMap<String, String>>,
    pub(crate) live_states: Mutex<HashMap<String, VKernelLiveState>>,
}

fn validate_stored_records(
    records: &BTreeMap<String, VKernelRecord>,
    mapping: &mapping::MappingRegistry,
) -> Result<(), CoreError> {
    for (key, record) in records {
        if record.format_version != VKERNEL_RECORD_FORMAT_VERSION {
            return Err(CoreError::kernel(
                "DATA_DIR_FORMAT_UNSUPPORTED",
                format!(
                    "v-kernel record {key} has unsupported format_version {}",
                    record.format_version
                ),
            ));
        }
        let vk_id = record.vk_id()?;
        if vk_id.as_str() != key {
            return Err(CoreError::kernel(
                "KERNEL_META_CORRUPT",
                format!("v-kernel record id {vk_id} does not match key {key}"),
            ));
        }
        let binding = mapping.store_binding(vk_id.as_str()).ok_or_else(|| {
            CoreError::kernel(
                "KERNEL_META_CORRUPT",
                format!("v-kernel {vk_id} has no store binding in mapping"),
            )
        })?;
        if binding.store_uid != record.store_binding.store_uid {
            return Err(CoreError::kernel(
                "KERNEL_META_CORRUPT",
                format!("v-kernel {vk_id} store binding disagrees with mapping"),
            ));
        }
        if !mapping.stores.contains_key(&binding.store_uid) {
            return Err(CoreError::kernel(
                "KERNEL_META_CORRUPT",
                format!("v-kernel {vk_id} references a missing opaque store"),
            ));
        }
    }
    Ok(())
}

struct ImportedControlState {
    meta: KernelMeta,
    mapping: mapping::MappingRegistry,
    current: String,
    records: BTreeMap<String, VKernelRecord>,
    grants: BTreeMap<String, clevis_rpc::PermissionStore>,
}

fn import_legacy_control_state(
    profile: &clevis_repo::profile::Profile,
    control: &control_store::ControlStore,
) -> Result<ImportedControlState, CoreError> {
    let meta = match read_json_file::<KernelMeta>(
        &profile.kernel_json_file(),
        "KERNEL_META_CORRUPT",
        256 * 1024,
    )? {
        Some(meta) => {
            if meta.format_version != KERNEL_META_FORMAT_VERSION {
                return Err(CoreError::kernel(
                    "DATA_DIR_FORMAT_UNSUPPORTED",
                    format!(
                        "kernel meta format_version {} is unsupported",
                        meta.format_version
                    ),
                ));
            }
            meta
        }
        None => {
            let services = profile.default_kernel_services.clone().unwrap_or_else(|| {
                DEFAULT_KERNEL_SERVICES
                    .iter()
                    .map(|service| (*service).to_string())
                    .collect()
            });
            KernelMeta::new(normalize_services(&services, "kernel_services")?)
        }
    };
    let mapping = mapping::MappingRegistry::load(&profile.mapping_file())?;
    let current = {
        let current_meta = read_json_file::<CurrentMeta>(
            &profile.current_file(),
            "KERNEL_META_CORRUPT",
            64 * 1024,
        )?;
        match current_meta {
            Some(meta) => {
                if meta.format_version != KERNEL_META_FORMAT_VERSION {
                    return Err(CoreError::kernel(
                        "KERNEL_META_CORRUPT",
                        "current v-kernel metadata has an unsupported format_version",
                    ));
                }
                VKernelId::parse(&meta.vkernel).map_err(|error| {
                    CoreError::kernel(
                        "KERNEL_META_CORRUPT",
                        format!("current v-kernel id is invalid: {error}"),
                    )
                })?;
                meta.vkernel
            }
            None => "default".to_string(),
        }
    };
    let mut records = BTreeMap::new();
    let vkernel_dir = profile.vkernels_dir();
    if vkernel_dir.exists() {
        let mut files: Vec<PathBuf> = fs::read_dir(&vkernel_dir)
            .map_err(|error| {
                CoreError::kernel(
                    "KERNEL_META_CORRUPT",
                    format!(
                        "read v-kernel metadata dir {}: {error}",
                        vkernel_dir.display()
                    ),
                )
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| {
                CoreError::kernel(
                    "KERNEL_META_CORRUPT",
                    format!("read v-kernel metadata entry: {error}"),
                )
            })?
            .into_iter()
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
            .collect();
        files.sort();
        for path in files {
            let record: VKernelRecord =
                read_json_file(&path, "KERNEL_META_CORRUPT", 2 * 1024 * 1024)?.ok_or_else(
                    || CoreError::kernel("KERNEL_META_CORRUPT", "v-kernel metadata disappeared"),
                )?;
            if record.format_version != VKERNEL_RECORD_FORMAT_VERSION {
                return Err(CoreError::kernel(
                    "DATA_DIR_FORMAT_UNSUPPORTED",
                    format!(
                        "v-kernel record {} has unsupported format_version {}",
                        path.display(),
                        record.format_version
                    ),
                ));
            }
            let vk_id = record.vk_id()?;
            let stem = path
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            if stem != vk_id.as_str() {
                return Err(CoreError::kernel(
                    "KERNEL_META_CORRUPT",
                    format!(
                        "v-kernel metadata file {} id {} does not match file name",
                        path.display(),
                        vk_id
                    ),
                ));
            }
            let binding = mapping.store_binding(vk_id.as_str()).ok_or_else(|| {
                CoreError::kernel(
                    "KERNEL_META_CORRUPT",
                    format!("v-kernel {vk_id} has no store binding in mapping"),
                )
            })?;
            if binding.store_uid != record.store_binding.store_uid {
                return Err(CoreError::kernel(
                    "KERNEL_META_CORRUPT",
                    format!("v-kernel {vk_id} store binding disagrees with mapping"),
                ));
            }
            if !mapping.stores.contains_key(&binding.store_uid) {
                return Err(CoreError::kernel(
                    "KERNEL_META_CORRUPT",
                    format!("v-kernel {vk_id} references a missing opaque store"),
                ));
            }
            if records.insert(vk_id.as_str().to_string(), record).is_some() {
                return Err(CoreError::kernel(
                    "KERNEL_META_CORRUPT",
                    format!("duplicate v-kernel metadata id {vk_id}"),
                ));
            }
        }
    }
    let grants_meta = read_json_file::<GrantsMeta>(
        &profile.grants_file(),
        "KERNEL_META_CORRUPT",
        2 * 1024 * 1024,
    )?
    .unwrap_or_default();
    if grants_meta.format_version != KERNEL_META_FORMAT_VERSION {
        return Err(CoreError::kernel(
            "DATA_DIR_FORMAT_UNSUPPORTED",
            "grants metadata has an unsupported format_version",
        ));
    }
    let legacy_audit = audit::read_legacy_audit_entries(&profile.audit_file())?;
    let seed_current = CurrentMeta {
        format_version: KERNEL_META_FORMAT_VERSION,
        vkernel: current.clone(),
    };
    control.seed_initial(
        &meta,
        &mapping,
        &seed_current,
        &records,
        &grants_meta.vkernels,
        &legacy_audit,
    )?;
    Ok(ImportedControlState {
        meta,
        mapping,
        current,
        records,
        grants: grants_meta.vkernels,
    })
}

impl Kernel {
    /// Opens a validated profile as a kernel. Acquires the exclusive data_dir
    /// lock, loads metadata/mapping/audit/catalog and never auto-starts
    /// v-kernels or UI.
    pub fn open(
        profile: clevis_repo::profile::Profile,
        options: KernelOptions,
    ) -> Result<Arc<Self>, CoreError> {
        let lock =
            clevis_repo::profile::try_lock_data_dir(&profile.data_dir)?.ok_or_else(|| {
                CoreError::kernel(
                    "KERNEL_BUSY",
                    format!(
                        "data_dir {} is already locked by another kernel",
                        profile.data_dir.display()
                    ),
                )
            })?;

        let stores = store::StoreManager::new(&profile.data_dir);
        let (control, control_created) = control_store::ControlStore::open(&stores)?;
        let control = Arc::new(control);
        let control_version = control.format_version()?;
        if let Some(version) = control_version {
            if version != control_store::CONTROL_FORMAT_VERSION {
                return Err(CoreError::kernel(
                    "DATA_DIR_FORMAT_UNSUPPORTED",
                    format!(
                        "kernel control format_version {version} is unsupported (expected {})",
                        control_store::CONTROL_FORMAT_VERSION
                    ),
                ));
            }
        } else if !control_created {
            return Err(CoreError::kernel(
                "KERNEL_META_CORRUPT",
                "kernel control store is missing format_version",
            ));
        }

        let (meta, mapping, current, records, grants) = if control_version.is_some() {
            let meta = control.load_kernel_meta()?.ok_or_else(|| {
                CoreError::kernel(
                    "KERNEL_META_CORRUPT",
                    "kernel meta is missing from kernel control store",
                )
            })?;
            if meta.format_version != KERNEL_META_FORMAT_VERSION {
                return Err(CoreError::kernel(
                    "DATA_DIR_FORMAT_UNSUPPORTED",
                    format!(
                        "kernel meta format_version {} is unsupported",
                        meta.format_version
                    ),
                ));
            }
            let mapping = control.load_mapping()?.ok_or_else(|| {
                CoreError::kernel(
                    "KERNEL_MAPPING_CORRUPT",
                    "mapping registry is missing from kernel control store",
                )
            })?;
            let records = control.load_vkernels()?;
            validate_stored_records(&records, &mapping)?;
            let stored_current = control.load_current()?.ok_or_else(|| {
                CoreError::kernel(
                    "KERNEL_META_CORRUPT",
                    "current v-kernel metadata is missing from kernel control store",
                )
            })?;
            if stored_current.format_version != KERNEL_META_FORMAT_VERSION {
                return Err(CoreError::kernel(
                    "KERNEL_META_CORRUPT",
                    "current v-kernel metadata has an unsupported format_version",
                ));
            }
            VKernelId::parse(&stored_current.vkernel).map_err(|error| {
                CoreError::kernel(
                    "KERNEL_META_CORRUPT",
                    format!("current v-kernel id is invalid: {error}"),
                )
            })?;
            let grants = control.load_grants()?;
            (meta, mapping, stored_current.vkernel, records, grants)
        } else {
            match import_legacy_control_state(&profile, &control) {
                Ok(state) => (
                    state.meta,
                    state.mapping,
                    state.current,
                    state.records,
                    state.grants,
                ),
                Err(error) => {
                    // A newly created control store that failed before its seed
                    // transaction committed must not be left behind: otherwise
                    // the next open sees an existing store without format_version
                    // and fails closed instead of retrying the import.
                    drop(control);
                    let _ = stores.close_store(control_store::KERNEL_CONTROL_STORE_UID);
                    let _ = stores.remove_store(control_store::KERNEL_CONTROL_STORE_UID);
                    return Err(error);
                }
            }
        };

        let catalog = PluginCatalog::load(&profile, &options.plugin_dirs)?;
        let trust_policy_raw = options
            .trust_policy
            .clone()
            .unwrap_or_else(|| profile.trust_policy.clone());
        let trust_policy = TrustMode::parse(&trust_policy_raw).map_err(|error| {
            CoreError::kernel(
                "KERNEL_CONFIG_INVALID",
                format!("invalid trust_policy: {error}"),
            )
        })?;
        let trusted_keys = options
            .trusted_keys
            .clone()
            .or_else(|| profile.trusted_keys.clone());
        let trust_store = match trusted_keys {
            Some(path) => {
                if !path.is_file() {
                    return Err(CoreError::kernel(
                        "KERNEL_CONFIG_INVALID",
                        format!("trusted_keys path not found: {}", path.display()),
                    ));
                }
                TrustStore::load_path(&path).map_err(|error| {
                    CoreError::kernel(
                        "KERNEL_CONFIG_INVALID",
                        format!("load trusted_keys {}: {error}", path.display()),
                    )
                })?
            }
            None => TrustStore::default(),
        };
        let audit = audit::AuditLog::open(control.clone())?;
        let core = Arc::new(KernelCore {
            allow_service_pin_rebind: options.allow_service_pin_rebind,
            profile,
            plugin_dirs: Mutex::new(options.plugin_dirs.clone()),
            library_cache: Arc::new(LibraryCache::new()),
            mapping: Mutex::new(mapping),
            stores,
            control,
            audit: Mutex::new(audit),
            meta: Mutex::new(meta),
            vkernels: Mutex::new(records),
            grants: Mutex::new(grants),
            current: Mutex::new(current),
            catalog: RwLock::new(catalog),
            catalog_update_lock: Mutex::new(()),
            trust_policy,
            trust_store,
            services: Mutex::new(services::KernelServices::default()),
            active_txs: Mutex::new(HashMap::new()),
            migrations: Mutex::new(schema::MigrationRegistry::default()),
            degraded: Mutex::new(BTreeMap::new()),
            _data_lock: lock,
            next_request_id: AtomicU64::new(1),
        });
        let kernel = Arc::new(Self {
            core,
            lifecycle_lock: Mutex::new(()),
            runtimes: Mutex::new(HashMap::new()),
            service_runtimes: Mutex::new(Vec::new()),
            sessions: Mutex::new(HashMap::new()),
            live_states: Mutex::new(HashMap::new()),
        });
        kernel.initialize_kernel_services()?;
        Ok(kernel)
    }

    pub fn profile(&self) -> &clevis_repo::profile::Profile {
        &self.core.profile
    }

    pub fn config_root(&self) -> &std::path::Path {
        &self.core.profile.config_root
    }

    pub fn data_dir(&self) -> &std::path::Path {
        &self.core.profile.data_dir
    }

    pub fn library_cache(&self) -> Arc<LibraryCache> {
        self.core.library_cache.clone()
    }

    pub fn register_plugin_dir(&self, dir: impl Into<PathBuf>) -> Result<(), CoreError> {
        let _catalog_update = self
            .core
            .catalog_update_lock
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "catalog update lock poisoned"))?;
        let dir = dir.into();
        let mut added_dir = false;
        {
            let mut dirs = self
                .core
                .plugin_dirs
                .lock()
                .map_err(|_| CoreError::kernel("KERNEL_BUSY", "plugin dirs lock poisoned"))?;
            if !dirs.iter().any(|existing| existing == &dir) {
                dirs.push(dir.clone());
                added_dir = true;
            }
        }
        let result = {
            let mut catalog =
                self.core.catalog.write().map_err(|_| {
                    CoreError::kernel("KERNEL_BUSY", "plugin catalog lock poisoned")
                })?;
            let profile = self.core.profile.clone();
            catalog.register_plugin_dir(&profile, &dir)
        };
        if result.is_err() && added_dir {
            if let Ok(mut dirs) = self.core.plugin_dirs.lock() {
                dirs.retain(|existing| existing != &dir);
            }
        }
        result
    }

    pub(crate) fn ensure_session(&self, vk_id: &VKernelId) -> String {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(token) = sessions.get(vk_id.as_str()) {
            return token.clone();
        }
        let token = format!("vks-{}-{}", std::process::id(), self.core.next_request_id());
        sessions.insert(vk_id.as_str().to_string(), token.clone());
        token
    }

    /// Validates a kernel-issued v-kernel handle/session token. A handle that
    /// swaps in another v-kernel's token is rejected.
    pub fn validate_handle(&self, handle: &VKernelHandle) -> Result<(), CoreError> {
        let exists = self
            .core
            .vkernels
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "v-kernel metadata lock poisoned"))?
            .contains_key(handle.vkernel_id.as_str());
        if !exists {
            return Err(CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {} does not exist", handle.vkernel_id),
            ));
        }
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match sessions.get(handle.vkernel_id.as_str()) {
            Some(expected) if expected == &handle.token => Ok(()),
            _ => Err(CoreError::kernel(
                "VKERNEL_HANDLE_INVALID",
                "v-kernel handle/session is invalid for this kernel",
            )),
        }
    }

    /// Creates a direct client bound to a v-kernel with a kernel-issued handle.
    pub fn client(self: &Arc<Self>, vk_id: &VKernelId) -> Result<VKernelClient, CoreError> {
        let exists = self
            .core
            .vkernels
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "v-kernel metadata lock poisoned"))?
            .contains_key(vk_id.as_str());
        if !exists {
            return Err(CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            ));
        }
        let token = self.ensure_session(vk_id);
        Ok(VKernelClient::new(
            self.clone(),
            VKernelHandle {
                vkernel_id: vk_id.clone(),
                token,
            },
        ))
    }

    pub(crate) fn live_state(&self, vk_id: &str) -> VKernelLiveState {
        self.live_states
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(vk_id)
            .cloned()
            .unwrap_or(VKernelLiveState::Stopped)
    }

    pub(crate) fn set_live_state(&self, vk_id: &str, state: VKernelLiveState) {
        self.live_states
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(vk_id.to_string(), state);
    }

    /// Scope-attribute trigger for a running instance: push the persisted
    /// scope policies into the bridge execution policy and hot-reload every
    /// affected plugin so its load resolves the new execution target. Called
    /// after `kernel.scope_set` / `kernel.scope_remove` / apply mutations;
    /// a stopped instance simply picks the attributes up on next start.
    /// Returns reconcile warnings for the caller to surface to the client.
    pub(crate) fn trigger_scope_reconcile(&self, vk_id: &str) -> Vec<String> {
        let mut warnings = Vec::new();
        let Ok(id) = VKernelId::parse(vk_id) else {
            return warnings;
        };
        let Some(runtime_view) = self.runtime_for(&id) else {
            return warnings;
        };
        let controller = crate::instance::InstanceController::new(self);
        let reload = match controller.sync_scope_policies(&id, &runtime_view.runtime) {
            Ok(reload) => reload,
            Err(error) => {
                if error.kernel_code() != Some("DATA_VALIDATION") {
                    warnings.push(format!("scope reconcile {vk_id}: {error}"));
                }
                return warnings;
            }
        };
        // default_grants / required_trust changes must reach the live runtime
        // even when no execution target changed: recompute the permission
        // store from the persisted record (grants take effect and revoked
        // default grants drop).
        if let Err(error) = controller.reconcile_runtime_permissions(&id, &runtime_view) {
            warnings.push(format!("scope reconcile {vk_id}: permissions: {error}"));
        }
        for plugin_id in &reload {
            if !runtime_view
                .plugins
                .iter()
                .any(|loaded| loaded == plugin_id)
            {
                continue;
            }
            let request = match controller.reload_request_for_plugin(&id, plugin_id) {
                Ok(request) => request,
                Err(error) => {
                    warnings.push(format!(
                        "scope reconcile {vk_id}: reload plan {plugin_id}: {error}"
                    ));
                    continue;
                }
            };
            if let Err(error) = runtime_view.runtime.reload_plugin(request) {
                warnings.push(format!(
                    "scope reconcile {vk_id}: reload {plugin_id}: {error}"
                ));
            }
        }
        warnings
    }

    pub(crate) fn runtime_for(
        &self,
        vk_id: &VKernelId,
    ) -> Option<Arc<crate::vkernel::runtime::VKernelRuntime>> {
        self.runtimes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(vk_id.as_str())
            .cloned()
    }

    /// Admin/test inspection of the logical->physical binding. Never exposed
    /// through HostApi or ordinary control responses.
    pub fn inspect_binding(
        &self,
        vk_id: &VKernelId,
        namespace: &str,
        logical_table: &str,
    ) -> Result<BindingInfo, CoreError> {
        let namespace = normalize_namespace(namespace);
        let mapping = self
            .core
            .mapping
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "mapping lock poisoned"))?;
        let binding = mapping
            .find_table(vk_id, &namespace, logical_table)
            .ok_or_else(|| {
                CoreError::kernel(
                    "DATA_TABLE_NOT_MAPPED",
                    format!("logical table {namespace}/{logical_table} is not mapped"),
                )
            })?;
        Ok(BindingInfo {
            vkernel: vk_id.as_str().to_string(),
            namespace: binding.namespace,
            logical_table: binding.logical_table,
            store_uid: binding.store_uid,
            physical_table: binding.physical_table,
            schema_version: binding.schema_version,
        })
    }

    /// Test/admin store statistics. Details are for kernel/admin assertions
    /// only and never returned to plugins or ordinary v-kernel control views.
    pub fn store_stats(&self) -> Result<Vec<KernelStoreStats>, CoreError> {
        let uids: Vec<String> = self
            .core
            .mapping
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "mapping lock poisoned"))?
            .stores
            .keys()
            .cloned()
            .collect();
        self.core.stores.stats(&uids)
    }

    pub fn audit_entries(&self) -> Result<Vec<AuditEntry>, CoreError> {
        self.core.control.load_audit_entries()
    }

    /// Newest-first audit entries up to `limit`, decoded lazily from the
    /// end of the audit table and filtered by `matches`.
    pub(crate) fn audit_entries_desc(
        &self,
        limit: usize,
        matches: impl FnMut(&AuditEntry) -> bool,
    ) -> Result<Vec<AuditEntry>, CoreError> {
        self.core.control.load_audit_entries_desc(limit, matches)
    }

    /// Reads the kernel base meta (services + pins) from the control store.
    pub fn kernel_meta_json(&self) -> Result<serde_json::Value, CoreError> {
        let meta = self.core.control.load_kernel_meta()?.ok_or_else(|| {
            CoreError::kernel(
                "KERNEL_META_CORRUPT",
                "kernel meta is missing from kernel control store",
            )
        })?;
        serde_json::to_value(&meta).map_err(|error| {
            CoreError::kernel(
                "KERNEL_META_CORRUPT",
                format!("encode kernel meta: {error}"),
            )
        })
    }

    /// Reads the mapping registry from the kernel control store as JSON.
    pub fn mapping_json(&self) -> Result<serde_json::Value, CoreError> {
        let mapping = self.core.control.load_mapping()?.ok_or_else(|| {
            CoreError::kernel(
                "KERNEL_MAPPING_CORRUPT",
                "mapping registry is missing from kernel control store",
            )
        })?;
        serde_json::to_value(&mapping).map_err(|error| {
            CoreError::kernel(
                "KERNEL_MAPPING_CORRUPT",
                format!("encode mapping registry: {error}"),
            )
        })
    }

    /// Reads one v-kernel record from the kernel control store as JSON.
    pub fn vkernel_record_json(&self, id: &str) -> Result<serde_json::Value, CoreError> {
        let rows = self.core.control.raw_rows(control_store::TABLE_VKERNELS)?;
        let value = rows
            .into_iter()
            .find(|(key, _)| key.as_slice() == id.as_bytes())
            .map(|(_, value)| value)
            .ok_or_else(|| {
                CoreError::kernel(
                    "VKERNEL_NOT_FOUND",
                    format!("v-kernel {id} record not found"),
                )
            })?;
        serde_json::from_slice(&value).map_err(|error| {
            CoreError::kernel(
                "KERNEL_META_CORRUPT",
                format!("parse v-kernel record: {error}"),
            )
        })
    }

    /// Admin/test registration of a logical schema migration hook. Hooks run
    /// inside the store's atomic table migration; kernel-public or v-kernel
    /// plugins cannot supply migration code through the data protocol.
    pub fn register_schema_migration<F>(
        &self,
        namespace: &str,
        table: &str,
        from_version: u32,
        to_version: u32,
        hook: F,
    ) -> Result<(), CoreError>
    where
        F: Fn(&[u8], &[u8]) -> Result<Option<(Vec<u8>, Vec<u8>)>, String> + Send + Sync + 'static,
    {
        let namespace = normalize_namespace(namespace);
        if from_version == 0 || to_version <= from_version {
            return Err(CoreError::kernel(
                "DATA_VALIDATION",
                "schema migration hook requires 1 <= from < to",
            ));
        }
        self.core
            .migrations
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "migration lock poisoned"))?
            .register(&namespace, table, from_version, to_version, Arc::new(hook));
        Ok(())
    }

    pub fn kernel_services_status(&self) -> Result<Vec<KernelServiceStatus>, CoreError> {
        self.core.service_statuses()
    }

    pub fn data_degraded_state(&self) -> Result<BTreeMap<String, String>, CoreError> {
        self.core
            .degraded
            .lock()
            .map(|degraded| degraded.clone())
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "degraded state lock poisoned"))
    }
}

pub(crate) fn normalize_namespace(namespace: &str) -> String {
    let trimmed = namespace.trim();
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn normalize_services(
    services: &[String],
    label: &str,
) -> Result<Vec<String>, CoreError> {
    let mut out = Vec::new();
    for service in services {
        let trimmed = service.trim();
        if trimmed.is_empty() {
            return Err(CoreError::kernel(
                "VKERNEL_INVALID",
                format!("{label} contains an empty service id"),
            ));
        }
        clevis_manifest::validate_requirement_service_id(trimmed).map_err(|error| {
            CoreError::kernel(
                "VKERNEL_INVALID",
                format!("{label} service id {trimmed:?} is invalid: {error}"),
            )
        })?;
        if !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    Ok(out)
}

pub(crate) fn normalize_plugins(plugins: &[String]) -> Result<Vec<String>, CoreError> {
    let mut out = Vec::new();
    for plugin in plugins {
        let trimmed = plugin.trim();
        if trimmed.is_empty()
            || trimmed.len() > 128
            || !trimmed
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err(CoreError::kernel(
                "VKERNEL_INVALID",
                format!("invalid plugin id in v-kernel selection: {plugin:?}"),
            ));
        }
        if !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    Ok(out)
}
