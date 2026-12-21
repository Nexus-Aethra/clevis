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
use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const REFRESH_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Tree,
    List,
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

    fn handle_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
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
    let response = control_request(socket, "/system/cli/snapshot", "snapshot", Vec::new())?;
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
