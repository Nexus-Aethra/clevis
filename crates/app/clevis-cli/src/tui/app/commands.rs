use super::*;

impl App {
    pub(super) fn execute_command(&mut self, raw: &str) {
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

    pub(super) fn execute_confirm(&mut self) {
        let Some(action) = self.confirm.take() else {
            return;
        };
        let label = action.label();
        let method = action.method();
        let payload = action.payload();
        self.run_control(label, method, payload);
    }

    pub(super) fn load_audit(&mut self, limit: u32) {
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

    pub(super) fn load_config(&mut self, plugin_id: &str) {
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

    pub(super) fn open_history(&mut self) {
        let Some(plugin_id) = self.require_plugin_id(None) else {
            return;
        };
        self.overlay = Some(Overlay::History(plugin_id));
        self.overlay_scroll = 0;
    }
}
