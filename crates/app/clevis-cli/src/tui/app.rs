use crate::control_request;
use crate::tui::model::Model;
use crate::tui::ui;
use clevis_rpc::ControlSnapshot;
use crossterm::{
    cursor::{Hide, Show},
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};
use serde_json::{json, Value};
use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const REFRESH_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Tree,
    List,
}

#[derive(Debug, Clone)]
pub enum Overlay {
    Help,
    Audit(Vec<clevis_rpc::AuditEvent>),
    History(String),
    Config { plugin_id: String, text: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    Rollback(String),
    Unload(String),
    Disable(String),
    Restore(u64),
    Admit { plugin_id: String, mount: String },
}

impl ConfirmAction {
    pub fn prompt(&self) -> String {
        match self {
            Self::Rollback(id) => format!("回滚插件 {id} 到上一个 generation？"),
            Self::Unload(id) => format!("卸载插件 {id}（停止路由并持久化 disabled）？"),
            Self::Disable(id) => format!("禁用插件 {id}？"),
            Self::Restore(seq) => format!("恢复快照 #{seq} 到当前控制面？"),
            Self::Admit { plugin_id, mount } => {
                format!("将插件 {plugin_id} 准入为系统插件并挂载到 {mount}？")
            }
        }
    }

    fn method(&self) -> &'static str {
        match self {
            Self::Rollback(_) => "plugin.rollback",
            Self::Unload(_) => "plugin.unload",
            Self::Disable(_) => "plugin.disable",
            Self::Restore(_) => "snapshot.restore",
            Self::Admit { .. } => "plugin.admit",
        }
    }

    fn payload(&self) -> Value {
        match self {
            Self::Rollback(id) => json!({"plugin_id": id}),
            Self::Unload(id) => json!({"plugin_id": id, "force": false}),
            Self::Disable(id) => json!({"plugin_id": id, "force": false}),
            Self::Restore(seq) => json!({"seq": seq, "dry_run": false}),
            Self::Admit { plugin_id, mount } => {
                json!({"plugin_id": plugin_id, "mount": mount})
            }
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Rollback(id) => format!("rollback {id}"),
            Self::Unload(id) => format!("unload {id}"),
            Self::Disable(id) => format!("disable {id}"),
            Self::Restore(seq) => format!("restore snapshot {seq}"),
            Self::Admit { plugin_id, mount } => format!("admit {plugin_id} {mount}"),
        }
    }
}

pub struct App {
    pub model: Option<Model>,
    pub socket: PathBuf,
    pub mode: Mode,
    pub selected: String,
    pub query: String,
    pub search_active: bool,
    pub details_open: bool,
    pub detail_scroll: u16,
    pub last_refresh: Option<Instant>,
    pub last_error: Option<String>,
    pub notice: Option<String>,
    pub should_quit: bool,
    pub command_open: bool,
    pub command: String,
    pub confirm: Option<ConfirmAction>,
    pub overlay: Option<Overlay>,
    pub overlay_scroll: u16,
    last_attempt: Option<Instant>,
}

impl App {
    fn new(socket: &Path) -> Self {
        Self {
            model: None,
            socket: socket.to_path_buf(),
            mode: Mode::Tree,
            selected: "/".into(),
            query: String::new(),
            search_active: false,
            details_open: false,
            detail_scroll: 0,
            last_refresh: None,
            last_error: None,
            notice: None,
            should_quit: false,
            command_open: false,
            command: String::new(),
            confirm: None,
            overlay: None,
            overlay_scroll: 0,
            last_attempt: None,
        }
    }

    pub fn visible_keys(&self) -> Vec<String> {
        let Some(model) = &self.model else {
            return Vec::new();
        };
        match self.mode {
            Mode::Tree => {
                if self.query.trim().is_empty() {
                    model
                        .focused_tree(&self.selected)
                        .into_iter()
                        .map(|row| row.key)
                        .collect()
                } else {
                    model
                        .search_tree(&self.query)
                        .into_iter()
                        .map(|row| row.key)
                        .collect()
                }
            }
            Mode::List => model.visible_list(&self.query),
        }
    }

    fn refresh(&mut self) {
        self.last_attempt = Some(Instant::now());
        match fetch_snapshot(&self.socket) {
            Ok(snapshot) => {
                let fallback = self.model.as_ref().and_then(|model| {
                    model
                        .node(&self.selected)
                        .and_then(|node| node.parent.clone())
                });
                let model = Model::from_snapshot(&snapshot);
                if self.model.is_none() {
                    if let Some(plugin) = model.plugins.first() {
                        self.selected = format!("plugin:{}", plugin.plugin_id);
                    }
                }
                let disappeared = !model.nodes.contains_key(&self.selected);
                if disappeared {
                    self.selected = fallback
                        .filter(|key| model.nodes.contains_key(key))
                        .or_else(|| model.roots.first().cloned())
                        .unwrap_or_else(|| "/".into());
                    self.notice = Some("selection moved to parent after refresh".into());
                }
                self.model = Some(model);
                self.last_refresh = Some(Instant::now());
                self.last_error = None;
            }
            Err(error) => {
                self.last_error = Some(error);
            }
        }
    }

    fn ensure_selection_visible(&mut self) {
        let keys = self.visible_keys();
        if !keys.contains(&self.selected) {
            self.selected = keys.first().cloned().unwrap_or_else(|| "/".into());
        }
    }

    fn move_by(&mut self, delta: i32) {
        let keys = self.visible_keys();
        if keys.is_empty() {
            return;
        }
        let current = keys
            .iter()
            .position(|key| key == &self.selected)
            .unwrap_or(0);
        let next = if delta == i32::MIN {
            0
        } else if delta == i32::MAX {
            keys.len() - 1
        } else {
            (current as i32 + delta).clamp(0, keys.len() as i32 - 1) as usize
        };
        self.selected = keys[next].clone();
        self.detail_scroll = 0;
    }

    fn move_parent(&mut self) {
        let Some(model) = &self.model else {
            return;
        };
        let Some(node) = model.node(&self.selected) else {
            return;
        };
        if let Some(parent) = &node.parent {
            self.selected = parent.clone();
            self.detail_scroll = 0;
        }
    }

    fn move_child(&mut self) {
        let Some(model) = &self.model else {
            return;
        };
        let Some(node) = model.node(&self.selected) else {
            return;
        };
        if let Some(child) = node.children.first() {
            self.selected = child.clone();
            self.detail_scroll = 0;
        }
    }

    fn open_details(&mut self) {
        if self
            .model
            .as_ref()
            .and_then(|model| model.node(&self.selected))
            .is_some()
        {
            self.details_open = true;
            self.detail_scroll = 0;
        }
    }

    fn update_query(&mut self) {
        let keys = self.visible_keys();
        if self.query.trim().is_empty() {
            if !keys.contains(&self.selected) {
                self.selected = keys.first().cloned().unwrap_or_else(|| "/".into());
            }
        } else if let Some(key) = keys.last() {
            self.selected = key.clone();
        }
        self.detail_scroll = 0;
    }

    pub fn selected_plugin_id(&self) -> Option<String> {
        let model = self.model.as_ref()?;
        let node = model.node(&self.selected)?;
        if let Some(plugin_id) = &node.plugin_id {
            return Some(plugin_id.clone());
        }
        if let Some(key) = self.selected.strip_prefix("plugin:") {
            return Some(key.to_string());
        }
        None
    }

    fn set_notice(&mut self, message: impl Into<String>) {
        self.notice = Some(message.into());
    }

    fn control(&mut self, method: &str, payload: Value) -> Result<Value, String> {
        let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
        let response = control_request(&self.socket, "/system/host/control", method, bytes)?;
        if !response.ok {
            return Err(response
                .error
                .map(|error| format!("{}: {}", error.code, error.message))
                .unwrap_or_else(|| "control request failed".into()));
        }
        if response.payload.is_empty() {
            Ok(Value::Null)
        } else {
            serde_json::from_slice(&response.payload).map_err(|e| e.to_string())
        }
    }

    fn run_control(&mut self, label: String, method: &str, payload: Value) {
        match self.control(method, payload) {
            Ok(_) => {
                self.set_notice(format!("{label}: ok"));
                self.refresh();
            }
            Err(error) => {
                self.set_notice(format!("{label} failed: {error}"));
            }
        }
    }

    fn selected_path(&self) -> Option<String> {
        self.model
            .as_ref()
            .and_then(|model| model.node(&self.selected))
            .map(|node| node.path.clone())
    }

    fn require_plugin_id(&mut self, arg: Option<&str>) -> Option<String> {
        if let Some(id) = arg {
            return Some(id.to_string());
        }
        match self.selected_plugin_id() {
            Some(id) => Some(id),
            None => {
                self.set_notice("select a plugin node or pass plugin id");
                None
            }
        }
    }

    fn execute_command(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        match parts[0] {
            "q" | "quit" => self.should_quit = true,
            "help" | "?" => {
                self.overlay = Some(Overlay::Help);
                self.overlay_scroll = 0;
            }
            "reload" => {
                if parts.get(1) == Some(&"--all") {
                    self.run_control(
                        "reload all".into(),
                        "plugin.reload",
                        json!({"reload_all": true}),
                    );
                } else if let Some(plugin_id) = self.require_plugin_id(parts.get(1).copied()) {
                    self.run_control(
                        format!("reload {plugin_id}"),
                        "plugin.reload",
                        json!({"plugin_id": plugin_id}),
                    );
                }
            }
            "rollback" => {
                if let Some(plugin_id) = self.require_plugin_id(parts.get(1).copied()) {
                    self.confirm = Some(ConfirmAction::Rollback(plugin_id));
                }
            }
            "unload" => {
                if let Some(plugin_id) = self.require_plugin_id(parts.get(1).copied()) {
                    self.confirm = Some(ConfirmAction::Unload(plugin_id));
                }
            }
            "disable" => {
                if let Some(plugin_id) = self.require_plugin_id(parts.get(1).copied()) {
                    self.confirm = Some(ConfirmAction::Disable(plugin_id));
                }
            }
            "enable" => {
                if let Some(plugin_id) = self.require_plugin_id(parts.get(1).copied()) {
                    self.run_control(
                        format!("enable {plugin_id}"),
                        "plugin.enable",
                        json!({"plugin_id": plugin_id}),
                    );
                }
            }
            "grant" | "revoke" => {
                if parts.len() < 2 {
                    self.set_notice(format!("usage: {} <caller-id> [path]", parts[0]));
                    return;
                }
                let path = match parts.get(2) {
                    Some(path) => Some((*path).to_string()),
                    None => self.selected_path(),
                };
                let Some(path) = path else {
                    self.set_notice("no selected node path; pass an explicit path");
                    return;
                };
                let method = if parts[0] == "grant" {
                    "grant"
                } else {
                    "revoke"
                };
                self.run_control(
                    format!("{} {} {}", parts[0], parts[1], path),
                    method,
                    json!({"plugin_id": parts[1], "service": path}),
                );
            }
            "scope" => {
                let path = match parts.get(1) {
                    Some(path) => Some((*path).to_string()),
                    None => self.selected_path(),
                };
                let Some(path) = path else {
                    self.set_notice("usage: scope [path] [default-grant ...]");
                    return;
                };
                let mut grants = Vec::new();
                for raw in parts.iter().skip(2) {
                    for item in raw.split(',') {
                        let item = item.trim();
                        if !item.is_empty() {
                            grants.push(item.to_string());
                        }
                    }
                }
                self.run_control(
                    format!("scope set {path}"),
                    "scope.set",
                    json!({"scope": path, "default_grants": grants}),
                );
            }
            "admit" => {
                if parts.len() < 3 {
                    self.set_notice("usage: admit <plugin-id> /system/<path>");
                    return;
                }
                self.confirm = Some(ConfirmAction::Admit {
                    plugin_id: parts[1].to_string(),
                    mount: parts[2].to_string(),
                });
            }
            "config" => {
                if let Some(plugin_id) = self.require_plugin_id(parts.get(1).copied()) {
                    self.load_config(&plugin_id);
                }
            }
            "audit" => {
                let limit = parts
                    .get(1)
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or(100);
                self.load_audit(limit);
            }
            "history" => self.open_history(),
            "apply" => {
                let Some(path) = parts.get(1) else {
                    self.set_notice("usage: apply <yaml-file>");
                    return;
                };
                match std::fs::read_to_string(path) {
                    Ok(yaml) => {
                        let payload = json!({"yaml": yaml, "dryRun": false, "prune": false})
                            .to_string()
                            .into_bytes();
                        match control_request(&self.socket, "/system/host/apply", "apply", payload)
                        {
                            Ok(response) if response.ok => {
                                self.set_notice(format!("apply {path}: ok"));
                                self.refresh();
                            }
                            Ok(response) => self.set_notice(format!(
                                "apply failed: {}",
                                response
                                    .error
                                    .map(|error| format!("{}: {}", error.code, error.message))
                                    .unwrap_or_else(|| "unknown error".into())
                            )),
                            Err(error) => self.set_notice(format!("apply failed: {error}")),
                        }
                    }
                    Err(error) => self.set_notice(format!("read {path}: {error}")),
                }
            }
            "restore" => {
                let Some(seq) = parts.get(1).and_then(|value| value.parse::<u64>().ok()) else {
                    self.set_notice("usage: restore <snapshot-seq>");
                    return;
                };
                self.confirm = Some(ConfirmAction::Restore(seq));
            }
            other => self.set_notice(format!("unknown command: {other}")),
        }
    }

    fn execute_confirm(&mut self) {
        let Some(action) = self.confirm.take() else {
            return;
        };
        let label = action.label();
        let method = action.method();
        let payload = action.payload();
        self.run_control(label, method, payload);
    }

    fn load_audit(&mut self, limit: u32) {
        match self.control("audit.list", json!({"limit": limit})) {
            Ok(value) => {
                let events: Vec<clevis_rpc::AuditEvent> = value
                    .get("events")
                    .cloned()
                    .and_then(|items| serde_json::from_value(items).ok())
                    .unwrap_or_default();
                self.overlay = Some(Overlay::Audit(events));
                self.overlay_scroll = 0;
            }
            Err(error) => self.set_notice(format!("audit failed: {error}")),
        }
    }

    fn load_config(&mut self, plugin_id: &str) {
        match self.control("config.get", json!({"plugin_id": plugin_id})) {
            Ok(value) => {
                let text = value
                    .get("config")
                    .and_then(|item| item.as_str())
                    .unwrap_or("")
                    .to_string();
                let found = value
                    .get("found")
                    .and_then(|item| item.as_bool())
                    .unwrap_or(false);
                let displayed = if found {
                    text
                } else {
                    "(no persisted config; runtime default applies)".into()
                };
                self.overlay = Some(Overlay::Config {
                    plugin_id: plugin_id.to_string(),
                    text: displayed,
                });
                self.overlay_scroll = 0;
            }
            Err(error) => self.set_notice(format!("config failed: {error}")),
        }
    }

    fn open_history(&mut self) {
        let Some(plugin_id) = self.require_plugin_id(None) else {
            return;
        };
        self.overlay = Some(Overlay::History(plugin_id));
        self.overlay_scroll = 0;
    }

    fn handle_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }
        if self.command_open {
            match key.code {
                KeyCode::Char(c) => self.command.push(c),
                KeyCode::Backspace => {
                    self.command.pop();
                }
                KeyCode::Enter => {
                    let command = std::mem::take(&mut self.command);
                    self.command_open = false;
                    self.execute_command(&command);
                }
                KeyCode::Esc => {
                    self.command_open = false;
                    self.command.clear();
                }
                _ => {}
            }
            return;
        }
        if let Some(action) = &self.confirm {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    let _ = action;
                    self.execute_confirm();
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
                    self.confirm = None;
                    self.set_notice("cancelled");
                }
                _ => {}
            }
            return;
        }
        if self.overlay.is_some() {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => {
                    self.overlay = None;
                    self.overlay_scroll = 0;
                }
                KeyCode::Char('j') | KeyCode::Down => {
                    self.overlay_scroll = self.overlay_scroll.saturating_add(1);
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    self.overlay_scroll = self.overlay_scroll.saturating_sub(1);
                }
                KeyCode::PageDown => {
                    self.overlay_scroll = self.overlay_scroll.saturating_add(10);
                }
                KeyCode::PageUp => {
                    self.overlay_scroll = self.overlay_scroll.saturating_sub(10);
                }
                _ => {}
            }
            return;
        }
        if self.search_active {
            match key.code {
                KeyCode::Char(c) => {
                    self.query.push(c);
                    self.update_query();
                }
                KeyCode::Backspace => {
                    self.query.pop();
                    self.update_query();
                }
                KeyCode::Enter => self.search_active = false,
                KeyCode::Esc => {
                    self.query.clear();
                    self.search_active = false;
                    self.update_query();
                }
                _ => {}
            }
            return;
        }
        if self.details_open {
            match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => self.details_open = false,
                KeyCode::Char('j') | KeyCode::Down => {
                    self.detail_scroll = self.detail_scroll.saturating_add(1)
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    self.detail_scroll = self.detail_scroll.saturating_sub(1)
                }
                KeyCode::PageDown => self.detail_scroll = self.detail_scroll.saturating_add(10),
                KeyCode::PageUp => self.detail_scroll = self.detail_scroll.saturating_sub(10),
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Char(':') => {
                self.command_open = true;
                self.command.clear();
            }
            KeyCode::Char('?') => {
                self.overlay = Some(Overlay::Help);
                self.overlay_scroll = 0;
            }
            KeyCode::Char('a') => self.load_audit(100),
            KeyCode::Char('H') => self.open_history(),
            KeyCode::Char('c') => {
                if let Some(plugin_id) = self.require_plugin_id(None) {
                    self.load_config(&plugin_id);
                }
            }
            KeyCode::Char('R') => {
                if let Some(plugin_id) = self.require_plugin_id(None) {
                    self.run_control(
                        format!("reload {plugin_id}"),
                        "plugin.reload",
                        json!({"plugin_id": plugin_id}),
                    );
                }
            }
            KeyCode::Char('B') => {
                if let Some(plugin_id) = self.require_plugin_id(None) {
                    self.confirm = Some(ConfirmAction::Rollback(plugin_id));
                }
            }
            KeyCode::Char('U') => {
                if let Some(plugin_id) = self.require_plugin_id(None) {
                    self.confirm = Some(ConfirmAction::Unload(plugin_id));
                }
            }
            KeyCode::Char('D') => {
                if let Some(plugin_id) = self.require_plugin_id(None) {
                    self.confirm = Some(ConfirmAction::Disable(plugin_id));
                }
            }
            KeyCode::Char('E') => {
                if let Some(plugin_id) = self.require_plugin_id(None) {
                    self.run_control(
                        format!("enable {plugin_id}"),
                        "plugin.enable",
                        json!({"plugin_id": plugin_id}),
                    );
                }
            }
            KeyCode::Tab => {
                self.mode = match self.mode {
                    Mode::Tree => Mode::List,
                    Mode::List => Mode::Tree,
                };
                self.ensure_selection_visible();
                self.detail_scroll = 0;
            }
            KeyCode::Char('/') => self.search_active = true,
            KeyCode::Enter | KeyCode::Char('p') => self.open_details(),
            KeyCode::Char('r') => self.refresh(),
            KeyCode::Esc => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.update_query();
                }
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1),
            KeyCode::Left | KeyCode::Char('h') => self.move_parent(),
            KeyCode::Right | KeyCode::Char('l') => self.move_child(),
            KeyCode::Home | KeyCode::Char('g') => self.move_by(i32::MIN),
            KeyCode::End | KeyCode::Char('G') => self.move_by(i32::MAX),
            _ => {}
        }
    }
}

fn fetch_snapshot(socket: &Path) -> Result<ControlSnapshot, String> {
    let payload = serde_json::to_vec(&json!({})).map_err(|e| e.to_string())?;
    let response = control_request(socket, "/system/host/control", "snapshot.current", payload)?;
    if !response.ok {
        return Err(response
            .error
            .map(|error| format!("{}: {}", error.code, error.message))
            .unwrap_or_else(|| "snapshot request failed".into()));
    }
    serde_json::from_slice(&response.payload).map_err(|error| format!("snapshot decode: {error}"))
}

pub fn run(socket: &Path) -> Result<(), String> {
    std::env::remove_var("NO_COLOR");
    std::env::set_var("CLICOLOR_FORCE", "1");
    enable_raw_mode().map_err(|error| error.to_string())?;
    let _restore = RestoreGuard;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, Hide).map_err(|error| error.to_string())?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).map_err(|error| error.to_string())?;
    let mut app = App::new(socket);
    app.refresh();

    loop {
        terminal
            .draw(|frame| ui::render(frame, &app))
            .map_err(|error| error.to_string())?;
        if app.should_quit {
            break;
        }
        if event::poll(Duration::from_millis(100)).map_err(|error| error.to_string())? {
            if let Event::Key(key) = event::read().map_err(|error| error.to_string())? {
                app.handle_key(key);
            }
        }
        if app
            .last_attempt
            .map(|instant| instant.elapsed() >= REFRESH_INTERVAL)
            .unwrap_or(true)
        {
            app.refresh();
        }
    }
    Ok(())
}

struct RestoreGuard;

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut stdout: Stdout = io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen, Show);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_prompts_cover_dangerous_actions() {
        assert!(ConfirmAction::Rollback("plugin-a".into())
            .prompt()
            .contains("plugin-a"));
        assert!(ConfirmAction::Restore(7).prompt().contains("#7"));
        assert_eq!(ConfirmAction::Unload("x".into()).method(), "plugin.unload");
        assert_eq!(
            ConfirmAction::Disable("x".into()).payload()["plugin_id"],
            "x"
        );
        let admit = ConfirmAction::Admit {
            plugin_id: "plugin-a".into(),
            mount: "/system/a".into(),
        };
        assert!(admit.prompt().contains("/system/a"));
        assert_eq!(admit.method(), "plugin.admit");
        assert_eq!(admit.payload()["mount"], "/system/a");
    }

    #[test]
    fn app_starts_without_selection_or_overlay() {
        let app = App::new(Path::new("/tmp/clevis.sock"));
        assert_eq!(app.selected, "/");
        assert!(app.overlay.is_none());
        assert!(!app.command_open);
        assert!(app.selected_plugin_id().is_none());
    }
}
