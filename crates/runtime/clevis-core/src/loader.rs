use clevis_abi::{
    HostApi, PluginApi, PluginEntryFn, ABI_VERSION, PLUGIN_ENTRY_SYMBOL, STATUS_BUFFER_TOO_SMALL,
    STATUS_ERROR, STATUS_NOT_FOUND, STATUS_OK, STATUS_PERMISSION_DENIED, STATUS_UNAVAILABLE,
};
use clevis_rpc::{
    decode_request, decode_response, encode_request, encode_response, PermissionRequest,
    ReloadRequest, RpcError, RpcRequest, RpcResponse,
};
use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::runtime::{HostCallContext, Runtime};
use crate::{CoreError, PluginSpec};

pub(crate) struct PluginInstance {
    library: Option<Library>,
    api: PluginApi,
    instance: *mut c_void,
    _host_ctx: Box<HostCallContext>,
}

unsafe impl Send for PluginInstance {}

impl PluginInstance {
    pub(crate) fn invoke(&mut self, request: RpcRequest) -> Result<RpcResponse, CoreError> {
        let request_bytes = encode_request(&request)?;
        let mut response_bytes = Vec::with_capacity(4096);

        for _ in 0..4 {
            let mut response_len = 0usize;
            let status = unsafe {
                (self.api.invoke)(
                    self.instance,
                    request_bytes.as_ptr(),
                    request_bytes.len(),
                    response_bytes.as_mut_ptr(),
                    response_bytes.capacity(),
                    &mut response_len,
                )
            };
            match status {
                STATUS_OK => {
                    if response_len > response_bytes.capacity() {
                        return Err(CoreError::Plugin("invalid response length".into()));
                    }
                    unsafe {
                        response_bytes.set_len(response_len);
                    }
                    return decode_response(&response_bytes).map_err(CoreError::from);
                }
                STATUS_BUFFER_TOO_SMALL => {
                    let new_cap = response_len.max(response_bytes.capacity() * 2).max(4096);
                    response_bytes.reserve(new_cap.saturating_sub(response_bytes.len()));
                }
                STATUS_PERMISSION_DENIED => {
                    return Err(CoreError::PermissionDenied {
                        caller: "plugin".into(),
                        service: request.service.clone(),
                    });
                }
                STATUS_NOT_FOUND => return Err(CoreError::NotFound(request.service.clone())),
                _ => {
                    return Err(CoreError::Plugin(format!("plugin invoke failed: {status}")));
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
        if let Some(library) = self.library.take() {
            library
                .close()
                .map_err(|e| CoreError::Load(format!("dlclose failed: {e}")))?;
        }
        Ok(())
    }
}

impl Drop for PluginInstance {
    fn drop(&mut self) {
        self.deactivate();
        self.destroy();
    }
}

pub(crate) struct NativeLoader;

impl NativeLoader {
    pub(crate) fn load(
        path: &Path,
        spec: &PluginSpec,
        runtime: &Arc<Runtime>,
        config: &[u8],
    ) -> Result<PluginInstance, CoreError> {
        let library = unsafe { Library::open(Some(path), RTLD_LOCAL | RTLD_NOW) }
            .map_err(|e| CoreError::Load(e.to_string()))?;
        let entry: libloading::os::unix::Symbol<PluginEntryFn> = unsafe {
            library
                .get(PLUGIN_ENTRY_SYMBOL)
                .map_err(|e| CoreError::Load(e.to_string()))?
        };
        let api = unsafe { entry() };
        if api.abi_version != ABI_VERSION {
            return Err(CoreError::AbiMismatch(format!(
                "plugin={} host={}",
                api.abi_version, ABI_VERSION
            )));
        }

        let host_api = HostApi {
            abi_version: ABI_VERSION,
            invoke: host_invoke,
            reload: host_reload,
            status: host_status,
            state_get: host_state_get,
            state_set: host_state_set,
            state_delete: host_state_delete,
            grant: host_grant,
            revoke: host_revoke,
            permissions: host_permissions,
            plugin_mounts: host_plugin_mounts,
        };
        let host_ctx = Box::new(HostCallContext {
            runtime: Arc::downgrade(runtime),
            caller_id: spec.id.clone(),
        });
        let instance = unsafe {
            (api.create)(
                &host_api,
                host_ctx.as_ref() as *const HostCallContext as *mut c_void,
                config.as_ptr(),
                config.len(),
            )
        };
        if instance.is_null() {
            return Err(CoreError::Load("plugin create returned null".into()));
        }
        Ok(PluginInstance {
            library: Some(library),
            api,
            instance,
            _host_ctx: host_ctx,
        })
    }
}

unsafe extern "C" fn host_invoke(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> i32 {
    if host_ctx.is_null() || request_ptr.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let request_id = unsafe {
        decode_request(std::slice::from_raw_parts(request_ptr, request_len))
            .map(|request| request.id)
            .unwrap_or(0)
    };
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = ctx
            .runtime
            .upgrade()
            .ok_or_else(|| CoreError::Plugin("runtime dropped".into()))?;
        let request_bytes = unsafe { std::slice::from_raw_parts(request_ptr, request_len) };
        let request = decode_request(request_bytes)?;
        let response = runtime.invoke(&ctx.caller_id, request)?;
        encode_response(&response).map_err(CoreError::from)
    });

    let encoded = match result {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(err)) => {
            let response = RpcResponse {
                version: clevis_rpc::RPC_VERSION,
                id: request_id,
                ok: false,
                payload: Vec::new(),
                error: Some(rpc_error_from_core(&err)),
            };
            encode_response(&response).unwrap_or_default()
        }
        Err(_) => {
            let response = RpcResponse {
                version: clevis_rpc::RPC_VERSION,
                id: request_id,
                ok: false,
                payload: Vec::new(),
                error: Some(RpcError::new("PANIC", "host rpc panicked")),
            };
            encode_response(&response).unwrap_or_default()
        }
    };
    write_bytes(response_ptr, response_cap, response_len, &encoded)
}

unsafe extern "C" fn host_reload(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> i32 {
    if host_ctx.is_null() || request_ptr.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = ctx
            .runtime
            .upgrade()
            .ok_or_else(|| CoreError::Plugin("runtime dropped".into()))?;
        if !runtime.allows(&ctx.caller_id, "/system/cli/reload") {
            return Err(CoreError::PermissionDenied {
                caller: ctx.caller_id.clone(),
                service: "/system/cli/reload".into(),
            });
        }
        let request_bytes = unsafe { std::slice::from_raw_parts(request_ptr, request_len) };
        let request: ReloadRequest = bincode::deserialize(request_bytes)?;
        let report = runtime.reload_plugin(request)?;
        bincode::serialize(&report).map_err(CoreError::from)
    });
    match result {
        Ok(Ok(bytes)) => write_bytes(response_ptr, response_cap, response_len, &bytes),
        Ok(Err(error)) => {
            eprintln!("host reload failed: {error}");
            STATUS_ERROR
        }
        Err(_) => STATUS_ERROR,
    }
}

unsafe extern "C" fn host_status(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> i32 {
    if host_ctx.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = ctx
            .runtime
            .upgrade()
            .ok_or_else(|| CoreError::Plugin("runtime dropped".into()))?;
        if !runtime.allows(&ctx.caller_id, "/system/cli/status") {
            return Err(CoreError::PermissionDenied {
                caller: ctx.caller_id.clone(),
                service: "/system/cli/status".into(),
            });
        }
        let status = runtime.status()?;
        bincode::serialize(&status).map_err(CoreError::from)
    });
    match result {
        Ok(Ok(bytes)) => write_bytes(response_ptr, response_cap, response_len, &bytes),
        Ok(Err(error)) => {
            eprintln!("host status failed: {error}");
            STATUS_ERROR
        }
        Err(_) => STATUS_ERROR,
    }
}

fn system_grant_allowed(plugin_id: &str, service: &str) -> bool {
    if !service.starts_with("/system/") {
        return true;
    }
    matches!(plugin_id, "host" | "cli" | "cli-control")
}

fn status_for_core_error(error: &CoreError) -> i32 {
    match error {
        CoreError::PermissionDenied { .. } | CoreError::Policy(_) => STATUS_PERMISSION_DENIED,
        CoreError::NotFound(_) => STATUS_NOT_FOUND,
        _ => STATUS_ERROR,
    }
}

unsafe extern "C" fn host_grant(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> i32 {
    if host_ctx.is_null() || request_ptr.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = ctx
            .runtime
            .upgrade()
            .ok_or_else(|| CoreError::Plugin("runtime dropped".into()))?;
        if !runtime.allows(&ctx.caller_id, "/system/cli/grant") {
            return Err(CoreError::PermissionDenied {
                caller: ctx.caller_id.clone(),
                service: "/system/cli/grant".into(),
            });
        }
        let request_bytes = unsafe { std::slice::from_raw_parts(request_ptr, request_len) };
        let request: PermissionRequest = bincode::deserialize(request_bytes)?;
        if !system_grant_allowed(&request.plugin_id, &request.service) {
            return Err(CoreError::Policy(format!(
                "system service {} cannot be granted to {}",
                request.service, request.plugin_id
            )));
        }
        runtime.grant(request.plugin_id, request.service);
        Ok(Vec::new())
    });
    match result {
        Ok(Ok(bytes)) => write_bytes(response_ptr, response_cap, response_len, &bytes),
        Ok(Err(error)) => {
            eprintln!("host grant failed: {error}");
            status_for_core_error(&error)
        }
        Err(_) => STATUS_ERROR,
    }
}

unsafe extern "C" fn host_revoke(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> i32 {
    if host_ctx.is_null() || request_ptr.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = ctx
            .runtime
            .upgrade()
            .ok_or_else(|| CoreError::Plugin("runtime dropped".into()))?;
        if !runtime.allows(&ctx.caller_id, "/system/cli/revoke") {
            return Err(CoreError::PermissionDenied {
                caller: ctx.caller_id.clone(),
                service: "/system/cli/revoke".into(),
            });
        }
        let request_bytes = unsafe { std::slice::from_raw_parts(request_ptr, request_len) };
        let request: PermissionRequest = bincode::deserialize(request_bytes)?;
        let removed = runtime.revoke(&request.plugin_id, &request.service);
        bincode::serialize(&removed).map_err(CoreError::from)
    });
    match result {
        Ok(Ok(bytes)) => write_bytes(response_ptr, response_cap, response_len, &bytes),
        Ok(Err(error)) => {
            eprintln!("host revoke failed: {error}");
            status_for_core_error(&error)
        }
        Err(_) => STATUS_ERROR,
    }
}

unsafe extern "C" fn host_permissions(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> i32 {
    if host_ctx.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = ctx
            .runtime
            .upgrade()
            .ok_or_else(|| CoreError::Plugin("runtime dropped".into()))?;
        if !runtime.allows(&ctx.caller_id, "/system/cli/snapshot")
            && !runtime.allows(&ctx.caller_id, "/system/cli/status")
        {
            return Err(CoreError::PermissionDenied {
                caller: ctx.caller_id.clone(),
                service: "/system/cli/snapshot".into(),
            });
        }
        let permissions = runtime.permissions();
        bincode::serialize(&permissions).map_err(CoreError::from)
    });
    match result {
        Ok(Ok(bytes)) => write_bytes(response_ptr, response_cap, response_len, &bytes),
        Ok(Err(error)) => {
            eprintln!("host permissions failed: {error}");
            status_for_core_error(&error)
        }
        Err(_) => STATUS_ERROR,
    }
}

unsafe extern "C" fn host_plugin_mounts(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> i32 {
    if host_ctx.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = ctx
            .runtime
            .upgrade()
            .ok_or_else(|| CoreError::Plugin("runtime dropped".into()))?;
        if !runtime.allows(&ctx.caller_id, "/system/cli/snapshot")
            && !runtime.allows(&ctx.caller_id, "/system/cli/status")
        {
            return Err(CoreError::PermissionDenied {
                caller: ctx.caller_id.clone(),
                service: "/system/cli/snapshot".into(),
            });
        }
        let mounts = runtime.plugin_mounts();
        bincode::serialize(&mounts).map_err(CoreError::from)
    });
    match result {
        Ok(Ok(bytes)) => write_bytes(response_ptr, response_cap, response_len, &bytes),
        Ok(Err(error)) => {
            eprintln!("host plugin_mounts failed: {error}");
            status_for_core_error(&error)
        }
        Err(_) => STATUS_ERROR,
    }
}

fn state_key(plugin_id: &str, key: &[u8]) -> Vec<u8> {
    let mut full = Vec::with_capacity(7 + plugin_id.len() + key.len());
    full.extend_from_slice(b"state\0");
    full.extend_from_slice(plugin_id.as_bytes());
    full.push(0);
    full.extend_from_slice(key);
    full
}

pub(crate) fn config_key(plugin_id: &str) -> Vec<u8> {
    let mut full = Vec::with_capacity(8 + plugin_id.len());
    full.extend_from_slice(b"config\0");
    full.extend_from_slice(plugin_id.as_bytes());
    full
}

unsafe extern "C" fn host_state_get(
    host_ctx: *mut c_void,
    key_ptr: *const u8,
    key_len: usize,
    value_ptr: *mut u8,
    value_cap: usize,
    value_len: *mut usize,
) -> i32 {
    if host_ctx.is_null() || value_len.is_null() || (key_len > 0 && key_ptr.is_null()) {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let Some(runtime) = ctx.runtime.upgrade() else {
            return STATUS_ERROR;
        };
        let Some(store) = runtime.state_store.as_ref() else {
            return STATUS_UNAVAILABLE;
        };
        let key = if key_len == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(key_ptr, key_len) }
        };
        if key.is_empty() {
            return STATUS_ERROR;
        }
        let full_key = state_key(&ctx.caller_id, key);
        match store.get(&full_key) {
            Ok(Some(bytes)) => unsafe { write_bytes(value_ptr, value_cap, value_len, &bytes) },
            Ok(None) => {
                unsafe {
                    *value_len = 0;
                }
                STATUS_NOT_FOUND
            }
            Err(error) => {
                eprintln!("host state_get failed: {error}");
                STATUS_ERROR
            }
        }
    });
    result.unwrap_or(STATUS_ERROR)
}

unsafe extern "C" fn host_state_set(
    host_ctx: *mut c_void,
    key_ptr: *const u8,
    key_len: usize,
    value_ptr: *const u8,
    value_len: usize,
) -> i32 {
    if host_ctx.is_null()
        || (key_len > 0 && key_ptr.is_null())
        || (value_len > 0 && value_ptr.is_null())
    {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let Some(runtime) = ctx.runtime.upgrade() else {
            return STATUS_ERROR;
        };
        let Some(store) = runtime.state_store.as_ref() else {
            return STATUS_UNAVAILABLE;
        };
        let key = if key_len == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(key_ptr, key_len) }
        };
        if key.is_empty() {
            return STATUS_ERROR;
        }
        let value = if value_len == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(value_ptr, value_len) }
        };
        let full_key = state_key(&ctx.caller_id, key);
        match store.set(&full_key, value) {
            Ok(()) => STATUS_OK,
            Err(error) => {
                eprintln!("host state_set failed: {error}");
                STATUS_ERROR
            }
        }
    });
    result.unwrap_or(STATUS_ERROR)
}

unsafe extern "C" fn host_state_delete(
    host_ctx: *mut c_void,
    key_ptr: *const u8,
    key_len: usize,
) -> i32 {
    if host_ctx.is_null() || (key_len > 0 && key_ptr.is_null()) {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let Some(runtime) = ctx.runtime.upgrade() else {
            return STATUS_ERROR;
        };
        let Some(store) = runtime.state_store.as_ref() else {
            return STATUS_UNAVAILABLE;
        };
        let key = if key_len == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(key_ptr, key_len) }
        };
        if key.is_empty() {
            return STATUS_ERROR;
        }
        let full_key = state_key(&ctx.caller_id, key);
        match store.delete(&full_key) {
            Ok(true) => STATUS_OK,
            Ok(false) => STATUS_NOT_FOUND,
            Err(error) => {
                eprintln!("host state_delete failed: {error}");
                STATUS_ERROR
            }
        }
    });
    result.unwrap_or(STATUS_ERROR)
}

unsafe fn write_bytes(
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
    bytes: &[u8],
) -> i32 {
    if bytes.len() > response_cap {
        *response_len = bytes.len();
        return STATUS_BUFFER_TOO_SMALL;
    }
    if !response_ptr.is_null() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), response_ptr, bytes.len());
    }
    *response_len = bytes.len();
    STATUS_OK
}

fn rpc_error_from_core(error: &CoreError) -> RpcError {
    match error {
        CoreError::PermissionDenied { .. } => RpcError::new("PERMISSION_DENIED", error.to_string()),
        CoreError::NotFound(_) => RpcError::new("NOT_FOUND", error.to_string()),
        CoreError::GenerationRetired(_) => RpcError::new("GENERATION_RETIRED", error.to_string()),
        _ => RpcError::new("CORE_ERROR", error.to_string()),
    }
}

pub fn plugin_library_path(target_dir: &Path, name: &str) -> PathBuf {
    target_dir.join(format!("lib{name}.so"))
}
