use super::*;

impl App {
    pub(super) fn new(socket: &Path) -> Self {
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

    pub(super) fn refresh(&mut self) {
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

    pub(super) fn ensure_selection_visible(&mut self) {
        let keys = self.visible_keys();
        if !keys.contains(&self.selected) {
            self.selected = keys.first().cloned().unwrap_or_else(|| "/".into());
        }
    }

    pub(super) fn move_by(&mut self, delta: i32) {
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

    pub(super) fn move_parent(&mut self) {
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

    pub(super) fn move_child(&mut self) {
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

    pub(super) fn open_details(&mut self) {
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

    pub(super) fn update_query(&mut self) {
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

    pub(super) fn set_notice(&mut self, message: impl Into<String>) {
        self.notice = Some(message.into());
    }

    pub(super) fn control(&mut self, method: &str, payload: Value) -> Result<Value, String> {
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

    pub(super) fn run_control(&mut self, label: String, method: &str, payload: Value) {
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

    pub(super) fn selected_path(&self) -> Option<String> {
        self.model
            .as_ref()
            .and_then(|model| model.node(&self.selected))
            .map(|node| node.path.clone())
    }

    pub(super) fn require_plugin_id(&mut self, arg: Option<&str>) -> Option<String> {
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
}
