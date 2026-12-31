//! System plugin that owns worker groups for out-of-process plugin execution.
//!
//! The plugin listens on a local byte-stream endpoint shared by two kinds of
//! peers:
//! - the host `BridgeClient` (control, policy, health, proxied RPC calls),
//! - plugin-owned worker processes (load/invoke/stream commands and HostApi
//!   callbacks tunneled back through the host `bridge_call` ABI).
//!
//! The transport, peer authentication, worker process supervision and token
//! entropy come from `clevis-platform` (`local`, `process`, `random`), so the
//! same bridge logic runs on Unix (Unix-domain socket, `SO_PEERCRED`, process
//! groups) and Windows (DACL-private named pipe, peer PID/SID, Job Objects).
//!
//! Policies and their epoch are persisted through `HostContext::state_*`; no
//! extra NexusDB tables are created.

#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_abi::{HostApi, CAP_SYNC, STATUS_PERMISSION_DENIED};
use clevis_bridge_protocol::{
    read_frame, write_frame, BridgeHostCall, BridgeHostOp, BridgeHostResult, BridgeStatus,
    ClientMessage, ExecutionPolicy, ExecutionTarget, GroupInfo, HostRequest, RemotePluginSpec,
    RemoteReady, ServerMessage, WorkerCommand, WorkerLoadReady, BRIDGE_CONTROL_SERVICE,
    BRIDGE_PROTOCOL_VERSION,
};
use clevis_platform::local::{LocalListener, LocalStream};
use clevis_platform::process::{spawn_detached, ManagedChild};
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{decode_response, RpcError, RpcRequest, RPC_VERSION};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{c_void, OsString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const POLICY_STATE_KEY: &str = "policy";
const EPOCH_STATE_KEY: &str = "epoch";

#[derive(Debug, Default, Deserialize)]
struct Config {
    #[serde(default, alias = "socket_path")]
    socket: Option<String>,
    #[serde(default)]
    token: Option<String>,
    #[serde(default = "default_restart_delay_ms")]
    restart_delay_ms: u64,
    #[serde(default = "default_ready_timeout_ms")]
    ready_timeout_ms: u64,
    #[serde(default = "default_request_timeout_ms")]
    request_timeout_ms: u64,
}

fn default_restart_delay_ms() -> u64 {
    100
}

fn default_ready_timeout_ms() -> u64 {
    5_000
}

fn default_request_timeout_ms() -> u64 {
    30_000
}

#[derive(Clone)]
struct WorkerLaunch {
    program: PathBuf,
    prefix_args: Vec<OsString>,
}

impl WorkerLaunch {
    fn for_current_process() -> Result<Self, RpcError> {
        let program = std::env::current_exe().map_err(|error| {
            RpcError::new(
                "BRIDGE_INIT",
                format!("resolve current host executable for worker process: {error}"),
            )
        })?;
        let library = clevis_platform::library::current_module_path(crate::worker_process_anchor())
            .ok_or_else(|| {
                RpcError::new(
                    "BRIDGE_INIT",
                    "resolve plugin-bridge library path for worker process",
                )
            })?;
        Ok(Self {
            program,
            prefix_args: vec![OsString::from("plugin-process"), library.into_os_string()],
        })
    }

    fn command_args(&self, group_id: &str, socket: &std::path::Path, token: &str) -> Vec<OsString> {
        let mut args = self.prefix_args.clone();
        args.push(OsString::from("--socket"));
        args.push(socket.as_os_str().to_os_string());
        args.push(OsString::from("--group"));
        args.push(OsString::from(group_id));
        args.push(OsString::from("--token"));
        args.push(OsString::from(token));
        args
    }

    fn display(&self) -> String {
        let mut parts = vec![self.program.to_string_lossy().into_owned()];
        parts.extend(
            self.prefix_args
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned()),
        );
        parts.join(" ")
    }
}

#[derive(Clone)]
struct SharedHost {
    api: HostApi,
    ctx: *mut c_void,
    next_call_id: Arc<AtomicU64>,
}

unsafe impl Send for SharedHost {}
unsafe impl Sync for SharedHost {}

impl SharedHost {
    fn host(&self) -> HostContext {
        HostContext::new(self.api, self.ctx)
    }

    fn bridge_call(&self, mut call: BridgeHostCall) -> BridgeHostResult {
        if call.call_id == 0 {
            call.call_id = self.next_call_id.fetch_add(1, Ordering::Relaxed).max(1);
        }
        let bytes = match bincode::serialize(&call) {
            Ok(bytes) => bytes,
            Err(error) => return BridgeHostResult::error(format!("encode host call: {error}")),
        };
        match self.host().bridge_call(&bytes) {
            Ok(payload) => {
                bincode::deserialize::<BridgeHostResult>(&payload).unwrap_or_else(|error| {
                    BridgeHostResult::error(format!("decode bridge host result: {error}"))
                })
            }
            Err(error) => BridgeHostResult::error(format!("bridge host call failed: {error}")),
        }
    }
}

type PendingReply = Sender<Result<Vec<u8>, RpcError>>;

struct WorkerState {
    writer: LocalStream,
    pending: HashMap<u64, PendingReply>,
    alive: bool,
}

struct WorkerHandle {
    conn_id: u64,
    pid: u32,
    epoch: AtomicU64,
    state: Mutex<WorkerState>,
    next_id: AtomicU64,
    timeout: Duration,
}

impl WorkerHandle {
    fn new(conn_id: u64, pid: u32, writer: LocalStream, timeout: Duration) -> Self {
        Self {
            conn_id,
            pid,
            epoch: AtomicU64::new(0),
            state: Mutex::new(WorkerState {
                writer,
                pending: HashMap::new(),
                alive: true,
            }),
            next_id: AtomicU64::new(1),
            timeout,
        }
    }

    fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    fn set_epoch(&self, epoch: u64) {
        self.epoch.store(epoch, Ordering::Release);
    }

    fn is_alive(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).alive
    }

    fn call(&self, command: WorkerCommand) -> Result<Vec<u8>, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::channel();
        let write_error = {
            let mut state = self
                .state
                .lock()
                .map_err(|_| RpcError::new("BRIDGE_STATE", "worker state lock poisoned"))?;
            if !state.alive {
                return Err(worker_unavailable("worker connection closed"));
            }
            state.pending.insert(id, tx);
            match write_frame(
                &mut state.writer,
                &ServerMessage::WorkerCommand { id, command },
            ) {
                Ok(()) => None,
                Err(error) => {
                    state.pending.remove(&id);
                    Some(error)
                }
            }
        };
        if let Some(error) = write_error {
            self.fail_pending("worker command write failed");
            return Err(worker_unavailable(format!("write worker command: {error}")));
        }
        match rx.recv_timeout(self.timeout) {
            Ok(result) => result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending
                    .remove(&id);
                Err(RpcError::new(
                    "TIMEOUT",
                    format!(
                        "worker command timed out after {}ms",
                        self.timeout.as_millis()
                    ),
                ))
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Err(worker_unavailable("worker disconnected"))
            }
        }
    }

    fn complete(&self, id: u64, result: Result<Vec<u8>, RpcError>) {
        let tx = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .remove(&id);
        if let Some(tx) = tx {
            let _ = tx.send(result);
        }
    }

    fn fail_pending(&self, message: &str) {
        let drained: Vec<PendingReply> = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.alive = false;
            state.pending.drain().map(|(_, tx)| tx).collect()
        };
        for tx in drained {
            let _ = tx.send(Err(worker_unavailable(message)));
        }
    }

    fn send_server(&self, message: ServerMessage) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "worker state lock poisoned".to_string())?;
        if !state.alive {
            return Err("worker connection closed".into());
        }
        write_frame(&mut state.writer, &message).map_err(|error| error.to_string())
    }
}

fn worker_unavailable(message: impl AsRef<str>) -> RpcError {
    RpcError::new("WORKER_UNAVAILABLE", message.as_ref().to_string())
}

fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// True when the connected peer is the expected process and runs under the
/// same user account as the host (uid on Unix, token SID on Windows).
fn peer_matches(stream: &LocalStream, expected_pid: Option<u32>) -> bool {
    match stream.peer_credentials() {
        Ok(credentials) => {
            credentials.same_user
                && expected_pid
                    .map(|pid| credentials.pid == Some(pid))
                    .unwrap_or(true)
        }
        Err(_) => false,
    }
}

fn random_token() -> Result<String, String> {
    clevis_platform::random::token_hex(32)
        .map_err(|error| format!("generate worker token: {error}"))
}

struct Group {
    id: String,
    inner: Mutex<GroupInner>,
    cond: Condvar,
    restart_lock: Mutex<()>,
    socket_path: PathBuf,
    worker: WorkerLaunch,
    restart_delay: Duration,
    ready_timeout: Duration,
}

struct GroupInner {
    status: String,
    worker: Option<Arc<WorkerHandle>>,
    child: Option<ManagedChild>,
    worker_token: Option<String>,
    worker_epoch: u64,
    desired: HashMap<String, RemotePluginSpec>,
    desired_order: Vec<String>,
    restarts: u64,
    worker_generation: u64,
    requests: u64,
    failures: u64,
    last_error: Option<String>,
    started_at_ms: u64,
    manual_stop: bool,
    shutting_down: bool,
}

impl Group {
    fn new(
        id: String,
        socket_path: PathBuf,
        worker: WorkerLaunch,
        restart_delay: Duration,
        ready_timeout: Duration,
    ) -> Self {
        Self {
            id,
            inner: Mutex::new(GroupInner {
                status: "stopped".into(),
                worker: None,
                child: None,
                worker_token: None,
                worker_epoch: 0,
                desired: HashMap::new(),
                desired_order: Vec::new(),
                restarts: 0,
                worker_generation: 0,
                requests: 0,
                failures: 0,
                last_error: None,
                started_at_ms: 0,
                manual_stop: false,
                shutting_down: false,
            }),
            cond: Condvar::new(),
            restart_lock: Mutex::new(()),
            socket_path,
            worker,
            restart_delay,
            ready_timeout,
        }
    }

    fn info(&self) -> GroupInfo {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let plugins = inner
            .desired_order
            .iter()
            .filter(|id| inner.desired.contains_key(*id))
            .cloned()
            .collect();
        GroupInfo {
            group_id: self.id.clone(),
            state: inner.status.clone(),
            pid: inner.worker.as_ref().map(|worker| worker.pid),
            worker_generation: inner.worker_generation,
            restarts: inner.restarts,
            plugins,
            requests: inner.requests,
            failures: inner.failures,
            last_error: inner.last_error.clone(),
            started_at_ms: inner.started_at_ms,
        }
    }

    fn desired(&self, plugin_id: &str, generation_id: u64) -> Result<RemotePluginSpec, RpcError> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(spec) = inner.desired.get(plugin_id) else {
            return Err(RpcError::new(
                "NOT_FOUND",
                format!("remote plugin {plugin_id} is not registered"),
            ));
        };
        if spec.generation_id != generation_id {
            return Err(RpcError::new(
                "GENERATION_RETIRED",
                format!(
                    "remote plugin {plugin_id} generation {} does not match requested {generation_id}",
                    spec.generation_id
                ),
            ));
        }
        Ok(spec.clone())
    }

    fn desired_specs(&self) -> Vec<RemotePluginSpec> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .desired_order
            .iter()
            .filter_map(|id| inner.desired.get(id).cloned())
            .collect()
    }

    fn live_worker_info(&self) -> Option<(u32, u64)> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.status != "running" {
            return None;
        }
        let worker = inner.worker.as_ref()?;
        if !worker.is_alive() {
            return None;
        }
        Some((worker.pid, worker.epoch()))
    }

    fn insert_desired(&self, spec: RemotePluginSpec) -> Option<RemotePluginSpec> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.manual_stop = false;
        let plugin_id = spec.plugin_id.clone();
        if !inner.desired.contains_key(&plugin_id) {
            inner.desired_order.push(plugin_id.clone());
        }
        inner.desired.insert(plugin_id, spec)
    }

    fn remove_desired(&self, plugin_id: &str, generation_id: u64) -> Option<RemotePluginSpec> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let matches = inner
            .desired
            .get(plugin_id)
            .map(|spec| spec.generation_id == generation_id)
            .unwrap_or(false);
        if matches {
            inner.desired_order.retain(|id| id != plugin_id);
            inner.desired.remove(plugin_id)
        } else {
            None
        }
    }

    fn record_success(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.requests = inner.requests.saturating_add(1);
        inner.last_error = None;
    }

    fn record_failure(&self, message: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.requests = inner.requests.saturating_add(1);
        inner.failures = inner.failures.saturating_add(1);
        inner.last_error = Some(message.to_string());
    }

    fn set_error(&self, message: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.last_error = Some(message.to_string());
    }

    fn is_manual_stop(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .manual_stop
    }

    fn validate_worker(&self, stream: &LocalStream, pid: u32, token: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(expected_token) = inner.worker_token.as_deref() else {
            return false;
        };
        if expected_token.is_empty() || !constant_time_eq(expected_token, token) {
            return false;
        }
        let expected_pid = inner.child.as_ref().map(|child| child.id());
        if expected_pid != Some(pid) {
            return false;
        }
        drop(inner);
        peer_matches(stream, Some(pid))
    }

    fn on_connected(&self, worker: Arc<WorkerHandle>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.worker_epoch = inner.worker_epoch.saturating_add(1);
        let epoch = inner.worker_epoch;
        worker.set_epoch(epoch);
        inner.worker = Some(worker);
        inner.status = "running".into();
        inner.worker_generation = inner.worker_generation.saturating_add(1);
        if inner.worker_generation > 1 {
            inner.restarts = inner.restarts.saturating_add(1);
        }
        inner.started_at_ms = now_ms();
        inner.last_error = None;
        inner.manual_stop = false;
        self.cond.notify_all();
    }

    fn mark_failed(&self, message: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.status = "failed".into();
        inner.last_error = Some(message.to_string());
        self.cond.notify_all();
    }

    fn ensure_running(
        self: &Arc<Self>,
        state: &Arc<PluginState>,
    ) -> Result<Arc<WorkerHandle>, RpcError> {
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.status == "running" {
                if let Some(worker) = &inner.worker {
                    if worker.is_alive() {
                        return Ok(worker.clone());
                    }
                }
            }
            if inner.manual_stop {
                return Err(RpcError::new(
                    "GROUP_STOPPED",
                    format!("group {} is stopped", self.id),
                ));
            }
            if inner.shutting_down || state.shutdown.load(Ordering::Acquire) {
                return Err(worker_unavailable("bridge is shutting down"));
            }
        }
        let _restart_guard = self
            .restart_lock
            .lock()
            .map_err(|_| RpcError::new("BRIDGE_STATE", "group restart lock poisoned"))?;
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.status == "running" {
                if let Some(worker) = &inner.worker {
                    if worker.is_alive() {
                        return Ok(worker.clone());
                    }
                }
            }
            if inner.manual_stop {
                return Err(RpcError::new(
                    "GROUP_STOPPED",
                    format!("group {} is stopped", self.id),
                ));
            }
            if inner.shutting_down || state.shutdown.load(Ordering::Acquire) {
                return Err(worker_unavailable("bridge is shutting down"));
            }
        }
        let worker_token = random_token().map_err(|error| RpcError::new("BRIDGE_INIT", error))?;
        let args = self
            .worker
            .command_args(&self.id, &self.socket_path, &worker_token);
        let child = spawn_detached(&self.worker.program, &args);
        let child = match child {
            Ok(child) => child,
            Err(error) => {
                let message = format!(
                    "spawn worker {} for group {}: {error}",
                    self.worker.display(),
                    self.id
                );
                self.mark_failed(&message);
                return Err(worker_unavailable(&message));
            }
        };
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut old) = inner.child.take() {
                let _ = old.kill();
                let _ = old.wait();
            }
            inner.child = Some(child);
            inner.worker_token = Some(worker_token);
            inner.worker = None;
            inner.status = "starting".into();
            inner.last_error = None;
            self.cond.notify_all();
        }
        let deadline = Instant::now() + self.ready_timeout;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(worker) = &inner.worker {
                if worker.is_alive() {
                    break;
                }
            }
            if inner.manual_stop || inner.shutting_down || state.shutdown.load(Ordering::Acquire) {
                return Err(RpcError::new(
                    "GROUP_STOPPED",
                    format!("group {} stopped while starting", self.id),
                ));
            }
            if let Some(child) = inner.child.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    let message = format!(
                        "worker for group {} exited before connecting: {status}",
                        self.id
                    );
                    inner.worker_token = None;
                    inner.status = "failed".into();
                    inner.last_error = Some(message.clone());
                    self.cond.notify_all();
                    return Err(worker_unavailable(&message));
                }
            }
            let now = Instant::now();
            if now >= deadline {
                let message = format!(
                    "worker for group {} did not connect within {}ms",
                    self.id,
                    self.ready_timeout.as_millis()
                );
                inner.worker_token = None;
                inner.status = "failed".into();
                inner.last_error = Some(message.clone());
                if let Some(mut child) = inner.child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                self.cond.notify_all();
                return Err(worker_unavailable(&message));
            }
            let (guard, _) = self
                .cond
                .wait_timeout(inner, deadline.saturating_duration_since(now))
                .unwrap_or_else(|e| e.into_inner());
            inner = guard;
        }
        let worker = inner
            .worker
            .clone()
            .ok_or_else(|| worker_unavailable("worker missing after startup"))?;
        let specs = inner
            .desired_order
            .iter()
            .filter_map(|id| inner.desired.get(id).cloned())
            .collect::<Vec<_>>();
        drop(inner);
        for spec in &specs {
            let plugin_id = spec.plugin_id.clone();
            if let Err(error) = worker.call(WorkerCommand::Load { spec: spec.clone() }) {
                let message = format!("reload remote plugin {plugin_id} after restart: {error}");
                self.mark_failed(&message);
                let (_, child) = self.kill_current("replay failed");
                Self::wait_child(child);
                return Err(worker_unavailable(&message));
            }
        }
        if !specs.is_empty() {
            notify_host_epoch(state, &specs, worker.epoch());
        }
        Ok(worker)
    }

    fn on_worker_gone(self: &Arc<Self>, state: &Arc<PluginState>, conn_id: u64) {
        let (restart, specs, cleanup_epoch);
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let current = inner
                .worker
                .as_ref()
                .map(|worker| worker.conn_id == conn_id)
                .unwrap_or(false);
            if !current {
                return;
            }
            if let Some(worker) = inner.worker.take() {
                worker.fail_pending("worker disconnected");
            }
            if let Some(mut child) = inner.child.take() {
                let _ = child.wait();
            }
            inner.worker_token = None;
            inner.worker_epoch = inner.worker_epoch.saturating_add(1);
            cleanup_epoch = inner.worker_epoch;
            specs = inner
                .desired_order
                .iter()
                .filter_map(|id| inner.desired.get(id).cloned())
                .collect::<Vec<_>>();
            if inner.manual_stop
                || inner.shutting_down
                || state.shutdown.load(Ordering::Acquire)
                || specs.is_empty()
            {
                inner.status = "stopped".into();
                self.cond.notify_all();
                restart = false;
            } else {
                inner.status = "restarting".into();
                self.cond.notify_all();
                restart = true;
            }
        }
        if !specs.is_empty() {
            notify_host_epoch(state, &specs, cleanup_epoch);
        }
        if restart {
            let group = self.clone();
            let spawn_state = state.clone();
            let track_state = state.clone();
            let spawned = thread::Builder::new()
                .name(format!("clevis-bridge-restart-{}", self.id))
                .spawn(move || {
                    for _ in 0..8 {
                        if spawn_state.shutdown.load(Ordering::Acquire) || group.is_manual_stop() {
                            break;
                        }
                        let mut waited = Duration::ZERO;
                        while waited < group.restart_delay {
                            if spawn_state.shutdown.load(Ordering::Acquire)
                                || group.is_manual_stop()
                            {
                                return;
                            }
                            let remain = group.restart_delay.saturating_sub(waited);
                            let step = remain.min(Duration::from_millis(25));
                            if step.is_zero() {
                                break;
                            }
                            thread::sleep(step);
                            waited += step;
                        }
                        if spawn_state.shutdown.load(Ordering::Acquire) || group.is_manual_stop() {
                            break;
                        }
                        match group.ensure_running(&spawn_state) {
                            Ok(_) => break,
                            Err(error) => group.set_error(&error.to_string()),
                        }
                    }
                });
            match spawned {
                Ok(handle) => track_state.track_background_thread(handle),
                Err(error) => {
                    eprintln!("plugin-bridge restart thread failed: {error}");
                }
            }
        }
    }

    fn kill_current(&self, message: &str) -> (Option<Arc<WorkerHandle>>, Option<ManagedChild>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let worker = inner.worker.take();
        let child = inner.child.take();
        inner.worker_token = None;
        if let Some(worker) = &worker {
            worker.fail_pending(message);
        }
        (worker, child)
    }

    fn wait_child(child: Option<ManagedChild>) {
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn restart(self: &Arc<Self>, state: &Arc<PluginState>) -> Result<GroupInfo, RpcError> {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.manual_stop = false;
            inner.shutting_down = false;
            inner.status = "restarting".into();
            self.cond.notify_all();
        }
        let (_, child) = self.kill_current("group restart requested");
        Self::wait_child(child);
        self.ensure_running(state)?;
        Ok(self.info())
    }

    fn stop(&self, message: &str) -> GroupInfo {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.manual_stop = true;
            inner.shutting_down = true;
            inner.desired.clear();
            inner.desired_order.clear();
            inner.worker_token = None;
            inner.status = "stopped".into();
            self.cond.notify_all();
        }
        let (_, child) = self.kill_current(message);
        Self::wait_child(child);
        self.info()
    }
}

fn notify_host_epoch(state: &Arc<PluginState>, specs: &[RemotePluginSpec], worker_epoch: u64) {
    for spec in specs {
        let call = BridgeHostCall {
            plugin_id: spec.plugin_id.clone(),
            generation_id: spec.generation_id,
            worker_epoch,
            call_id: 0,
            op: BridgeHostOp::WorkerEpoch,
        };
        let _ = state.host.bridge_call(call);
    }
}

struct PluginState {
    socket_path: PathBuf,
    worker: WorkerLaunch,
    token: String,
    policy: RwLock<ExecutionPolicy>,
    groups: Mutex<HashMap<String, Arc<Group>>>,
    plugin_groups: Mutex<HashMap<String, (String, u64, u64)>>,
    host: SharedHost,
    shutdown: AtomicBool,
    listener: Mutex<Option<Arc<LocalListener>>>,
    accept_thread: Mutex<Option<thread::JoinHandle<()>>>,
    conn_threads: Mutex<Vec<thread::JoinHandle<()>>>,
    connections: Mutex<HashMap<u64, (LocalStream, Option<thread::ThreadId>)>>,
    background_threads: Mutex<Vec<thread::JoinHandle<()>>>,
    next_conn: AtomicU64,
    restart_delay: Duration,
    ready_timeout: Duration,
    request_timeout: Duration,
}

impl PluginState {
    fn bind_and_start(self: &Arc<Self>) -> Result<(), RpcError> {
        let listener = Arc::new(LocalListener::bind(&self.socket_path).map_err(|error| {
            RpcError::new(
                "BRIDGE_INIT",
                format!("bind {}: {error}", self.socket_path.display()),
            )
        })?);
        let accept_listener = listener.clone();
        let state = self.clone();
        let handle = thread::Builder::new()
            .name("clevis-plugin-bridge-accept".into())
            .spawn(move || loop {
                if state.shutdown.load(Ordering::Acquire) {
                    break;
                }
                match accept_listener.accept() {
                    Ok(stream) => {
                        let conn_id = state.next_conn.fetch_add(1, Ordering::Relaxed);
                        if state.shutdown.load(Ordering::Acquire) {
                            let _ = stream.shutdown();
                            break;
                        }
                        let cancellation = match stream.try_clone() {
                            Ok(clone) => clone,
                            Err(error) => {
                                eprintln!("plugin-bridge connection clone failed: {error}");
                                continue;
                            }
                        };
                        state
                            .connections
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(conn_id, (cancellation, None));
                        let conn_state = state.clone();
                        match thread::Builder::new()
                            .name("clevis-plugin-bridge-conn".into())
                            .spawn(move || {
                                {
                                    let mut connections = conn_state
                                        .connections
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    if let Some((_, owner)) = connections.get_mut(&conn_id) {
                                        *owner = Some(thread::current().id());
                                    }
                                }
                                let cleanup_state = conn_state.clone();
                                conn_state.handle_connection(stream);
                                cleanup_state
                                    .connections
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&conn_id);
                            }) {
                            Ok(handle) => {
                                let mut threads =
                                    state.conn_threads.lock().unwrap_or_else(|e| e.into_inner());
                                threads.retain(|entry| !entry.is_finished());
                                threads.push(handle);
                            }
                            Err(error) => {
                                state
                                    .connections
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&conn_id);
                                eprintln!("plugin-bridge connection thread failed: {error}");
                            }
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => break,
                    Err(error) => {
                        if state.shutdown.load(Ordering::Acquire) {
                            break;
                        }
                        eprintln!("plugin-bridge accept failed: {error}");
                        thread::sleep(Duration::from_millis(10));
                    }
                }
            })
            .map_err(|error| {
                RpcError::new("BRIDGE_INIT", format!("spawn accept thread: {error}"))
            })?;
        *self.listener.lock().unwrap_or_else(|e| e.into_inner()) = Some(listener);
        *self.accept_thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
        Ok(())
    }

    fn group_for(self: &Arc<Self>, group_id: &str) -> Arc<Group> {
        let mut groups = self.groups.lock().unwrap_or_else(|e| e.into_inner());
        groups
            .entry(group_id.to_string())
            .or_insert_with(|| {
                Arc::new(Group::new(
                    group_id.to_string(),
                    self.socket_path.clone(),
                    self.worker.clone(),
                    self.restart_delay,
                    self.ready_timeout,
                ))
            })
            .clone()
    }

    fn handle_connection(self: Arc<Self>, mut stream: LocalStream) {
        if self.shutdown.load(Ordering::Acquire) {
            let _ = stream.shutdown();
            return;
        }
        let first: ClientMessage = match read_frame(&mut stream) {
            Ok(Some(message)) => message,
            Ok(None) => return,
            Err(error) => {
                eprintln!("plugin-bridge read handshake failed: {error}");
                return;
            }
        };
        match first {
            ClientMessage::HostHello { protocol, token } => {
                if protocol != BRIDGE_PROTOCOL_VERSION
                    || !constant_time_eq(&token, &self.token)
                    || !peer_matches(&stream, Some(std::process::id()))
                {
                    return;
                }
                if write_frame(
                    &mut stream,
                    &ServerMessage::HelloAck {
                        protocol: BRIDGE_PROTOCOL_VERSION,
                    },
                )
                .is_err()
                {
                    return;
                }
                self.serve_host(stream);
            }
            ClientMessage::WorkerHello {
                protocol,
                group_id,
                worker_id: _,
                pid,
                token,
            } => {
                if protocol != BRIDGE_PROTOCOL_VERSION {
                    return;
                }
                let group = {
                    let groups = self.groups.lock().unwrap_or_else(|e| e.into_inner());
                    groups.get(&group_id).cloned()
                };
                let Some(group) = group else {
                    return;
                };
                if !group.validate_worker(&stream, pid, &token) {
                    return;
                }
                if write_frame(
                    &mut stream,
                    &ServerMessage::HelloAck {
                        protocol: BRIDGE_PROTOCOL_VERSION,
                    },
                )
                .is_err()
                {
                    return;
                }
                self.serve_worker(stream, group, pid);
            }
            ClientMessage::HostRequest { .. }
            | ClientMessage::WorkerReply { .. }
            | ClientMessage::WorkerHostCall { .. } => {}
        }
    }

    fn serve_host(self: Arc<Self>, mut stream: LocalStream) {
        while !self.shutdown.load(Ordering::Acquire) {
            match read_frame::<ClientMessage>(&mut stream) {
                Ok(Some(ClientMessage::HostRequest { id, request })) => {
                    let result = self.handle_host_request(request);
                    if write_frame(&mut stream, &ServerMessage::HostResponse { id, result })
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(error) => {
                    eprintln!("plugin-bridge host connection failed: {error}");
                    break;
                }
            }
        }
    }

    fn serve_worker(self: Arc<Self>, mut stream: LocalStream, group: Arc<Group>, pid: u32) {
        let writer = match stream.try_clone() {
            Ok(writer) => writer,
            Err(_) => return,
        };
        let conn_id = self.next_conn.fetch_add(1, Ordering::Relaxed);
        let handle = Arc::new(WorkerHandle::new(
            conn_id,
            pid,
            writer,
            self.request_timeout,
        ));
        group.on_connected(handle.clone());
        while !self.shutdown.load(Ordering::Acquire) {
            match read_frame::<ClientMessage>(&mut stream) {
                Ok(Some(ClientMessage::WorkerReply { id, result })) => {
                    handle.complete(id, result);
                }
                Ok(Some(ClientMessage::WorkerHostCall { id, mut call })) => {
                    // Only plugins registered in this exact worker group and
                    // generation may tunnel HostApi calls through this socket.
                    if group.desired(&call.plugin_id, call.generation_id).is_err() {
                        let _ = handle.send_server(ServerMessage::HostCallResponse {
                            id,
                            result: BridgeHostResult::status(STATUS_PERMISSION_DENIED),
                        });
                        continue;
                    }
                    call.worker_epoch = handle.epoch();
                    if call.call_id == 0 {
                        call.call_id = self
                            .host
                            .next_call_id
                            .fetch_add(1, Ordering::Relaxed)
                            .max(1);
                    }
                    if self.shutdown.load(Ordering::Acquire) {
                        let _ = handle.send_server(ServerMessage::HostCallResponse {
                            id,
                            result: BridgeHostResult::error("plugin-bridge is shutting down"),
                        });
                        continue;
                    }
                    let state = self.clone();
                    let host = self.host.clone();
                    let worker = handle.clone();
                    match thread::Builder::new()
                        .name("clevis-plugin-bridge-hostcall".into())
                        .spawn(move || {
                            let result = host.bridge_call(call);
                            let _ =
                                worker.send_server(ServerMessage::HostCallResponse { id, result });
                        }) {
                        Ok(thread) => state.track_background_thread(thread),
                        Err(error) => {
                            eprintln!("plugin-bridge hostcall thread failed: {error}");
                        }
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(error) => {
                    eprintln!("plugin-bridge worker connection failed: {error}");
                    break;
                }
            }
        }
        handle.fail_pending("worker disconnected");
        group.on_worker_gone(&self, conn_id);
    }

    fn handle_host_request(self: &Arc<Self>, request: HostRequest) -> Result<Vec<u8>, RpcError> {
        match request {
            HostRequest::Ping => encode(&BRIDGE_PROTOCOL_VERSION),
            HostRequest::EnsureRemote { group, spec } => encode(&self.ensure_remote(&group, spec)?),
            HostRequest::RemoveRemote {
                plugin_id,
                generation_id,
            } => {
                self.remove_remote(&plugin_id, generation_id)?;
                Ok(Vec::new())
            }
            HostRequest::Invoke {
                plugin_id,
                generation_id,
                caller_id,
                request,
            } => {
                let (group, worker) = self.worker_for(&plugin_id, generation_id)?;
                let result = worker.call(WorkerCommand::Invoke {
                    plugin_id,
                    caller_id,
                    request,
                });
                self.finish_forward(&group, result)
            }
            HostRequest::Stream {
                plugin_id,
                generation_id,
                caller_id,
                request,
            } => {
                let (group, worker) = self.worker_for(&plugin_id, generation_id)?;
                let result = worker.call(WorkerCommand::Stream {
                    plugin_id,
                    caller_id,
                    request,
                });
                self.finish_forward(&group, result)
            }
            HostRequest::Health {
                plugin_id,
                generation_id,
            } => {
                let (group, worker) = self.worker_for(&plugin_id, generation_id)?;
                let result = worker.call(WorkerCommand::Health { plugin_id });
                self.finish_forward(&group, result)
            }
            HostRequest::MigrateState {
                plugin_id,
                generation_id,
                from_schema,
                to_schema,
                snapshot,
            } => {
                let (group, worker) = self.worker_for(&plugin_id, generation_id)?;
                let result = worker.call(WorkerCommand::MigrateState {
                    plugin_id,
                    from_schema,
                    to_schema,
                    snapshot,
                });
                self.finish_forward(&group, result)
            }
            HostRequest::Close {
                plugin_id,
                generation_id,
                reason,
                payload,
            } => self.close_remote(&plugin_id, generation_id, &reason, payload),
            HostRequest::UnloadAll => {
                self.unload_all();
                Ok(Vec::new())
            }
            HostRequest::GetPolicy => encode(
                &self
                    .policy
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
            ),
            HostRequest::SetPolicy { policy } => encode(&self.set_policy(policy)?),
            HostRequest::Status => encode(&self.status()),
            HostRequest::RestartGroup { group_id } => {
                let group = self.existing_group(&group_id)?;
                encode(&group.restart(self)?)
            }
            HostRequest::StopGroup { group_id } => {
                let group = self.existing_group(&group_id)?;
                encode(&self.stop_group(&group))
            }
            HostRequest::Shutdown => {
                self.shutdown_all();
                Ok(Vec::new())
            }
        }
    }

    fn finish_forward(
        &self,
        group: &Arc<Group>,
        result: Result<Vec<u8>, RpcError>,
    ) -> Result<Vec<u8>, RpcError> {
        match result {
            Ok(bytes) => {
                group.record_success();
                Ok(bytes)
            }
            Err(error) => {
                group.record_failure(&error.to_string());
                Err(error)
            }
        }
    }

    fn existing_group(&self, group_id: &str) -> Result<Arc<Group>, RpcError> {
        self.groups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(group_id)
            .cloned()
            .ok_or_else(|| RpcError::new("NOT_FOUND", format!("bridge group {group_id} not found")))
    }

    fn worker_for(
        self: &Arc<Self>,
        plugin_id: &str,
        generation_id: u64,
    ) -> Result<(Arc<Group>, Arc<WorkerHandle>), RpcError> {
        let (group_id, _, _) = self
            .plugin_groups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| {
                RpcError::new(
                    "NOT_FOUND",
                    format!("remote plugin {plugin_id} is not running"),
                )
            })?;
        let group = self.existing_group(&group_id)?;
        let _ = group.desired(plugin_id, generation_id)?;
        let worker = group.ensure_running(self)?;
        Ok((group, worker))
    }

    fn ensure_remote(
        self: &Arc<Self>,
        group_id: &str,
        spec: RemotePluginSpec,
    ) -> Result<RemoteReady, RpcError> {
        clevis_bridge_protocol::validate_group_id(group_id)
            .map_err(|message| RpcError::new("POLICY_DENIED", message))?;
        let policy = self
            .policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let target = policy
            .target_for_paths(&spec.services)
            .map_err(|message| RpcError::new("POLICY_CONFLICT", message))?;
        if target != ExecutionTarget::Group(group_id.to_string()) {
            return Err(RpcError::new(
                "POLICY_CHANGED",
                format!(
                    "current policy routes {} to {}, not group:{group_id}",
                    spec.plugin_id,
                    target.policy_string()
                ),
            ));
        }
        let previous = self
            .plugin_groups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&spec.plugin_id)
            .cloned();
        // Idempotent ensure: if the worker slot already holds this exact
        // generation and desired manifest, keep its in-memory state instead of
        // reloading it.
        if let Some((old_group, old_generation, old_capabilities)) = previous.clone() {
            if old_group == group_id && old_generation == spec.generation_id {
                if let Ok(group) = self.existing_group(group_id) {
                    if let Some((worker_pid, worker_epoch)) = group.live_worker_info() {
                        if group
                            .desired(&spec.plugin_id, spec.generation_id)
                            .map(|desired| desired == spec)
                            .unwrap_or(false)
                        {
                            return Ok(RemoteReady {
                                plugin_id: spec.plugin_id,
                                group: group_id.to_string(),
                                capabilities: old_capabilities,
                                worker_pid: Some(worker_pid),
                                worker_epoch,
                            });
                        }
                    }
                }
            }
        }
        let group = self.group_for(group_id);
        let worker = group.ensure_running(self)?;
        let previous_spec = group.insert_desired(spec.clone());
        let load_result = worker.call(WorkerCommand::Load { spec: spec.clone() });
        let payload = match load_result {
            Ok(payload) => payload,
            Err(error) => {
                group.remove_desired(&spec.plugin_id, spec.generation_id);
                if let Some(previous_spec) = previous_spec {
                    group.insert_desired(previous_spec);
                }
                group.record_failure(&error.to_string());
                return Err(error);
            }
        };
        let ready: WorkerLoadReady = bincode::deserialize(&payload)
            .map_err(|error| RpcError::new("BRIDGE_DECODE", error.to_string()))?;
        self.plugin_groups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                spec.plugin_id.clone(),
                (group_id.to_string(), spec.generation_id, ready.capabilities),
            );
        if let Some((old_group, old_generation, _)) = previous {
            let same_target = old_group == group_id && old_generation == spec.generation_id;
            if !same_target {
                if let Ok(old) = self.existing_group(&old_group) {
                    if old.id != group_id
                        && old
                            .remove_desired(&spec.plugin_id, old_generation)
                            .is_some()
                    {
                        let old_worker = old
                            .inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .worker
                            .clone();
                        if let Some(old_worker) = old_worker {
                            let _ = old_worker.call(WorkerCommand::Unload {
                                plugin_id: spec.plugin_id.clone(),
                            });
                        }
                    }
                }
            }
        }
        Ok(RemoteReady {
            plugin_id: spec.plugin_id,
            group: group_id.to_string(),
            capabilities: ready.capabilities,
            worker_pid: Some(worker.pid),
            worker_epoch: worker.epoch(),
        })
    }

    fn remove_remote(&self, plugin_id: &str, generation_id: u64) -> Result<(), RpcError> {
        let Some((group_id, current_generation, _)) = self
            .plugin_groups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(plugin_id)
            .cloned()
        else {
            return Ok(());
        };
        if current_generation != generation_id {
            return Ok(());
        }
        let group = match self.existing_group(&group_id) {
            Ok(group) => group,
            Err(_) => return Ok(()),
        };
        let removed = group.remove_desired(plugin_id, generation_id);
        self.plugin_groups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(plugin_id);
        if removed.is_some() {
            let worker = group
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .worker
                .clone();
            if let Some(worker) = worker {
                let _ = worker.call(WorkerCommand::Unload {
                    plugin_id: plugin_id.to_string(),
                });
            }
        }
        Ok(())
    }

    fn close_remote(
        self: &Arc<Self>,
        plugin_id: &str,
        generation_id: u64,
        reason: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, RpcError> {
        let (group, worker) = self.worker_for(plugin_id, generation_id)?;
        let request = RpcRequest {
            version: RPC_VERSION,
            id: 1,
            service: format!("/common/close/{plugin_id}"),
            method: "close".into(),
            payload,
        };
        let result = worker.call(WorkerCommand::Invoke {
            plugin_id: plugin_id.to_string(),
            caller_id: "host".into(),
            request,
        });
        let result = self.finish_forward(&group, result)?;
        let response = decode_response(&result)
            .map_err(|error| RpcError::new("BRIDGE_DECODE", error.to_string()))?;
        if response.ok {
            let _ = reason;
            Ok(Vec::new())
        } else {
            Err(response
                .error
                .unwrap_or_else(|| RpcError::new("CLOSE_FAILED", "close hook failed")))
        }
    }

    fn unload_all(&self) {
        let groups: Vec<Arc<Group>> = self
            .groups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for group in groups {
            let specs = group.desired_specs();
            let worker = group
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .worker
                .clone();
            if let Some(worker) = worker {
                for spec in specs {
                    let _ = worker.call(WorkerCommand::Unload {
                        plugin_id: spec.plugin_id,
                    });
                }
            }
        }
        self.plugin_groups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn set_policy(&self, policy: ExecutionPolicy) -> Result<ExecutionPolicy, RpcError> {
        let policy = policy
            .validate()
            .map_err(|message| RpcError::new("POLICY_DENIED", message))?;
        if policy.default_target != ExecutionTarget::Local {
            return Err(RpcError::new(
                "POLICY_DENIED",
                "default execution target must remain local",
            ));
        }
        let epoch = {
            let current = self.policy.read().unwrap_or_else(|e| e.into_inner());
            current.epoch.saturating_add(1)
        };
        let mut next = policy;
        next.epoch = epoch;
        let encoded = encode(&next)?;
        let host = self.host.host();
        host.state_set(POLICY_STATE_KEY, &encoded)
            .map_err(|error| RpcError::new("STATE_WRITE", error.to_string()))?;
        host.state_set(EPOCH_STATE_KEY, &epoch.to_le_bytes())
            .map_err(|error| RpcError::new("STATE_WRITE", error.to_string()))?;
        *self.policy.write().unwrap_or_else(|e| e.into_inner()) = next.clone();
        Ok(next)
    }

    fn status(&self) -> BridgeStatus {
        let policy = self
            .policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut groups: Vec<GroupInfo> = self
            .groups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|group| group.info())
            .collect();
        groups.sort_by(|left, right| left.group_id.cmp(&right.group_id));
        BridgeStatus {
            protocol: BRIDGE_PROTOCOL_VERSION,
            epoch: policy.epoch,
            policy,
            groups,
            worker_path: self.worker.display(),
            socket_path: self.socket_path.to_string_lossy().into_owned(),
            shutting_down: self.shutdown.load(Ordering::Acquire),
        }
    }

    fn stop_group(&self, group: &Arc<Group>) -> GroupInfo {
        let ids: Vec<String> = group
            .desired_specs()
            .into_iter()
            .map(|spec| spec.plugin_id)
            .collect();
        let info = group.stop("group stopped");
        let mut plugin_groups = self.plugin_groups.lock().unwrap_or_else(|e| e.into_inner());
        for id in ids {
            if plugin_groups
                .get(&id)
                .map(|(group_id, _, _)| group_id == &group.id)
                .unwrap_or(false)
            {
                plugin_groups.remove(&id);
            }
        }
        info
    }

    fn track_background_thread(&self, handle: thread::JoinHandle<()>) {
        let mut threads = self
            .background_threads
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        threads.retain(|entry| !entry.is_finished());
        threads.push(handle);
    }

    fn cancel_connections(&self, current_thread: thread::ThreadId) {
        let connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        for (_id, (stream, owner)) in connections.iter() {
            if owner.as_ref() == Some(&current_thread) {
                continue;
            }
            let _ = stream.shutdown();
        }
    }

    fn shutdown_all(&self) {
        let first = !self.shutdown.swap(true, Ordering::AcqRel);
        let current_thread = thread::current().id();
        if first {
            // Stop the accept loop and join it before returning: on Windows the
            // named pipe name must be released while the DLL is still loaded,
            // and no thread may keep executing code in this library after it
            // unloads.
            let listener = self
                .listener
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(listener) = listener {
                listener.close();
            }
            let accept_thread = self
                .accept_thread
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(handle) = accept_thread {
                if handle.thread().id() != current_thread {
                    let _ = handle.join();
                } else {
                    *self.accept_thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
                }
            }
            let groups: Vec<Arc<Group>> = self
                .groups
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .cloned()
                .collect();
            for group in groups {
                let _ = group.stop("plugin-bridge shutting down");
            }
            let _ = std::fs::remove_file(&self.socket_path);
        }
        // Wake blocked connection reads/writes (including a thread that enters
        // read_frame just after the first cancellation), then join every
        // connection thread before the library can unload. A shutdown request
        // itself arrives on one of these threads: keep that handle in the list
        // and let the later plugin Drop join it once the handler has returned.
        let mut pending_conn: Vec<thread::JoinHandle<()>> = self
            .conn_threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        let mut deferred_conn = Vec::new();
        loop {
            let mut still_pending = Vec::new();
            for handle in pending_conn {
                if handle.thread().id() == current_thread {
                    deferred_conn.push(handle);
                } else if handle.is_finished() {
                    let _ = handle.join();
                } else {
                    still_pending.push(handle);
                }
            }
            pending_conn = still_pending;
            if pending_conn.is_empty() {
                break;
            }
            self.cancel_connections(current_thread);
            thread::sleep(Duration::from_millis(5));
        }
        if !deferred_conn.is_empty() {
            self.conn_threads
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend(deferred_conn);
        }
        // Hostcall and restart threads execute code inside this cdylib too.
        let mut pending_bg: Vec<thread::JoinHandle<()>> = self
            .background_threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        let mut deferred_bg = Vec::new();
        loop {
            let mut still_pending = Vec::new();
            for handle in pending_bg {
                if handle.thread().id() == current_thread {
                    deferred_bg.push(handle);
                } else if handle.is_finished() {
                    let _ = handle.join();
                } else {
                    still_pending.push(handle);
                }
            }
            pending_bg = still_pending;
            if pending_bg.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        if !deferred_bg.is_empty() {
            self.background_threads
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend(deferred_bg);
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn encode<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, RpcError> {
    bincode::serialize(value).map_err(|error| RpcError::new("ENCODE", error.to_string()))
}

struct PluginBridge {
    state: Arc<PluginState>,
}

impl Plugin for PluginBridge {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = CAP_SYNC;

    fn new(host: HostContext, config: &[u8]) -> Result<Self, RpcError> {
        let config: Config = if config.is_empty() {
            Config::default()
        } else {
            serde_json::from_slice(config).map_err(|error| {
                RpcError::new("CONFIG", format!("invalid plugin-bridge config: {error}"))
            })?
        };
        let fallback_socket = std::env::temp_dir().join("clevis-plugin-bridge.sock");
        let socket_path = PathBuf::from(
            config
                .socket
                .unwrap_or_else(|| fallback_socket.to_string_lossy().into_owned()),
        );
        let worker = WorkerLaunch::for_current_process()?;
        let token = config.token.unwrap_or_default();
        if token.is_empty() {
            return Err(RpcError::new(
                "BRIDGE_CONFIG",
                "plugin-bridge requires a non-empty host token",
            ));
        }
        let stored = host
            .state_get(POLICY_STATE_KEY)
            .map_err(|error| RpcError::new("STATE_READ", error.to_string()))?;
        let mut policy = match stored {
            Some(bytes) if !bytes.is_empty() => bincode::deserialize::<ExecutionPolicy>(&bytes)
                .map_err(|error| RpcError::new("STATE_DECODE", error.to_string()))?
                .validate()
                .map_err(|message| RpcError::new("POLICY_DENIED", message))?,
            _ => ExecutionPolicy {
                epoch: 1,
                ..Default::default()
            },
        };
        if policy.epoch == 0 {
            policy.epoch = host
                .state_get(EPOCH_STATE_KEY)
                .ok()
                .flatten()
                .and_then(|bytes| {
                    bytes.get(..8).map(|raw| {
                        let mut arr = [0u8; 8];
                        arr.copy_from_slice(raw);
                        u64::from_le_bytes(arr)
                    })
                })
                .unwrap_or(1)
                .max(1);
        }
        let (api, ctx) = host.raw_handle();
        let state = Arc::new(PluginState {
            socket_path,
            worker,
            token,
            policy: RwLock::new(policy),
            groups: Mutex::new(HashMap::new()),
            plugin_groups: Mutex::new(HashMap::new()),
            host: SharedHost {
                api,
                ctx,
                next_call_id: Arc::new(AtomicU64::new(1)),
            },
            shutdown: AtomicBool::new(false),
            listener: Mutex::new(None),
            accept_thread: Mutex::new(None),
            conn_threads: Mutex::new(Vec::new()),
            connections: Mutex::new(HashMap::new()),
            background_threads: Mutex::new(Vec::new()),
            next_conn: AtomicU64::new(1),
            restart_delay: Duration::from_millis(config.restart_delay_ms.max(10)),
            ready_timeout: Duration::from_millis(config.ready_timeout_ms.max(100)),
            request_timeout: Duration::from_millis(config.request_timeout_ms.max(100)),
        });
        state.bind_and_start()?;
        Ok(Self { state })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        match (request.service.as_str(), request.method.as_str()) {
            (BRIDGE_CONTROL_SERVICE, rpc::provides::system_plugin_bridge_control::PING) => {
                Ok(json_bytes(&json!({
                    "ok": true,
                    "protocol": BRIDGE_PROTOCOL_VERSION,
                    "epoch": self.state.policy.read().unwrap_or_else(|e| e.into_inner()).epoch,
                }))?)
            }
            (BRIDGE_CONTROL_SERVICE, rpc::provides::system_plugin_bridge_control::STATUS) => {
                Ok(json_bytes(&self.control_status())?)
            }
            (BRIDGE_CONTROL_SERVICE, rpc::provides::system_plugin_bridge_control::GET_POLICY) => {
                let policy = self
                    .state
                    .policy
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                Ok(json_bytes(&policy_json(&policy))?)
            }
            (BRIDGE_CONTROL_SERVICE, rpc::provides::system_plugin_bridge_control::SET_POLICY) => {
                let policy = parse_set_policy(&request.payload, &self.state)?;
                let policy = self.state.set_policy(policy)?;
                Ok(json_bytes(&policy_json(&policy))?)
            }
            (BRIDGE_CONTROL_SERVICE, rpc::provides::system_plugin_bridge_control::LIST_GROUPS) => {
                let mut groups: Vec<GroupInfo> = self
                    .state
                    .groups
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .map(|group| group.info())
                    .collect();
                groups.sort_by(|left, right| left.group_id.cmp(&right.group_id));
                Ok(json_bytes(&json!({ "groups": groups }))?)
            }
            (
                BRIDGE_CONTROL_SERVICE,
                rpc::provides::system_plugin_bridge_control::RESTART_GROUP,
            ) => {
                let group_id = parse_group_id(&request.payload)?;
                let group = self
                    .state
                    .existing_group(&group_id)
                    .map_err(|error| RpcError::new("NOT_FOUND", error.to_string()))?;
                let info = group.restart(&self.state)?;
                Ok(json_bytes(&info)?)
            }
            (BRIDGE_CONTROL_SERVICE, rpc::provides::system_plugin_bridge_control::STOP_GROUP) => {
                let group_id = parse_group_id(&request.payload)?;
                let group = self
                    .state
                    .existing_group(&group_id)
                    .map_err(|error| RpcError::new("NOT_FOUND", error.to_string()))?;
                let info = self.state.stop_group(&group);
                Ok(json_bytes(&info)?)
            }
            (BRIDGE_CONTROL_SERVICE, rpc::provides::system_plugin_bridge_control::SHUTDOWN) => {
                self.state.shutdown_all();
                Ok(json_bytes(&json!({ "ok": true }))?)
            }
            _ => Err(RpcError::new(
                "NOT_FOUND",
                format!(
                    "unknown plugin-bridge method {} {}",
                    request.service, request.method
                ),
            )),
        }
    }

    fn deactivate(&mut self) {
        self.state.shutdown_all();
    }
}

impl PluginBridge {
    fn control_status(&self) -> Value {
        let status = self.state.status();
        let mut groups = status.groups.clone();
        groups.sort_by(|left, right| left.group_id.cmp(&right.group_id));
        json!({
            "protocol": status.protocol,
            "epoch": status.epoch,
            "policy": policy_json(&status.policy),
            "groups": groups,
            "worker_path": status.worker_path,
            "socket_path": status.socket_path,
            "shutting_down": status.shutting_down,
        })
    }
}

fn json_bytes<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, RpcError> {
    serde_json::to_vec(value).map_err(|error| RpcError::new("ENCODE", error.to_string()))
}

fn policy_json(policy: &ExecutionPolicy) -> Value {
    let mut rules = serde_json::Map::new();
    for (path, target) in &policy.path_rules {
        rules.insert(path.clone(), Value::String(target.policy_string()));
    }
    json!({
        "epoch": policy.epoch,
        "default_target": policy.default_target.policy_string(),
        "path_rules": Value::Object(rules),
    })
}

#[derive(Debug, Deserialize)]
struct GroupIdPayload {
    #[serde(alias = "group")]
    group_id: String,
}

fn parse_group_id(payload: &[u8]) -> Result<String, RpcError> {
    if payload.is_empty() {
        return Err(RpcError::new("BAD_REQUEST", "group_id is required"));
    }
    let parsed: GroupIdPayload = serde_json::from_slice(payload)
        .map_err(|error| RpcError::new("BAD_REQUEST", error.to_string()))?;
    clevis_bridge_protocol::validate_group_id(&parsed.group_id)
        .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
    Ok(parsed.group_id)
}

#[derive(Debug, Deserialize)]
struct SetPolicyPayload {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    path_rules: Option<BTreeMap<String, String>>,
    #[serde(default)]
    default_target: Option<String>,
}

fn parse_set_policy(payload: &[u8], state: &PluginState) -> Result<ExecutionPolicy, RpcError> {
    let parsed: SetPolicyPayload = if payload.is_empty() {
        SetPolicyPayload {
            path: None,
            target: None,
            path_rules: None,
            default_target: None,
        }
    } else {
        serde_json::from_slice(payload)
            .map_err(|error| RpcError::new("BAD_REQUEST", error.to_string()))?
    };
    let default_target = match parsed.default_target.as_deref() {
        None => ExecutionTarget::Local,
        Some(raw) => {
            ExecutionTarget::parse(raw).map_err(|message| RpcError::new("BAD_REQUEST", message))?
        }
    };
    if default_target != ExecutionTarget::Local {
        return Err(RpcError::new("BAD_REQUEST", "default_target must be local"));
    }
    if let Some(rules) = parsed.path_rules {
        let mut policy = ExecutionPolicy {
            epoch: 0,
            default_target,
            path_rules: BTreeMap::new(),
        };
        for (path, target) in rules {
            let target = ExecutionTarget::parse(&target)
                .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
            policy = policy
                .with_rule(&path, target)
                .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
        }
        return Ok(policy);
    }
    let path = parsed.path.ok_or_else(|| {
        RpcError::new(
            "BAD_REQUEST",
            "set_policy requires path+target or path_rules",
        )
    })?;
    let target_raw = parsed
        .target
        .ok_or_else(|| RpcError::new("BAD_REQUEST", "set_policy requires target"))?;
    let target = ExecutionTarget::parse(&target_raw)
        .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
    let current = state
        .policy
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let next = current
        .with_rule(&path, target)
        .map_err(|message| RpcError::new("BAD_REQUEST", message))?;
    Ok(next)
}

impl Drop for PluginBridge {
    fn drop(&mut self) {
        self.state.shutdown_all();
    }
}

export_plugin!(PluginBridge, "plugin-bridge", "0.1.0");

#[cfg(test)]
mod tests {
    use super::*;

    fn connected_stream_pair() -> (LocalStream, LocalStream) {
        static NEXT_PAIR: AtomicU64 = AtomicU64::new(1);
        let unique = NEXT_PAIR.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir()
            .join(format!(
                "clevis-bridge-plugin-test-{}-{unique}-{nanos}",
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
    fn worker_launch_command_args_use_plugin_process_and_bridge_options() {
        let launch = WorkerLaunch {
            program: PathBuf::from("/opt/clevis-host"),
            prefix_args: vec![
                OsString::from("plugin-process"),
                OsString::from("/opt/plugin-bridge.so"),
            ],
        };
        let args = launch.command_args(
            "g1",
            std::path::Path::new("/tmp/bridge-g1.sock"),
            "secret-token",
        );
        assert_eq!(
            args,
            vec![
                OsString::from("plugin-process"),
                OsString::from("/opt/plugin-bridge.so"),
                OsString::from("--socket"),
                OsString::from("/tmp/bridge-g1.sock"),
                OsString::from("--group"),
                OsString::from("g1"),
                OsString::from("--token"),
                OsString::from("secret-token"),
            ]
        );
        assert_eq!(
            launch.display(),
            "/opt/clevis-host plugin-process /opt/plugin-bridge.so"
        );
    }

    fn spec(plugin_id: &str, generation_id: u64) -> RemotePluginSpec {
        RemotePluginSpec {
            plugin_id: plugin_id.into(),
            version: "0.1.0".into(),
            library_path: format!("/tmp/{plugin_id}.so"),
            artifact_hash: "0".repeat(64),
            interface_hash: 0,
            state_schema: 1,
            concurrency: 1,
            config: Vec::new(),
            services: vec![format!("/demo/{plugin_id}")],
            logical_services: vec![format!("/demo/{plugin_id}")],
            imports: Vec::new(),
            interfaces: Vec::new(),
            generation_id,
        }
    }

    fn group() -> Arc<Group> {
        Arc::new(Group::new(
            "g-test".into(),
            PathBuf::from("/tmp/does-not-matter.sock"),
            WorkerLaunch {
                program: PathBuf::from("/tmp/does-not-matter-host"),
                prefix_args: vec![OsString::from("plugin-process")],
            },
            Duration::from_millis(10),
            Duration::from_millis(50),
        ))
    }

    #[test]
    fn desired_order_preserves_worker_replay_order() {
        let group = group();
        assert!(group.insert_desired(spec("beta", 1)).is_none());
        assert!(group.insert_desired(spec("alpha", 2)).is_none());
        assert_eq!(
            group
                .desired_specs()
                .into_iter()
                .map(|spec| spec.plugin_id)
                .collect::<Vec<_>>(),
            vec!["beta".to_string(), "alpha".to_string()]
        );
        assert!(group.remove_desired("beta", 1).is_some());
        assert!(group.remove_desired("beta", 1).is_none());
        assert!(group.insert_desired(spec("beta", 3)).is_none());
        assert_eq!(
            group
                .desired_specs()
                .into_iter()
                .map(|spec| spec.plugin_id)
                .collect::<Vec<_>>(),
            vec!["alpha".to_string(), "beta".to_string()]
        );
    }

    #[test]
    fn worker_call_times_out_and_removes_pending_request() {
        let (client, _server) = connected_stream_pair();
        let handle = WorkerHandle::new(1, std::process::id(), client, Duration::from_millis(40));
        let error = handle
            .call(WorkerCommand::Unload {
                plugin_id: "demo".into(),
            })
            .unwrap_err();
        assert_eq!(error.code, "TIMEOUT");
        let state = handle.state.lock().unwrap_or_else(|e| e.into_inner());
        assert!(state.pending.is_empty());
        assert!(state.alive);
    }

    #[test]
    fn worker_call_racing_with_disconnect_returns_unavailable() {
        let (client, _server) = connected_stream_pair();
        let handle = Arc::new(WorkerHandle::new(
            1,
            std::process::id(),
            client,
            Duration::from_secs(5),
        ));
        let caller = handle.clone();
        let caller_thread = thread::spawn(move || {
            caller.call(WorkerCommand::Unload {
                plugin_id: "demo".into(),
            })
        });
        loop {
            let pending = handle
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending
                .len();
            if pending > 0 {
                break;
            }
            thread::yield_now();
        }
        handle.fail_pending("worker disconnected");
        let error = caller_thread.join().unwrap().unwrap_err();
        assert_eq!(error.code, "WORKER_UNAVAILABLE");
        let late = handle
            .call(WorkerCommand::Unload {
                plugin_id: "demo".into(),
            })
            .unwrap_err();
        assert_eq!(late.code, "WORKER_UNAVAILABLE");
    }
}
