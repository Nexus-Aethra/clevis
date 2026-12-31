// Cross-platform bridge-protocol integration test: exercises the Runtime
// <-> BridgeClient remote generation path (policy routing, ensure_remote,
// remote invoke/async/stream) against an in-process mock bridge listener.
// The transport is `clevis_platform::local` (Unix-domain socket on Unix,
// named pipe on Windows), so the same assertions run on both platforms.

use clevis_bridge_protocol::{
    read_frame, write_frame, BridgeClient, ClientMessage, ExecutionPolicy, ExecutionTarget,
    HostRequest, RemoteReady, ServerMessage, BRIDGE_PROTOCOL_VERSION,
};
use clevis_platform::local::{LocalListener, LocalStream};
const HOST_TOKEN: &str = "host-test-token";
use clevis_core::{PermissionStore, PluginSpec, Runtime};
use clevis_rpc::{encode_response, RpcError, RpcRequest, RpcResponse, RPC_VERSION};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// Process-local monotonic suffix so parallel tests in this binary never
/// derive the same temp path even when `SystemTime` reports the same nanos.
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_temp_path(prefix: &str, extension: &str) -> PathBuf {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "{prefix}-{}-{seq}-{nanos}.{extension}",
        std::process::id()
    ))
}

struct MockBridge {
    socket: PathBuf,
    listener: Option<Arc<LocalListener>>,
    invokes: Arc<AtomicU64>,
    streams: Arc<AtomicU64>,
    thread: Option<thread::JoinHandle<()>>,
}

impl MockBridge {
    fn start() -> Self {
        Self::start_with_policy(
            ExecutionPolicy::default()
                .with_rule("/demo/probe", ExecutionTarget::Group("g1".into()))
                .unwrap(),
        )
    }

    fn start_with_policy(policy: ExecutionPolicy) -> Self {
        let socket = unique_temp_path("clevis-core-bridge-test", "sock");
        let listener = LocalListener::bind(&socket).unwrap();
        let listener = Arc::new(listener);
        let invokes = Arc::new(AtomicU64::new(0));
        let streams = Arc::new(AtomicU64::new(0));
        let accept_listener = listener.clone();
        let invokes_thread = invokes.clone();
        let streams_thread = streams.clone();
        let thread = thread::spawn(move || loop {
            // One connection per host request (BridgeClient::request
            // connects per call); a closed listener surfaces as an
            // Interrupted accept, which ends the loop.
            let mut stream: LocalStream = match accept_listener.accept() {
                Ok(stream) => stream,
                Err(error)
                    if error.kind() == std::io::ErrorKind::Interrupted
                        || error.kind() == std::io::ErrorKind::Other =>
                {
                    return;
                }
                Err(error) => panic!("mock bridge accept failed: {error}"),
            };
            let hello: Option<ClientMessage> = read_frame(&mut stream).expect("read hello");
            assert!(matches!(
                hello,
                Some(ClientMessage::HostHello { protocol, token })
                    if protocol == BRIDGE_PROTOCOL_VERSION && token == HOST_TOKEN
            ));
            write_frame(
                &mut stream,
                &ServerMessage::HelloAck {
                    protocol: BRIDGE_PROTOCOL_VERSION,
                },
            )
            .unwrap();
            let request: Option<ClientMessage> = read_frame(&mut stream).expect("read request");
            let (id, request) = match request {
                Some(ClientMessage::HostRequest { id, request }) => (id, request),
                other => panic!("unexpected bridge request: {other:?}"),
            };
            let result = handle_request(request, &policy, &invokes_thread, &streams_thread);
            write_frame(&mut stream, &ServerMessage::HostResponse { id, result }).unwrap();
        });
        Self {
            socket,
            listener: Some(listener),
            invokes,
            streams,
            thread: Some(thread),
        }
    }

    fn client(&self) -> BridgeClient {
        BridgeClient::new(self.socket.clone()).with_token(HOST_TOKEN)
    }
}

impl Drop for MockBridge {
    fn drop(&mut self) {
        if let Some(listener) = self.listener.take() {
            // Wake a blocked accept before joining the accept thread; the
            // accept loop exits when accept returns the interrupted error.
            listener.close();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.socket);
    }
}

fn handle_request(
    request: HostRequest,
    policy: &ExecutionPolicy,
    invokes: &AtomicU64,
    streams: &AtomicU64,
) -> Result<Vec<u8>, RpcError> {
    match request {
        HostRequest::GetPolicy => Ok(bincode::serialize(policy).unwrap()),
        HostRequest::EnsureRemote { group, spec } => {
            if spec.plugin_id != "remote-probe" {
                return Err(RpcError::new(
                    "UNEXPECTED_PLUGIN",
                    format!("unexpected remote plugin {}", spec.plugin_id),
                ));
            }
            assert_eq!(group, "g1");
            assert_eq!(spec.plugin_id, "remote-probe");
            assert_eq!(spec.services, vec!["/demo/probe".to_string()]);
            let ready = RemoteReady {
                plugin_id: spec.plugin_id,
                group,
                capabilities: clevis_abi::CAP_SYNC | clevis_abi::CAP_STREAM,
                worker_pid: Some(std::process::id()),
                worker_epoch: 1,
            };
            Ok(bincode::serialize(&ready).unwrap())
        }
        HostRequest::Invoke { request, .. } => {
            invokes.fetch_add(1, Ordering::SeqCst);
            let payload = match request.method.as_str() {
                "ping" => {
                    let mut reply = b"remote:".to_vec();
                    reply.extend_from_slice(&request.payload);
                    reply
                }
                _ => {
                    return Ok(encode_response(&RpcResponse {
                        version: RPC_VERSION,
                        id: request.id,
                        ok: false,
                        payload: Vec::new(),
                        error: Some(RpcError::new("NOT_FOUND", "unknown method")),
                    })
                    .unwrap())
                }
            };
            Ok(encode_response(&RpcResponse {
                version: RPC_VERSION,
                id: request.id,
                ok: true,
                payload,
                error: None,
            })
            .unwrap())
        }
        HostRequest::Stream { request, .. } => {
            streams.fetch_add(1, Ordering::SeqCst);
            assert_eq!(request.method, "chunks");
            let mut first = b"chunk-a:".to_vec();
            first.extend_from_slice(&request.payload);
            let chunks = vec![first, b"chunk-b".to_vec()];
            Ok(bincode::serialize(&chunks).unwrap())
        }
        HostRequest::Health { .. }
        | HostRequest::RemoveRemote { .. }
        | HostRequest::Close { .. }
        | HostRequest::UnloadAll => Ok(Vec::new()),
        other => Err(RpcError::new(
            "NOT_SUPPORTED",
            format!("mock bridge does not implement {other:?}"),
        )),
    }
}

#[test]
fn remote_generation_handles_sync_async_and_stream_calls() {
    let bridge = MockBridge::start();
    let mut permissions = PermissionStore::default();
    permissions.grant("cli", "/demo/probe");
    let runtime = Arc::new(Runtime::with_policy(
        permissions,
        Duration::from_millis(10),
        Duration::from_millis(50),
    ));
    runtime.set_bridge_client(bridge.client());

    let artifact = unique_temp_path("clevis-core-remote-artifact", "bin");
    std::fs::write(&artifact, b"dummy remote plugin artifact").unwrap();
    let mut spec = PluginSpec::new("remote-probe", vec!["/demo/probe".into()]);
    spec.version = "0.1.0".into();
    spec.state_schema = 1;
    spec.mount = Some("/demo/probe".into());
    spec.declared_mount = Some("/demo/probe".into());
    runtime.load_plugin(&artifact, spec, b"{}").unwrap();

    let request = |id: u64, method: &str, payload: &[u8]| RpcRequest {
        version: RPC_VERSION,
        id,
        service: "/demo/probe".into(),
        method: method.into(),
        payload: payload.to_vec(),
    };

    let response = runtime
        .invoke("cli", request(1, "ping", b"sync"))
        .expect("remote sync invoke");
    assert!(response.ok);
    assert_eq!(response.payload, b"remote:sync");

    let task = runtime
        .invoke_async("cli", request(2, "ping", b"async"))
        .expect("remote async invoke");
    let response = runtime
        .await_task_timeout("cli", task, Duration::from_secs(2))
        .expect("remote async task");
    assert!(response.ok);
    assert_eq!(response.payload, b"remote:async");

    let stream = runtime
        .open_stream("cli", request(3, "chunks", b"tag"))
        .expect("remote open_stream");
    let first = runtime
        .peek_stream("cli", stream)
        .expect("peek stream")
        .expect("first chunk");
    assert_eq!(first, b"chunk-a:tag");
    runtime.advance_stream("cli", stream).unwrap();
    let second = runtime
        .peek_stream("cli", stream)
        .expect("peek stream")
        .expect("second chunk");
    assert_eq!(second, b"chunk-b");
    runtime.advance_stream("cli", stream).unwrap();
    assert!(runtime.peek_stream("cli", stream).unwrap().is_none());

    assert_eq!(bridge.invokes.load(Ordering::SeqCst), 2);
    assert_eq!(bridge.streams.load(Ordering::SeqCst), 1);

    drop(runtime);
    let _ = std::fs::remove_file(&artifact);
}

#[test]
fn policy_conflict_is_fatal_and_never_falls_back_to_local() {
    let policy = ExecutionPolicy::default()
        .with_rule("/demo/a", ExecutionTarget::Group("g1".into()))
        .unwrap()
        .with_rule("/demo/b", ExecutionTarget::Group("g2".into()))
        .unwrap();
    let bridge = MockBridge::start_with_policy(policy);
    let mut permissions = PermissionStore::default();
    permissions.grant("cli", "/demo");
    let runtime = Arc::new(Runtime::with_policy(
        permissions,
        Duration::from_millis(10),
        Duration::from_millis(50),
    ));
    runtime.set_bridge_client(bridge.client());
    let artifact = unique_temp_path("clevis-core-conflict-artifact", "bin");
    std::fs::write(&artifact, b"not a real library").unwrap();
    let mut spec = PluginSpec::new("conflict-probe", vec!["/demo/a".into(), "/demo/b".into()]);
    spec.version = "0.1.0".into();
    spec.state_schema = 1;
    spec.mount = Some("/demo".into());
    spec.declared_mount = Some("/demo".into());
    let error = runtime
        .load_plugin(&artifact, spec.clone(), b"{}")
        .expect_err("conflicting policy must fail closed");
    let message = error.to_string();
    assert!(
        message.contains("POLICY_CONFLICT"),
        "unexpected error: {message}"
    );
    assert_eq!(bridge.invokes.load(Ordering::SeqCst), 0);
    assert_eq!(bridge.streams.load(Ordering::SeqCst), 0);
    assert!(!runtime.services().contains(&"/demo/a".to_string()));
    assert!(!runtime.services().contains(&"/demo/b".to_string()));
    let _ = std::fs::remove_file(&artifact);
}
