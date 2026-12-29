use crate::backend::BackendKind;
use clevis_abi::{
    ClevisDirectService, ClevisHostServices, DIRECT_CAP_REENTRANT_CALLBACKS,
    DIRECT_CAP_THREAD_SAFE, DIRECT_HOST_SERVICES_ABI_VERSION,
};
use clevis_bridge_protocol::ExecutionTarget;
use clevis_trust::{TrustMode, TrustStore};
use libloading::Library;
use std::ffi::{c_void, CString};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DirectError {
    #[error("io error: {0}")]
    Io(String),
    #[error("direct load failed: {0}")]
    Load(String),
    #[error("direct ABI mismatch: {0}")]
    AbiMismatch(String),
    #[error("direct artifact hash mismatch: expected {expected}, got {actual}")]
    ArtifactHashMismatch { expected: String, actual: String },
    #[error("direct interface hash mismatch: expected {expected:#018x}, got {actual:#018x}")]
    InterfaceHashMismatch { expected: u64, actual: u64 },
    #[error("direct dependency missing: {0}")]
    DependencyMissing(String),
    #[error("direct policy denied: {0}")]
    PolicyDenied(String),
    #[error("direct plugin busy: {0}")]
    Busy(String),
    #[error("direct plugin not found: {0}")]
    NotFound(String),
    #[error("direct descriptor invalid: {0}")]
    InvalidDescriptor(String),
    #[error("direct trust denied: {0}")]
    TrustDenied(String),
    #[error("direct registry lock poisoned")]
    LockPoisoned,
}

/// Execution domains a direct service may be loaded into. Only `NativeLocal`
/// (same process, native backend) is allowed in direct ABI v1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectExecution {
    NativeLocal,
    Process,
    Wasm,
    Worker,
    PluginBridge,
    RemoteGroup(String),
}

impl DirectExecution {
    pub fn from_backend(backend: BackendKind) -> Self {
        match backend {
            BackendKind::Native => Self::NativeLocal,
            BackendKind::Process => Self::Process,
            BackendKind::Wasm => Self::Wasm,
        }
    }

    pub fn from_runtime_target(backend: BackendKind, target: &ExecutionTarget) -> Self {
        match (backend, target) {
            (BackendKind::Native, ExecutionTarget::Local) => Self::NativeLocal,
            (BackendKind::Native, ExecutionTarget::Group(_)) => Self::RemoteGroup(match target {
                ExecutionTarget::Group(group) => group.clone(),
                ExecutionTarget::Local => unreachable!(),
            }),
            (BackendKind::Process, _) => Self::Process,
            (BackendKind::Wasm, _) => Self::Wasm,
        }
    }

    pub fn validate(&self) -> Result<(), DirectError> {
        match self {
            Self::NativeLocal => Ok(()),
            other => Err(DirectError::PolicyDenied(format!(
                "direct ABI only supports same-process native backend, got {other:?}"
            ))),
        }
    }
}

/// Trust/policy options for one direct load. Defaults are fail-closed:
/// `Strict` trust policy is required unless a caller explicitly opts into
/// `Permissive` for test fixtures.
#[derive(Debug, Clone)]
pub struct DirectLoadOptions {
    pub expected_artifact_hash: Option<String>,
    pub trust_store: Option<TrustStore>,
    pub trust_mode: TrustMode,
    pub is_system: bool,
    pub execution: DirectExecution,
}

impl Default for DirectLoadOptions {
    fn default() -> Self {
        Self {
            expected_artifact_hash: None,
            trust_store: None,
            trust_mode: TrustMode::Strict,
            is_system: false,
            execution: DirectExecution::NativeLocal,
        }
    }
}

/// Direct-path counters. Direct calls never increment `host_api_calls` or
/// `bincode_calls`; tests assert they stay zero while direct calls run.
#[derive(Debug, Default)]
pub struct DirectMetrics {
    pub(super) host_api_calls: AtomicU64,
    pub(super) bincode_calls: AtomicU64,
    pub(super) loaded_plugins: AtomicU64,
    pub(super) active_handles: AtomicU64,
    pub(super) service_lookups: AtomicU64,
}

impl DirectMetrics {
    pub fn host_api_calls(&self) -> u64 {
        self.host_api_calls.load(Ordering::Acquire)
    }
    pub fn bincode_calls(&self) -> u64 {
        self.bincode_calls.load(Ordering::Acquire)
    }
    pub fn loaded_plugins(&self) -> u64 {
        self.loaded_plugins.load(Ordering::Acquire)
    }
    pub fn active_handles(&self) -> u64 {
        self.active_handles.load(Ordering::Acquire)
    }
    pub fn service_lookups(&self) -> u64 {
        self.service_lookups.load(Ordering::Acquire)
    }
}

#[derive(Debug, Default)]
pub(super) struct HostMetrics {
    logs: AtomicU64,
    metrics: AtomicU64,
    errors: AtomicU64,
    last_error_code: AtomicI32,
}

pub(super) struct HostContext {
    metrics: Arc<HostMetrics>,
}

unsafe extern "C" fn host_log(
    host_ctx: *mut c_void,
    _level: u32,
    _message_ptr: *const u8,
    _message_len: usize,
) {
    if host_ctx.is_null() {
        return;
    }
    let ctx = unsafe { &*(host_ctx as *const HostContext) };
    ctx.metrics.logs.fetch_add(1, Ordering::AcqRel);
}

unsafe extern "C" fn host_metric(
    host_ctx: *mut c_void,
    _name_ptr: *const u8,
    _name_len: usize,
    _value: u64,
) {
    if host_ctx.is_null() {
        return;
    }
    let ctx = unsafe { &*(host_ctx as *const HostContext) };
    ctx.metrics.metrics.fetch_add(1, Ordering::AcqRel);
}

unsafe extern "C" fn host_report_error(
    host_ctx: *mut c_void,
    code: i32,
    _message_ptr: *const u8,
    _message_len: usize,
) {
    if host_ctx.is_null() {
        return;
    }
    let ctx = unsafe { &*(host_ctx as *const HostContext) };
    ctx.metrics.errors.fetch_add(1, Ordering::AcqRel);
    ctx.metrics.last_error_code.store(code, Ordering::Release);
}

pub(super) struct ServiceRecord {
    pub(super) path: String,
    pub(super) api_version: u32,
    pub(super) vtable: *const c_void,
    pub(super) vtable_size: usize,
    pub(super) capabilities: u64,
}

// raw vtable pointers are trusted native code kept alive by Arc<PluginInner>.
unsafe impl Send for ServiceRecord {}
unsafe impl Sync for ServiceRecord {}

pub(super) struct PluginInner {
    pub(super) plugin_id: String,
    pub(super) version: String,
    pub(super) interface_hash: u64,
    pub(super) artifact_hash: String,
    pub(super) direct_abi_version: u32,
    pub(super) capabilities: u64,
    pub(super) generation: u64,
    pub(super) retired: AtomicBool,
    pub(super) active_handles: AtomicU64,
    pub(super) lifecycle_lock: Mutex<()>,
    pub(super) services: Vec<ServiceRecord>,
    pub(super) metrics: Arc<DirectMetrics>,
    pub(super) _library: Mutex<Option<Library>>,
    pub(super) _host_metrics: Arc<HostMetrics>,
    pub(super) _host_ctx: Box<HostContext>,
    pub(super) _host_services: Box<ClevisHostServices>,
    pub(super) _plugin_id_cstr: CString,
}

impl PluginInner {
    pub(super) fn find_service(&self, path: &str, api_version: Option<u32>) -> Option<usize> {
        self.services.iter().position(|service| {
            service.path == path && api_version.map_or(true, |v| service.api_version == v)
        })
    }

    pub(super) fn make_handle(
        self: &Arc<Self>,
        index: usize,
    ) -> Result<DirectServiceHandle, DirectError> {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .map_err(|_| DirectError::LockPoisoned)?;
        if self.retired.load(Ordering::Acquire) {
            return Err(DirectError::NotFound(format!(
                "{} generation {} is retired",
                self.plugin_id, self.generation
            )));
        }
        let service = self
            .services
            .get(index)
            .ok_or_else(|| DirectError::NotFound("service index out of range".into()))?;
        let path_cstr = CString::new(service.path.as_str())
            .map_err(|error| DirectError::InvalidDescriptor(error.to_string()))?;
        let ffi = ClevisDirectService {
            struct_size: std::mem::size_of::<ClevisDirectService>() as u32,
            api_version: service.api_version,
            path_ptr: path_cstr.as_ptr() as *const u8,
            path_len: service.path.len(),
            vtable: service.vtable,
            vtable_size: service.vtable_size,
            capabilities: service.capabilities,
        };
        self.active_handles.fetch_add(1, Ordering::AcqRel);
        self.metrics.active_handles.fetch_add(1, Ordering::AcqRel);
        Ok(DirectServiceHandle {
            inner: self.clone(),
            index,
            path_cstr,
            ffi,
        })
    }

    pub(super) fn clone_import_handle(
        &self,
        handle: &DirectServiceHandle,
    ) -> Result<DirectServiceHandle, DirectError> {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .map_err(|_| DirectError::LockPoisoned)?;
        if self.retired.load(Ordering::Acquire) {
            return Err(DirectError::NotFound(format!(
                "{} generation {} is retired",
                self.plugin_id, self.generation
            )));
        }
        Ok(handle.clone())
    }
}

impl Drop for PluginInner {
    fn drop(&mut self) {
        let library = match self._library.get_mut() {
            Ok(slot) => slot.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        if let Some(library) = library {
            if let Err(error) = library.close() {
                eprintln!(
                    "direct plugin {} failed to close library: {error}",
                    self.plugin_id
                );
            }
        }
    }
}

/// Opaque generation-bound service handle. Holding a handle keeps the backing
/// library mapped and blocks unload with `DirectError::Busy`.
pub struct DirectServiceHandle {
    inner: Arc<PluginInner>,
    index: usize,
    path_cstr: CString,
    ffi: ClevisDirectService,
}

impl std::fmt::Debug for DirectServiceHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectServiceHandle")
            .field("plugin_id", &self.plugin_id())
            .field("generation", &self.plugin_generation())
            .field("path", &self.path())
            .field("api_version", &self.api_version())
            .finish()
    }
}

impl DirectServiceHandle {
    pub fn plugin_id(&self) -> &str {
        &self.inner.plugin_id
    }
    pub fn plugin_generation(&self) -> u64 {
        self.inner.generation
    }
    pub fn artifact_hash(&self) -> &str {
        &self.inner.artifact_hash
    }
    pub fn direct_abi_version(&self) -> u32 {
        self.inner.direct_abi_version
    }
    pub fn path(&self) -> &str {
        &self.inner.services[self.index].path
    }
    pub fn api_version(&self) -> u32 {
        self.inner.services[self.index].api_version
    }
    pub fn capabilities(&self) -> u64 {
        self.inner.services[self.index].capabilities
    }
    pub fn is_thread_safe(&self) -> bool {
        self.capabilities() & DIRECT_CAP_THREAD_SAFE != 0
    }
    pub fn allows_reentrant_callbacks(&self) -> bool {
        self.capabilities() & DIRECT_CAP_REENTRANT_CALLBACKS != 0
    }
    pub fn vtable_ptr(&self) -> *const c_void {
        self.inner.services[self.index].vtable
    }
    pub fn vtable_size(&self) -> usize {
        self.inner.services[self.index].vtable_size
    }
    /// Copy of the C service descriptor for passing into another plugin.
    /// `path_ptr` remains valid while this handle is alive.
    pub fn ffi_service(&self) -> ClevisDirectService {
        self.ffi
    }
    /// # Safety
    /// The caller must ensure `T` matches the C vtable layout identified by
    /// `(plugin_id, path, api_version)` and only call functions allowed by the
    /// advertised capabilities.
    pub unsafe fn vtable<T>(&self) -> &T {
        assert!(
            self.vtable_size() >= std::mem::size_of::<T>(),
            "vtable too small for requested layout: {} < {}",
            self.vtable_size(),
            std::mem::size_of::<T>()
        );
        unsafe { &*(self.vtable_ptr() as *const T) }
    }
}

impl Clone for DirectServiceHandle {
    fn clone(&self) -> Self {
        self.inner.active_handles.fetch_add(1, Ordering::AcqRel);
        self.inner
            .metrics
            .active_handles
            .fetch_add(1, Ordering::AcqRel);
        let path_cstr = self.path_cstr.clone();
        let mut ffi = self.ffi;
        ffi.path_ptr = path_cstr.as_ptr() as *const u8;
        Self {
            inner: self.inner.clone(),
            index: self.index,
            path_cstr,
            ffi,
        }
    }
}

impl Drop for DirectServiceHandle {
    fn drop(&mut self) {
        self.inner.active_handles.fetch_sub(1, Ordering::AcqRel);
        self.inner
            .metrics
            .active_handles
            .fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedImport {
    pub path: String,
    pub api_version: u32,
    pub required: bool,
    pub provider_plugin_id: String,
    pub provider_generation: u64,
    pub(super) handle: DirectServiceHandle,
}

impl ResolvedImport {
    pub fn handle(&self) -> &DirectServiceHandle {
        &self.handle
    }
    pub fn handle_clone(&self) -> DirectServiceHandle {
        self.handle.clone()
    }
}

/// Loaded direct plugin generation. The wrapper owns its resolved import
/// handles; dependency provider generations remain pinned while this object
/// (or a clone of its import handles) is alive.
pub struct DirectPlugin {
    pub(super) inner: Arc<PluginInner>,
    pub(super) imports: Vec<ResolvedImport>,
}

impl std::fmt::Debug for DirectPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectPlugin")
            .field("plugin_id", &self.plugin_id())
            .field("generation", &self.generation())
            .field("artifact_hash", &self.artifact_hash())
            .field("imports", &self.imports.len())
            .finish()
    }
}

impl DirectPlugin {
    pub fn plugin_id(&self) -> &str {
        &self.inner.plugin_id
    }
    pub fn version(&self) -> &str {
        &self.inner.version
    }
    pub fn generation(&self) -> u64 {
        self.inner.generation
    }
    pub fn interface_hash(&self) -> u64 {
        self.inner.interface_hash
    }
    pub fn artifact_hash(&self) -> &str {
        &self.inner.artifact_hash
    }
    pub fn direct_abi_version(&self) -> u32 {
        self.inner.direct_abi_version
    }
    pub fn capabilities(&self) -> u64 {
        self.inner.capabilities
    }
    pub fn is_retired(&self) -> bool {
        self.inner.retired.load(Ordering::Acquire)
    }
    pub fn active_handles(&self) -> u64 {
        self.inner.active_handles.load(Ordering::Acquire)
    }
    pub fn service_paths(&self) -> Vec<String> {
        self.inner
            .services
            .iter()
            .map(|service| service.path.clone())
            .collect()
    }
    pub fn resolved_imports(&self) -> &[ResolvedImport] {
        &self.imports
    }
    pub fn service(&self, path: &str) -> Result<DirectServiceHandle, DirectError> {
        let index = self.inner.find_service(path, None).ok_or_else(|| {
            DirectError::NotFound(format!(
                "service {path} not provided by {}",
                self.plugin_id()
            ))
        })?;
        self.inner.make_handle(index)
    }
    pub fn import(&self, path: &str) -> Result<DirectServiceHandle, DirectError> {
        let import = self
            .imports
            .iter()
            .find(|import| import.path == path)
            .ok_or_else(|| {
                DirectError::NotFound(format!(
                    "no resolved direct import {path} for {}",
                    self.plugin_id()
                ))
            })?;
        self.inner.clone_import_handle(&import.handle)
    }
    /// C host services pointer injected into this generation's plugin. The
    /// address is stable for the lifetime of `DirectPlugin` handles.
    pub fn host_services_ptr(&self) -> *const ClevisHostServices {
        self.inner._host_services.as_ref() as *const ClevisHostServices
    }
    pub fn host_log_count(&self) -> u64 {
        self.inner._host_metrics.logs.load(Ordering::Acquire)
    }
    pub fn host_metric_count(&self) -> u64 {
        self.inner._host_metrics.metrics.load(Ordering::Acquire)
    }
    pub fn host_error_count(&self) -> u64 {
        self.inner._host_metrics.errors.load(Ordering::Acquire)
    }
    pub fn last_host_error_code(&self) -> i32 {
        self.inner
            ._host_metrics
            .last_error_code
            .load(Ordering::Acquire)
    }
}

pub(super) fn make_host_services(
    plugin_id: &str,
    generation: u64,
) -> Result<
    (
        Box<ClevisHostServices>,
        Box<HostContext>,
        Arc<HostMetrics>,
        CString,
    ),
    DirectError,
> {
    let plugin_id_cstr = CString::new(plugin_id)
        .map_err(|error| DirectError::InvalidDescriptor(error.to_string()))?;
    let host_metrics = Arc::new(HostMetrics::default());
    let host_ctx = Box::new(HostContext {
        metrics: host_metrics.clone(),
    });
    let host_ctx_ptr = host_ctx.as_ref() as *const HostContext as *mut c_void;
    let host_services = Box::new(ClevisHostServices {
        struct_size: std::mem::size_of::<ClevisHostServices>() as u32,
        abi_version: DIRECT_HOST_SERVICES_ABI_VERSION,
        host_ctx: host_ctx_ptr,
        plugin_generation: generation,
        plugin_id_ptr: plugin_id_cstr.as_ptr() as *const u8,
        plugin_id_len: plugin_id.len(),
        log: Some(host_log),
        metric: Some(host_metric),
        report_error: Some(host_report_error),
    });
    Ok((host_services, host_ctx, host_metrics, plugin_id_cstr))
}
