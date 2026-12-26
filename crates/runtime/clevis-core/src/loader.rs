use clevis_abi::{
    PluginApi, PluginDescriptor, PluginDescriptorFn, PluginEntryFn, ABI_VERSION, CAP_SYNC,
    HOST_API_VERSION, PLUGIN_DESCRIPTOR_SYMBOL, PLUGIN_ENTRY_SYMBOL, STATUS_BUFFER_TOO_SMALL,
    STATUS_CANCELLED, STATUS_NOT_FOUND, STATUS_NOT_SUPPORTED, STATUS_OK, STATUS_PERMISSION_DENIED,
    STATUS_TIMEOUT,
};
use clevis_platform::fs::open_library;
use clevis_rpc::{decode_response, encode_request, RpcError, RpcRequest, RpcResponse};
use clevis_trust::{artifact_hash_hex, hex_encode};
use std::ffi::c_void;
use std::os::raw::c_int;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::host_api::{host_api, HostCallContext};
use crate::runtime::Runtime;
use crate::{CoreError, PluginSpec};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryInfo {
    pub plugin_id: String,
    pub version: String,
    pub interface_hash: u64,
    pub state_schema: u32,
    pub api_min: u32,
    pub api_max: u32,
    pub capabilities: u64,
    pub artifact_hash: String,
    pub descriptor_size: u32,
}

pub(crate) struct SharedLibrary {
    library: Mutex<Option<libloading::Library>>,
}

impl SharedLibrary {
    pub(crate) fn close(self) -> Result<(), CoreError> {
        let mut guard = self
            .library
            .lock()
            .map_err(|_| CoreError::Poisoned("shared library lock poisoned".into()))?;
        if let Some(library) = guard.take() {
            library.close().map_err(|error| {
                CoreError::Load(format!("unload shared library failed: {error}"))
            })?;
        }
        Ok(())
    }
}

pub(crate) struct PluginInstance {
    library: Option<Arc<SharedLibrary>>,
    api: PluginApi,
    instance: *mut c_void,
    _host_ctx: Box<HostCallContext>,
}

unsafe impl Send for PluginInstance {}

impl PluginInstance {
    pub(crate) fn invoke(&mut self, request: RpcRequest) -> Result<RpcResponse, CoreError> {
        let request_bytes = encode_request(&request)?;
        let api = self.api;
        let instance = self.instance;
        let bytes = self.call_buffer(|ptr, cap, len| unsafe {
            (api.invoke)(
                instance,
                request_bytes.as_ptr(),
                request_bytes.len(),
                ptr,
                cap,
                len,
            )
        })?;
        decode_response(&bytes).map_err(CoreError::from)
    }

    pub(crate) fn stream(&mut self, request: RpcRequest) -> Result<Vec<Vec<u8>>, CoreError> {
        let request_bytes = encode_request(&request)?;
        let api = self.api;
        let instance = self.instance;
        let bytes = self.call_buffer(|ptr, cap, len| unsafe {
            (api.stream)(
                instance,
                request_bytes.as_ptr(),
                request_bytes.len(),
                ptr,
                cap,
                len,
            )
        })?;
        let result: Result<Vec<Vec<u8>>, RpcError> = bincode::deserialize(&bytes)?;
        result.map_err(core_error_from_rpc)
    }

    pub(crate) fn migrate_state(
        &mut self,
        from_schema: u32,
        to_schema: u32,
        snapshot: &[u8],
    ) -> Result<Vec<u8>, CoreError> {
        let api = self.api;
        let instance = self.instance;
        let bytes = self.call_buffer(|ptr, cap, len| unsafe {
            (api.migrate_state)(
                instance,
                from_schema,
                to_schema,
                snapshot.as_ptr(),
                snapshot.len(),
                ptr,
                cap,
                len,
            )
        })?;
        let result: Result<Vec<u8>, RpcError> = bincode::deserialize(&bytes)?;
        result.map_err(|error| {
            if error.code == "NOT_SUPPORTED" {
                CoreError::NotSupported(error.to_string())
            } else {
                CoreError::StateMigration(error.to_string())
            }
        })
    }

    fn call_buffer<F>(&mut self, mut call: F) -> Result<Vec<u8>, CoreError>
    where
        F: FnMut(*mut u8, usize, *mut usize) -> c_int,
    {
        // Plugin invocations may have side effects; do not replay them just
        // because the initial response buffer was too small. UI surface and
        // action responses can carry hundreds of KiB of inline media.
        let mut response = Vec::with_capacity(1024 * 1024);
        for _ in 0..8 {
            let mut response_len = 0usize;
            let status = call(
                response.as_mut_ptr(),
                response.capacity(),
                &mut response_len,
            );
            match status {
                STATUS_OK => {
                    if response_len > response.capacity() {
                        return Err(CoreError::Plugin("invalid response length".into()));
                    }
                    unsafe {
                        response.set_len(response_len);
                    }
                    return Ok(response);
                }
                STATUS_BUFFER_TOO_SMALL => {
                    let new_cap = response_len.max(response.capacity() * 2).max(4096);
                    response.reserve(new_cap.saturating_sub(response.len()));
                }
                STATUS_NOT_SUPPORTED => {
                    return Err(CoreError::NotSupported(
                        "plugin method not supported".into(),
                    ));
                }
                STATUS_NOT_FOUND => return Err(CoreError::NotFound("plugin response".into())),
                STATUS_CANCELLED => {
                    return Err(CoreError::Cancelled("plugin call cancelled".into()))
                }
                STATUS_TIMEOUT => return Err(CoreError::Timeout("plugin call timed out".into())),
                STATUS_PERMISSION_DENIED => {
                    return Err(CoreError::PermissionDenied {
                        caller: "plugin".into(),
                        service: "plugin".into(),
                    });
                }
                _ => {
                    return Err(CoreError::Plugin(format!(
                        "plugin invocation failed with status {status}"
                    )));
                }
            }
        }
        Err(CoreError::Plugin(
            "response buffer retry limit exceeded".into(),
        ))
    }

    pub(crate) fn health(&mut self) -> Result<(), CoreError> {
        let status = unsafe { (self.api.health)(self.instance) };
        if status == STATUS_OK {
            Ok(())
        } else {
            Err(CoreError::Plugin(format!("health check failed: {status}")))
        }
    }

    pub(crate) fn deactivate(&mut self) {
        if !self.instance.is_null() {
            unsafe {
                (self.api.deactivate)(self.instance);
            }
        }
    }

    pub(crate) fn destroy(&mut self) {
        if !self.instance.is_null() {
            unsafe {
                (self.api.destroy)(self.instance);
            }
            self.instance = std::ptr::null_mut();
        }
    }

    pub(crate) fn close(&mut self) -> Result<(), CoreError> {
        self.deactivate();
        self.destroy();
        self.library.take();
        Ok(())
    }
}

impl Drop for PluginInstance {
    fn drop(&mut self) {
        if !self.instance.is_null() {
            self.deactivate();
            self.destroy();
        }
        self.library.take();
    }
}

pub(crate) struct LoadedPlugin {
    pub(crate) instances: Vec<PluginInstance>,
    pub(crate) library: Arc<SharedLibrary>,
    pub(crate) info: LibraryInfo,
}

pub(crate) struct NativeLoader;

impl NativeLoader {
    pub(crate) fn load(
        path: &Path,
        spec: &PluginSpec,
        runtime: &Arc<Runtime>,
        config: &[u8],
        generation_id: u64,
    ) -> Result<LoadedPlugin, CoreError> {
        let library =
            unsafe { open_library(path) }.map_err(|error| CoreError::Load(error.to_string()))?;
        let entry: libloading::Symbol<'_, PluginEntryFn> = unsafe {
            library
                .get(PLUGIN_ENTRY_SYMBOL)
                .map_err(|error| CoreError::Load(error.to_string()))?
        };
        let api = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { entry() }))
            .map_err(|_| CoreError::Load("plugin entry panicked".into()))?;
        drop(entry);
        if api.abi_version != ABI_VERSION {
            return Err(CoreError::AbiMismatch(format!(
                "plugin ABI {} does not match host ABI {}",
                api.abi_version, ABI_VERSION
            )));
        }
        let info = validate_library(&library, path, spec)?;

        let shared = Arc::new(SharedLibrary {
            library: Mutex::new(Some(library)),
        });
        let count = spec.concurrency.max(1);
        let mut instances = Vec::with_capacity(count);
        for _ in 0..count {
            let host_ctx = Box::new(HostCallContext {
                runtime: Arc::downgrade(runtime),
                caller_id: spec.id.clone(),
                generation_id,
            });
            let host = host_api();
            let instance = unsafe {
                (api.create)(
                    &host,
                    host_ctx.as_ref() as *const HostCallContext as *mut c_void,
                    config.as_ptr(),
                    config.len(),
                )
            };
            if instance.is_null() {
                return Err(CoreError::Load(format!(
                    "plugin {} create returned null",
                    spec.id
                )));
            }
            instances.push(PluginInstance {
                library: Some(shared.clone()),
                api,
                instance,
                _host_ctx: host_ctx,
            });
        }
        Ok(LoadedPlugin {
            instances,
            library: shared,
            info,
        })
    }
}

pub fn inspect_library(
    path: &Path,
    expected: Option<&PluginSpec>,
) -> Result<LibraryInfo, CoreError> {
    let library =
        unsafe { open_library(path) }.map_err(|error| CoreError::Load(error.to_string()))?;
    let entry: libloading::Symbol<'_, PluginEntryFn> = unsafe {
        library
            .get(PLUGIN_ENTRY_SYMBOL)
            .map_err(|error| CoreError::Load(error.to_string()))?
    };
    let api = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { entry() }))
        .map_err(|_| CoreError::Load("plugin entry panicked".into()))?;
    drop(entry);
    if api.abi_version != ABI_VERSION {
        return Err(CoreError::AbiMismatch(format!(
            "plugin ABI {} does not match host ABI {}",
            api.abi_version, ABI_VERSION
        )));
    }
    let fallback = PluginSpec::new("", Vec::new());
    validate_library(&library, path, expected.unwrap_or(&fallback))
}

fn validate_library(
    library: &libloading::Library,
    path: &Path,
    spec: &PluginSpec,
) -> Result<LibraryInfo, CoreError> {
    let descriptor_fn: libloading::Symbol<'_, PluginDescriptorFn> = unsafe {
        library.get(PLUGIN_DESCRIPTOR_SYMBOL).map_err(|error| {
            CoreError::AbiMismatch(format!("missing plugin descriptor: {error}"))
        })?
    };
    let descriptor_ptr =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { descriptor_fn() }))
            .map_err(|_| CoreError::AbiMismatch("plugin descriptor panicked".into()))?;
    drop(descriptor_fn);
    if descriptor_ptr.is_null() {
        return Err(CoreError::AbiMismatch(
            "plugin descriptor pointer is null".into(),
        ));
    }
    let descriptor = unsafe { *descriptor_ptr };
    let computed_artifact =
        artifact_hash_hex(path).map_err(|error| CoreError::Load(error.to_string()))?;
    let info = validate_descriptor(&descriptor, &computed_artifact)?;
    if !spec.id.is_empty() && info.plugin_id != spec.id {
        return Err(CoreError::AbiMismatch(format!(
            "descriptor plugin id {} does not match expected {}",
            info.plugin_id, spec.id
        )));
    }
    if !spec.version.is_empty() && info.version != spec.version {
        return Err(CoreError::AbiMismatch(format!(
            "descriptor version {} does not match manifest version {}",
            info.version, spec.version
        )));
    }
    if spec.interface_hash != 0 && info.interface_hash != spec.interface_hash {
        return Err(CoreError::AbiMismatch(format!(
            "interface hash mismatch for {}: plugin=0x{:016x} manifest=0x{:016x}",
            spec.id, info.interface_hash, spec.interface_hash
        )));
    }
    if spec.state_schema != 0 && info.state_schema != spec.state_schema {
        return Err(CoreError::AbiMismatch(format!(
            "state schema mismatch for {}: plugin={} manifest={}",
            spec.id, info.state_schema, spec.state_schema
        )));
    }
    if info.capabilities & CAP_SYNC == 0 {
        return Err(CoreError::AbiMismatch(format!(
            "plugin {} does not advertise synchronous RPC capability",
            info.plugin_id
        )));
    }
    Ok(info)
}

fn validate_descriptor(
    descriptor: &PluginDescriptor,
    computed_artifact: &str,
) -> Result<LibraryInfo, CoreError> {
    if usize::try_from(descriptor.descriptor_size).unwrap_or(0)
        != std::mem::size_of::<PluginDescriptor>()
    {
        return Err(CoreError::AbiMismatch(format!(
            "descriptor size {} does not match host size {}",
            descriptor.descriptor_size,
            std::mem::size_of::<PluginDescriptor>()
        )));
    }
    if descriptor.abi_version != ABI_VERSION {
        return Err(CoreError::AbiMismatch(format!(
            "descriptor ABI {} does not match host ABI {}",
            descriptor.abi_version, ABI_VERSION
        )));
    }
    if descriptor.api_min > descriptor.api_max {
        return Err(CoreError::AbiMismatch(format!(
            "invalid API range {}..={}",
            descriptor.api_min, descriptor.api_max
        )));
    }
    if HOST_API_VERSION < descriptor.api_min || HOST_API_VERSION > descriptor.api_max {
        return Err(CoreError::AbiMismatch(format!(
            "host API {} outside plugin range {}..={}",
            HOST_API_VERSION, descriptor.api_min, descriptor.api_max
        )));
    }
    let plugin_id = descriptor_string(
        descriptor.plugin_id_ptr,
        descriptor.plugin_id_len,
        "plugin id",
    )?;
    let version = descriptor_string(descriptor.version_ptr, descriptor.version_len, "version")?;
    if plugin_id.is_empty() || version.is_empty() {
        return Err(CoreError::AbiMismatch(
            "descriptor plugin id/version must not be empty".into(),
        ));
    }
    if descriptor.artifact_hash.iter().any(|byte| *byte != 0) {
        let embedded = hex_encode(&descriptor.artifact_hash);
        if embedded != computed_artifact {
            return Err(CoreError::AbiMismatch(format!(
                "embedded artifact hash {embedded} does not match library hash {computed_artifact}"
            )));
        }
    }
    Ok(LibraryInfo {
        plugin_id,
        version,
        interface_hash: descriptor.interface_hash,
        state_schema: descriptor.state_schema_version,
        api_min: descriptor.api_min,
        api_max: descriptor.api_max,
        capabilities: descriptor.capabilities,
        artifact_hash: computed_artifact.to_string(),
        descriptor_size: descriptor.descriptor_size,
    })
}

fn descriptor_string(ptr: *const u8, len: usize, label: &str) -> Result<String, CoreError> {
    if len == 0 || len > 4096 {
        return Err(CoreError::AbiMismatch(format!(
            "invalid descriptor {label} length: {len}"
        )));
    }
    if ptr.is_null() {
        return Err(CoreError::AbiMismatch(format!(
            "descriptor {label} pointer is null"
        )));
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    std::str::from_utf8(bytes)
        .map(|value| value.to_string())
        .map_err(|_| CoreError::AbiMismatch(format!("descriptor {label} is not UTF-8")))
}

fn core_error_from_rpc(error: RpcError) -> CoreError {
    match error.code.as_str() {
        "NOT_SUPPORTED" => CoreError::NotSupported(error.message),
        "PERMISSION_DENIED" => CoreError::PermissionDenied {
            caller: "plugin".into(),
            service: error.message,
        },
        "NOT_FOUND" => CoreError::NotFound(error.message),
        "CANCELLED" => CoreError::Cancelled(error.message),
        "TIMEOUT" => CoreError::Timeout(error.message),
        _ => CoreError::Plugin(error.to_string()),
    }
}

pub fn plugin_library_path(target_dir: &Path, name: &str) -> PathBuf {
    target_dir.join(clevis_platform::fs::dynamic_library_filename(name))
}
