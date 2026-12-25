use crate::control::ControlClient;
use crate::kernel::{
    DataDirInfo, KernelPluginOption, KernelPluginsResponse, KernelServicesResponse, KernelUiState,
};
use crate::launch::{LaunchEntriesResponse, LaunchEntryView};
use clevis_rpc::{AuditEvent, AuditListResponse, ControlSnapshot};
use clevis_ui::{ActionResponse, SyncResponse, UiSurface, UiTone};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum WorkerCommand {
    RefreshAdmin,
    AdminAction {
        label: String,
        method: String,
        payload: Value,
    },
    PackageLaunch {
        id: String,
        format: String,
    },
    RemoteAction {
        owner: String,
        surface_id: String,
        seq: u64,
        node_id: String,
        action: String,
        value: Option<Value>,
    },
    /// Stores a pasted clipboard image in /common/storage under the owner
    /// plugin's mount and dispatches the image paste action callback with a
    /// storage reference (never the image bytes).
    PasteImage {
        owner: String,
        surface_id: String,
        seq: u64,
        node_id: String,
        action: String,
        payload: Option<Value>,
        path: String,
        key: String,
        png: Vec<u8>,
        width: u32,
        height: u32,
    },
    SaveAppearance {
        mode: String,
        accent: String,
        theme: String,
    },
}

#[derive(Debug)]
pub enum WorkerEvent {
    Admin {
        snapshot: Option<ControlSnapshot>,
        audit: Vec<AuditEvent>,
        launch: Option<Vec<LaunchEntryView>>,
        launch_error: Option<String>,
        error: Option<String>,
    },
    Remote {
        changed: bool,
        surfaces: Vec<UiSurface>,
        error: Option<String>,
    },
    Notice {
        text: String,
        tone: UiTone,
    },
    PackageResult {
        id: String,
        format: String,
        message: String,
        tone: UiTone,
    },
    /// Polled kernel control-plane view for the Kernel / Data location pages.
    Kernel {
        state: Box<KernelUiState>,
    },
}

pub fn spawn_worker(
    client: ControlClient,
    stop: Arc<AtomicBool>,
) -> (Sender<WorkerCommand>, Receiver<WorkerEvent>, JoinHandle<()>) {
    let (command_tx, command_rx) = std::sync::mpsc::channel();
    let (event_tx, event_rx) = std::sync::mpsc::channel();
    let handle = thread::Builder::new()
        .name("clevis-ui-worker".into())
        .spawn(move || run_worker(client, command_rx, event_tx, stop))
        .expect("spawn ui worker");
    (command_tx, event_rx, handle)
}

fn save_appearance(
    client: &ControlClient,
    mode: &str,
    accent: &str,
    theme: &str,
) -> Result<(), String> {
    let mut config = client
        .control_json("config.get", &json!({"plugin_id": "ui-renderer"}))
        .ok()
        .filter(|value| value.get("found").and_then(Value::as_bool) == Some(true))
        .and_then(|value| {
            value
                .get("config")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if let Some(map) = config.as_object_mut() {
        map.insert("theme_mode".into(), json!(mode));
        map.insert("accent".into(), json!(accent));
        map.insert("theme".into(), json!(theme));
    }
    let config_text = serde_json::to_string(&config).map_err(|error| error.to_string())?;
    client
        .control_json(
            "config.set",
            &json!({
                "plugin_id": "ui-renderer",
                "config": config_text,
                "reload": false,
            }),
        )
        .map(|_| ())
        .map_err(|error| shorten(error, 240))
}

fn send(event_tx: &Sender<WorkerEvent>, event: WorkerEvent) -> bool {
    event_tx.send(event).is_ok()
}

fn notice(event_tx: &Sender<WorkerEvent>, text: String, tone: UiTone) -> bool {
    send(event_tx, WorkerEvent::Notice { text, tone })
}

fn shorten(text: String, max: usize) -> String {
    if text.chars().count() <= max {
        return text;
    }
    let mut short: String = text.chars().take(max.saturating_sub(3)).collect();
    short.push_str("...");
    short
}

fn run_worker(
    client: ControlClient,
    command_rx: Receiver<WorkerCommand>,
    event_tx: Sender<WorkerEvent>,
    stop: Arc<AtomicBool>,
) {
    let mut next_admin_poll = Instant::now();
    let mut next_remote_poll = Instant::now();
    let mut bridge_id: Option<String> = None;
    let mut since_seq: Option<u64> = None;
    let mut last_admin: Option<(ControlSnapshot, Vec<AuditEvent>)> = None;
    let mut last_admin_error: Option<String> = None;
    let mut last_launch: Option<Vec<LaunchEntryView>> = None;
    let mut last_launch_error: Option<String> = None;
    let mut last_remote: Vec<UiSurface> = Vec::new();
    let mut last_remote_error: Option<String> = None;
    let mut next_kernel_poll = Instant::now();
    let mut last_kernel = KernelUiState::default();
    let mut kernel_sent = false;

    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        while let Ok(command) = command_rx.try_recv() {
            match command {
                WorkerCommand::RefreshAdmin => {
                    next_admin_poll = Instant::now();
                    next_kernel_poll = Instant::now();
                }
                WorkerCommand::AdminAction {
                    label,
                    method,
                    payload,
                } => {
                    let (text, tone) = match client.control_json(&method, &payload) {
                        Ok(_) => (format!("{label}: ok"), UiTone::Success),
                        Err(error) => (shorten(format!("{label}: {error}"), 640), UiTone::Danger),
                    };
                    if !notice(&event_tx, text, tone) {
                        return;
                    }
                    next_admin_poll = Instant::now();
                    next_kernel_poll = Instant::now();
                }
                WorkerCommand::SaveAppearance {
                    mode,
                    accent,
                    theme,
                } => {
                    if let Err(error) = save_appearance(&client, &mode, &accent, &theme) {
                        if !notice(
                            &event_tx,
                            format!("Appearance save failed: {error}"),
                            UiTone::Danger,
                        ) {
                            return;
                        }
                    }
                }
                WorkerCommand::PackageLaunch { id, format } => {
                    let payload = json!({"id": id, "formats": [format]});
                    let (message, tone) = match client.control_json_timeout(
                        "launch.package",
                        &payload,
                        Duration::from_secs(180),
                    ) {
                        Ok(value) => (package_success_message(&value, &format), UiTone::Success),
                        Err(error) => (
                            format!("Package build failed: {}", shorten(error, 500)),
                            UiTone::Danger,
                        ),
                    };
                    if !send(
                        &event_tx,
                        WorkerEvent::PackageResult {
                            id,
                            format,
                            message,
                            tone,
                        },
                    ) {
                        return;
                    }
                    next_admin_poll = Instant::now();
                }
                WorkerCommand::PasteImage {
                    owner,
                    surface_id,
                    seq,
                    node_id,
                    action,
                    payload,
                    path,
                    key,
                    png,
                    width,
                    height,
                } => {
                    #[derive(serde::Serialize)]
                    struct StoragePutRequest {
                        path: String,
                        key: String,
                        payload: Vec<u8>,
                    }
                    let Some(current_bridge) = bridge_id.clone() else {
                        if !notice(
                            &event_tx,
                            "UI bridge is not connected yet".into(),
                            UiTone::Warning,
                        ) {
                            return;
                        }
                        next_remote_poll = Instant::now();
                        continue;
                    };
                    let request = StoragePutRequest {
                        path: path.clone(),
                        key: key.clone(),
                        payload: png.clone(),
                    };
                    let encoded = match clevis_rpc::encode_typed(&request) {
                        Ok(bytes) => bytes,
                        Err(error) => {
                            if !notice(
                                &event_tx,
                                format!("Paste image encode failed: {error}"),
                                UiTone::Danger,
                            ) {
                                return;
                            }
                            continue;
                        }
                    };
                    let mut hex = String::with_capacity(encoded.len() * 2);
                    for byte in &encoded {
                        use std::fmt::Write as _;
                        let _ = write!(&mut hex, "{byte:02x}");
                    }
                    let stored = client.control_json_timeout(
                        "call",
                        &json!({
                            "service": "/common/storage",
                            "method": "put",
                            "payload_hex": hex,
                            "caller": "cli",
                        }),
                        Duration::from_secs(10),
                    );
                    if let Err(error) = stored {
                        if !notice(
                            &event_tx,
                            format!("Paste image storage failed: {}", shorten(error, 200)),
                            UiTone::Danger,
                        ) {
                            return;
                        }
                        next_remote_poll = Instant::now();
                        continue;
                    }
                    let action_payload = json!({
                        "bridge_id": current_bridge,
                        "owner": owner,
                        "surface_id": surface_id,
                        "seq": seq,
                        "node_id": node_id,
                        "action": action,
                        "value": {
                            "storage_path": path,
                            "key": key,
                            "mime": "image/png",
                            "bytes": png.len(),
                            "width": width,
                            "height": height,
                        },
                    });
                    let _ = payload;
                    match client.ui_json("action", &action_payload) {
                        Ok(value) => {
                            if let Err(error) = serde_json::from_value::<ActionResponse>(value) {
                                if !notice(
                                    &event_tx,
                                    format!("action response decode failed: {error}"),
                                    UiTone::Danger,
                                ) {
                                    return;
                                }
                            }
                        }
                        Err(error) => {
                            if !notice(
                                &event_tx,
                                shorten(format!("paste image action: {error}"), 240),
                                UiTone::Danger,
                            ) {
                                return;
                            }
                        }
                    }
                    next_remote_poll = Instant::now();
                }
                WorkerCommand::RemoteAction {
                    owner,
                    surface_id,
                    seq,
                    node_id,
                    action,
                    value,
                } => {
                    let Some(current_bridge) = bridge_id.clone() else {
                        if !notice(
                            &event_tx,
                            "UI bridge is not connected yet".into(),
                            UiTone::Warning,
                        ) {
                            return;
                        }
                        next_remote_poll = Instant::now();
                        continue;
                    };
                    let mut payload = json!({
                        "bridge_id": current_bridge,
                        "owner": owner,
                        "surface_id": surface_id,
                        "seq": seq,
                        "node_id": node_id,
                        "action": action,
                    });
                    if let Some(value) = value {
                        payload["value"] = value;
                    }
                    match client.ui_json("action", &payload) {
                        Ok(value) => {
                            if let Err(error) = serde_json::from_value::<ActionResponse>(value) {
                                if !notice(
                                    &event_tx,
                                    format!("action response decode failed: {error}"),
                                    UiTone::Danger,
                                ) {
                                    return;
                                }
                            }
                        }
                        Err(error) => {
                            if !notice(
                                &event_tx,
                                shorten(format!("{owner} / {action}: {error}"), 240),
                                UiTone::Danger,
                            ) {
                                return;
                            }
                        }
                    }
                    next_remote_poll = Instant::now();
                }
            }
        }

        let now = Instant::now();
        if now >= next_remote_poll {
            let request = json!({
                "bridge_id": bridge_id,
                "since_seq": since_seq,
            });
            match client.ui_json("sync", &request).and_then(|value| {
                serde_json::from_value::<SyncResponse>(value)
                    .map_err(|error| format!("decode ui sync: {error}"))
            }) {
                Ok(response) => {
                    bridge_id = Some(response.bridge_id);
                    since_seq = Some(response.seq);
                    let changed = response.changed;
                    if changed {
                        last_remote = response.surfaces;
                    }
                    let error_changed = last_remote_error.is_some();
                    last_remote_error = None;
                    if changed || error_changed {
                        if !send(
                            &event_tx,
                            WorkerEvent::Remote {
                                changed,
                                surfaces: last_remote.clone(),
                                error: None,
                            },
                        ) {
                            return;
                        }
                    }
                    // Poll fast enough that live streaming surface updates
                    // reach the window in several visible frames per second
                    // without flooding the control socket (~12 Hz when idle).
                    next_remote_poll = Instant::now() + Duration::from_millis(80);
                }
                Err(error) => {
                    let error = shorten(error, 300);
                    if last_remote_error.as_deref() != Some(error.as_str()) {
                        last_remote_error = Some(error.clone());
                        if !send(
                            &event_tx,
                            WorkerEvent::Remote {
                                changed: false,
                                surfaces: Vec::new(),
                                error: Some(error),
                            },
                        ) {
                            return;
                        }
                    }
                    next_remote_poll = Instant::now() + Duration::from_millis(900);
                }
            }
        }

        let now = Instant::now();
        if now >= next_admin_poll {
            let admin_result = fetch_admin(&client);
            let launch_result = fetch_launch(&client);
            let launch_error = launch_result
                .as_ref()
                .err()
                .map(|error| shorten(error.clone(), 300));
            let launch = launch_result.ok();
            let launch_changed = match &launch {
                Some(entries) => last_launch.as_ref() != Some(entries),
                None => false,
            };
            let launch_error_changed = last_launch_error != launch_error;
            let launch_for_event = match &launch {
                Some(entries) => {
                    if launch_changed {
                        last_launch = Some(entries.clone());
                    }
                    last_launch.clone()
                }
                None => last_launch.clone(),
            };
            last_launch_error = launch_error.clone();
            match admin_result {
                Ok((snapshot, audit)) => {
                    let changed = match &last_admin {
                        Some((previous_snapshot, previous_audit)) => {
                            previous_snapshot != &snapshot || previous_audit != &audit
                        }
                        None => true,
                    };
                    let error_changed = last_admin_error.is_some();
                    last_admin = Some((snapshot.clone(), audit.clone()));
                    last_admin_error = None;
                    if changed || error_changed || launch_changed || launch_error_changed {
                        if !send(
                            &event_tx,
                            WorkerEvent::Admin {
                                snapshot: Some(snapshot),
                                audit,
                                launch: launch_for_event,
                                launch_error,
                                error: None,
                            },
                        ) {
                            return;
                        }
                    }
                    next_admin_poll = Instant::now() + Duration::from_millis(1200);
                }
                Err(error) => {
                    let error = shorten(error, 300);
                    if last_admin_error.as_deref() != Some(error.as_str())
                        || launch_changed
                        || launch_error_changed
                    {
                        last_admin_error = Some(error.clone());
                        if !send(
                            &event_tx,
                            WorkerEvent::Admin {
                                snapshot: None,
                                audit: Vec::new(),
                                launch: launch_for_event,
                                launch_error,
                                error: Some(error),
                            },
                        ) {
                            return;
                        }
                    }
                    next_admin_poll = Instant::now() + Duration::from_millis(900);
                }
            }
        }

        if Instant::now() >= next_kernel_poll {
            let state = fetch_kernel_state(&client, last_kernel.clone());
            if state != last_kernel || !kernel_sent {
                last_kernel = state.clone();
                kernel_sent = true;
                if !send(
                    &event_tx,
                    WorkerEvent::Kernel {
                        state: Box::new(state),
                    },
                ) {
                    return;
                }
            }
            next_kernel_poll = Instant::now() + Duration::from_millis(900);
        }

        thread::sleep(Duration::from_millis(30));
    }
}

fn kernel_call(client: &ControlClient, method: &str, payload: &Value) -> Result<Value, String> {
    client.control_json_timeout(method, payload, Duration::from_millis(1200))
}

fn decode_kernel<T: serde::de::DeserializeOwned>(method: &str, value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| format!("decode {method}: {error}"))
}

fn fetch_kernel_state(client: &ControlClient, previous: KernelUiState) -> KernelUiState {
    let mut state = previous;
    match kernel_call(client, "vkernel.list", &json!({})) {
        Ok(value) => {
            match decode_kernel::<clevis_rpc::VKernelListResponse>("vkernel.list", value) {
                Ok(list) => {
                    state.list = Some(list);
                    state.list_error = None;
                }
                Err(error) => state.list_error = Some(shorten(error, 300)),
            }
        }
        Err(error) => state.list_error = Some(shorten(error, 300)),
    }
    match kernel_call(client, "kernel.services", &json!({})) {
        Ok(value) => match decode_kernel::<KernelServicesResponse>("kernel.services", value) {
            Ok(services) => {
                state.services = Some(services);
                state.services_error = None;
            }
            Err(error) => state.services_error = Some(shorten(error, 300)),
        },
        Err(error) => state.services_error = Some(shorten(error, 300)),
    }
    match kernel_call(client, "kernel.plugins", &json!({})) {
        Ok(value) => match decode_kernel::<KernelPluginsResponse>("kernel.plugins", value) {
            Ok(response) => {
                state.plugins = response
                    .plugins
                    .into_iter()
                    .filter(|plugin| !plugin.id.trim().is_empty())
                    .collect::<Vec<KernelPluginOption>>();
                state.plugins_error = None;
            }
            Err(error) => state.plugins_error = Some(shorten(error, 300)),
        },
        Err(error) => state.plugins_error = Some(shorten(error, 300)),
    }
    match kernel_call(client, "data_dir.show", &json!({})) {
        Ok(value) => match decode_kernel::<DataDirInfo>("data_dir.show", value) {
            Ok(info) => {
                state.data_dir = Some(info);
                state.data_dir_error = None;
            }
            Err(error) => state.data_dir_error = Some(shorten(error, 300)),
        },
        Err(error) => state.data_dir_error = Some(shorten(error, 300)),
    }
    state
}

fn fetch_admin(client: &ControlClient) -> Result<(ControlSnapshot, Vec<AuditEvent>), String> {
    let snapshot = client.control_json("snapshot.current", &json!({}))?;
    let snapshot: ControlSnapshot =
        serde_json::from_value(snapshot).map_err(|error| format!("decode snapshot: {error}"))?;
    let audit = client.control_json("audit.list", &json!({"limit": 40}))?;
    let audit: AuditListResponse =
        serde_json::from_value(audit).map_err(|error| format!("decode audit: {error}"))?;
    Ok((snapshot, audit.events))
}

fn fetch_launch(client: &ControlClient) -> Result<Vec<LaunchEntryView>, String> {
    let value = client.control_json("launch.entries", &json!({}))?;
    let response: LaunchEntriesResponse =
        serde_json::from_value(value).map_err(|error| format!("decode launch.entries: {error}"))?;
    Ok(response.entries)
}

fn package_success_message(value: &Value, fallback_format: &str) -> String {
    let mut parts = Vec::new();
    if let Some(packages) = value.get("packages").and_then(Value::as_array) {
        for package in packages {
            let format = package
                .get("format")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|format| !format.is_empty())
                .unwrap_or(fallback_format);
            let path = package
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if path.is_empty() {
                parts.push(format.to_string());
            } else {
                parts.push(format!("{format}: {path}"));
            }
        }
    }
    if !parts.is_empty() {
        return format!("Built {}", parts.join("; "));
    }
    let formats = value
        .get("formats")
        .and_then(Value::as_array)
        .map(|formats| {
            formats
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|format| !format.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|formats| !formats.is_empty())
        .unwrap_or_else(|| fallback_format.to_string());
    let out_dir = value
        .get("out_dir")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if out_dir.is_empty() {
        format!("Built {formats}")
    } else {
        format!("Built {formats} in {out_dir}")
    }
}

#[cfg(test)]
mod tests {
    use super::package_success_message;
    use serde_json::json;

    #[test]
    fn package_message_includes_format_and_full_path() {
        let value = json!({
            "ok": true,
            "id": "package.demo",
            "owner": "cli",
            "formats": ["portable"],
            "out_dir": "/abs/out",
            "packages": [{
                "format": "portable",
                "path": "/abs/out/clevis-entry-package-demo-0.1.0-portable.tar.gz",
                "sha256": "abc"
            }]
        });
        let message = package_success_message(&value, "portable");
        assert!(message.contains("portable"));
        assert!(message.contains("/abs/out/clevis-entry-package-demo-0.1.0-portable.tar.gz"));
    }

    #[test]
    fn package_message_falls_back_to_formats_and_out_dir() {
        let value = json!({
            "ok": true,
            "formats": ["deb"],
            "out_dir": "/abs/out",
            "packages": []
        });
        let message = package_success_message(&value, "deb");
        assert_eq!(message, "Built deb in /abs/out");

        let value = json!({"ok": true});
        assert_eq!(package_success_message(&value, "rpm"), "Built rpm");
    }
}
