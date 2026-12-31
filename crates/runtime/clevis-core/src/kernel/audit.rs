use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use super::super::CoreError;
use super::control_store::ControlStore;
use super::fsutil::now_ms;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AuditEntry {
    pub seq: u64,
    pub ts_ms: u64,
    pub vkernel: String,
    pub actor: String,
    pub op: String,
    pub object: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_uid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_table: Option<String>,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

pub(crate) struct AuditLog {
    control: Arc<ControlStore>,
    next_seq: u64,
}

impl AuditLog {
    pub fn open(control: Arc<ControlStore>) -> Result<Self, CoreError> {
        let entries = control.load_audit_entries()?;
        let next_seq = entries
            .iter()
            .map(|entry| entry.seq.saturating_add(1))
            .max()
            .unwrap_or(1)
            .max(1);
        Ok(Self { control, next_seq })
    }

    pub fn append(
        &mut self,
        vkernel: &str,
        actor: &str,
        op: &str,
        object: &str,
        store_uid: Option<&str>,
        physical_table: Option<&str>,
        outcome: &str,
        detail: &str,
    ) -> Result<AuditEntry, CoreError> {
        let entry = AuditEntry {
            seq: self.next_seq,
            ts_ms: now_ms(),
            vkernel: vkernel.to_string(),
            actor: actor.to_string(),
            op: op.to_string(),
            object: object.to_string(),
            store_uid: store_uid.map(str::to_string),
            physical_table: physical_table.map(str::to_string),
            outcome: outcome.to_string(),
            detail: detail.to_string(),
        };
        self.control.append_audit(&entry)?;
        self.next_seq = self.next_seq.saturating_add(1);
        Ok(entry)
    }
}

/// Parses a legacy JSONL audit file for one-time control-store import.
/// Malformed lines are skipped (matching the old tolerant `AuditLog::open`).
pub(crate) fn read_legacy_audit_entries(path: &Path) -> Result<Vec<AuditEntry>, CoreError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(CoreError::kernel(
                "DATA_DIR_CORRUPT",
                format!("read legacy audit {}: {error}", path.display()),
            ))
        }
    };
    let mut entries = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(entry) = serde_json::from_str::<AuditEntry>(line) {
            entries.push(entry);
        }
    }
    Ok(entries)
}
