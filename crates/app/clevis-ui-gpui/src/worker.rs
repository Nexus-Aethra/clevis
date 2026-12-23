use crate::control::ControlClient;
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
    RemoteAction {
        owner: String,
        surface_id: String,
        seq: u64,
        node_id: String,
        action: String,
        value: Option<Value>,
    },
}

#[derive(Debug)]
pub enum WorkerEvent {
    Admin {
        snapshot: Option<ControlSnapshot>,
        audit: Vec<AuditEvent>,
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
    let mut last_remote: Vec<UiSurface> = Vec::new();
    let mut last_remote_error: Option<String> = None;

    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        while let Ok(command) = command_rx.try_recv() {
            match command {
                WorkerCommand::RefreshAdmin => {
                    next_admin_poll = Instant::now();
                }
                WorkerCommand::AdminAction {
                    label,
                    method,
                    payload,
                } => {
                    let (text, tone) = match client.control_json(&method, &payload) {
                        Ok(_) => (format!("{label}: ok"), UiTone::Success),
                        Err(error) => (shorten(format!("{label}: {error}"), 240), UiTone::Danger),
                    };
                    if !notice(&event_tx, text, tone) {
                        return;
                    }
                    next_admin_poll = Instant::now();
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
                    let (text, tone) = match client.ui_json("action", &payload) {
                        Ok(value) => match serde_json::from_value::<ActionResponse>(value) {
                            Ok(response) => (
                                format!("{owner} / {action}: ok (seq {})", response.seq),
                                UiTone::Success,
                            ),
                            Err(error) => (
                                format!("action response decode failed: {error}"),
                                UiTone::Danger,
                            ),
                        },
                        Err(error) => (
                            shorten(format!("{owner} / {action}: {error}"), 240),
                            UiTone::Danger,
                        ),
                    };
                    if !notice(&event_tx, text, tone) {
                        return;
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
                    next_remote_poll = Instant::now() + Duration::from_millis(150);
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
            match fetch_admin(&client) {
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
                    if changed || error_changed {
                        if !send(
                            &event_tx,
                            WorkerEvent::Admin {
                                snapshot: Some(snapshot),
                                audit,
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
                    if last_admin_error.as_deref() != Some(error.as_str()) {
                        last_admin_error = Some(error.clone());
                        if !send(
                            &event_tx,
                            WorkerEvent::Admin {
                                snapshot: None,
                                audit: Vec::new(),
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

        thread::sleep(Duration::from_millis(30));
    }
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
