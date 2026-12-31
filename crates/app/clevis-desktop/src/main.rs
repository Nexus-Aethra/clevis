//! Clevis desktop entry: opens the Kernel host if needed and activates the
//! default v-kernel instance that owns the GPUI window. Pass `--compact` to
//! launch the compact (small-window) layout. On Windows the launcher remains
//! resident in the notification area so the host and window can be reopened.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use clevis_platform::ipc::{token_path, ControlStream};
use clevis_repo::profile::Profile;
use clevis_rpc::{
    encode_control_v2, ControlEnvelopeV2, RpcRequest, CONTROL_PROTOCOL_VERSION_V2, RPC_VERSION,
};

#[cfg(windows)]
mod tray;

const DEFAULT_PLUGINS: &str = "ui-bridge,ui-renderer";

#[cfg(windows)]
pub(crate) struct DesktopContext {
    pub(crate) install_root: PathBuf,
    pub(crate) host: PathBuf,
    pub(crate) plugin_dir: PathBuf,
    pub(crate) profile: Profile,
    pub(crate) last_compact: std::sync::atomic::AtomicBool,
}

fn main() {
    if let Err(error) = run() {
        write_log_line(&format!("clevis-desktop failed: {error}"));
        #[cfg(windows)]
        show_windows_error(&error);
        #[cfg(not(windows))]
        eprintln!("clevis-desktop: {error}");
        std::process::exit(1);
    }
}

#[derive(Debug, Clone)]
struct LaunchArgs {
    compact: bool,
    root_override: Option<PathBuf>,
}

fn parse_args() -> Result<LaunchArgs, String> {
    let mut parsed = LaunchArgs {
        compact: false,
        root_override: std::env::var_os("CLEVIS_INSTALL_ROOT").map(PathBuf::from),
    };
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--compact" | "--small" => parsed.compact = true,
            "--root" => {
                return Err("--root requires a value; set CLEVIS_INSTALL_ROOT instead".into());
            }
            other => return Err(format!("unknown desktop option: {other}")),
        }
    }
    Ok(parsed)
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let install_root = resolve_install_root(args.root_override.as_deref())?;
    let host = host_binary(&install_root)?;
    let plugin_dir = install_root.join("plugins");
    if !plugin_dir.is_dir() {
        return Err(format!(
            "plugin directory missing: {} (expected an installed Clevis layout)",
            plugin_dir.display()
        ));
    }
    let profile = ensure_profile()?;
    #[cfg(windows)]
    {
        let ctx = std::sync::Arc::new(DesktopContext {
            install_root,
            host,
            plugin_dir,
            profile,
            last_compact: std::sync::atomic::AtomicBool::new(args.compact),
        });
        tray::run(ctx, args.compact)
    }
    #[cfg(not(windows))]
    {
        open_window_action(&host, &plugin_dir, &profile, args.compact)
    }
}

/// Open (or reopen) the default v-kernel window. If the Kernel host is not
/// running it is spawned first; otherwise the default instance is restarted
/// with the requested window mode.
fn open_window_action(
    host: &Path,
    plugin_dir: &Path,
    profile: &Profile,
    compact: bool,
) -> Result<(), String> {
    let socket = &profile.control_socket;
    if control_connect(socket).is_err() {
        spawn_host(host, plugin_dir, profile, compact)?;
        let token = read_token(socket)?;
        let desired = window_mode_name(compact);
        let effective = read_ui_window_mode(socket, &token)?.unwrap_or_else(|| desired.to_string());
        if effective == desired {
            return Ok(());
        }
    }
    reopen_window_on_running_host(socket, compact)
}

/// Waits until the embedded GPUI renderer has created its window before the
/// legacy stop/start reopen (kept as a fallback for renderers without the
/// `open_window` capability). Stopping a v-kernel immediately after plugin
/// startup can unload the renderer DLL while GPUI is still initializing its
/// Windows graphics state.
fn wait_for_ui_settled(socket: &Path, token: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match send_service_payload(
            socket,
            token,
            Some("default"),
            "/ui/render/r-gpui",
            "info",
            "{}",
        ) {
            Ok(raw) => {
                let value = serde_json::from_slice::<serde_json::Value>(&raw).ok();
                let running = value
                    .as_ref()
                    .and_then(|value| value.get("ui_running").and_then(serde_json::Value::as_bool))
                    .unwrap_or(false);
                let windows = value
                    .as_ref()
                    .and_then(|value| {
                        value
                            .get("window_count")
                            .and_then(serde_json::Value::as_u64)
                    })
                    .unwrap_or(0);
                if running && windows > 0 {
                    std::thread::sleep(Duration::from_millis(500));
                    return;
                }
                // A renderer that reports its UI thread has already finished
                // (the user closed the window) is quiescent: no initialization
                // is pending and the instance can be stopped right away.
                let stopped = value
                    .as_ref()
                    .and_then(|value| value.get("ui_stopped").and_then(serde_json::Value::as_bool))
                    .unwrap_or(false);
                if stopped && windows == 0 {
                    return;
                }
            }
            Err(error) => {
                if error.contains("NOT_FOUND") || error.contains("SERVICE_NOT_FOUND") {
                    return;
                }
                if error.contains("PERMISSION_DENIED") {
                    std::thread::sleep(Duration::from_millis(1000));
                    return;
                }
            }
        }
        if Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn ui_renderer_info(socket: &Path, token: &str) -> Result<serde_json::Value, String> {
    let raw = send_service_payload(
        socket,
        token,
        Some("default"),
        "/ui/render/r-gpui",
        "info",
        "{}",
    )?;
    serde_json::from_slice::<serde_json::Value>(&raw)
        .map_err(|error| format!("decode ui-renderer info: {error}"))
}

/// Polls the renderer until it reports a live window. Used after opening the
/// window in process (or after starting the instance) instead of the old
/// unconditional settle wait.
fn wait_for_ui_ready(socket: &Path, token: &str, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        match ui_renderer_info(socket, token) {
            Ok(value) => {
                let running = value
                    .get("ui_running")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let windows = value
                    .get("window_count")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                if running && windows > 0 {
                    return Ok(());
                }
            }
            Err(error) => {
                if error.contains("NOT_FOUND") || error.contains("SERVICE_NOT_FOUND") {
                    return Err(format!("ui-renderer service is not available: {error}"));
                }
                if error.contains("PERMISSION_DENIED") {
                    // Permission failures do not become success: keep waiting
                    // until the deadline reports the window as open or the
                    // caller surfaces the timeout.
                }
            }
        }
        if Instant::now() >= deadline {
            return Err("embedded UI window did not open in time".to_string());
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}

fn request_open_window(socket: &Path, token: &str, compact: bool) -> Result<(), String> {
    let payload = serde_json::json!({ "window_mode": window_mode_name(compact) });
    send_service_payload(
        socket,
        token,
        Some("default"),
        "/ui/render/r-gpui",
        "open_window",
        &payload.to_string(),
    )
    .map(|_| ())
}

fn missing_open_window_capability(error: &str) -> bool {
    // Only an older renderer that has no `open_window` method qualifies for
    // the legacy stop/start reopen. A renderer that is not loaded at all
    // (service not found) must not tear the instance down: report the
    // error instead.
    if error.contains("unknown ui-renderer method") {
        return true;
    }
    (error.contains("NOT_FOUND") || error.contains("SERVICE_NOT_FOUND"))
        && !error.contains("service not found")
}

/// A renderer whose GPUI event-loop thread has already finished cannot reopen
/// windows in process (a second `application().run()` is not allowed); the
/// only way to recover is to restart the plugin instance via stop/start.
fn exited_ui_thread(error: &str) -> bool {
    error.contains("UI thread has exited")
}

/// Historical reopen: stop the default instance, switch the persisted window
/// mode and start a fresh instance (reloads the renderer plugin). Retained
/// only as a fallback for renderer versions without `open_window`.
fn reopen_window_legacy(socket: &Path, token: &str, compact: bool) -> Result<(), String> {
    wait_for_ui_settled(socket, token);
    send_control(socket, token, Some("default"), "vkernel.stop", "{}")
        .map_err(|error| format!("stop default v-kernel: {error}"))?;
    std::thread::sleep(Duration::from_millis(120));
    update_ui_window_mode(socket, token, compact)?;
    send_control(socket, token, Some("default"), "vkernel.start", "{}")
        .map_err(|error| format!("start default v-kernel: {error}"))?;
    wait_for_ui_ready(socket, token, Duration::from_secs(20))
}

fn reopen_window_on_running_host(socket: &Path, compact: bool) -> Result<(), String> {
    let token = read_token(socket)?;
    let status = send_control_payload(
        socket,
        &token,
        None,
        "vkernel.status",
        "{\"id\":\"default\"}",
    );
    let running = match status {
        Ok(raw) => serde_json::from_slice::<serde_json::Value>(&raw)
            .ok()
            .and_then(|value| value.get("running").and_then(serde_json::Value::as_bool))
            .unwrap_or(true),
        Err(_) => {
            let create_payload = serde_json::json!({
                "id": "default",
                "display_name": "Default",
                "plugins": ["ui-bridge", "ui-renderer"],
            });
            send_control(
                socket,
                &token,
                None,
                "vkernel.create",
                &create_payload.to_string(),
            )
            .map_err(|error| format!("create missing default v-kernel: {error}"))?;
            false
        }
    };
    if !running {
        update_ui_window_mode(socket, &token, compact)?;
        send_control(socket, &token, Some("default"), "vkernel.start", "{}")
            .map_err(|error| format!("start default v-kernel: {error}"))?;
        wait_for_ui_ready(socket, &token, Duration::from_secs(20))?;
        return Ok(());
    }
    // Fast path: ask the renderer plugin to recreate its window in process.
    match request_open_window(socket, &token, compact) {
        Ok(()) => {
            // Persist the preferred mode for future cold starts.
            let _ = update_ui_window_mode(socket, &token, compact);
            wait_for_ui_ready(socket, &token, Duration::from_secs(10))
        }
        Err(error) if missing_open_window_capability(&error) || exited_ui_thread(&error) => {
            reopen_window_legacy(socket, &token, compact)
        }
        Err(error) => Err(format!("open window: {error}")),
    }
}
fn window_mode_name(compact: bool) -> &'static str {
    if compact {
        "compact"
    } else {
        "standard"
    }
}

fn resolve_install_root(override_root: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(root) = override_root {
        return Ok(root.to_path_buf());
    }
    let exe = std::env::current_exe().map_err(|error| format!("current exe: {error}"))?;
    let exe_dir = exe
        .parent()
        .ok_or_else(|| "desktop executable has no parent directory".to_string())?;
    if exe_dir.file_name().and_then(|name| name.to_str()) == Some("bin") {
        if let Some(root) = exe_dir.parent() {
            return Ok(root.to_path_buf());
        }
    }
    if host_exists(exe_dir) {
        return Ok(exe_dir.to_path_buf());
    }
    if let Some(root) = exe_dir.parent() {
        if host_exists(&root.join("bin")) {
            return Ok(root.to_path_buf());
        }
    }
    Err(format!(
        "cannot locate clevis-host relative to {}; set CLEVIS_INSTALL_ROOT",
        exe.display()
    ))
}

fn host_exists(dir: &Path) -> bool {
    dir.join(host_file_name()).is_file()
}

fn host_file_name() -> &'static str {
    if cfg!(windows) {
        "clevis-host.exe"
    } else {
        "clevis-host"
    }
}

fn host_binary(root: &Path) -> Result<PathBuf, String> {
    let candidates = [
        root.join("bin").join(host_file_name()),
        root.join(host_file_name()),
    ];
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .ok_or_else(|| {
            format!(
                "clevis-host not found under {} (looked for bin/{} and {})",
                root.display(),
                host_file_name(),
                host_file_name()
            )
        })
}

fn ensure_profile() -> Result<Profile, String> {
    match clevis_repo::profile::open_profile(None, None) {
        Ok(profile) => Ok(profile),
        Err(open_error) => {
            let data_dir = default_data_dir();
            clevis_repo::profile::init_profile(None, None, &data_dir)
                .map_err(|error| format!("initialize profile ({open_error}): {error}"))
        }
    }
}

fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local).join("Clevis").join("data");
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("clevis");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("clevis");
    }
    std::env::temp_dir().join("clevis-data")
}

fn spawn_host(
    host: &Path,
    plugin_dir: &Path,
    profile: &Profile,
    compact: bool,
) -> Result<(), String> {
    let log_dir = profile.data_dir.join("log");
    let _ = std::fs::create_dir_all(&log_dir);
    let log_path = log_dir.join("desktop.log");
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok();
    let mut command = Command::new(host);
    command
        .arg("serve")
        .arg("--plugin-dir")
        .arg(plugin_dir)
        .arg("--default-plugins")
        .arg(DEFAULT_PLUGINS);
    command.env("CLEVIS_UI_WINDOW_MODE", window_mode_name(compact));
    if let Some(file) = log.as_ref() {
        if let Ok(stderr) = file.try_clone() {
            command.stdout(Stdio::from(
                file.try_clone().map_err(|error| error.to_string())?,
            ));
            command.stderr(Stdio::from(stderr));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut child = command
        .stdin(Stdio::null())
        .spawn()
        .map_err(|error| format!("spawn {}: {error}", host.display()))?;
    // Wait until the host is accepting authenticated control connections, and
    // surface an immediate exit (bad profile/plugin) instead of reporting success.
    let deadline = Instant::now() + Duration::from_secs(15);
    let token_file = token_path(&profile.control_socket);
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "{} exited during startup with {status}; see {}",
                host.display(),
                log_path.display()
            ));
        }
        if token_file.is_file() && control_connect(&profile.control_socket).is_ok() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for Kernel host control socket {}; see {}",
                profile.control_socket.display(),
                log_path.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn control_connect(socket: &Path) -> Result<ControlStream, std::io::Error> {
    ControlStream::connect(socket)
}

fn read_token(socket: &Path) -> Result<String, String> {
    let path = token_path(socket);
    std::fs::read_to_string(&path)
        .map(|text| text.trim().to_string())
        .map_err(|error| format!("read control token {}: {error}", path.display()))
}

fn read_ui_renderer_config(socket: &Path, token: &str) -> Result<serde_json::Value, String> {
    let raw = send_control_payload(
        socket,
        token,
        Some("default"),
        "vkernel.config_get",
        &serde_json::json!({ "plugin_id": "ui-renderer" }).to_string(),
    )?;
    let current: serde_json::Value = if raw.is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_slice(&raw)
            .map_err(|error| format!("decode ui-renderer config: {error}"))?
    };
    let config = if current.get("found").and_then(serde_json::Value::as_bool) == Some(true) {
        let text = current
            .get("value")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim();
        if text.is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str::<serde_json::Value>(text)
                .ok()
                .filter(serde_json::Value::is_object)
                .unwrap_or_else(|| serde_json::json!({}))
        }
    } else {
        serde_json::json!({})
    };
    Ok(config)
}

fn read_ui_window_mode(socket: &Path, token: &str) -> Result<Option<String>, String> {
    let config = read_ui_renderer_config(socket, token)?;
    Ok(config
        .get("window_mode")
        .and_then(serde_json::Value::as_str)
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty()))
}

fn update_ui_window_mode(socket: &Path, token: &str, compact: bool) -> Result<(), String> {
    let mut config = read_ui_renderer_config(socket, token)?;
    config["window_mode"] = serde_json::json!(window_mode_name(compact));
    let text = serde_json::to_string(&config).map_err(|error| error.to_string())?;
    let payload = serde_json::json!({
        "plugin_id": "ui-renderer",
        "value": text,
    });
    send_control(
        socket,
        token,
        Some("default"),
        "vkernel.config_set",
        &payload.to_string(),
    )
}

fn send_control(
    socket: &Path,
    token: &str,
    vkernel: Option<&str>,
    method: &str,
    payload: &str,
) -> Result<(), String> {
    send_control_payload(socket, token, vkernel, method, payload).map(|_| ())
}

fn send_control_payload(
    socket: &Path,
    token: &str,
    vkernel: Option<&str>,
    method: &str,
    payload: &str,
) -> Result<Vec<u8>, String> {
    send_service_payload(
        socket,
        token,
        vkernel,
        "/system/host/control",
        method,
        payload,
    )
}

fn send_service_payload(
    socket: &Path,
    token: &str,
    vkernel: Option<&str>,
    service: &str,
    method: &str,
    payload: &str,
) -> Result<Vec<u8>, String> {
    let mut stream = ControlStream::connect(socket)
        .map_err(|error| format!("connect {}: {error}", socket.display()))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(45)))
        .map_err(|error| format!("set read timeout: {error}"))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(15)))
        .map_err(|error| format!("set write timeout: {error}"))?;
    let envelope = ControlEnvelopeV2 {
        protocol: CONTROL_PROTOCOL_VERSION_V2,
        token: token.to_string(),
        vkernel: vkernel.map(str::to_string),
        request: RpcRequest {
            version: RPC_VERSION,
            id: 1,
            service: service.into(),
            method: method.into(),
            payload: payload.as_bytes().to_vec(),
        },
    };
    let bytes = encode_control_v2(&envelope).map_err(|error| error.to_string())?;
    stream
        .write_all(&(bytes.len() as u64).to_be_bytes())
        .and_then(|_| stream.write_all(&bytes))
        .map_err(|error| format!("send {method}: {error}"))?;
    let mut len_bytes = [0u8; 8];
    stream
        .read_exact(&mut len_bytes)
        .map_err(|error| format!("read {method} length: {error}"))?;
    let len = u64::from_be_bytes(len_bytes);
    if len == 0 || len > 16 * 1024 * 1024 {
        return Err(format!("invalid response length for {method}: {len}"));
    }
    let mut body = vec![0u8; len as usize];
    stream
        .read_exact(&mut body)
        .map_err(|error| format!("read {method} response: {error}"))?;
    let response: clevis_rpc::RpcResponse = bincode::deserialize(&body)
        .map_err(|error| format!("decode {method} response: {error}"))?;
    if !response.ok {
        let detail = response
            .error
            .map(|error| format!("{}: {}", error.code, error.message))
            .unwrap_or_else(|| "unknown control error".into());
        return Err(format!("{method} failed: {detail}"));
    }
    Ok(response.payload)
}

#[cfg(windows)]
pub(crate) fn host_running(profile: &Profile) -> bool {
    control_connect(&profile.control_socket).is_ok()
}

#[cfg(windows)]
fn shutdown_host(socket: &Path) -> Result<(), String> {
    let token = read_token(socket)?;
    send_control(socket, &token, None, "host.shutdown", "{}")
}

#[cfg(windows)]
fn wait_host_stopped(socket: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if control_connect(socket).is_err() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(windows)]
pub(crate) fn restart_host_action(ctx: &DesktopContext) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    let socket = &ctx.profile.control_socket;
    if control_connect(socket).is_ok() {
        let _ = shutdown_host(socket);
        if !wait_host_stopped(socket, Duration::from_secs(10)) {
            return Err("clevis-host did not stop within 10 seconds".to_string());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let compact = ctx.last_compact.load(Ordering::SeqCst);
    open_window_action(&ctx.host, &ctx.plugin_dir, &ctx.profile, compact)
}

#[cfg(windows)]
pub(crate) fn shutdown_host_action(ctx: &DesktopContext) {
    let socket = &ctx.profile.control_socket;
    if control_connect(socket).is_ok() {
        if let Err(error) = shutdown_host(socket) {
            write_log_line(&format!("clevis-desktop: shutdown host failed: {error}"));
            return;
        }
        let _ = wait_host_stopped(socket, Duration::from_secs(5));
    }
}

#[cfg(windows)]
pub(crate) fn report_action_error(context: &str, error: &str) {
    let message = format!("{context}: {error}");
    write_log_line(&format!("clevis-desktop action failed: {message}"));
    show_windows_error(&message);
}

fn write_log_line(line: &str) {
    let data_dir = default_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let path = data_dir.join("desktop-error.log");
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}

#[cfg(windows)]
fn show_windows_error(message: &str) {
    use std::os::windows::ffi::OsStrExt;
    let title: Vec<u16> = std::ffi::OsStr::new("Clevis")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let text: Vec<u16> = std::ffi::OsStr::new(message)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            utype: u32,
        ) -> i32;
    }
    unsafe {
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), 0x10);
    }
}
