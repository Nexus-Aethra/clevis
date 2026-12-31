#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{RpcError, RpcRequest};
use clevis_ui_gpui::{
    capture_window, spawn_ui, spawn_ui_with_mode, window_geometry, AccentColor, AppearanceRuntime,
    AppearanceSettings, Theme, ThemeMode, UiHandle,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Default, Deserialize)]
struct Config {
    #[serde(default)]
    theme: Option<String>,
    #[serde(default)]
    theme_mode: Option<String>,
    #[serde(default)]
    accent: Option<String>,
    #[serde(default)]
    control_socket: Option<String>,
    #[serde(default)]
    window_mode: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ScreenshotRequest {
    #[serde(alias = "path")]
    out: String,
}

#[derive(Debug, Deserialize)]
struct ClickRequest {
    #[serde(alias = "element")]
    id: String,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TypeTextRequest {
    #[serde(alias = "element")]
    id: String,
    text: String,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ScopeRequest {
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct OpenWindowRequest {
    #[serde(default)]
    window_mode: Option<String>,
}

struct UiRenderer {
    _host: HostContext,
    runtime: Option<UiHandle>,
    appearance: AppearanceSettings,
    control_socket: Option<PathBuf>,
    compact: bool,
    start_error: Option<String>,
}

impl UiRenderer {
    fn launch(host: HostContext, config: &[u8]) -> Result<Self, RpcError> {
        let config: Config = if config.is_empty() || config == b"{}" {
            Config::default()
        } else {
            serde_json::from_slice(config).map_err(|error| {
                RpcError::new("CONFIG", format!("invalid ui-renderer config: {error}"))
            })?
        };
        let legacy_theme = config
            .theme
            .or_else(|| std::env::var("CLEVIS_UI_THEME").ok());
        let mode = match config.theme_mode.as_deref() {
            Some(value) => {
                ThemeMode::parse(value).map_err(|error| RpcError::new("CONFIG", error))?
            }
            None => match legacy_theme.as_deref() {
                Some(value) => {
                    ThemeMode::parse(value).map_err(|error| RpcError::new("CONFIG", error))?
                }
                None => ThemeMode::Dark,
            },
        };
        let accent = match config.accent.as_deref() {
            Some(value) => {
                AccentColor::parse(value).map_err(|error| RpcError::new("CONFIG", error))?
            }
            None => AccentColor::Blue,
        };
        let appearance = AppearanceSettings { mode, accent };
        let control_socket = config
            .control_socket
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("CLEVIS_HOST_CONTROL_SOCKET").map(PathBuf::from));
        let compact = match config.window_mode.as_deref().map(str::trim) {
            Some(value) if value.eq_ignore_ascii_case("compact") => true,
            Some(value)
                if value.eq_ignore_ascii_case("standard")
                    || value.eq_ignore_ascii_case("normal") =>
            {
                false
            }
            Some(other) => {
                return Err(RpcError::new(
                    "CONFIG",
                    format!("invalid ui-renderer window_mode: {other}"),
                ))
            }
            None => std::env::var("CLEVIS_UI_WINDOW_MODE")
                .map(|value| value.trim().eq_ignore_ascii_case("compact"))
                .unwrap_or(false),
        };
        let mut runtime = None;
        let mut start_error = None;
        match &control_socket {
            Some(socket) => {
                if !clevis_platform::paths::desktop_session_available() {
                    start_error = Some(
                        "embedded UI not started: no interactive desktop session available".into(),
                    );
                } else {
                    let result = if config.window_mode.is_some() {
                        spawn_ui_with_mode(socket.clone(), None, appearance, compact)
                    } else {
                        spawn_ui(socket.clone(), None, appearance)
                    };
                    match result {
                        Ok(handle) => runtime = Some(handle),
                        Err(error) => start_error = Some(error),
                    }
                }
            }
            None => {
                start_error =
                    Some("embedded UI not started: host is not serving a control socket".into());
            }
        }
        if let Some(error) = &start_error {
            eprintln!("ui-renderer: {error}");
        }
        Ok(Self {
            _host: host,
            runtime,
            appearance,
            control_socket,
            compact,
            start_error,
        })
    }

    fn require_runtime(&self) -> Result<&UiHandle, RpcError> {
        match &self.runtime {
            Some(handle) if handle.is_running() && !handle.windows().is_empty() => Ok(handle),
            Some(_)
                if self
                    .runtime
                    .as_ref()
                    .map(UiHandle::is_running)
                    .unwrap_or(false) =>
            {
                Err(RpcError::new(
                    "UNAVAILABLE",
                    "embedded UI window is not open".to_string(),
                ))
            }
            Some(_) => Err(RpcError::new(
                "UNAVAILABLE",
                "embedded UI window is no longer running".to_string(),
            )),
            None => Err(RpcError::new(
                "UNAVAILABLE",
                self.start_error
                    .clone()
                    .unwrap_or_else(|| "embedded UI not started".to_string()),
            )),
        }
    }

    fn parse_window_mode(value: Option<&str>, default_compact: bool) -> Result<bool, RpcError> {
        match value.map(str::trim) {
            Some(value) if value.eq_ignore_ascii_case("compact") => Ok(true),
            Some(value)
                if value.eq_ignore_ascii_case("standard")
                    || value.eq_ignore_ascii_case("normal") =>
            {
                Ok(false)
            }
            Some(other) => Err(RpcError::new(
                "CONFIG",
                format!("invalid ui-renderer window_mode: {other}"),
            )),
            None => Ok(default_compact),
        }
    }

    /// Reopens the embedded window after the user closed it. The GPUI app
    /// loop stays alive with zero windows (QuitMode::Explicit), so the
    /// foreground loop creates fresh windows in the requested mode without
    /// restarting the application. While windows are already open this is a
    /// no-op that reports current state; a finished UI thread cannot be
    /// revived in process and must restart the plugin instance.
    fn open_window(&mut self, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        let request: OpenWindowRequest = if payload.is_empty() || payload == b"{}" {
            OpenWindowRequest::default()
        } else {
            serde_json::from_slice(payload).map_err(|error| {
                RpcError::new("BAD_REQUEST", format!("parse open_window request: {error}"))
            })?
        };
        let compact = Self::parse_window_mode(request.window_mode.as_deref(), self.compact)?;
        if let Some(handle) = &self.runtime {
            if !handle.is_running() {
                return Err(RpcError::new(
                    "UNAVAILABLE",
                    "UI thread has exited; restart the plugin instance to reopen the window",
                ));
            }
            let existing = handle.windows();
            if !existing.is_empty() && self.compact == compact {
                return to_json(&json!({
                    "ok": true,
                    "ui_running": true,
                    "already_running": true,
                    "window_mode": if self.compact { "compact" } else { "standard" },
                    "window_count": existing.len(),
                    "windows": existing,
                }));
            }
            let previous_ids: Vec<u64> = existing.iter().map(|item| item.window_id).collect();
            handle
                .open_window(compact)
                .map_err(|error| RpcError::new("UI_START_FAILED", error))?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2000);
            let mut windows = handle.windows();
            loop {
                let switched = !windows.is_empty()
                    && (previous_ids.is_empty()
                        || windows
                            .iter()
                            .any(|item| !previous_ids.contains(&item.window_id)));
                if switched || std::time::Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(40));
                windows = handle.windows();
            }
            if windows.is_empty() {
                // The UI loop is alive but no window appeared within the
                // deadline: keep the previous mode/state so `info` does not
                // report a mode that has no window, and surface the failure.
                return Err(RpcError::new(
                    "UI_START_FAILED",
                    "UI loop is running but no window opened within 2s",
                ));
            }
            let response = json!({
                "ok": true,
                "ui_running": true,
                "already_running": false,
                "window_mode": if compact { "compact" } else { "standard" },
                "window_count": windows.len(),
                "windows": windows,
            });
            self.compact = compact;
            self.start_error = None;
            return to_json(&response);
        }
        let Some(socket) = self.control_socket.clone() else {
            return Err(RpcError::new(
                "UNAVAILABLE",
                "embedded UI not started: host is not serving a control socket",
            ));
        };
        if !clevis_platform::paths::desktop_session_available() {
            return Err(RpcError::new(
                "UNAVAILABLE",
                "embedded UI not started: no interactive desktop session available",
            ));
        }
        let handle = match spawn_ui_with_mode(socket, None, self.appearance, compact) {
            Ok(handle) => handle,
            Err(error) => {
                self.start_error = Some(error.clone());
                return Err(RpcError::new("UI_START_FAILED", error));
            }
        };
        self.runtime = Some(handle);
        self.compact = compact;
        self.start_error = None;
        let windows = self
            .runtime
            .as_ref()
            .map(|handle| handle.windows())
            .unwrap_or_default();
        to_json(&json!({
            "ok": true,
            "ui_running": true,
            "already_running": false,
            "window_mode": if compact { "compact" } else { "standard" },
            "window_count": windows.len(),
            "windows": windows,
        }))
    }

    fn screenshot(&self, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        self.require_runtime()?;
        let request: ScreenshotRequest = serde_json::from_slice(payload)
            .map_err(|error| RpcError::new("BAD_REQUEST", format!("parse request: {error}")))?;
        if request.out.trim().is_empty() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                "screenshot requires a non-empty out path".to_string(),
            ));
        }
        let path = PathBuf::from(&request.out);
        let path = if path.is_absolute() {
            path
        } else {
            std::env::current_dir()
                .map_err(|error| RpcError::new("IO_ERROR", format!("resolve cwd: {error}")))?
                .join(path)
        };
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                return Err(RpcError::new(
                    "IO_ERROR",
                    format!("output directory does not exist: {}", parent.display()),
                ));
            }
        }
        let capture =
            capture_window().map_err(|error| RpcError::new("SCREENSHOT_FAILED", error))?;
        fs::write(&path, &capture.png).map_err(|error| {
            RpcError::new("IO_ERROR", format!("write {}: {error}", path.display()))
        })?;
        to_json(&json!({
            "ok": true,
            "path": path.display().to_string(),
            "width": capture.width,
            "height": capture.height,
            "bytes": capture.png.len(),
        }))
    }

    fn parse_scope(payload: &[u8]) -> Result<Option<String>, RpcError> {
        if payload.is_empty() || payload == b"{}" {
            return Ok(None);
        }
        let request: ScopeRequest = serde_json::from_slice(payload)
            .map_err(|error| RpcError::new("BAD_REQUEST", format!("parse request: {error}")))?;
        Ok(request.scope)
    }

    fn activate(&self, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        let handle = self.require_runtime()?;
        let scope = Self::parse_scope(payload)?;
        handle
            .activate_in(scope.as_deref())
            .map_err(|error| RpcError::new("ACTIVATE_FAILED", error))?;
        to_json(&json!({ "ok": true, "activated": true, "scope": scope }))
    }

    fn elements(&self, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        let handle = self.require_runtime()?;
        let scope = Self::parse_scope(payload)?;
        let elements = handle.elements_in(scope.as_deref());
        to_json(&json!({
            "ok": true,
            "scope": scope,
            "count": elements.len(),
            "elements": elements,
            "windows": handle.windows(),
        }))
    }

    fn click(&self, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        let handle = self.require_runtime()?;
        let request: ClickRequest = serde_json::from_slice(payload)
            .map_err(|error| RpcError::new("BAD_REQUEST", format!("parse request: {error}")))?;
        if request.id.trim().is_empty() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                "click requires a non-empty element id".to_string(),
            ));
        }
        let element = handle
            .click_in(request.scope.as_deref(), &request.id)
            .map_err(|error| RpcError::new("CLICK_FAILED", error))?;
        to_json(&json!({
            "ok": true,
            "scope": request.scope,
            "clicked": element,
        }))
    }

    fn type_text(&self, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        let handle = self.require_runtime()?;
        let request: TypeTextRequest = serde_json::from_slice(payload)
            .map_err(|error| RpcError::new("BAD_REQUEST", format!("parse request: {error}")))?;
        if request.id.trim().is_empty() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                "type_text requires a non-empty element id".to_string(),
            ));
        }
        let element = handle
            .text_input_in(request.scope.as_deref(), &request.id, &request.text)
            .map_err(|error| RpcError::new(error.code(), error.message().to_string()))?;
        to_json(&json!({
            "ok": true,
            "scope": request.scope,
            "typed": element,
        }))
    }

    fn info(&self) -> Result<Vec<u8>, RpcError> {
        let running = self
            .runtime
            .as_ref()
            .map(|handle| handle.is_running())
            .unwrap_or(false);
        let appearance = self
            .runtime
            .as_ref()
            .filter(|handle| handle.is_running())
            .map(|handle| handle.appearance())
            .unwrap_or(AppearanceRuntime {
                settings: self.appearance,
                effective: Theme::from_appearance(self.appearance, true),
            });
        let mut response = json!({
            "ok": true,
            "pid": std::process::id(),
            "theme": appearance.effective.name(),
            "theme_mode": appearance.settings.mode.name(),
            "accent": appearance.settings.accent.name(),
            "ui_running": running,
            "ui_stopped": self.runtime.is_some() && !running,
            "window_mode": if self.compact { "compact" } else { "standard" },
            "control_socket": self
                .control_socket
                .as_ref()
                .map(|path| path.display().to_string()),
        });
        if let Some(error) = &self.start_error {
            response["start_error"] = json!(error);
        }
        if running {
            let handle = self.runtime.as_ref().expect("running runtime");
            let element_count = handle.elements().len();
            response["element_count"] = json!(element_count);
            response["window_count"] = json!(handle.windows().len());
            response["windows"] = json!(handle.windows());
            match window_geometry() {
                Ok((width, height)) => {
                    response["x11"] = json!(true);
                    response["width"] = json!(width);
                    response["height"] = json!(height);
                }
                Err(error) => {
                    response["x11"] = json!(false);
                    response["x11_error"] = json!(error);
                }
            }
        }
        to_json(&response)
    }
}

fn to_json(value: &Value) -> Result<Vec<u8>, RpcError> {
    serde_json::to_vec(value).map_err(|error| RpcError::new("ENCODE", error.to_string()))
}

impl Plugin for UiRenderer {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, config: &[u8]) -> Result<Self, RpcError> {
        Self::launch(host, config)
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        if request.service == rpc::provides::ui_render_r_gpui::PATH {
            return match request.method.as_str() {
                method if method == rpc::provides::ui_render_r_gpui::SCREENSHOT => {
                    self.screenshot(&request.payload)
                }
                method if method == rpc::provides::ui_render_r_gpui::INFO => self.info(),
                method if method == rpc::provides::ui_render_r_gpui::ACTIVATE => {
                    self.activate(&request.payload)
                }
                method if method == rpc::provides::ui_render_r_gpui::ELEMENTS => {
                    self.elements(&request.payload)
                }
                method if method == rpc::provides::ui_render_r_gpui::CLICK => {
                    self.click(&request.payload)
                }
                method if method == rpc::provides::ui_render_r_gpui::TYPE_TEXT => {
                    self.type_text(&request.payload)
                }
                method if method == rpc::provides::ui_render_r_gpui::OPEN_WINDOW => {
                    self.open_window(&request.payload)
                }
                _ => Err(RpcError::new("NOT_FOUND", "unknown ui-renderer method")),
            };
        }
        Err(RpcError::new("NOT_FOUND", "unknown ui-renderer interface"))
    }

    fn deactivate(&mut self) {
        if let Some(mut runtime) = self.runtime.take() {
            runtime.stop();
        }
    }
}

impl Drop for UiRenderer {
    fn drop(&mut self) {
        if let Some(mut runtime) = self.runtime.take() {
            runtime.stop();
        }
    }
}

export_plugin!(UiRenderer, "ui-renderer", "0.1.0");

#[cfg(test)]
mod open_window_request_tests {
    use super::*;

    #[test]
    fn parse_window_mode_accepts_known_values_and_alias() {
        assert_eq!(
            UiRenderer::parse_window_mode(Some("compact"), false).unwrap(),
            true
        );
        assert_eq!(
            UiRenderer::parse_window_mode(Some("standard"), true).unwrap(),
            false
        );
        assert_eq!(
            UiRenderer::parse_window_mode(Some("normal"), false).unwrap(),
            false
        );
    }

    #[test]
    fn parse_window_mode_rejects_unknown_values_and_keeps_current_when_absent() {
        let error = UiRenderer::parse_window_mode(Some("fancy"), false).unwrap_err();
        assert_eq!(error.code, "CONFIG");
        assert_eq!(UiRenderer::parse_window_mode(None, true).unwrap(), true);
    }

    #[test]
    fn open_window_payload_defaults_to_current_mode_when_empty() {
        let request: OpenWindowRequest = serde_json::from_slice(b"{}").unwrap();
        assert!(request.window_mode.is_none());
        let default = OpenWindowRequest::default();
        assert!(default.window_mode.is_none());
    }
}
