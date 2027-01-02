//! Out-of-process plugin worker for the plugin-bridge system plugin.
//!
//! The worker connects to the bridge endpoint, receives `WorkerCommand`
//! frames, loads native plugin cdylibs, and exposes a HostApi implementation
//! that tunnels every host operation back through `WorkerHostCall` frames.

use clevis_abi::{
    negotiate_host_api, HostApi, PluginApi, PluginDescriptor, PluginDescriptorFn, PluginEntryFn,
    ABI_VERSION, CAP_SYNC, HOST_API_VERSION, PLUGIN_DESCRIPTOR_SYMBOL, PLUGIN_ENTRY_SYMBOL,
    STATUS_BUFFER_TOO_SMALL, STATUS_CANCELLED, STATUS_ERROR, STATUS_NOT_FOUND,
    STATUS_NOT_SUPPORTED, STATUS_OK, STATUS_PERMISSION_DENIED, STATUS_TIMEOUT, STATUS_UNAVAILABLE,
};
use clevis_bridge_protocol::{
    read_frame, write_frame, BridgeHostCall, BridgeHostOp, BridgeHostResult, ClientMessage,
    RemotePluginSpec, ServerMessage, WorkerCommand, WorkerLoadReady, BRIDGE_PROTOCOL_VERSION,
};
use clevis_platform::library::{LibraryError, NativeLibrary};
use clevis_platform::local::LocalStream;
use clevis_rpc::{decode_request, RpcError, RpcRequest};
use libloading::Symbol;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::os::raw::c_int;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const WORKER_HOST_CALL_TIMEOUT: Duration = Duration::from_secs(30);

thread_local! {
    static CALLER_STACK: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

struct CallerGuard;

impl CallerGuard {
    fn push(caller_id: &str) -> Self {
        CALLER_STACK.with(|stack| stack.borrow_mut().push(caller_id.to_string()));
        Self
    }
}

impl Drop for CallerGuard {
    fn drop(&mut self) {
        CALLER_STACK.with(|stack| {
            let _ = stack.borrow_mut().pop();
        });
    }
}

fn current_caller() -> Option<String> {
    CALLER_STACK.with(|stack| stack.borrow().last().cloned())
}

struct TransportState {
    writer: LocalStream,
    pending: HashMap<u64, Sender<BridgeHostResult>>,
    closed: bool,
}

struct Transport {
    inner: Mutex<TransportState>,
    next_id: AtomicU64,
}

impl Transport {
    fn new(writer: LocalStream) -> Self {
        Self {
            inner: Mutex::new(TransportState {
                writer,
                pending: HashMap::new(),
                closed: false,
            }),
            next_id: AtomicU64::new(1),
        }
    }

    fn send(&self, message: ClientMessage) -> io::Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "bridge transport closed",
            ));
        }
        write_frame(&mut inner.writer, &message)
    }

    fn host_call(&self, call: BridgeHostCall) -> BridgeHostResult {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.closed {
                return BridgeHostResult::status(STATUS_UNAVAILABLE);
            }
            inner.pending.insert(id, tx);
            if let Err(error) = write_frame(
                &mut inner.writer,
                &ClientMessage::WorkerHostCall { id, call },
            ) {
                inner.pending.remove(&id);
                return BridgeHostResult::error(format!("send host call failed: {error}"));
            }
        }
        match rx.recv_timeout(WORKER_HOST_CALL_TIMEOUT) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending
                    .remove(&id);
                BridgeHostResult::status(STATUS_TIMEOUT)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                BridgeHostResult::status(STATUS_UNAVAILABLE)
            }
        }
    }

    fn complete_host_call(&self, id: u64, result: BridgeHostResult) {
        let tx = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .remove(&id);
        if let Some(tx) = tx {
            let _ = tx.send(result);
        }
    }

    fn fail_pending(&self) {
        let drained: Vec<Sender<BridgeHostResult>> = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.closed = true;
            inner.pending.drain().map(|(_, tx)| tx).collect()
        };
        for tx in drained {
            let _ = tx.send(BridgeHostResult::status(STATUS_UNAVAILABLE));
        }
    }
}

struct WorkerHostCtx {
    plugin_id: String,
    generation_id: u64,
    transport: Arc<Transport>,
    pending_stream_chunk: Mutex<Option<(u64, Vec<u8>)>>,
    pending_event: Mutex<Option<(u64, Vec<u8>)>>,
}

struct WorkerLibrary {
    _library: Mutex<NativeLibrary>,
}

// The library handle is only used while a plugin instance is alive; the slot
// mutex serializes access.
unsafe impl Send for WorkerLibrary {}
unsafe impl Sync for WorkerLibrary {}

struct WorkerInstance {
    api: PluginApi,
    instance: *mut c_void,
    _ctx: Box<WorkerHostCtx>,
    _library: Arc<WorkerLibrary>,
    /// Boxed so plugins that keep a `HostApi` pointer (rather than copying
    /// the table) still see a valid table after `create` returns.
    _host_api: Box<HostApi>,
}

unsafe impl Send for WorkerInstance {}

impl Drop for WorkerInstance {
    fn drop(&mut self) {
        if !self.instance.is_null() {
            unsafe {
                (self.api.deactivate)(self.instance);
                (self.api.destroy)(self.instance);
            }
            self.instance = std::ptr::null_mut();
        }
    }
}

struct PluginSlot {
    instance: Mutex<WorkerInstance>,
    capabilities: u64,
}

impl PluginSlot {
    fn with_instance<R>(
        &self,
        call: impl FnOnce(&mut WorkerInstance) -> Result<R, RpcError>,
    ) -> Result<R, RpcError> {
        let mut guard = self
            .instance
            .lock()
            .map_err(|_| RpcError::new("WORKER_STATE", "plugin slot mutex poisoned"))?;
        call(&mut guard)
    }
}

pub fn run(socket_path: &str, group_id: &str, worker_id: &str, token: &str) -> Result<(), String> {
    let mut stream = connect_with_retry(socket_path)?;
    write_frame(
        &mut stream,
        &ClientMessage::WorkerHello {
            protocol: BRIDGE_PROTOCOL_VERSION,
            group_id: group_id.to_string(),
            worker_id: worker_id.to_string(),
            pid: std::process::id(),
            token: token.to_string(),
        },
    )
    .map_err(|error| format!("send worker hello: {error}"))?;
    match read_frame::<ServerMessage>(&mut stream)
        .map_err(|error| format!("read bridge hello ack: {error}"))?
    {
        Some(ServerMessage::HelloAck { protocol }) if protocol == BRIDGE_PROTOCOL_VERSION => {}
        Some(ServerMessage::HelloAck { protocol }) => {
            return Err(format!(
                "bridge protocol {protocol} does not match worker {BRIDGE_PROTOCOL_VERSION}"
            ))
        }
        other => return Err(format!("unexpected bridge handshake reply: {other:?}")),
    }
    let writer = stream
        .try_clone()
        .map_err(|error| format!("clone bridge socket: {error}"))?;
    let transport = Arc::new(Transport::new(writer));
    let registry: Arc<Mutex<HashMap<String, Arc<PluginSlot>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let mut reader = stream;
    loop {
        match read_frame::<ServerMessage>(&mut reader) {
            Ok(Some(ServerMessage::WorkerCommand { id, command })) => {
                if matches!(command, WorkerCommand::Shutdown) {
                    let _ = transport.send(ClientMessage::WorkerReply {
                        id,
                        result: Ok(Vec::new()),
                    });
                    break;
                }
                let transport = transport.clone();
                let registry = registry.clone();
                thread::Builder::new()
                    .name(format!("plugin-bridge-worker-cmd-{id}"))
                    .spawn(move || {
                        let result = execute_command(&transport, &registry, command);
                        let _ = transport.send(ClientMessage::WorkerReply { id, result });
                    })
                    .map_err(|error| format!("spawn worker command thread: {error}"))?;
            }
            Ok(Some(ServerMessage::HostCallResponse { id, result })) => {
                transport.complete_host_call(id, result);
            }
            Ok(Some(ServerMessage::HelloAck { .. })) => {}
            Ok(Some(ServerMessage::HostResponse { .. })) => {}
            Ok(None) => break,
            Err(error) => {
                eprintln!("plugin-bridge worker: bridge read failed: {error}");
                break;
            }
        }
    }
    transport.fail_pending();
    Ok(())
}

fn connect_with_retry(socket_path: &str) -> Result<LocalStream, String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match LocalStream::connect(Path::new(socket_path)) {
            Ok(stream) => return Ok(stream),
            Err(error) if Instant::now() < deadline => {
                let _ = error;
                thread::sleep(Duration::from_millis(20));
            }
            Err(error) => return Err(format!("connect bridge socket {socket_path}: {error}")),
        }
    }
}

fn execute_command(
    transport: &Arc<Transport>,
    registry: &Arc<Mutex<HashMap<String, Arc<PluginSlot>>>>,
    command: WorkerCommand,
) -> Result<Vec<u8>, RpcError> {
    match command {
        WorkerCommand::Load { spec } => {
            let slot = load_plugin(transport, &spec)?;
            let capabilities = slot.capabilities;
            let old = registry
                .lock()
                .map_err(|_| RpcError::new("WORKER_STATE", "registry poisoned"))?
                .insert(spec.plugin_id.clone(), Arc::new(slot));
            drop(old);
            bincode::serialize(&WorkerLoadReady { capabilities })
                .map_err(|error| RpcError::new("ENCODE", error.to_string()))
        }
        WorkerCommand::Unload { plugin_id } => {
            let old = registry
                .lock()
                .map_err(|_| RpcError::new("WORKER_STATE", "registry poisoned"))?
                .remove(&plugin_id);
            drop(old);
            Ok(Vec::new())
        }
        WorkerCommand::Invoke {
            plugin_id,
            caller_id,
            request,
        } => {
            let slot = lookup_slot(registry, &plugin_id)?;
            let _caller = CallerGuard::push(&caller_id);
            slot.with_instance(|instance| instance.invoke(&request))
        }
        WorkerCommand::Stream {
            plugin_id,
            caller_id,
            request,
        } => {
            let slot = lookup_slot(registry, &plugin_id)?;
            let _caller = CallerGuard::push(&caller_id);
            slot.with_instance(|instance| instance.stream(&request))
        }
        WorkerCommand::Health { plugin_id } => {
            let slot = lookup_slot(registry, &plugin_id)?;
            slot.with_instance(|instance| {
                let status = unsafe { (instance.api.health)(instance.instance) };
                if status == STATUS_OK {
                    Ok(Vec::new())
                } else {
                    Err(RpcError::new(
                        "HEALTH_FAILED",
                        format!("worker plugin health check failed: {status}"),
                    ))
                }
            })
        }
        WorkerCommand::MigrateState {
            plugin_id,
            from_schema,
            to_schema,
            snapshot,
        } => {
            let slot = lookup_slot(registry, &plugin_id)?;
            slot.with_instance(|instance| instance.migrate_state(from_schema, to_schema, &snapshot))
        }
        WorkerCommand::Shutdown => Ok(Vec::new()),
    }
}

fn lookup_slot(
    registry: &Arc<Mutex<HashMap<String, Arc<PluginSlot>>>>,
    plugin_id: &str,
) -> Result<Arc<PluginSlot>, RpcError> {
    registry
        .lock()
        .map_err(|_| RpcError::new("WORKER_STATE", "registry poisoned"))?
        .get(plugin_id)
        .cloned()
        .ok_or_else(|| {
            RpcError::new(
                "NOT_FOUND",
                format!("plugin {plugin_id} is not loaded in this worker"),
            )
        })
}

fn load_plugin(
    transport: &Arc<Transport>,
    spec: &RemotePluginSpec,
) -> Result<PluginSlot, RpcError> {
    // The platform loader verifies the artifact hash and loads exactly the
    // bytes that were hashed (Linux `/proc/self/fd` inode, Windows private
    // verified copy + `LoadLibraryExW`).
    let library = NativeLibrary::load_verified(Path::new(&spec.library_path), &spec.artifact_hash)
        .map_err(|error| match error {
            LibraryError::Io(error) => RpcError::new(
                "LOAD_ERROR",
                format!("open plugin library {}: {error}", spec.library_path),
            ),
            LibraryError::HashMismatch { actual } => RpcError::new(
                "ABI_MISMATCH",
                format!(
                    "artifact hash mismatch for {}: worker computed {actual}, expected {}",
                    spec.plugin_id, spec.artifact_hash
                ),
            ),
            LibraryError::Load(message) => RpcError::new(
                "LOAD_ERROR",
                format!("open plugin library {}: {message}", spec.library_path),
            ),
        })?;
    let (api, descriptor) = unsafe {
        let entry: Symbol<PluginEntryFn> =
            library
                .library()
                .get(PLUGIN_ENTRY_SYMBOL)
                .map_err(|error| {
                    RpcError::new("ABI_MISMATCH", format!("missing entry symbol: {error}"))
                })?;
        let api = entry();
        let descriptor_fn: Symbol<PluginDescriptorFn> = library
            .library()
            .get(PLUGIN_DESCRIPTOR_SYMBOL)
            .map_err(|error| {
                RpcError::new(
                    "ABI_MISMATCH",
                    format!("missing descriptor symbol: {error}"),
                )
            })?;
        let descriptor_ptr = descriptor_fn();
        if descriptor_ptr.is_null() {
            return Err(RpcError::new(
                "ABI_MISMATCH",
                "plugin descriptor pointer is null",
            ));
        }
        (api, *descriptor_ptr)
    };
    if api.abi_version != ABI_VERSION {
        return Err(RpcError::new(
            "ABI_MISMATCH",
            format!(
                "plugin ABI {} does not match worker ABI {ABI_VERSION}",
                api.abi_version
            ),
        ));
    }
    validate_descriptor(&descriptor, spec)?;
    let capabilities = descriptor.capabilities;
    let shared_library = Arc::new(WorkerLibrary {
        _library: Mutex::new(library),
    });
    let host_ctx = Box::new(WorkerHostCtx {
        plugin_id: spec.plugin_id.clone(),
        generation_id: spec.generation_id,
        transport: transport.clone(),
        pending_stream_chunk: Mutex::new(None),
        pending_event: Mutex::new(None),
    });
    let host = Box::new(worker_host_api());
    let instance = unsafe {
        (api.create)(
            host.as_ref(),
            host_ctx.as_ref() as *const WorkerHostCtx as *mut c_void,
            spec.config.as_ptr(),
            spec.config.len(),
        )
    };
    if instance.is_null() {
        return Err(RpcError::new(
            "LOAD_ERROR",
            format!("plugin {} create returned null", spec.plugin_id),
        ));
    }
    let wrapped = WorkerInstance {
        api,
        instance,
        _ctx: host_ctx,
        _library: shared_library,
        _host_api: host,
    };
    Ok(PluginSlot {
        instance: Mutex::new(wrapped),
        capabilities,
    })
}

fn validate_descriptor(
    descriptor: &PluginDescriptor,
    spec: &RemotePluginSpec,
) -> Result<(), RpcError> {
    if descriptor.descriptor_size as usize != std::mem::size_of::<PluginDescriptor>() {
        return Err(RpcError::new(
            "ABI_MISMATCH",
            format!("descriptor size {} mismatch", descriptor.descriptor_size),
        ));
    }
    if descriptor.abi_version != ABI_VERSION {
        return Err(RpcError::new(
            "ABI_MISMATCH",
            format!(
                "descriptor ABI {} does not match worker ABI {ABI_VERSION}",
                descriptor.abi_version
            ),
        ));
    }
    if negotiate_host_api(descriptor.api_min, descriptor.api_max).is_none() {
        return Err(RpcError::new(
            "ABI_MISMATCH",
            format!(
                "worker supports only HostApi v{HOST_API_VERSION} (api_min=api_max={HOST_API_VERSION}); plugin range {}..={} is unsupported, rebuild with the v11 SDK",
                descriptor.api_min, descriptor.api_max
            ),
        ));
    }
    let plugin_id = descriptor_string(descriptor.plugin_id_ptr, descriptor.plugin_id_len)?;
    let version = descriptor_string(descriptor.version_ptr, descriptor.version_len)?;
    if plugin_id != spec.plugin_id {
        return Err(RpcError::new(
            "ABI_MISMATCH",
            format!(
                "descriptor plugin id {plugin_id} does not match {}",
                spec.plugin_id
            ),
        ));
    }
    if !spec.version.is_empty() && version != spec.version {
        return Err(RpcError::new(
            "ABI_MISMATCH",
            format!(
                "descriptor version {version} does not match manifest {}",
                spec.version
            ),
        ));
    }
    if descriptor.interface_hash != spec.interface_hash {
        return Err(RpcError::new(
            "ABI_MISMATCH",
            format!(
                "interface hash mismatch for {}: plugin=0x{:016x} manifest=0x{:016x}",
                spec.plugin_id, descriptor.interface_hash, spec.interface_hash
            ),
        ));
    }
    if spec.state_schema != 0 && descriptor.state_schema_version != spec.state_schema {
        return Err(RpcError::new(
            "ABI_MISMATCH",
            format!(
                "state schema mismatch for {}: plugin={} manifest={}",
                spec.plugin_id, descriptor.state_schema_version, spec.state_schema
            ),
        ));
    }
    if descriptor.capabilities & CAP_SYNC == 0 {
        return Err(RpcError::new(
            "ABI_MISMATCH",
            format!("plugin {} does not advertise CAP_SYNC", spec.plugin_id),
        ));
    }
    Ok(())
}

fn descriptor_string(ptr: *const u8, len: usize) -> Result<String, RpcError> {
    if len == 0 || len > 4096 || ptr.is_null() {
        return Err(RpcError::new("ABI_MISMATCH", "invalid descriptor string"));
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    std::str::from_utf8(bytes)
        .map(str::to_string)
        .map_err(|_| RpcError::new("ABI_MISMATCH", "descriptor string is not UTF-8"))
}

impl WorkerInstance {
    fn call_buffer<F>(&mut self, mut call: F) -> Result<Vec<u8>, RpcError>
    where
        F: FnMut(*mut u8, usize, *mut usize) -> c_int,
    {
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
                        return Err(RpcError::new("WORKER_PROTOCOL", "invalid response length"));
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
                    return Err(RpcError::new(
                        "NOT_SUPPORTED",
                        "plugin method not supported",
                    ))
                }
                STATUS_NOT_FOUND => return Err(RpcError::new("NOT_FOUND", "plugin response")),
                STATUS_CANCELLED => {
                    return Err(RpcError::new("CANCELLED", "plugin call cancelled"))
                }
                STATUS_TIMEOUT => return Err(RpcError::new("TIMEOUT", "plugin call timed out")),
                STATUS_PERMISSION_DENIED => {
                    return Err(RpcError::new(
                        "PERMISSION_DENIED",
                        "plugin permission denied",
                    ))
                }
                other => {
                    return Err(RpcError::new(
                        "PLUGIN_ERROR",
                        format!("plugin call failed with status {other}"),
                    ))
                }
            }
        }
        Err(RpcError::new(
            "BUFFER_LIMIT",
            "plugin response buffer retry limit exceeded",
        ))
    }

    fn invoke(&mut self, request: &RpcRequest) -> Result<Vec<u8>, RpcError> {
        let bytes = clevis_rpc::encode_request(request)
            .map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
        let api = self.api;
        let instance = self.instance;
        self.call_buffer(|ptr, cap, len| unsafe {
            (api.invoke)(instance, bytes.as_ptr(), bytes.len(), ptr, cap, len)
        })
    }

    fn stream(&mut self, request: &RpcRequest) -> Result<Vec<u8>, RpcError> {
        let bytes = clevis_rpc::encode_request(request)
            .map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
        let api = self.api;
        let instance = self.instance;
        let payload = self.call_buffer(|ptr, cap, len| unsafe {
            (api.stream)(instance, bytes.as_ptr(), bytes.len(), ptr, cap, len)
        })?;
        let result: Result<Vec<Vec<u8>>, RpcError> = bincode::deserialize(&payload)
            .map_err(|error| RpcError::new("DECODE", error.to_string()))?;
        let chunks = result?;
        bincode::serialize(&chunks).map_err(|error| RpcError::new("ENCODE", error.to_string()))
    }

    fn migrate_state(
        &mut self,
        from_schema: u32,
        to_schema: u32,
        snapshot: &[u8],
    ) -> Result<Vec<u8>, RpcError> {
        let api = self.api;
        let instance = self.instance;
        let payload = self.call_buffer(|ptr, cap, len| unsafe {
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
        let result: Result<Vec<u8>, RpcError> = bincode::deserialize(&payload)
            .map_err(|error| RpcError::new("DECODE", error.to_string()))?;
        result
    }
}

fn worker_host_api() -> HostApi {
    HostApi {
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
        event_publish: host_event_publish,
        event_subscribe: host_event_subscribe,
        event_poll: host_event_poll,
        event_unsubscribe: host_event_unsubscribe,
        shm_create: host_shm_create,
        shm_map: host_shm_map,
        shm_unmap: host_shm_unmap,
        invoke_async: host_invoke_async,
        task_await: host_task_await,
        task_status: host_task_status,
        task_cancel: host_task_cancel,
        invoke_stream: host_invoke_stream,
        stream_next: host_stream_next,
        stream_cancel: host_stream_cancel,
        caller_id: host_caller_id,
        caller_mount: host_caller_mount,
        interfaces_list: host_interfaces_list,
        gateway_invoke: host_gateway_invoke,
        gateway_audit: host_gateway_audit,
        vkernel_id: host_vkernel_id,
        kernel_data_call: host_kernel_data_call,
        kernel_service_call: host_kernel_service_call,
        bridge_call: host_bridge_call,
    }
}

fn ctx_plugin_id(host_ctx: *mut c_void) -> Option<(String, Arc<Transport>)> {
    if host_ctx.is_null() {
        return None;
    }
    let ctx = unsafe { &*(host_ctx as *const WorkerHostCtx) };
    Some((ctx.plugin_id.clone(), ctx.transport.clone()))
}

fn call_host_with_call_id(
    host_ctx: *mut c_void,
    op: BridgeHostOp,
    call_id: Option<u64>,
) -> BridgeHostResult {
    if host_ctx.is_null() {
        return BridgeHostResult::error("null worker host context");
    }
    let ctx = unsafe { &*(host_ctx as *const WorkerHostCtx) };
    let call = BridgeHostCall {
        plugin_id: ctx.plugin_id.clone(),
        generation_id: ctx.generation_id,
        worker_epoch: 0,
        call_id: call_id.unwrap_or(0),
        op,
    };
    ctx.transport.host_call(call)
}

fn call_host(host_ctx: *mut c_void, op: BridgeHostOp) -> BridgeHostResult {
    call_host_with_call_id(host_ctx, op, None)
}

unsafe fn input_bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if len == 0 || ptr.is_null() {
        &[]
    } else {
        std::slice::from_raw_parts(ptr, len)
    }
}

unsafe fn write_payload(ptr: *mut u8, cap: usize, len_out: *mut usize, payload: &[u8]) -> c_int {
    if len_out.is_null() {
        return STATUS_ERROR;
    }
    *len_out = payload.len();
    if payload.len() > cap {
        return STATUS_BUFFER_TOO_SMALL;
    }
    if !ptr.is_null() && !payload.is_empty() {
        std::ptr::copy_nonoverlapping(payload.as_ptr(), ptr, payload.len());
    }
    STATUS_OK
}

fn write_result(result: &BridgeHostResult, ptr: *mut u8, cap: usize, len_out: *mut usize) -> c_int {
    if result.status != STATUS_OK {
        unsafe {
            if !len_out.is_null() {
                *len_out = 0;
            }
        }
        return result.status;
    }
    unsafe { write_payload(ptr, cap, len_out, &result.payload) }
}

fn decode_request_bytes(ptr: *const u8, len: usize) -> Result<RpcRequest, c_int> {
    let bytes = unsafe { input_bytes(ptr, len) };
    decode_request(bytes).map_err(|_| STATUS_ERROR)
}

fn decode_u64(payload: &[u8]) -> Result<u64, c_int> {
    if payload.len() != 8 {
        return Err(STATUS_ERROR);
    }
    let mut raw = [0u8; 8];
    raw.copy_from_slice(payload);
    Ok(u64::from_le_bytes(raw))
}

fn decode_u32(payload: &[u8]) -> Result<u32, c_int> {
    if payload.len() != 4 {
        return Err(STATUS_ERROR);
    }
    let mut raw = [0u8; 4];
    raw.copy_from_slice(payload);
    Ok(u32::from_le_bytes(raw))
}

unsafe extern "C" fn host_invoke(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    let request = match decode_request_bytes(request_ptr, request_len) {
        Ok(request) => request,
        Err(status) => return status,
    };
    // Keep one logical call id across SDK buffer-size retries so the host
    // cache deduplicates side-effecting invokes instead of executing twice.
    let logical_call_id = (1u64 << 63) | request.id;
    let result = call_host_with_call_id(
        host_ctx,
        BridgeHostOp::Invoke(request),
        Some(logical_call_id),
    );
    write_result(&result, response_ptr, response_cap, response_len)
}

unsafe extern "C" fn host_reload(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    let _ = input_bytes(request_ptr, request_len);
    let result = call_host(host_ctx, BridgeHostOp::Reload);
    write_result(&result, response_ptr, response_cap, response_len)
}

unsafe extern "C" fn host_status(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    let result = call_host(host_ctx, BridgeHostOp::Status);
    write_result(&result, response_ptr, response_cap, response_len)
}

unsafe extern "C" fn host_state_get(
    host_ctx: *mut c_void,
    key_ptr: *const u8,
    key_len: usize,
    value_ptr: *mut u8,
    value_cap: usize,
    value_len: *mut usize,
) -> c_int {
    let key = input_bytes(key_ptr, key_len).to_vec();
    let result = call_host(host_ctx, BridgeHostOp::StateGet { key });
    write_result(&result, value_ptr, value_cap, value_len)
}

unsafe extern "C" fn host_state_set(
    host_ctx: *mut c_void,
    key_ptr: *const u8,
    key_len: usize,
    value_ptr: *const u8,
    value_len: usize,
) -> c_int {
    let key = input_bytes(key_ptr, key_len).to_vec();
    let value = input_bytes(value_ptr, value_len).to_vec();
    call_host(host_ctx, BridgeHostOp::StateSet { key, value }).status
}

unsafe extern "C" fn host_state_delete(
    host_ctx: *mut c_void,
    key_ptr: *const u8,
    key_len: usize,
) -> c_int {
    let key = input_bytes(key_ptr, key_len).to_vec();
    call_host(host_ctx, BridgeHostOp::StateDelete { key }).status
}

unsafe extern "C" fn host_grant(
    _host_ctx: *mut c_void,
    _request_ptr: *const u8,
    _request_len: usize,
    _response_ptr: *mut u8,
    _response_cap: usize,
    _response_len: *mut usize,
) -> c_int {
    STATUS_PERMISSION_DENIED
}

unsafe extern "C" fn host_revoke(
    _host_ctx: *mut c_void,
    _request_ptr: *const u8,
    _request_len: usize,
    _response_ptr: *mut u8,
    _response_cap: usize,
    _response_len: *mut usize,
) -> c_int {
    STATUS_PERMISSION_DENIED
}

unsafe extern "C" fn host_permissions(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    let result = call_host(host_ctx, BridgeHostOp::Permissions);
    write_result(&result, response_ptr, response_cap, response_len)
}

unsafe extern "C" fn host_plugin_mounts(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    let result = call_host(host_ctx, BridgeHostOp::PluginMounts);
    write_result(&result, response_ptr, response_cap, response_len)
}

unsafe extern "C" fn host_event_publish(
    host_ctx: *mut c_void,
    topic_ptr: *const u8,
    topic_len: usize,
    payload_ptr: *const u8,
    payload_len: usize,
) -> c_int {
    let topic = match std::str::from_utf8(input_bytes(topic_ptr, topic_len)) {
        Ok(topic) => topic.to_string(),
        Err(_) => return STATUS_ERROR,
    };
    let payload = input_bytes(payload_ptr, payload_len).to_vec();
    call_host(host_ctx, BridgeHostOp::EventPublish { topic, payload }).status
}

unsafe extern "C" fn host_event_subscribe(
    host_ctx: *mut c_void,
    topic_ptr: *const u8,
    topic_len: usize,
    subscription_id: *mut u64,
) -> c_int {
    if subscription_id.is_null() {
        return STATUS_ERROR;
    }
    let topic = match std::str::from_utf8(input_bytes(topic_ptr, topic_len)) {
        Ok(topic) => topic.to_string(),
        Err(_) => return STATUS_ERROR,
    };
    let result = call_host(host_ctx, BridgeHostOp::EventSubscribe { topic });
    if result.status != STATUS_OK {
        return result.status;
    }
    match decode_u64(&result.payload) {
        Ok(id) => {
            *subscription_id = id;
            STATUS_OK
        }
        Err(status) => status,
    }
}

unsafe extern "C" fn host_event_poll(
    host_ctx: *mut c_void,
    subscription_id: u64,
    timeout_ms: u64,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let ctx = &*(host_ctx as *const WorkerHostCtx);
    {
        let mut pending = ctx.pending_event.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((pending_id, payload)) = pending.as_ref() {
            if *pending_id == subscription_id {
                let status = write_payload(response_ptr, response_cap, response_len, payload);
                if status == STATUS_OK || status != STATUS_BUFFER_TOO_SMALL {
                    *pending = None;
                }
                return status;
            }
            *pending = None;
        }
    }
    let result = call_host(
        host_ctx,
        BridgeHostOp::EventPoll {
            subscription_id,
            timeout_ms,
        },
    );
    if result.status != STATUS_OK {
        return result.status;
    }
    *ctx.pending_event.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((subscription_id, result.payload.clone()));
    let status = write_payload(response_ptr, response_cap, response_len, &result.payload);
    if status != STATUS_BUFFER_TOO_SMALL {
        *ctx.pending_event.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    status
}

unsafe extern "C" fn host_event_unsubscribe(host_ctx: *mut c_void, subscription_id: u64) -> c_int {
    call_host(host_ctx, BridgeHostOp::EventUnsubscribe { subscription_id }).status
}

unsafe extern "C" fn host_shm_create(
    _host_ctx: *mut c_void,
    _size: usize,
    _region_id: *mut u64,
) -> c_int {
    STATUS_NOT_SUPPORTED
}

unsafe extern "C" fn host_shm_map(
    _host_ctx: *mut c_void,
    _region_id: u64,
    _ptr_out: *mut *mut u8,
    _len_out: *mut usize,
) -> c_int {
    STATUS_NOT_SUPPORTED
}

unsafe extern "C" fn host_shm_unmap(_host_ctx: *mut c_void, _region_id: u64) -> c_int {
    STATUS_NOT_SUPPORTED
}

unsafe extern "C" fn host_invoke_async(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    task_id_out: *mut u64,
) -> c_int {
    if task_id_out.is_null() {
        return STATUS_ERROR;
    }
    let request = match decode_request_bytes(request_ptr, request_len) {
        Ok(request) => request,
        Err(status) => return status,
    };
    let result = call_host(host_ctx, BridgeHostOp::InvokeAsync(request));
    if result.status != STATUS_OK {
        return result.status;
    }
    match decode_u64(&result.payload) {
        Ok(id) => {
            *task_id_out = id;
            STATUS_OK
        }
        Err(status) => status,
    }
}

unsafe extern "C" fn host_task_await(
    host_ctx: *mut c_void,
    task_id: u64,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    let result = call_host(host_ctx, BridgeHostOp::TaskAwait { task_id });
    write_result(&result, response_ptr, response_cap, response_len)
}

unsafe extern "C" fn host_task_status(
    host_ctx: *mut c_void,
    task_id: u64,
    state_out: *mut u32,
) -> c_int {
    if state_out.is_null() {
        return STATUS_ERROR;
    }
    let result = call_host(host_ctx, BridgeHostOp::TaskStatus { task_id });
    if result.status != STATUS_OK {
        return result.status;
    }
    match decode_u32(&result.payload) {
        Ok(state) => {
            *state_out = state;
            STATUS_OK
        }
        Err(status) => status,
    }
}

unsafe extern "C" fn host_task_cancel(host_ctx: *mut c_void, task_id: u64) -> c_int {
    call_host(host_ctx, BridgeHostOp::TaskCancel { task_id }).status
}

unsafe extern "C" fn host_invoke_stream(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    stream_id_out: *mut u64,
) -> c_int {
    if stream_id_out.is_null() {
        return STATUS_ERROR;
    }
    let request = match decode_request_bytes(request_ptr, request_len) {
        Ok(request) => request,
        Err(status) => return status,
    };
    let result = call_host(host_ctx, BridgeHostOp::OpenStream(request));
    if result.status != STATUS_OK {
        return result.status;
    }
    match decode_u64(&result.payload) {
        Ok(id) => {
            *stream_id_out = id;
            STATUS_OK
        }
        Err(status) => status,
    }
}

unsafe extern "C" fn host_stream_next(
    host_ctx: *mut c_void,
    stream_id: u64,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let ctx = &*(host_ctx as *const WorkerHostCtx);
    {
        let mut pending = ctx
            .pending_stream_chunk
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((pending_id, payload)) = pending.as_ref() {
            if *pending_id == stream_id {
                let status = write_payload(response_ptr, response_cap, response_len, payload);
                if status != STATUS_BUFFER_TOO_SMALL {
                    *pending = None;
                }
                return status;
            }
            *pending = None;
        }
    }
    let result = call_host(host_ctx, BridgeHostOp::StreamNext { stream_id });
    if result.status != STATUS_OK {
        return result.status;
    }
    *ctx.pending_stream_chunk
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some((stream_id, result.payload.clone()));
    let status = write_payload(response_ptr, response_cap, response_len, &result.payload);
    if status != STATUS_BUFFER_TOO_SMALL {
        *ctx.pending_stream_chunk
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }
    status
}

unsafe extern "C" fn host_stream_cancel(host_ctx: *mut c_void, stream_id: u64) -> c_int {
    call_host(host_ctx, BridgeHostOp::StreamCancel { stream_id }).status
}

unsafe extern "C" fn host_caller_id(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    let Some((plugin_id, _)) = ctx_plugin_id(host_ctx) else {
        return STATUS_ERROR;
    };
    let caller = current_caller().unwrap_or(plugin_id);
    write_payload(response_ptr, response_cap, response_len, caller.as_bytes())
}

unsafe extern "C" fn host_caller_mount(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    let Some((plugin_id, _)) = ctx_plugin_id(host_ctx) else {
        return STATUS_ERROR;
    };
    let caller_id = current_caller().unwrap_or(plugin_id);
    let result = call_host(host_ctx, BridgeHostOp::CallerMount { caller_id });
    write_result(&result, response_ptr, response_cap, response_len)
}

unsafe extern "C" fn host_interfaces_list(
    _host_ctx: *mut c_void,
    _response_ptr: *mut u8,
    _response_cap: usize,
    _response_len: *mut usize,
) -> c_int {
    STATUS_NOT_SUPPORTED
}

unsafe extern "C" fn host_gateway_invoke(
    _host_ctx: *mut c_void,
    _request_ptr: *const u8,
    _request_len: usize,
    _response_ptr: *mut u8,
    _response_cap: usize,
    _response_len: *mut usize,
) -> c_int {
    STATUS_NOT_SUPPORTED
}

unsafe extern "C" fn host_gateway_audit(
    _host_ctx: *mut c_void,
    _request_ptr: *const u8,
    _request_len: usize,
    _response_ptr: *mut u8,
    _response_cap: usize,
    _response_len: *mut usize,
) -> c_int {
    STATUS_NOT_SUPPORTED
}

// v-kernel data/kernel-public callbacks are host-runtime concepts; a worker
// process only proxies the generic HostApi operations over the bridge, so
// these merged v11 tail callbacks are explicitly unsupported inside workers.
unsafe extern "C" fn host_vkernel_id(
    _host_ctx: *mut c_void,
    _response_ptr: *mut u8,
    _response_cap: usize,
    _response_len: *mut usize,
) -> c_int {
    STATUS_NOT_SUPPORTED
}

unsafe extern "C" fn host_kernel_data_call(
    _host_ctx: *mut c_void,
    _request_ptr: *const u8,
    _request_len: usize,
    _response_ptr: *mut u8,
    _response_cap: usize,
    _response_len: *mut usize,
) -> c_int {
    STATUS_NOT_SUPPORTED
}

unsafe extern "C" fn host_kernel_service_call(
    _host_ctx: *mut c_void,
    _service_ptr: *const u8,
    _service_len: usize,
    _method_ptr: *const u8,
    _method_len: usize,
    _payload_ptr: *const u8,
    _payload_len: usize,
    _response_ptr: *mut u8,
    _response_cap: usize,
    _response_len: *mut usize,
) -> c_int {
    STATUS_NOT_SUPPORTED
}

// bridge_call is only callable by the host-controlled plugin-bridge system
// plugin inside clevis-host; worker-hosted plugins must use the proxied
// generic callbacks, never the bridge entry point directly.
unsafe extern "C" fn host_bridge_call(
    _host_ctx: *mut c_void,
    _request_ptr: *const u8,
    _request_len: usize,
    _response_ptr: *mut u8,
    _response_cap: usize,
    _response_len: *mut usize,
) -> c_int {
    STATUS_PERMISSION_DENIED
}

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_platform::local::LocalListener;

    fn connected_stream_pair() -> (LocalStream, LocalStream) {
        static NEXT_PAIR: AtomicU64 = AtomicU64::new(1);
        let unique = NEXT_PAIR.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir()
            .join(format!(
                "clevis-worker-test-{}-{unique}-{nanos}",
                std::process::id()
            ))
            .join("endpoint.sock");
        let listener = LocalListener::bind(&path).unwrap();
        let connect_path = path.clone();
        let client = thread::spawn(move || LocalStream::connect(&connect_path).unwrap());
        let server = listener.accept().unwrap();
        let client = client.join().unwrap();
        (client, server)
    }

    #[test]
    fn write_payload_reports_buffer_too_small_without_copying() {
        let mut small = [0u8; 2];
        let mut len = 0usize;
        let status = unsafe { write_payload(small.as_mut_ptr(), small.len(), &mut len, b"hello") };
        assert_eq!(status, STATUS_BUFFER_TOO_SMALL);
        assert_eq!(len, 5);
        assert_eq!(&small, &[0, 0]);
        let mut exact = [0u8; 5];
        let status = unsafe { write_payload(exact.as_mut_ptr(), exact.len(), &mut len, b"hello") };
        assert_eq!(status, STATUS_OK);
        assert_eq!(&exact, b"hello");
    }

    #[test]
    fn transport_disconnect_wakens_pending_host_call() {
        let (client, server) = connected_stream_pair();
        let transport = Arc::new(Transport::new(client));
        let caller = transport.clone();
        let call = || BridgeHostCall {
            plugin_id: "probe".into(),
            generation_id: 1,
            worker_epoch: 1,
            call_id: 1,
            op: BridgeHostOp::WorkerEpoch,
        };
        let thread = thread::spawn(move || caller.host_call(call()));
        loop {
            let pending = transport
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending
                .len();
            if pending > 0 {
                break;
            }
            thread::yield_now();
        }
        drop(server);
        transport.fail_pending();
        let result = thread.join().unwrap();
        assert_eq!(result.status, STATUS_UNAVAILABLE);
        assert_eq!(transport.host_call(call()).status, STATUS_UNAVAILABLE);
    }

    #[test]
    fn caller_guard_pops_in_lifo_order() {
        assert!(current_caller().is_none());
        {
            let _outer = CallerGuard::push("cli");
            assert_eq!(current_caller().as_deref(), Some("cli"));
            {
                let _inner = CallerGuard::push("plugin-a");
                assert_eq!(current_caller().as_deref(), Some("plugin-a"));
            }
            assert_eq!(current_caller().as_deref(), Some("cli"));
        }
        assert!(current_caller().is_none());
    }
}
