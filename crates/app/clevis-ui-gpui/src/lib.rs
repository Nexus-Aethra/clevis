mod admin;
mod app;
mod components;
mod control;
mod general;
mod graph;
mod i18n;
mod input;
mod interaction;
mod kernel;
mod launch;
mod markdown;
mod model;
mod overlay;
mod render;
#[cfg(target_os = "linux")]
mod screenshot;
#[cfg(not(target_os = "linux"))]
mod screenshot_stub;
mod semantics;
mod worker;

pub use interaction::{InteractiveElement, TextInputError};
pub use render::{AccentColor, AppearanceRuntime, AppearanceSettings, Theme, ThemeBase, ThemeMode};
#[cfg(target_os = "linux")]
pub use screenshot::{capture_window, window_geometry, Capture};
#[cfg(not(target_os = "linux"))]
pub use screenshot_stub::{capture_window, window_geometry, Capture};

use app::ClevisUi;
use control::ControlClient;
use gpui::{
    px, size, AnyWindowHandle, App, AppContext as _, Bounds, TaskExt as _, WindowBounds,
    WindowOptions,
};
use interaction::{
    ActivationCommand, ClickCommand, InteractionState, SharedInteraction, TextInputCommand,
};
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Clone)]
struct WindowSlot {
    #[allow(dead_code)]
    scope: Option<String>,
    #[allow(dead_code)]
    title: String,
    window_id: u64,
    interaction: SharedInteraction,
}

type WindowRegistry = Arc<Mutex<BTreeMap<String, WindowSlot>>>;

/// One live GPUI window exposed for multi-window verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UiWindowInfo {
    pub scope: Option<String>,
    pub title: String,
    pub window_id: u64,
    pub element_count: usize,
}

struct ManagedWindow {
    handle: AnyWindowHandle,
    stop: Arc<AtomicBool>,
}

pub struct UiHandle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    registry: WindowRegistry,
    appearance: Arc<Mutex<AppearanceRuntime>>,
}

impl UiHandle {
    pub fn is_running(&self) -> bool {
        self.thread
            .as_ref()
            .map(|thread| !thread.is_finished())
            .unwrap_or(false)
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    fn resolve_slot(&self, scope: Option<&str>) -> Result<SharedInteraction, String> {
        let registry = self
            .registry
            .lock()
            .map_err(|_| "window registry poisoned".to_string())?;
        let slot = match scope {
            Some(scope) => registry.get(scope),
            None => registry
                .get("")
                .or_else(|| registry.iter().next().map(|(_, slot)| slot)),
        };
        slot.map(|slot| slot.interaction.clone())
            .ok_or_else(|| match scope {
                Some(scope) => format!("UI window not found: {scope}"),
                None => "UI window is not running".to_string(),
            })
    }

    /// Interactive elements of the primary window (single window or legacy
    /// behaviour; preferred v-kernel window in multi-window mode).
    pub fn elements(&self) -> Vec<InteractiveElement> {
        self.elements_in(None)
    }

    pub fn elements_in(&self, scope: Option<&str>) -> Vec<InteractiveElement> {
        self.resolve_slot(scope)
            .ok()
            .and_then(|interaction| interaction.lock().ok().map(|state| state.elements.clone()))
            .unwrap_or_default()
    }

    /// All live windows of this renderer, ordered by scope key.
    pub fn windows(&self) -> Vec<UiWindowInfo> {
        let Ok(registry) = self.registry.lock() else {
            return Vec::new();
        };
        registry
            .iter()
            .map(|(key, slot)| UiWindowInfo {
                scope: if key.is_empty() {
                    None
                } else {
                    Some(key.clone())
                },
                title: slot.title.clone(),
                window_id: slot.window_id,
                element_count: slot
                    .interaction
                    .lock()
                    .map(|state| state.elements.len())
                    .unwrap_or(0),
            })
            .collect()
    }

    pub fn appearance(&self) -> AppearanceRuntime {
        self.appearance
            .lock()
            .map(|state| *state)
            .unwrap_or_default()
    }

    pub fn activate(&self) -> Result<(), String> {
        self.activate_in(None)
    }

    pub fn activate_in(&self, scope: Option<&str>) -> Result<(), String> {
        if !self.is_running() {
            return Err("UI thread is not running".to_string());
        }
        let interaction = self.resolve_slot(scope)?;
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        {
            let mut state = interaction
                .lock()
                .map_err(|_| "interaction state poisoned".to_string())?;
            state
                .pending_activations
                .push(ActivationCommand { respond: sender });
        }
        match receiver.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(error),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                Err("timed out waiting for UI thread to activate".to_string())
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Err("UI thread is not running".to_string())
            }
        }
    }

    pub fn click(&self, id: &str) -> Result<InteractiveElement, String> {
        self.click_in(None, id)
    }

    pub fn click_in(&self, scope: Option<&str>, id: &str) -> Result<InteractiveElement, String> {
        let interaction = self.resolve_slot(scope)?;
        let (element, receiver) = {
            let mut state = interaction
                .lock()
                .map_err(|_| "interaction state poisoned".to_string())?;
            let element = state
                .elements
                .iter()
                .find(|element| element.id == id)
                .cloned()
                .ok_or_else(|| format!("unknown interactive element: {id}"))?;
            if element.kind == "text_input" {
                return Err(format!(
                    "interactive element is not clickable (use type_text): {id}"
                ));
            }
            if element.disabled {
                return Err(format!("interactive element is disabled: {id}"));
            }
            let (sender, receiver) = std::sync::mpsc::sync_channel(1);
            state.pending_clicks.push(ClickCommand {
                id: id.to_string(),
                respond: sender,
            });
            (element, receiver)
        };
        match receiver.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(element),
            Ok(Err(error)) => Err(error),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                Err(format!("timed out waiting for UI thread to click {id}"))
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Err("UI thread is not running".to_string())
            }
        }
    }

    pub fn text_input(&self, id: &str, text: &str) -> Result<InteractiveElement, TextInputError> {
        self.text_input_in(None, id, text)
    }

    pub fn text_input_in(
        &self,
        scope: Option<&str>,
        id: &str,
        text: &str,
    ) -> Result<InteractiveElement, TextInputError> {
        if text.contains('\n') || text.contains('\r') {
            return Err(TextInputError::Unsupported(
                "text input is single-line; newline characters are not supported".into(),
            ));
        }
        clevis_ui::validate_text_input_value(text).map_err(TextInputError::Rejected)?;
        if !self.is_running() {
            return Err(TextInputError::NotRunning(
                "UI thread is not running".into(),
            ));
        }
        let interaction = self
            .resolve_slot(scope)
            .map_err(|_| TextInputError::NotRunning("UI window is not running".into()))?;
        let receiver = {
            let mut state = interaction
                .lock()
                .map_err(|_| TextInputError::NotRunning("interaction state poisoned".into()))?;
            let element = state
                .elements
                .iter()
                .find(|element| element.id == id)
                .cloned()
                .ok_or_else(|| {
                    TextInputError::NotFound(format!("unknown interactive element: {id}"))
                })?;
            if element.kind != "text_input" {
                return Err(TextInputError::NotEditable(format!(
                    "interactive element is not editable: {id} (kind: {})",
                    element.kind
                )));
            }
            if element.disabled {
                return Err(TextInputError::Disabled(format!(
                    "interactive element is disabled: {id}"
                )));
            }
            let (sender, receiver) = std::sync::mpsc::sync_channel(1);
            state.pending_text_inputs.push(TextInputCommand {
                id: id.to_string(),
                text: text.to_string(),
                respond: sender,
            });
            receiver
        };
        match receiver.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(Ok(element)) => Ok(element),
            Ok(Err(error)) => Err(error),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(TextInputError::Timeout(
                format!("timed out waiting for UI thread to type into {id}"),
            )),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(
                TextInputError::NotRunning("UI thread is not running".to_string()),
            ),
        }
    }
}

impl Drop for UiHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UiWindowModel {
    Single,
    VKernelWindows,
}

fn ui_window_model_from_env() -> UiWindowModel {
    match std::env::var("CLEVIS_UI_WINDOW_MODEL")
        .map(|value| value.trim().to_ascii_lowercase())
        .ok()
        .as_deref()
    {
        Some("vkernel" | "vkernel-windows" | "per-vkernel") => UiWindowModel::VKernelWindows,
        _ => UiWindowModel::Single,
    }
}

fn new_shared_interaction() -> SharedInteraction {
    Arc::new(Mutex::new(InteractionState::default()))
}

pub fn spawn_ui(
    socket: PathBuf,
    token: Option<String>,
    appearance: AppearanceSettings,
) -> Result<UiHandle, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let registry: WindowRegistry = Arc::new(Mutex::new(BTreeMap::new()));
    let appearance_state = Arc::new(Mutex::new(AppearanceRuntime {
        settings: appearance,
        effective: Theme::from_appearance(appearance, true),
    }));
    let thread_stop = stop.clone();
    let thread_registry = registry.clone();
    let thread_appearance = appearance_state.clone();
    let thread = std::thread::Builder::new()
        .name("clevis-ui-gpui".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(AssertUnwindSafe(move || {
                run_ui(
                    socket,
                    token,
                    appearance,
                    thread_appearance,
                    thread_stop,
                    thread_registry,
                )
            }));
            match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => eprintln!("clevis-ui-gpui: {error}"),
                Err(_) => eprintln!("clevis-ui-gpui: UI thread panicked"),
            }
        })
        .map_err(|error| format!("spawn ui thread: {error}"))?;
    Ok(UiHandle {
        stop,
        thread: Some(thread),
        registry,
        appearance: appearance_state,
    })
}

fn parse_reduce_motion(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn reduce_motion_requested() -> bool {
    std::env::var("CLEVIS_UI_REDUCE_MOTION")
        .map(|value| parse_reduce_motion(&value))
        .unwrap_or(false)
}

fn run_ui(
    socket: PathBuf,
    token: Option<String>,
    appearance: AppearanceSettings,
    appearance_state: Arc<Mutex<AppearanceRuntime>>,
    stop: Arc<AtomicBool>,
    registry: WindowRegistry,
) -> Result<(), String> {
    let model = ui_window_model_from_env();
    let stop_after_run = stop.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            cx.set_app_identity("dev.clevis.control", "Clevis Control");
            if reduce_motion_requested() {
                cx.set_reduce_motion(true);
            }
            match model {
                UiWindowModel::Single => {
                    open_single_window(
                        cx,
                        socket,
                        token,
                        appearance,
                        appearance_state,
                        stop,
                        registry,
                    );
                }
                UiWindowModel::VKernelWindows => {
                    spawn_window_sync(
                        cx,
                        socket,
                        token,
                        appearance,
                        appearance_state,
                        stop,
                        registry,
                    );
                }
            }
            cx.activate(true);
        });
    stop_after_run.store(true, Ordering::Relaxed);
    Ok(())
}

fn open_single_window(
    cx: &mut App,
    socket: PathBuf,
    token: Option<String>,
    appearance: AppearanceSettings,
    appearance_state: Arc<Mutex<AppearanceRuntime>>,
    stop: Arc<AtomicBool>,
    registry: WindowRegistry,
) {
    let client = ControlClient::new(socket, token);
    let interaction = new_shared_interaction();
    let bounds = Bounds::centered(None, size(px(1640.), px(920.)), cx);
    let registry_for_window = registry;
    let interaction_for_window = interaction.clone();
    let title = "Clevis Control".to_string();
    let title_for_window = title.clone();
    cx.open_window(
        WindowOptions {
            focus: true,
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_decorations: Some(gpui::WindowDecorations::Client),
            ..Default::default()
        },
        move |window, cx| {
            let window_id = window.window_handle().window_id().as_u64();
            window.set_window_title(&title_for_window);
            if let Ok(mut slots) = registry_for_window.lock() {
                slots.insert(
                    String::new(),
                    WindowSlot {
                        scope: None,
                        title: title_for_window.clone(),
                        window_id,
                        interaction: interaction_for_window.clone(),
                    },
                );
            }
            let shared_appearance = appearance_state.clone();
            let stop = stop.clone();
            let entity = cx.new(|cx| {
                ClevisUi::new(
                    cx,
                    client,
                    appearance,
                    shared_appearance,
                    stop,
                    interaction_for_window,
                    None,
                    title_for_window,
                    false,
                )
            });
            let _ = entity.update(cx, |this, cx| {
                this.observe_appearance(window, cx);
            });
            entity
        },
    )
    .detach_and_log_err(cx);
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ScopeInfo {
    key: String,
    scope: Option<String>,
    title: String,
}

fn global_scope() -> Vec<ScopeInfo> {
    vec![ScopeInfo {
        key: String::new(),
        scope: None,
        title: "Clevis Control".into(),
    }]
}

fn fetch_vkernel_scopes(client: &ControlClient) -> Option<Vec<ScopeInfo>> {
    let value = client
        .control_json_timeout("vkernel.list", &json!({}), Duration::from_millis(800))
        .ok()?;
    let list: clevis_rpc::VKernelListResponse = serde_json::from_value(value).ok()?;
    if list.vkernels.is_empty() {
        return None;
    }
    Some(
        list.vkernels
            .into_iter()
            .map(|info| {
                let name = if info.display_name.trim().is_empty() {
                    info.id.clone()
                } else {
                    info.display_name.trim().to_string()
                };
                ScopeInfo {
                    key: info.id.clone(),
                    title: format!("Clevis Control — {name} ({})", info.id),
                    scope: Some(info.id),
                }
            })
            .collect(),
    )
}

fn spawn_window_sync(
    cx: &mut App,
    socket: PathBuf,
    token: Option<String>,
    appearance: AppearanceSettings,
    appearance_state: Arc<Mutex<AppearanceRuntime>>,
    stop: Arc<AtomicBool>,
    registry: WindowRegistry,
) {
    // Never perform control-socket I/O on the GPUI foreground thread: a
    // synchronous list poll would block UI updates while the host is handling
    // another renderer RPC (deadlock/timeout). A tiny watcher thread polls and
    // pushes changed v-kernel scopes to the foreground window reconciler.
    let (scope_tx, scope_rx) = std::sync::mpsc::channel::<Vec<ScopeInfo>>();
    let watcher_stop = stop.clone();
    let watcher_client = ControlClient::new(socket.clone(), token.clone());
    let _ = std::thread::Builder::new()
        .name("clevis-ui-windows".into())
        .spawn(move || {
            let mut last: Option<Vec<ScopeInfo>> = None;
            loop {
                if watcher_stop.load(Ordering::Relaxed) {
                    return;
                }
                let desired = fetch_vkernel_scopes(&watcher_client).unwrap_or_else(global_scope);
                if last.as_ref() != Some(&desired) {
                    if scope_tx.send(desired.clone()).is_err() {
                        return;
                    }
                    last = Some(desired);
                }
                for _ in 0..13 {
                    if watcher_stop.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        });

    cx.spawn(async move |cx| {
        let mut windows: BTreeMap<String, ManagedWindow> = BTreeMap::new();
        let mut first_open = true;
        let mut desired_scopes: Option<Vec<ScopeInfo>> = None;
        loop {
            if stop.load(Ordering::Relaxed) {
                for (key, managed) in std::mem::take(&mut windows) {
                    managed.stop.store(true, Ordering::Relaxed);
                    cx.update(|cx| {
                        let _ = managed
                            .handle
                            .update(cx, |_, window, _| window.remove_window());
                    });
                    if let Ok(mut slots) = registry.lock() {
                        slots.remove(&key);
                    }
                }
                cx.update(|cx| cx.quit());
                break;
            }

            while let Ok(next) = scope_rx.try_recv() {
                desired_scopes = Some(next);
            }

            // Drop windows the user closed and keep the registry consistent.
            let mut closed = Vec::new();
            for (key, managed) in windows.iter() {
                let alive = cx.update(|cx| managed.handle.update(cx, |_, _, _| ()).is_ok());
                if !alive {
                    closed.push(key.clone());
                }
            }
            for key in closed {
                windows.remove(&key);
                if let Ok(mut slots) = registry.lock() {
                    slots.remove(&key);
                }
            }

            if let Some(desired) = desired_scopes.take() {
                let desired_keys: BTreeSet<String> =
                    desired.iter().map(|scope| scope.key.clone()).collect();

                let stale: Vec<String> = windows
                    .keys()
                    .filter(|key| !desired_keys.contains(*key))
                    .cloned()
                    .collect();
                for key in stale {
                    if let Some(managed) = windows.remove(&key) {
                        managed.stop.store(true, Ordering::Relaxed);
                        cx.update(|cx| {
                            let _ = managed
                                .handle
                                .update(cx, |_, window, _| window.remove_window());
                        });
                    }
                    if let Ok(mut slots) = registry.lock() {
                        slots.remove(&key);
                    }
                }

                for scope in desired {
                    if windows.contains_key(&scope.key) {
                        continue;
                    }
                    let key = scope.key.clone();
                    let title = scope.title.clone();
                    let window_scope = scope.scope.clone();
                    let client = ControlClient::with_vkernel(
                        socket.clone(),
                        token.clone(),
                        window_scope.clone(),
                    );
                    let interaction = new_shared_interaction();
                    let window_stop = Arc::new(AtomicBool::new(false));
                    let focus = first_open;
                    first_open = false;
                    let bounds =
                        cx.update(|cx| Bounds::centered(None, size(px(1640.), px(920.)), cx));
                    let options = WindowOptions {
                        focus,
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        window_decorations: Some(gpui::WindowDecorations::Client),
                        ..Default::default()
                    };
                    let appearance_state_for_window = appearance_state.clone();
                    let stop_for_entity = window_stop.clone();
                    let interaction_for_window = interaction.clone();
                    let registry_for_window = registry.clone();
                    let key_for_window = key.clone();
                    let title_for_window = title.clone();
                    let scope_for_window = window_scope.clone();
                    let interaction_for_slot = interaction.clone();
                    let opened = cx
                        .open_window(options, move |window, cx| {
                            let window_id = window.window_handle().window_id().as_u64();
                            window.set_window_title(&title_for_window);
                            if let Ok(mut slots) = registry_for_window.lock() {
                                slots.insert(
                                    key_for_window,
                                    WindowSlot {
                                        scope: scope_for_window.clone(),
                                        title: title_for_window.clone(),
                                        window_id,
                                        interaction: interaction_for_slot,
                                    },
                                );
                            }
                            let entity = cx.new(|cx| {
                                ClevisUi::new(
                                    cx,
                                    client,
                                    appearance,
                                    appearance_state_for_window,
                                    stop_for_entity,
                                    interaction_for_window,
                                    scope_for_window,
                                    title_for_window,
                                    true,
                                )
                            });
                            let _ = entity.update(cx, |this, cx| {
                                this.observe_appearance(window, cx);
                            });
                            entity
                        })
                        .await;
                    match opened {
                        Ok(handle) => {
                            let any: AnyWindowHandle = handle.into();
                            windows.insert(
                                key,
                                ManagedWindow {
                                    handle: any,
                                    stop: window_stop,
                                },
                            );
                        }
                        Err(error) => {
                            eprintln!("clevis-ui-gpui: open window {title}: {error}");
                            if let Ok(mut slots) = registry.lock() {
                                slots.remove(&scope.key);
                            }
                        }
                    }
                }
            }

            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{
        new_shared_interaction, parse_reduce_motion, ui_window_model_from_env, AppearanceRuntime,
        UiHandle, UiWindowInfo, UiWindowModel, WindowRegistry, WindowSlot,
    };
    use crate::interaction;
    use std::collections::BTreeMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    fn idle_handle() -> UiHandle {
        UiHandle {
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
            registry: Arc::new(Mutex::new(BTreeMap::new())),
            appearance: Arc::new(Mutex::new(AppearanceRuntime::default())),
        }
    }

    #[test]
    fn parses_reduce_motion_env_values() {
        for value in ["1", "true", "TRUE", " yes ", "On"] {
            assert!(parse_reduce_motion(value));
        }
        for value in ["", "0", "false", "off", "no"] {
            assert!(!parse_reduce_motion(value));
        }
    }

    #[test]
    fn text_input_validates_before_checking_runtime() {
        let handle = idle_handle();
        let error = handle.text_input("local:q", "a\nb").unwrap_err();
        assert_eq!(error.code(), "UNSUPPORTED");
        assert_eq!(
            error.message(),
            "text input is single-line; newline characters are not supported"
        );

        let error = handle.text_input("local:q", "a\tb").unwrap_err();
        assert_eq!(error.code(), "BAD_REQUEST");

        let too_long = "a".repeat(clevis_ui::MAX_INPUT_VALUE_BYTES + 1);
        let error = handle.text_input("local:q", &too_long).unwrap_err();
        assert_eq!(error.code(), "BAD_REQUEST");

        let error = handle.text_input("local:q", "hello").unwrap_err();
        assert_eq!(error.code(), "UNAVAILABLE");
        assert_eq!(error.message(), "UI thread is not running");
    }

    #[test]
    fn registry_scopes_windows_and_picks_primary_default() {
        let registry: WindowRegistry = Arc::new(Mutex::new(BTreeMap::new()));
        let alpha = new_shared_interaction();
        let beta = new_shared_interaction();
        {
            let mut alpha_state = alpha.lock().unwrap();
            alpha_state.elements.push(interaction::InteractiveElement {
                id: "local:alpha".into(),
                node_id: "alpha".into(),
                kind: "button".into(),
                label: "Alpha".into(),
                subtitle: None,
                action: "test.alpha".into(),
                payload: None,
                selected: false,
                disabled: false,
                origin: "local".into(),
                owner: None,
                surface_id: None,
                seq: None,
                slot: "center".into(),
                order: 0,
                depth: None,
                value: None,
                change_action: None,
                escape_action: None,
                editable: None,
            });
        }
        {
            let mut beta_state = beta.lock().unwrap();
            beta_state.elements.push(interaction::InteractiveElement {
                id: "local:beta".into(),
                node_id: "beta".into(),
                kind: "button".into(),
                label: "Beta".into(),
                subtitle: None,
                action: "test.beta".into(),
                payload: None,
                selected: false,
                disabled: false,
                origin: "local".into(),
                owner: None,
                surface_id: None,
                seq: None,
                slot: "center".into(),
                order: 0,
                depth: None,
                value: None,
                change_action: None,
                escape_action: None,
                editable: None,
            });
        }
        registry.lock().unwrap().insert(
            "alpha".into(),
            WindowSlot {
                scope: Some("alpha".into()),
                title: "Alpha window".into(),
                window_id: 1,
                interaction: alpha,
            },
        );
        registry.lock().unwrap().insert(
            "beta".into(),
            WindowSlot {
                scope: Some("beta".into()),
                title: "Beta window".into(),
                window_id: 2,
                interaction: beta,
            },
        );
        let handle = UiHandle {
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
            registry,
            appearance: Arc::new(Mutex::new(AppearanceRuntime::default())),
        };
        let windows: Vec<UiWindowInfo> = handle.windows();
        assert_eq!(
            windows
                .iter()
                .map(|window| (
                    window.scope.as_deref(),
                    window.title.as_str(),
                    window.window_id
                ))
                .collect::<Vec<_>>(),
            vec![
                (Some("alpha"), "Alpha window", 1),
                (Some("beta"), "Beta window", 2)
            ]
        );
        assert_eq!(handle.elements().len(), 1);
        assert_eq!(handle.elements()[0].id, "local:alpha");
        assert_eq!(handle.elements_in(Some("beta"))[0].id, "local:beta");
        assert!(handle.elements_in(Some("missing")).is_empty());
    }

    #[test]
    fn window_model_defaults_to_single_and_honors_vkernel_env() {
        assert_eq!(UiWindowModel::Single, UiWindowModel::Single);
        // Environment-independent default check: unknown/unset names stay single.
        let previous = std::env::var_os("CLEVIS_UI_WINDOW_MODEL");
        std::env::remove_var("CLEVIS_UI_WINDOW_MODEL");
        assert_eq!(ui_window_model_from_env(), UiWindowModel::Single);
        std::env::set_var("CLEVIS_UI_WINDOW_MODEL", "vkernel");
        assert_eq!(ui_window_model_from_env(), UiWindowModel::VKernelWindows);
        match previous {
            Some(value) => std::env::set_var("CLEVIS_UI_WINDOW_MODEL", value),
            None => std::env::remove_var("CLEVIS_UI_WINDOW_MODEL"),
        }
    }
}
