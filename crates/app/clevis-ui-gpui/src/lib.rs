mod admin;
mod app;
mod components;
mod control;
mod general;
mod graph;
mod i18n;
mod input;
mod interaction;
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
use gpui::{px, size, App, AppContext as _, Bounds, TaskExt as _, WindowBounds, WindowOptions};
use interaction::{
    ActivationCommand, ClickCommand, InteractionState, SharedInteraction, TextInputCommand,
};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub struct UiHandle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    interaction: SharedInteraction,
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

    pub fn elements(&self) -> Vec<InteractiveElement> {
        self.interaction
            .lock()
            .map(|state| state.elements.clone())
            .unwrap_or_default()
    }

    pub fn appearance(&self) -> AppearanceRuntime {
        self.appearance
            .lock()
            .map(|state| *state)
            .unwrap_or_default()
    }

    pub fn activate(&self) -> Result<(), String> {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        {
            let mut state = self
                .interaction
                .lock()
                .map_err(|_| "interaction state poisoned".to_string())?;
            if !self.is_running() {
                return Err("UI thread is not running".to_string());
            }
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
        let (element, receiver) = {
            let mut state = self
                .interaction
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
        if text.contains('\n') || text.contains('\r') {
            return Err(TextInputError::Unsupported(
                "text input is single-line; newline characters are not supported".into(),
            ));
        }
        clevis_ui::validate_text_input_value(text).map_err(TextInputError::Rejected)?;
        let receiver = {
            let mut state = self
                .interaction
                .lock()
                .map_err(|_| TextInputError::NotRunning("interaction state poisoned".into()))?;
            if !self.is_running() {
                return Err(TextInputError::NotRunning(
                    "UI thread is not running".into(),
                ));
            }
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

pub fn spawn_ui(
    socket: PathBuf,
    token: Option<String>,
    appearance: AppearanceSettings,
) -> Result<UiHandle, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let interaction = Arc::new(Mutex::new(InteractionState::default()));
    let appearance_state = Arc::new(Mutex::new(AppearanceRuntime {
        settings: appearance,
        effective: Theme::from_appearance(appearance, true),
    }));
    let thread_stop = stop.clone();
    let thread_interaction = interaction.clone();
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
                    thread_interaction,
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
        interaction,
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
    interaction: SharedInteraction,
) -> Result<(), String> {
    let client = ControlClient::new(socket, token);
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            cx.set_app_identity("dev.clevis.control", "Clevis Control");
            if reduce_motion_requested() {
                cx.set_reduce_motion(true);
            }
            let bounds = Bounds::centered(None, size(px(1640.), px(920.)), cx);
            cx.open_window(
                WindowOptions {
                    focus: true,
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_decorations: Some(gpui::WindowDecorations::Client),
                    ..Default::default()
                },
                move |window, cx| {
                    let shared_appearance = appearance_state.clone();
                    let entity = cx.new(|cx| {
                        ClevisUi::new(cx, client, appearance, shared_appearance, stop, interaction)
                    });
                    let _ = entity.update(cx, |this, cx| {
                        this.observe_appearance(window, cx);
                    });
                    entity
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        parse_reduce_motion, AppearanceRuntime, InteractionState, SharedInteraction, UiHandle,
    };
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    fn idle_handle() -> UiHandle {
        UiHandle {
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
            interaction: Arc::new(Mutex::new(InteractionState::default())) as SharedInteraction,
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
}
