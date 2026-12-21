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

mod commands;
mod keys;
mod state;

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
mod tests;
