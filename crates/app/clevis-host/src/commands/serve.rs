use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clevis_platform::fs::{fill_random, write_private_file};
use clevis_platform::ipc::{token_path, ControlListener, ControlStream};

use clevis_core::rpc_error_from_core;
use clevis_rpc::{
    decode_control, decode_request, encode_response, ControlEnvelope, RpcError, RpcResponse,
    CONTROL_PROTOCOL_VERSION, RPC_VERSION,
};
use clevis_trust::hex_encode;

use crate::apply;
use crate::config::HostConfig;
use crate::control;
use crate::system::HostSystem;

const MAX_FRAME_BYTES: u64 = 16 * 1024 * 1024;

static HOST_SHUTDOWN: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn request_host_shutdown(_signal: libc::c_int) {
    HOST_SHUTDOWN.store(true, Ordering::SeqCst);
}

pub fn serve(args: &[String]) -> Result<(), String> {
    #[cfg(unix)]
    if args.iter().any(|arg| arg == "--headless") {
        let filtered: Vec<String> = args
            .iter()
            .filter(|arg| arg.as_str() != "--headless")
            .cloned()
            .collect();
        return crate::commands::headless_serve(&filtered);
    }
    #[cfg(not(unix))]
    if args.iter().any(|arg| arg == "--headless") {
        return Err(
            "--headless v-kernel control plane is only supported on Unix-like systems".into(),
        );
    }
    let (config, leftover) = HostConfig::resolve(args)?;
    if !leftover.is_empty() {
        return Err(format!("unknown option: {}", leftover[0]));
    }
    let socket = config.control_socket.clone();
    // Let optional embedded renderer plugins (ui-renderer) attach to this
    // host's authenticated control socket without a second IPC channel.
    std::env::set_var("CLEVIS_HOST_CONTROL_SOCKET", socket.as_os_str());
    // Repository-managing plugins resolve the plugin storage root from this
    // variable instead of guessing relative to the host binary. Respect an
    // explicit CLEVIS_HOST_PLUGIN_DIR override so a build host can load a
    // minimal runtime plugin_dir while /common/plugins-repo scans a separate
    // full package-repository tree; otherwise use the host's effective
    // plugin_dir (which already gives config/CLI precedence over
    // CLEVIS_PLUGIN_DIR).
    if std::env::var_os("CLEVIS_HOST_PLUGIN_DIR").is_none() {
        std::env::set_var("CLEVIS_HOST_PLUGIN_DIR", config.plugin_dir.as_os_str());
    }
    let mut system = HostSystem::start(config)?;
    system.run_startup_autostart();

    let listener = ControlListener::bind(&socket)
        .map_err(|e| format!("bind control endpoint {}: {e}", socket.display()))?;
    let token = generate_token()?;
    let token_file = token_path(&socket);
    write_token_file(&token_file, &token)?;

    println!("control socket: {}", listener.display_endpoint(&socket));
    println!("control token file: {}", token_file.display());
    println!("loaded services: {}", system.runtime.services().join(", "));

    // Graceful SIGTERM/SIGINT shutdown is a Unix facility. Windows runs the
    // same portable non-blocking accept loop and terminates on console close.
    #[cfg(unix)]
    unsafe {
        libc::signal(
            libc::SIGTERM,
            request_host_shutdown as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            request_host_shutdown as *const () as libc::sighandler_t,
        );
    }
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("set control listener nonblocking: {e}"))?;
    loop {
        match listener.accept() {
            Ok(mut stream) => {
                let _ = stream.set_nonblocking(false);
                if let Err(error) = handle_connection(&mut system, &mut stream, &token) {
                    eprintln!("control connection error: {error}");
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if HOST_SHUTDOWN.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                if HOST_SHUTDOWN.load(Ordering::SeqCst) {
                    break;
                }
                eprintln!("accept control connection failed: {error}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    system.shutdown_for_signal();
    let _ = std::fs::remove_file(&socket);
    Ok(())
}

fn handle_connection(
    system: &mut HostSystem,
    stream: &mut ControlStream,
    token: &str,
) -> Result<(), String> {
    if let Some(response) = read_envelope(stream, token, system) {
        write_response(stream, &response)?;
    }
    Ok(())
}

fn read_envelope(
    stream: &mut ControlStream,
    token: &str,
    system: &mut HostSystem,
) -> Option<RpcResponse> {
    if !stream.peer_is_same_user() {
        system.audit(
            "unknown",
            "auth",
            "control",
            "denied",
            "peer credential mismatch",
        );
        return Some(error_response(0, "AUTH_FAILED", "peer credential mismatch"));
    }
    let mut len_bytes = [0u8; 8];
    if stream.read_exact(&mut len_bytes).is_err() {
        return None;
    }
    let len = u64::from_be_bytes(len_bytes);
    if len == 0 || len > MAX_FRAME_BYTES {
        return Some(error_response(
            0,
            "BAD_FRAME",
            "invalid control frame length",
        ));
    }
    let mut request_bytes = vec![0u8; len as usize];
    if stream.read_exact(&mut request_bytes).is_err() {
        return Some(error_response(0, "BAD_FRAME", "truncated control frame"));
    }
    let envelope: ControlEnvelope = match decode_control(&request_bytes) {
        Ok(envelope) => envelope,
        Err(error) => {
            return Some(error_response(
                0,
                "DECODE",
                &format!("decode control envelope: {error}"),
            ))
        }
    };
    let request_id = envelope.request.id;
    if envelope.protocol != CONTROL_PROTOCOL_VERSION {
        system.audit(
            "unknown",
            "auth",
            "control",
            "denied",
            &format!("protocol {}", envelope.protocol),
        );
        return Some(error_response(
            request_id,
            "UNSUPPORTED_CONTROL_PROTOCOL",
            &format!(
                "control protocol {} does not match host {}",
                envelope.protocol, CONTROL_PROTOCOL_VERSION
            ),
        ));
    }
    if !constant_time_eq(&envelope.token, token) {
        system.audit("unknown", "auth", "control", "denied", "invalid token");
        return Some(error_response(
            request_id,
            "AUTH_FAILED",
            "control socket authentication failed",
        ));
    }
    let request = envelope.request;
    Some(dispatch(system, request))
}

fn dispatch(system: &mut HostSystem, request: clevis_rpc::RpcRequest) -> RpcResponse {
    let request_id = request.id;
    if request.version != RPC_VERSION {
        return error_response(
            request_id,
            "UNSUPPORTED_VERSION",
            &format!(
                "RPC version {} does not match host {}",
                request.version, RPC_VERSION
            ),
        );
    }
    if request.service == "/system/host/apply" && request.method == "apply" {
        return match apply::apply_payload(system, "cli", &request.payload) {
            Ok(result) => match serde_json::to_vec(&result) {
                Ok(payload) => ok_response(request_id, payload),
                Err(error) => error_response(request_id, "ENCODE", &error.to_string()),
            },
            Err(error) => error_response(request_id, "APPLY_ERROR", &error),
        };
    }
    if request.service == "/system/host/control" {
        return match control::handle(system, "cli", &request.method, &request.payload) {
            Ok(payload) => ok_response(request_id, payload),
            Err(error) => error_response(request_id, "CONTROL_ERROR", &error),
        };
    }
    if request.service.starts_with("/system/host/") {
        return error_response(request_id, "NOT_FOUND", "unknown host control endpoint");
    }
    let request_copy = request.clone();
    match system.runtime.invoke("cli", request) {
        Ok(response) => {
            if response.ok {
                if let Err(error) = system.sync_after_control_request(&request_copy) {
                    eprintln!("sync control plane failed: {error}");
                }
            }
            response
        }
        Err(error) => {
            let rpc_error = rpc_error_from_core(&error);
            error_response(request_id, &rpc_error.code, &rpc_error.message)
        }
    }
}

fn ok_response(id: u64, payload: Vec<u8>) -> RpcResponse {
    RpcResponse {
        version: RPC_VERSION,
        id,
        ok: true,
        payload,
        error: None,
    }
}

fn error_response(id: u64, code: &str, message: &str) -> RpcResponse {
    RpcResponse {
        version: RPC_VERSION,
        id,
        ok: false,
        payload: Vec::new(),
        error: Some(RpcError::new(code, message)),
    }
}

fn write_response(stream: &mut ControlStream, response: &RpcResponse) -> Result<(), String> {
    let response_bytes = encode_response(response).map_err(|e| e.to_string())?;
    let response_len = response_bytes.len() as u64;
    stream
        .write_all(&response_len.to_be_bytes())
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&response_bytes)
        .map_err(|e| e.to_string())?;
    Ok(())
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

fn generate_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    fill_random(&mut bytes).map_err(|e| format!("generate control token entropy: {e}"))?;
    Ok(hex_encode(&bytes))
}

fn write_token_file(path: &Path, token: &str) -> Result<(), String> {
    write_private_file(path, token.as_bytes())
        .map_err(|e| format!("write token file {}: {e}", path.display()))
}

pub(crate) fn _unused_decode_request(_bytes: &[u8]) {
    let _ = decode_request;
}
