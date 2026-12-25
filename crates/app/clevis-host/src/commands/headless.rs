use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use clevis_core::kernel::control::handle_control;
use clevis_core::{CoreError, Kernel, KernelOptions};
use clevis_rpc::{
    decode_control_frame, encode_response, ControlFrame, RpcError, RpcRequest, RpcResponse,
    CONTROL_PROTOCOL_VERSION, CONTROL_PROTOCOL_VERSION_V2, RPC_VERSION,
};
use clevis_trust::hex_encode;

const MAX_FRAME_BYTES: u64 = 16 * 1024 * 1024;

struct HeadlessArgs {
    config_root: Option<PathBuf>,
    config_file: Option<PathBuf>,
    plugin_dirs: Vec<PathBuf>,
    control_socket: Option<PathBuf>,
}

fn parse_args(args: &[String]) -> Result<HeadlessArgs, String> {
    let mut parsed = HeadlessArgs {
        config_root: None,
        config_file: None,
        plugin_dirs: Vec::new(),
        control_socket: None,
    };
    let mut index = 0;
    while index < args.len() {
        let take = |index: &mut usize, flag: &str| -> Result<String, String> {
            *index += 1;
            args.get(*index)
                .cloned()
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        match args[index].as_str() {
            "--config-root" => {
                parsed.config_root = Some(PathBuf::from(take(&mut index, "--config-root")?));
            }
            "--config" => {
                parsed.config_file = Some(PathBuf::from(take(&mut index, "--config")?));
            }
            "--plugin-dir" => {
                parsed
                    .plugin_dirs
                    .push(PathBuf::from(take(&mut index, "--plugin-dir")?));
            }
            "--control-socket" => {
                parsed.control_socket = Some(PathBuf::from(take(&mut index, "--control-socket")?));
            }
            other => return Err(format!("unknown headless option: {other}")),
        }
        index += 1;
    }
    if parsed.config_root.is_some() && parsed.config_file.is_some() {
        return Err("specify either --config-root DIR or --config FILE, not both".into());
    }
    if parsed.plugin_dirs.is_empty() {
        if let Ok(dir) = std::env::var("CLEVIS_PLUGIN_DIR") {
            if !dir.trim().is_empty() {
                parsed.plugin_dirs.push(PathBuf::from(dir.trim()));
            }
        }
    }
    Ok(parsed)
}

/// Headless kernel host: opens the validated profile, starts only the kernel
/// control socket (no UI renderer, settings window, autostart or v-kernel
/// autostart), and accepts v1/v2 control envelopes.
pub fn headless_serve(args: &[String]) -> Result<(), String> {
    let parsed = parse_args(args)?;
    let profile = clevis_repo::profile::open_profile(
        parsed.config_root.as_deref(),
        parsed.config_file.as_deref(),
    )
    .map_err(|error| error.to_string())?;
    let socket = parsed
        .control_socket
        .clone()
        .unwrap_or_else(|| profile.control_socket.clone());
    // Embedded renderer plugins (ui-renderer/r-gpui) attach to this host's
    // authenticated control socket through the environment, matching legacy
    // serve. Kernel hosts use the per-v-kernel window model (P5 / N7).
    std::env::set_var("CLEVIS_HOST_CONTROL_SOCKET", &socket);
    if std::env::var_os("CLEVIS_UI_WINDOW_MODEL").is_none() {
        std::env::set_var("CLEVIS_UI_WINDOW_MODEL", "vkernel");
    }
    let mut options = KernelOptions::new();
    for dir in &parsed.plugin_dirs {
        options = options.with_plugin_dir(dir.clone());
    }
    let kernel = Kernel::open(profile, options).map_err(|error| error.to_string())?;

    if socket.exists() {
        std::fs::remove_file(&socket).map_err(|e| format!("remove stale control socket: {e}"))?;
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
    println!("headless kernel ready (no UI/autostart)");

    for stream in listener.incoming() {
        let mut stream = match stream {
            Ok(stream) => stream,
            Err(error) => {
                eprintln!("accept control connection failed: {error}");
                continue;
            }
        };
        if let Err(error) = handle_connection(&kernel, &mut stream, &token) {
            eprintln!("control connection error: {error}");
        }
    }
    Ok(())
}

fn handle_connection(
    kernel: &std::sync::Arc<Kernel>,
    stream: &mut UnixStream,
    token: &str,
) -> Result<(), String> {
    if let Some(response) = read_envelope(kernel, stream, token) {
        write_response(stream, &response)?;
    }
    Ok(())
}

fn read_envelope(
    kernel: &std::sync::Arc<Kernel>,
    stream: &mut UnixStream,
    token: &str,
) -> Option<RpcResponse> {
    if !peer_is_same_user(stream) {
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
    let mut frame_bytes = vec![0u8; len as usize];
    if stream.read_exact(&mut frame_bytes).is_err() {
        return Some(error_response(0, "BAD_FRAME", "truncated control frame"));
    }
    let frame = match decode_control_frame(&frame_bytes) {
        Ok(frame) => frame,
        Err(error) => {
            return Some(error_response(
                0,
                "DECODE",
                &format!("decode control envelope: {error}"),
            ))
        }
    };
    let protocol = frame.protocol();
    let request_id = frame.request_id();
    if protocol != CONTROL_PROTOCOL_VERSION && protocol != CONTROL_PROTOCOL_VERSION_V2 {
        return Some(error_response(
            request_id,
            "UNSUPPORTED_CONTROL_PROTOCOL",
            &format!("control protocol {protocol} is unsupported"),
        ));
    }
    if !constant_time_eq(frame.token(), token) {
        return Some(error_response(
            request_id,
            "AUTH_FAILED",
            "control socket authentication failed",
        ));
    }
    let target_hint = match &frame {
        ControlFrame::V1(_) => Some(clevis_kernel_api::VKernelId::parse("default").unwrap()),
        ControlFrame::V2(envelope) => match envelope.vkernel.as_deref() {
            Some(raw) => match clevis_kernel_api::VKernelId::parse(raw) {
                Ok(id) => Some(id),
                Err(error) => {
                    return Some(error_response(
                        request_id,
                        "VKERNEL_ID_INVALID",
                        &format!("invalid v-kernel id {raw:?}: {error}"),
                    ))
                }
            },
            None => None,
        },
    };
    let request = frame.into_request();
    Some(dispatch(kernel, target_hint.as_ref(), request))
}

fn dispatch(
    kernel: &std::sync::Arc<Kernel>,
    target_hint: Option<&clevis_kernel_api::VKernelId>,
    request: RpcRequest,
) -> RpcResponse {
    let request_id = request.id;
    if request.version != RPC_VERSION {
        return error_response(
            request_id,
            "UNSUPPORTED_VERSION",
            &format!(
                "RPC version {} does not match host {RPC_VERSION}",
                request.version
            ),
        );
    }
    if request.service == "/system/host/control"
        || request.service == "/system/host/vkernel"
        || request.service == "/system/vkernel"
    {
        return match handle_control(
            kernel,
            target_hint,
            "cli",
            &request.method,
            &request.payload,
        ) {
            Ok(payload) => ok_response(request_id, payload),
            Err(error) => {
                let (code, message) = core_error_parts(&error);
                error_response(request_id, &code, &message)
            }
        };
    }
    if request.service.starts_with("/system/host/") {
        return error_response(
            request_id,
            "NOT_SUPPORTED",
            "headless kernel does not implement legacy host control endpoints",
        );
    }
    let target = match target_hint {
        Some(id) => id.clone(),
        None => match clevis_kernel_api::VKernelId::parse(&kernel.current_vkernel()) {
            Ok(id) => id,
            Err(error) => {
                return error_response(request_id, "VKERNEL_ID_INVALID", &error.to_string())
            }
        },
    };
    match kernel.invoke_vkernel_rpc(&target, "cli", request) {
        Ok(response) => response,
        Err(error) => {
            let (code, message) = core_error_parts(&error);
            error_response(request_id, &code, &message)
        }
    }
}

fn core_error_parts(error: &CoreError) -> (String, String) {
    match error {
        CoreError::Kernel { code, message } => (code.clone(), message.clone()),
        CoreError::PermissionDenied { .. } => ("PERMISSION_DENIED".into(), error.to_string()),
        CoreError::NotSupported(_) => ("NOT_SUPPORTED".into(), error.to_string()),
        CoreError::NotFound(_) => ("NOT_FOUND".into(), error.to_string()),
        CoreError::GenerationRetired(_) => ("GENERATION_RETIRED".into(), error.to_string()),
        CoreError::Timeout(_) => ("TIMEOUT".into(), error.to_string()),
        CoreError::Cancelled(_) => ("CANCELLED".into(), error.to_string()),
        CoreError::Policy(_) => ("POLICY_DENIED".into(), error.to_string()),
        _ => ("CONTROL_ERROR".into(), error.to_string()),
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

fn token_path(socket: &Path) -> PathBuf {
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
