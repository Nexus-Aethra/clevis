use super::*;
use crate::adapter::invoke_typed;
use crate::autostart_store;
use crate::control::invoke_launch_entry;
use clevis_registry::{
    autostart_file_name, RegistryResolveRequest, RegistryResolveResponse, REGISTRY_SERVICE,
};
use std::sync::atomic::Ordering;

impl HostSystem {
    /// Runs the startup autostart cycle once per host process. Entries are
    /// resolved through the registry as the authenticated `cli` identity and
    /// failures never abort the remaining entries.
    pub fn run_startup_autostart(&self) {
        if self.autostart_cycle_ran.swap(true, Ordering::SeqCst) {
            return;
        }
        let files = match autostart_store::scan_record_files(&self.config.autostart_dir) {
            Ok(files) => files,
            Err(error) => {
                eprintln!(
                    "autostart: scan {} failed: {error}",
                    self.config.autostart_dir.display()
                );
                return;
            }
        };
        for (file_name, parsed) in files {
            let record = match parsed {
                Ok(record) => record,
                Err(error) => {
                    eprintln!("autostart: entry file {file_name} invalid: {error}");
                    self.audit("host", "autostart", &file_name, "denied", &error);
                    continue;
                }
            };
            match autostart_file_name(&record.entry_id) {
                Ok(expected) if expected == file_name => {}
                Ok(expected) => {
                    let detail = format!(
                        "file name does not match entry {} (expected {expected})",
                        record.entry_id
                    );
                    eprintln!("autostart: entry file {file_name} invalid: {detail}");
                    self.audit("host", "autostart", &file_name, "denied", &detail);
                    continue;
                }
                Err(error) => {
                    eprintln!("autostart: entry file {file_name} invalid: {error}");
                    self.audit("host", "autostart", &file_name, "denied", &error);
                    continue;
                }
            }
            let entry_id = record.entry_id.clone();
            let resolved: Result<RegistryResolveResponse, String> = invoke_typed(
                &self.runtime,
                "cli",
                REGISTRY_SERVICE,
                "resolve",
                &RegistryResolveRequest {
                    id: entry_id.clone(),
                },
            );
            let entry = match resolved {
                Ok(response) if response.found => response.entry,
                Ok(_) => {
                    eprintln!("autostart: entry {entry_id} failed: registry entry not found");
                    self.audit(
                        "host",
                        "autostart",
                        &entry_id,
                        "denied",
                        "registry entry not found",
                    );
                    continue;
                }
                Err(error) => {
                    eprintln!("autostart: entry {entry_id} failed: {error}");
                    self.audit("host", "autostart", &entry_id, "denied", &error);
                    continue;
                }
            };
            if entry.kind != "launch" {
                let detail = format!("registry entry {entry_id} is not a launch entry");
                eprintln!("autostart: entry {entry_id} failed: {detail}");
                self.audit("host", "autostart", &entry_id, "denied", &detail);
                continue;
            }
            if !entry.enabled {
                eprintln!("autostart: entry {entry_id} skipped: disabled");
                self.audit("host", "autostart", &entry_id, "skipped", "disabled");
                continue;
            }
            if entry.target_service.is_empty() || entry.target_method.is_empty() {
                let detail = format!("launch entry {entry_id} has no target");
                eprintln!("autostart: entry {entry_id} failed: {detail}");
                self.audit("host", "autostart", &entry_id, "denied", &detail);
                continue;
            }
            if entry.payload.len() > 64 * 1024 {
                let detail = format!("launch entry {entry_id} payload exceeds 64 KiB");
                eprintln!("autostart: entry {entry_id} failed: {detail}");
                self.audit("host", "autostart", &entry_id, "denied", &detail);
                continue;
            }
            match invoke_launch_entry(self, &entry) {
                Ok(_) => {
                    println!(
                        "autostart: entry {}: ok ({} {})",
                        entry_id, entry.target_service, entry.target_method
                    );
                    self.audit(
                        "host",
                        "autostart",
                        &entry_id,
                        "ok",
                        &format!("{} {}", entry.target_service, entry.target_method),
                    );
                }
                Err(error) => {
                    eprintln!("autostart: entry {entry_id} failed: {error}");
                    self.audit("host", "autostart", &entry_id, "denied", &error);
                }
            }
        }
    }
}
