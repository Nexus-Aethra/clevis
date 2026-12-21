use super::*;

impl App {
    pub(super) fn handle_key(&mut self, key: KeyEvent) {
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
