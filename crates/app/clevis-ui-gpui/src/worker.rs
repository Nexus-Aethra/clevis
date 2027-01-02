use crate::control::ControlClient;
use crate::kernel::{
    DataDirInfo, KernelPluginOption, KernelPluginsResponse, KernelServicesResponse, KernelUiState,
    RepoCatalogResponse,
};
use crate::launch::{LaunchEntriesResponse, LaunchEntryView};
use clevis_rpc::{AuditEvent, AuditListResponse, ControlSnapshot};
use clevis_ui::{ActionResponse, SyncResponse, UiSurface, UiTone};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    /// Changes which v-kernel instance's plugin tree the Core page inspects.
    SelectKernelView {
        id: String,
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

/// Triggers shared from the action/sync worker thread to the dedicated admin
/// poller thread so slow control-plane queries (audit.list, kernel state)
/// never delay RemoteAction dispatch or surface sync.
#[derive(Default)]
struct AdminPollControl {
    admin_generation: AtomicU64,
    kernel_generation: AtomicU64,
    view_generation: AtomicU64,
    view: std::sync::Mutex<Option<String>>,
}

impl AdminPollControl {
    /// Refreshes both admin and kernel views.
    fn bump(&self) {
        self.admin_generation.fetch_add(1, Ordering::Relaxed);
        self.kernel_generation.fetch_add(1, Ordering::Relaxed);
    }

    /// Refreshes only the admin view (used after package builds, matching
    /// the previous single-thread loop).
    fn bump_admin(&self) {
        self.admin_generation.fetch_add(1, Ordering::Relaxed);
    }

    fn set_view(&self, id: Option<String>) {
        if let Ok(mut view) = self.view.lock() {
            *view = id;
            // Every explicit view selection refreshes both views and resets
            // the cached plugin tree, even when the id is unchanged.
            self.view_generation.fetch_add(1, Ordering::Relaxed);
            self.admin_generation.fetch_add(1, Ordering::Relaxed);
            self.kernel_generation.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn snapshot(&self) -> (u64, u64, u64, Option<String>) {
        // Keep the view guard alive while reading the generations: set_view
        // updates the view and bumps the generations under the same lock,
        // so the snapshot can never pair a stale view with a consumed
        // generation.
        match self.view.lock() {
            Ok(view) => (
                self.admin_generation.load(Ordering::Relaxed),
                self.kernel_generation.load(Ordering::Relaxed),
                self.view_generation.load(Ordering::Relaxed),
                view.clone(),
            ),
            Err(_) => (
                self.admin_generation.load(Ordering::Relaxed),
                self.kernel_generation.load(Ordering::Relaxed),
                self.view_generation.load(Ordering::Relaxed),
                None,
            ),
        }
    }
}

pub fn spawn_worker(
    client: ControlClient,
    stop: Arc<AtomicBool>,
) -> (Sender<WorkerCommand>, Receiver<WorkerEvent>, JoinHandle<()>) {
    let (command_tx, command_rx) = std::sync::mpsc::channel();
    let (event_tx, event_rx) = std::sync::mpsc::channel();
    let poll_control = Arc::new(AdminPollControl::default());
    let poller = thread::Builder::new()
        .name("clevis-ui-admin-poller".into())
        .spawn({
            let client = client.duplicate();
            let control = poll_control.clone();
            let event_tx = event_tx.clone();
            let stop = stop.clone();
            move || run_admin_poller(client, control, event_tx, stop)
        })
        .expect("spawn ui admin poller");
    let handle = thread::Builder::new()
        .name("clevis-ui-worker".into())
        .spawn(move || {
            let poll_stop = stop.clone();
            run_worker(client, command_rx, event_tx, stop, poll_control);
            // Don't rely on the app's Drop to stop the poller if the event
            // channel closes first.
            poll_stop.store(true, Ordering::Relaxed);
            let _ = poller.join();
        })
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

type SurfaceKey = (String, String);

/// Latest known bridge seq per `(owner, surface_id)`.
///
/// The bridge keeps one global seq counter, but an action only bumps the
/// stored seq of the surface its callback updated; other surfaces keep their
/// previous per-surface seq. A successful [`ActionResponse`] reports the
/// current global seq, which equals the targeted surface's stored seq. Sync
/// responses carry authoritative per-surface seqs and the complete surface
/// set whenever `changed` is true.
#[derive(Default, Debug)]
struct SurfaceSeqTracker {
    seqs: HashMap<SurfaceKey, u64>,
    /// Latest global bridge seq observed from a sync or action response.
    global: Option<u64>,
}

impl SurfaceSeqTracker {
    /// Reconcile with a sync response. The bridge returns the full surface set
    /// whenever `changed` is true (and always after a bridge generation
    /// change), so the table is replaced in that case. An unchanged response
    /// carries no surfaces and must not clear cached knowledge.
    fn observe_sync(&mut self, response: &SyncResponse, previous_bridge: Option<&str>) {
        let bridge_changed = previous_bridge != Some(response.bridge_id.as_str());
        self.global = Some(response.seq);
        if !response.changed && !bridge_changed {
            return;
        }
        self.seqs.clear();
        for surface in &response.surfaces {
            self.seqs.insert(
                (
                    surface.owner.clone(),
                    surface.contribution.surface_id.clone(),
                ),
                surface.seq,
            );
        }
    }

    /// Fold a successful action response into the tracker.
    ///
    /// The bridge bumps the global counter only when this action's callback
    /// returned an `updated` contribution, and then it moves only the targeted
    /// surface's stored seq to the new global seq. When the global seq does not
    /// advance, the target's stored seq is unchanged: the response still
    /// carries the global value, which may be ahead of this surface because a
    /// different surface was updated earlier. Overwriting the target with that
    /// global value would make its next action look stale, so a per-surface
    /// entry moves only when the global watermark advanced.
    fn observe_action(&mut self, owner: &str, surface_id: &str, seq: u64) {
        let previous_global = self.global;
        self.global = Some(match previous_global {
            Some(global) => global.max(seq),
            None => seq,
        });
        let advanced = match previous_global {
            Some(global) => seq > global,
            None => true,
        };
        if !advanced {
            return;
        }
        let key = (owner.to_string(), surface_id.to_string());
        let entry = self.seqs.entry(key).or_insert(seq);
        *entry = (*entry).max(seq);
    }

    /// Drop cached knowledge after a STALE_SURFACE/STALE_BRIDGE rejection so
    /// the next sync re-establishes authoritative seqs.
    fn invalidate(&mut self, owner: &str, surface_id: &str) {
        self.seqs
            .remove(&(owner.to_string(), surface_id.to_string()));
    }

    /// Resolve the seq to send for a command. Cached authoritative knowledge
    /// wins, but the result never goes below the seq carried by the UI
    /// command (the UI snapshot can be older than the worker cache).
    fn resolve(&self, owner: &str, surface_id: &str, command_seq: u64) -> u64 {
        match self
            .seqs
            .get(&(owner.to_string(), surface_id.to_string()))
            .copied()
        {
            Some(known) => known.max(command_seq),
            None => command_seq,
        }
    }

    #[cfg(test)]
    fn replace<I>(&mut self, surfaces: I)
    where
        I: IntoIterator<Item = (String, String, u64)>,
    {
        self.seqs.clear();
        let mut global: Option<u64> = None;
        for (owner, surface_id, seq) in surfaces {
            global = Some(global.map_or(seq, |current| current.max(seq)));
            self.seqs.insert((owner, surface_id), seq);
        }
        self.global = global;
    }

    #[cfg(test)]
    fn get(&self, owner: &str, surface_id: &str) -> Option<u64> {
        self.seqs
            .get(&(owner.to_string(), surface_id.to_string()))
            .copied()
    }
}

/// Extract the machine-readable RPC error code from the `code: message`
/// string produced by [`ControlClient::json_call`].
fn rpc_error_code(error: &str) -> Option<&str> {
    error.split_once(':').map(|(code, _)| code.trim())
}

/// Run one ui-bridge sync, updating the cursor, surface cache, seq tracker and
/// forwarding `WorkerEvent::Remote`. Returns the delay until the next poll, or
/// `None` when the event channel closed and the worker must stop.
fn sync_remote(
    client: &ControlClient,
    event_tx: &Sender<WorkerEvent>,
    bridge_id: &mut Option<String>,
    since_seq: &mut Option<u64>,
    last_remote: &mut Vec<UiSurface>,
    last_remote_error: &mut Option<String>,
    surface_seqs: &mut SurfaceSeqTracker,
) -> Option<Duration> {
    let previous_bridge = bridge_id.clone();
    let request = json!({
        "bridge_id": bridge_id,
        "since_seq": since_seq,
    });
    let response = match client.ui_json("sync", &request).and_then(|value| {
        serde_json::from_value::<SyncResponse>(value)
            .map_err(|error| format!("decode ui sync: {error}"))
    }) {
        Ok(response) => response,
        Err(error) => {
            let error = shorten(error, 300);
            if last_remote_error.as_deref() != Some(error.as_str()) {
                *last_remote_error = Some(error.clone());
                if !send(
                    event_tx,
                    WorkerEvent::Remote {
                        changed: false,
                        surfaces: Vec::new(),
                        error: Some(error),
                    },
                ) {
                    return None;
                }
            }
            return Some(Duration::from_millis(900));
        }
    };
    surface_seqs.observe_sync(&response, previous_bridge.as_deref());
    *bridge_id = Some(response.bridge_id);
    *since_seq = Some(response.seq);
    let changed = response.changed;
    if changed {
        *last_remote = response.surfaces;
    }
    let error_changed = last_remote_error.is_some();
    *last_remote_error = None;
    if (changed || error_changed)
        && !send(
            event_tx,
            WorkerEvent::Remote {
                changed,
                surfaces: last_remote.clone(),
                error: None,
            },
        )
    {
        return None;
    }
    // Poll fast enough that live streaming surface updates reach the window in
    // several visible frames per second without flooding the control socket
    // (~12 Hz when idle).
    Some(Duration::from_millis(80))
}

/// Send one ui-bridge action and fold the response into the seq tracker.
/// On STALE_SURFACE/STALE_BRIDGE the cached seq is invalidated and a sync runs
/// immediately so later commands already queued in this drain batch use
/// authoritative seqs instead of repeating the rejection.
///
/// Returns `None` when the event channel closed; `Some(true)` when a stale
/// rejection triggered an immediate resync; `Some(false)` otherwise.
#[allow(clippy::too_many_arguments)]
fn execute_action(
    client: &ControlClient,
    event_tx: &Sender<WorkerEvent>,
    payload: &Value,
    owner: &str,
    surface_id: &str,
    failure_label: &str,
    surface_seqs: &mut SurfaceSeqTracker,
    bridge_id: &mut Option<String>,
    since_seq: &mut Option<u64>,
    last_remote: &mut Vec<UiSurface>,
    last_remote_error: &mut Option<String>,
) -> Option<bool> {
    match client.ui_json("action", payload) {
        Ok(value) => match serde_json::from_value::<ActionResponse>(value) {
            Ok(response) => {
                if response.ok {
                    surface_seqs.observe_action(owner, surface_id, response.seq);
                }
                Some(false)
            }
            Err(error) => {
                if !notice(
                    event_tx,
                    format!("action response decode failed: {error}"),
                    UiTone::Danger,
                ) {
                    return None;
                }
                Some(false)
            }
        },
        Err(error) => {
            let stale = matches!(
                rpc_error_code(&error),
                Some("STALE_SURFACE" | "STALE_BRIDGE")
            );
            if !notice(
                event_tx,
                shorten(format!("{failure_label}: {error}"), 240),
                UiTone::Danger,
            ) {
                return None;
            }
            if stale {
                surface_seqs.invalidate(owner, surface_id);
                sync_remote(
                    client,
                    event_tx,
                    bridge_id,
                    since_seq,
                    last_remote,
                    last_remote_error,
                    surface_seqs,
                )
                .map(|_delay| true)
            } else {
                Some(false)
            }
        }
    }
}

/// Polls admin/audit/launch/kernel state on its own control connection and
/// thread so a slow control-plane query never blocks action dispatch or the
/// ui-bridge sync loop in `run_worker`.
fn run_admin_poller(
    client: ControlClient,
    control: Arc<AdminPollControl>,
    event_tx: Sender<WorkerEvent>,
    stop: Arc<AtomicBool>,
) {
    let mut next_admin_poll = Instant::now();
    let mut next_kernel_poll = Instant::now();
    let mut last_admin: Option<(ControlSnapshot, Vec<AuditEvent>)> = None;
    let mut last_admin_error: Option<String> = None;
    let mut last_launch: Option<Vec<LaunchEntryView>> = None;
    let mut last_launch_error: Option<String> = None;
    let mut last_kernel = KernelUiState::default();
    let mut kernel_sent = false;
    let mut last_admin_generation = 0u64;
    let mut last_kernel_generation = 0u64;
    let mut last_view_generation = 0u64;
    let mut last_view: Option<String> = None;

    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let (admin_generation, kernel_generation, view_generation, view) = control.snapshot();
        let now = Instant::now();
        if admin_generation != last_admin_generation {
            last_admin_generation = admin_generation;
            next_admin_poll = now;
        }
        if view_generation != last_view_generation {
            last_view_generation = view_generation;
            last_kernel.plugin_tree = None;
            last_kernel.plugin_tree_error = None;
            next_kernel_poll = now;
        }
        if kernel_generation != last_kernel_generation {
            last_kernel_generation = kernel_generation;
            next_kernel_poll = now;
        }
        last_view = view;

        if now >= next_admin_poll {
            let admin_result = fetch_admin(&client, last_view.as_deref());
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
            let state = fetch_kernel_state(&client, last_kernel.clone(), last_view.as_deref());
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

fn run_worker(
    client: ControlClient,
    command_rx: Receiver<WorkerCommand>,
    event_tx: Sender<WorkerEvent>,
    stop: Arc<AtomicBool>,
    poll_control: Arc<AdminPollControl>,
) {
    let mut next_remote_poll = Instant::now();
    let mut bridge_id: Option<String> = None;
    let mut since_seq: Option<u64> = None;
    let mut last_remote: Vec<UiSurface> = Vec::new();
    let mut last_remote_error: Option<String> = None;
    let mut surface_seqs = SurfaceSeqTracker::default();

    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        while let Ok(command) = command_rx.try_recv() {
            match command {
                WorkerCommand::RefreshAdmin => {
                    poll_control.bump();
                }
                WorkerCommand::SelectKernelView { id } => {
                    poll_control.set_view(Some(id));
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
                    poll_control.bump();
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
                    poll_control.bump_admin();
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
                    let effective_seq = surface_seqs.resolve(&owner, &surface_id, seq);
                    let action_payload = json!({
                        "bridge_id": current_bridge,
                        "owner": owner,
                        "surface_id": surface_id,
                        "seq": effective_seq,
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
                    let Some(resynced) = execute_action(
                        &client,
                        &event_tx,
                        &action_payload,
                        &owner,
                        &surface_id,
                        "paste image action",
                        &mut surface_seqs,
                        &mut bridge_id,
                        &mut since_seq,
                        &mut last_remote,
                        &mut last_remote_error,
                    ) else {
                        return;
                    };
                    next_remote_poll = if resynced {
                        Instant::now() + Duration::from_millis(80)
                    } else {
                        Instant::now()
                    };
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
                    let effective_seq = surface_seqs.resolve(&owner, &surface_id, seq);
                    let failure_label = format!("{owner} / {action}");
                    let mut payload = json!({
                        "bridge_id": current_bridge,
                        "owner": owner,
                        "surface_id": surface_id,
                        "seq": effective_seq,
                        "node_id": node_id,
                        "action": action,
                    });
                    if let Some(value) = value {
                        payload["value"] = value;
                    }
                    let Some(resynced) = execute_action(
                        &client,
                        &event_tx,
                        &payload,
                        &owner,
                        &surface_id,
                        &failure_label,
                        &mut surface_seqs,
                        &mut bridge_id,
                        &mut since_seq,
                        &mut last_remote,
                        &mut last_remote_error,
                    ) else {
                        return;
                    };
                    next_remote_poll = if resynced {
                        Instant::now() + Duration::from_millis(80)
                    } else {
                        Instant::now()
                    };
                }
            }
        }

        let now = Instant::now();
        if now >= next_remote_poll {
            let Some(delay) = sync_remote(
                &client,
                &event_tx,
                &mut bridge_id,
                &mut since_seq,
                &mut last_remote,
                &mut last_remote_error,
                &mut surface_seqs,
            ) else {
                return;
            };
            next_remote_poll = Instant::now() + delay;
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

fn fetch_kernel_state(
    client: &ControlClient,
    previous: KernelUiState,
    selected_view: Option<&str>,
) -> KernelUiState {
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
    match kernel_call(client, "kernel.repo_catalog", &json!({})) {
        Ok(value) => match decode_kernel::<RepoCatalogResponse>("kernel.repo_catalog", value) {
            Ok(repo) => {
                state.repo = Some(repo);
                state.repo_error = None;
            }
            Err(error) => state.repo_error = Some(shorten(error, 300)),
        },
        Err(error) => state.repo_error = Some(shorten(error, 300)),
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
    let target = state.list.as_ref().and_then(|list| {
        crate::kernel::choose_instance_id(
            list,
            selected_view,
            state.plugin_tree.as_ref().map(|tree| tree.id.as_str()),
        )
    });
    if let Some(target) = target {
        if state
            .plugin_tree
            .as_ref()
            .map(|tree| tree.id != target)
            .unwrap_or(false)
        {
            state.plugin_tree = None;
            state.plugin_tree_error = None;
        }
        match kernel_call(client, "vkernel.plugins", &json!({"id": target})) {
            Ok(value) => match decode_kernel::<clevis_rpc::VKernelPluginTreeResponse>(
                "vkernel.plugins",
                value,
            ) {
                Ok(tree) if tree.id == target => {
                    state.plugin_tree = Some(tree);
                    state.plugin_tree_error = None;
                }
                Ok(tree) => {
                    state.plugin_tree_error = Some(shorten(
                        format!(
                            "vkernel.plugins returned plugin tree for unexpected instance {}",
                            tree.id
                        ),
                        300,
                    ));
                }
                Err(error) => state.plugin_tree_error = Some(shorten(error, 300)),
            },
            Err(error) => state.plugin_tree_error = Some(shorten(error, 300)),
        }
    } else {
        state.plugin_tree = None;
        state.plugin_tree_error = None;
    }
    state
}

fn fetch_admin(
    client: &ControlClient,
    view_instance: Option<&str>,
) -> Result<(ControlSnapshot, Vec<AuditEvent>), String> {
    let payload = match view_instance.map(str::trim) {
        Some(id) if !id.is_empty() => json!({"id": id}),
        _ => json!({}),
    };
    let snapshot = client.control_json("snapshot.current", &payload)?;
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
    use super::*;
    use serde_json::json;

    fn sync_response(
        bridge_id: &str,
        seq: u64,
        changed: bool,
        surfaces: Vec<UiSurface>,
    ) -> SyncResponse {
        SyncResponse {
            protocol: clevis_ui::UI_PROTOCOL_VERSION,
            bridge_id: bridge_id.into(),
            seq,
            changed,
            surfaces,
        }
    }

    fn surface(owner: &str, surface_id: &str, seq: u64) -> UiSurface {
        let contribution: clevis_ui::UiContribution = serde_json::from_value(json!({
            "protocol": clevis_ui::UI_PROTOCOL_VERSION,
            "surface_id": surface_id,
            "root": {"type": "text", "id": "t1", "text": "hi"}
        }))
        .unwrap();
        UiSurface {
            owner: owner.into(),
            seq,
            contribution,
        }
    }

    #[test]
    fn admin_poll_control_tracks_view_and_generations() {
        let control = AdminPollControl::default();
        let (admin, kernel, view_gen, view) = control.snapshot();
        assert_eq!((admin, kernel, view_gen), (0, 0, 0));
        assert_eq!(view, None);

        control.set_view(Some("alpha".into()));
        let (admin, kernel, view_gen, view) = control.snapshot();
        assert_eq!((admin, kernel, view_gen), (1, 1, 1));
        assert_eq!(view.as_deref(), Some("alpha"));

        control.bump();
        let (admin, kernel, view_gen, _) = control.snapshot();
        assert_eq!((admin, kernel, view_gen), (2, 2, 1));

        control.bump_admin();
        let (admin, kernel, view_gen, _) = control.snapshot();
        assert_eq!((admin, kernel, view_gen), (3, 2, 1));

        // Re-selecting the same view still forces a plugin-tree reset.
        control.set_view(Some("alpha".into()));
        let (admin, kernel, view_gen, view) = control.snapshot();
        assert_eq!((admin, kernel, view_gen), (4, 3, 2));
        assert_eq!(view.as_deref(), Some("alpha"));
    }

    #[test]
    fn seq_tracker_falls_back_to_command_seq_when_unknown() {
        let tracker = SurfaceSeqTracker::default();
        assert_eq!(tracker.resolve("owner", "surface", 7), 7);
    }

    #[test]
    fn seq_tracker_prefers_cached_seq_and_never_regresses() {
        let mut tracker = SurfaceSeqTracker::default();
        tracker.observe_action("owner", "surface", 10);
        // The UI command still carries the stale seq from its last render.
        assert_eq!(tracker.resolve("owner", "surface", 3), 10);
        // Action responses are monotonic; a lower report must not roll back.
        tracker.observe_action("owner", "surface", 8);
        assert_eq!(tracker.resolve("owner", "surface", 3), 10);
        // Different surfaces are tracked independently.
        assert_eq!(tracker.resolve("owner", "other", 4), 4);
    }

    #[test]
    fn seq_tracker_action_only_updates_target_surface() {
        // The bridge uses one global counter: an update to surface B moves the
        // global seq, but surface A's stored seq stays put.
        let mut tracker = SurfaceSeqTracker::default();
        tracker.replace([
            ("a".to_string(), "s1".to_string(), 5),
            ("b".to_string(), "s2".to_string(), 7),
        ]);
        tracker.observe_action("b", "s2", 8);
        assert_eq!(tracker.get("a", "s1"), Some(5));
        assert_eq!(tracker.get("b", "s2"), Some(8));
        assert_eq!(tracker.resolve("a", "s1", 5), 5);
        assert_eq!(tracker.resolve("b", "s2", 7), 8);
    }

    #[test]
    fn seq_tracker_keeps_lagging_surface_when_action_skips_update() {
        // Full sync at global 6 after surface a was updated: a.stored=6 while
        // b.stored is still 5.
        let mut tracker = SurfaceSeqTracker::default();
        tracker.observe_sync(
            &sync_response(
                "b1",
                6,
                true,
                vec![surface("a", "s1", 6), surface("b", "s2", 5)],
            ),
            Some("b1"),
        );
        // b's callback returns no `updated`: the global stays 6 and the
        // ActionResponse.seq is the global 6, but b.stored.seq remains 5.
        tracker.observe_action("b", "s2", 6);
        assert_eq!(tracker.get("b", "s2"), Some(5));
        assert_eq!(tracker.resolve("b", "s2", 5), 5);

        // The next action on b must still carry 5 (not the global 6); a later
        // update to a advances only a.
        tracker.observe_action("a", "s1", 7);
        assert_eq!(tracker.get("a", "s1"), Some(7));
        assert_eq!(tracker.get("b", "s2"), Some(5));
        assert_eq!(tracker.resolve("b", "s2", 5), 5);
    }

    #[test]
    fn seq_tracker_same_surface_burst_follows_each_bump() {
        let mut tracker = SurfaceSeqTracker::default();
        tracker.observe_sync(
            &sync_response("b1", 5, true, vec![surface("o", "s", 5)]),
            Some("b1"),
        );
        // Rapid change_action / escape_action on the same surface, each
        // callback updating the contribution and bumping the global seq.
        tracker.observe_action("o", "s", 6);
        assert_eq!(tracker.resolve("o", "s", 5), 6);
        tracker.observe_action("o", "s", 7);
        assert_eq!(tracker.resolve("o", "s", 6), 7);
        // A no-update action in between does not roll the key backwards.
        tracker.observe_action("o", "s", 7);
        assert_eq!(tracker.resolve("o", "s", 6), 7);
    }

    #[test]
    fn seq_tracker_invalidate_falls_back_to_command_seq() {
        let mut tracker = SurfaceSeqTracker::default();
        tracker.observe_action("owner", "surface", 12);
        tracker.invalidate("owner", "surface");
        assert_eq!(tracker.get("owner", "surface"), None);
        assert_eq!(tracker.resolve("owner", "surface", 9), 9);
    }

    #[test]
    fn seq_tracker_sync_replaces_only_when_changed_or_bridge_switches() {
        let mut tracker = SurfaceSeqTracker::default();
        tracker.replace([("a".to_string(), "s1".to_string(), 5)]);

        // Unchanged sync carries no surfaces and must keep cached seqs.
        let unchanged = sync_response("b1", 5, false, Vec::new());
        tracker.observe_sync(&unchanged, Some("b1"));
        assert_eq!(tracker.get("a", "s1"), Some(5));

        // Changed sync is a full snapshot: removed surfaces disappear and
        // seqs are reconciled to the bridge.
        let changed = sync_response(
            "b1",
            9,
            true,
            vec![surface("a", "s1", 9), surface("c", "s3", 9)],
        );
        tracker.observe_sync(&changed, Some("b1"));
        assert_eq!(tracker.get("a", "s1"), Some(9));
        assert_eq!(tracker.get("c", "s3"), Some(9));
        assert_eq!(tracker.get("b", "gone"), None);

        // A new bridge generation resets the seq space even if the response
        // were flagged unchanged (the server actually flags it changed).
        let new_bridge = sync_response("b2", 1, false, Vec::new());
        tracker.observe_sync(&new_bridge, Some("b1"));
        assert_eq!(tracker.get("a", "s1"), None);
    }

    #[test]
    fn rpc_error_code_reads_prefix_before_first_colon() {
        assert_eq!(
            rpc_error_code("STALE_SURFACE: surface changed: renderer has 1, bridge has 2"),
            Some("STALE_SURFACE")
        );
        assert_eq!(
            rpc_error_code("STALE_BRIDGE: renderer is attached to a different generation"),
            Some("STALE_BRIDGE")
        );
        assert_eq!(
            rpc_error_code("connect /tmp/x: no such file"),
            Some("connect /tmp/x")
        );
        // Colon-less transport/decode messages carry no machine code.
        assert_eq!(rpc_error_code("invalid control response length"), None);
    }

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
