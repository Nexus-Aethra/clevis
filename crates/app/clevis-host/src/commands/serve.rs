use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use clevis_core::kernel::control::handle_control;
use clevis_core::{CoreError, Kernel, KernelOptions, VKernelSpec};
use clevis_kernel_api::VKernelId;
use clevis_platform::fs::write_private_file;
use clevis_platform::ipc::{token_path, ControlListener, ControlStream};
use clevis_rpc::{
    decode_control_frame, encode_response, ControlFrame, RpcError, RpcRequest, RpcResponse,
    CONTROL_PROTOCOL_VERSION, CONTROL_PROTOCOL_VERSION_V2, RPC_VERSION,
};

const MAX_FRAME_BYTES: u64 = 16 * 1024 * 1024;
const DEFAULT_VKERNEL_PLUGINS: &[&str] = &["ui-bridge", "ui-renderer"];

static HOST_SHUTDOWN: AtomicBool = AtomicBool::new(false);

struct ServeArgs {
    config_root: Option<PathBuf>,
    config_file: Option<PathBuf>,
    plugin_dirs: Vec<PathBuf>,
    control_socket: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    default_plugins: Option<Vec<String>>,
}

fn parse_args(args: &[String]) -> Result<ServeArgs, String> {
    let mut parsed = ServeArgs {
        config_root: None,
        config_file: None,
        plugin_dirs: Vec::new(),
        control_socket: None,
        data_dir: None,
        default_plugins: None,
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
            "--data-dir" => {
                parsed.data_dir = Some(PathBuf::from(take(&mut index, "--data-dir")?));
            }
            "--default-plugins" => {
                let raw = take(&mut index, "--default-plugins")?;
                let plugins: Vec<String> = raw
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_string)
                    .collect();
                if plugins.is_empty() {
                    return Err("--default-plugins requires at least one plugin id".into());
                }
                parsed.default_plugins = Some(plugins);
            }
            other => return Err(format!("unknown serve option: {other}")),
        }
        index += 1;
    }
    if parsed.config_root.is_some() && parsed.config_file.is_some() {
        return Err("specify either --config-root DIR or --config FILE, not both".into());
    }
    Ok(parsed)
}

/// Kernel host: opens the validated profile, serves the authenticated kernel /
/// v-kernel control plane, and boots the default v-kernel instance when one is
/// configured. UI renderer plugins in the instance attach to the same control
/// endpoint and open their GPUI window for the instance.
pub fn serve(args: &[String]) -> Result<(), String> {
    let parsed = parse_args(args)?;
    let profile = match clevis_repo::profile::open_profile(
        parsed.config_root.as_deref(),
        parsed.config_file.as_deref(),
    ) {
        Ok(profile) => profile,
        Err(error) if parsed.data_dir.is_some() => {
            let data_dir = parsed.data_dir.as_ref().expect("data_dir checked");
            clevis_repo::profile::init_profile(
                parsed.config_root.as_deref(),
                parsed.config_file.as_deref(),
                data_dir,
            )
            .map_err(|init_error| {
                format!("profile init failed after open error ({error}): {init_error}")
            })?
        }
        Err(error) => return Err(error.to_string()),
    };
    let socket = parsed
        .control_socket
        .clone()
        .unwrap_or_else(|| profile.control_socket.clone());
    std::env::set_var("CLEVIS_HOST_CONTROL_SOCKET", &socket);
    let mut options = KernelOptions::new().with_service_pin_rebind(true);
    for dir in &parsed.plugin_dirs {
        options = options.with_plugin_dir(dir.clone());
    }
    if parsed.plugin_dirs.is_empty() {
        // Installed layout: <install_root>/bin/clevis-host + <install_root>/plugins.
        if let Ok(exe) = std::env::current_exe() {
            if let Some(root) = exe.parent().and_then(|bin| bin.parent()) {
                let installed_plugins = root.join("plugins");
                if installed_plugins.is_dir() {
                    options = options.with_plugin_dir(installed_plugins);
                }
            }
        }
    }
    let kernel = Arc::new(Kernel::open(profile, options).map_err(|error| error.to_string())?);

    let listener = ControlListener::bind(&socket)
        .map_err(|error| format!("bind control endpoint {}: {error}", socket.display()))?;
    let token = generate_token()?;
    let token_file = token_path(&socket);
    write_private_file(&token_file, format!("{token}\n").as_bytes())
        .map_err(|error| format!("write control token {}: {error}", token_file.display()))?;

    println!("control socket: {}", listener.display_endpoint(&socket));
    println!("control token file: {}", token_file.display());

    let default_plugins = parsed
        .default_plugins
        .clone()
        .or_else(|| kernel.profile().default_public_plugins.clone())
        .unwrap_or_else(|| {
            DEFAULT_VKERNEL_PLUGINS
                .iter()
                .map(|id| (*id).to_string())
                .collect()
        });
    ensure_default_vkernel(&kernel, &default_plugins)?;
    println!(
        "kernel ready; v-kernels: {}",
        kernel
            .list_vkernels_response()
            .map(|list| list.vkernels.len())
            .unwrap_or(0)
    );

    listener
        .set_nonblocking(true)
        .map_err(|error| format!("set control listener nonblocking: {error}"))?;
    loop {
        match listener.accept() {
            Ok(stream) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                let kernel = Arc::clone(&kernel);
                let token = token.clone();
                std::thread::Builder::new()
                    .name("clevis-control-conn".into())
                    .spawn(move || {
                        let mut stream = stream;
                        if let Err(error) = handle_connection(&kernel, &mut stream, &token) {
                            eprintln!("control connection error: {error}");
                        }
                    })
                    .ok();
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
    let _ = std::fs::remove_file(&token_file);
    Ok(())
}

fn ensure_default_vkernel(kernel: &Arc<Kernel>, plugins: &[String]) -> Result<VKernelId, String> {
    let id = VKernelId::parse("default")
        .map_err(|error| format!("invalid default v-kernel id: {error}"))?;
    if kernel.vkernel_info(&id).is_err() {
        let services = kernel
            .profile()
            .default_kernel_services
            .clone()
            .unwrap_or_else(|| vec!["nexusdb".to_string(), "storage-data".to_string()]);
        let requested = if plugins.is_empty() {
            DEFAULT_VKERNEL_PLUGINS
                .iter()
                .map(|id| (*id).to_string())
                .collect::<Vec<_>>()
        } else {
            plugins.to_vec()
        };
        let available = requested
            .into_iter()
            .filter(|plugin_id| kernel.catalog_contains_plugin(plugin_id))
            .collect::<Vec<_>>();
        kernel
            .create_vkernel(
                VKernelSpec::new(id.as_str())
                    .display_name("Default")
                    .kernel_services(services)
                    .plugins(available),
            )
            .map_err(|error| format!("create default v-kernel {id}: {error}"))?;
    }
    let info = kernel
        .vkernel_info(&id)
        .map_err(|error| format!("read v-kernel {id}: {error}"))?;
    if info.enabled && !info.running {
        if let Err(first_error) = kernel.start_vkernel(&id) {
            // Upgrades in place change plugin DLL hashes while the persisted
            // default instance still pins the previous release's hashes.
            // Re-pin against the current catalog and retry once.
            if matches!(
                first_error.kernel_code(),
                Some("PIN_MISMATCH") | Some("ARTIFACT_MISSING")
            ) {
                kernel
                    .rebind_catalog_pins_for_upgrade(&id)
                    .map_err(|error| {
                        format!("rebind default v-kernel pins ({first_error}): {error}")
                    })?;
                kernel.start_vkernel(&id).map_err(|error| {
                    format!("start v-kernel {id} after refreshing pins ({first_error}): {error}")
                })?;
            } else {
                return Err(format!("start v-kernel {id}: {first_error}"));
            }
        }
    }
    Ok(id)
}

fn handle_connection(
    kernel: &Arc<Kernel>,
    stream: &mut ControlStream,
    token: &str,
) -> Result<(), String> {
    if let Some(response) = read_envelope(kernel, stream, token) {
        write_response(stream, &response)?;
    }
    Ok(())
}

fn read_envelope(
    kernel: &Arc<Kernel>,
    stream: &mut ControlStream,
    token: &str,
) -> Option<RpcResponse> {
    if !stream.peer_is_same_user() {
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
        // V1 frames carry no explicit target v-kernel: resolve against the
        // kernel's current v-kernel (after `vkernel switch`) like non-control
        // RPC dispatch below, rather than pinning every request to default.
        ControlFrame::V1(_) => None,
        ControlFrame::V2(envelope) => match envelope.vkernel.as_deref() {
            Some(raw) => match VKernelId::parse(raw) {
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
    if request.service == "/system/host/control" && request.method == "host.shutdown" {
        HOST_SHUTDOWN.store(true, Ordering::SeqCst);
        return Some(ok_response(request_id, b"{\"ok\":true}".to_vec()));
    }
    Some(dispatch(kernel, target_hint.as_ref(), request))
}

fn dispatch(
    kernel: &Arc<Kernel>,
    target_hint: Option<&VKernelId>,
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
    if request.service == "/system/host/apply" && request.method == "apply" {
        // Legacy CLI/TUI apply endpoint: forward to the unified kernel.apply
        // attribute pipeline (scope policies, grants, deletions).
        return match handle_control(kernel, target_hint, "cli", "kernel.apply", &request.payload) {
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
            "kernel host does not implement legacy host control endpoints",
        );
    }
    let target = match target_hint {
        Some(id) => id.clone(),
        None => match VKernelId::parse(&kernel.current_vkernel()) {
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

fn write_response(stream: &mut ControlStream, response: &RpcResponse) -> Result<(), String> {
    let response_bytes = encode_response(response).map_err(|error| error.to_string())?;
    let response_len = response_bytes.len() as u64;
    stream
        .write_all(&response_len.to_be_bytes())
        .map_err(|error| error.to_string())?;
    stream
        .write_all(&response_bytes)
        .map_err(|error| error.to_string())?;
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
    clevis_platform::random::token_hex(32)
        .map_err(|error| format!("generate control token entropy: {error}"))
}
