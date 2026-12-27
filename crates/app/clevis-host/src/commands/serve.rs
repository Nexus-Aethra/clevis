use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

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

extern "C" fn request_host_shutdown(_signal: libc::c_int) {
    HOST_SHUTDOWN.store(true, Ordering::SeqCst);
}

pub fn serve(args: &[String]) -> Result<(), String> {
    if args.iter().any(|arg| arg == "--headless") {
        let filtered: Vec<String> = args
            .iter()
            .filter(|arg| arg.as_str() != "--headless")
            .cloned()
            .collect();
        return crate::commands::headless_serve(&filtered);
    }
    let (config, leftover) = HostConfig::resolve(args)?;
    if !leftover.is_empty() {
        return Err(format!("unknown option: {}", leftover[0]));
    }
    let socket = config.control_socket.clone();
    // Let optional embedded renderer plugins (ui-renderer) attach to this
    // host's authenticated control socket without a second IPC channel.
    std::env::set_var("CLEVIS_HOST_CONTROL_SOCKET", socket.as_os_str());
    let mut system = HostSystem::start(config)?;
    system.run_startup_autostart();

    if socket.exists() {
        std::fs::remove_file(&socket).map_err(|e| e.to_string())?;
    }
    if let Some(parent) = socket.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let listener = UnixListener::bind(&socket).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("chmod control socket: {e}"))?;
    let token = generate_token()?;
    let token_file = token_path(&socket);
    write_token_file(&token_file, &token)?;

    println!("control socket: {}", socket.display());
    println!("control token file: {}", token_file.display());
    println!("loaded services: {}", system.runtime.services().join(", "));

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
            Ok((mut stream, _)) => {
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
    stream: &mut UnixStream,
    token: &str,
) -> Result<(), String> {
    if let Some(response) = read_envelope(stream, token, system) {
        write_response(stream, &response)?;
    }
    Ok(())
}

fn read_envelope(
    stream: &mut UnixStream,
    token: &str,
    system: &mut HostSystem,
) -> Option<RpcResponse> {
    if !peer_is_same_user(stream) {
        system.audit("unknown", "auth", "control", "denied", "peer uid mismatch");
        return Some(error_response(0, "AUTH_FAILED", "peer uid mismatch"));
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

fn write_response(stream: &mut UnixStream, response: &RpcResponse) -> Result<(), String> {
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

fn peer_is_same_user(stream: &UnixStream) -> bool {
    let fd = stream.as_raw_fd();
    let mut cred: libc::ucred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let status = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        )
    };
    if status != 0 {
        return false;
    }
    cred.uid == unsafe { libc::geteuid() }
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
    let mut file = std::fs::File::open("/dev/urandom")
        .map_err(|e| format!("open /dev/urandom for control token: {e}"))?;
    file.read_exact(&mut bytes)
        .map_err(|e| format!("read control token entropy: {e}"))?;
    Ok(hex_encode(&bytes))
}

pub fn token_path(socket: &Path) -> PathBuf {
    let mut os = socket.as_os_str().to_os_string();
    os.push(".token");
    PathBuf::from(os)
}

fn write_token_file(path: &Path, token: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("create token file {}: {e}", path.display()))?;
    file.write_all(token.as_bytes())
        .map_err(|e| format!("write token file {}: {e}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("chmod token file {}: {e}", path.display()))?;
    Ok(())
}

pub(crate) fn _unused_decode_request(_bytes: &[u8]) {
    let _ = decode_request;
}
