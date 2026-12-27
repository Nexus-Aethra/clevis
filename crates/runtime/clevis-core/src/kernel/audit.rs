use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use super::super::CoreError;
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
    file: File,
    next_seq: u64,
}

impl AuditLog {
    pub fn open(path: &Path) -> Result<Self, CoreError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                CoreError::kernel(
                    "DATA_DIR_NOT_WRITABLE",
                    format!("create audit dir {}: {error}", parent.display()),
                )
            })?;
        }
        let mut next_seq = 1u64;
        if path.exists() {
            let file = File::open(path).map_err(|error| {
                CoreError::kernel(
                    "DATA_DIR_CORRUPT",
                    format!("open audit {}: {error}", path.display()),
                )
            })?;
            for line in BufReader::new(file).lines() {
                let line = line.map_err(|error| {
                    CoreError::kernel(
                        "DATA_DIR_CORRUPT",
                        format!("read audit {}: {error}", path.display()),
                    )
                })?;
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(entry) = serde_json::from_str::<AuditEntry>(&line) {
                    next_seq = next_seq.max(entry.seq.saturating_add(1));
                }
            }
        }
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        // Audit log is owner-only on Unix; Windows relies on the private data
        // directory ACL installed by clevis-platform.
        #[cfg(unix)]
        options.mode(0o600);
        let file = options.open(path).map_err(|error| {
            CoreError::kernel(
                "DATA_DIR_NOT_WRITABLE",
                format!("open audit {}: {error}", path.display()),
            )
        })?;
        Ok(Self { file, next_seq })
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
        let mut line = serde_json::to_vec(&entry).map_err(|error| {
            CoreError::kernel("AUDIT_WRITE_FAILED", format!("encode audit entry: {error}"))
        })?;
        line.push(b'\n');
        self.file.write_all(&line).map_err(|error| {
            CoreError::kernel("AUDIT_WRITE_FAILED", format!("append audit: {error}"))
        })?;
        self.file.flush().map_err(|error| {
            CoreError::kernel("AUDIT_WRITE_FAILED", format!("flush audit: {error}"))
        })?;
        self.next_seq = self.next_seq.saturating_add(1);
        Ok(entry)
    }
}

pub fn read_audit_entries(path: &Path) -> Result<Vec<AuditEntry>, CoreError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(CoreError::kernel(
                "DATA_DIR_CORRUPT",
                format!("read audit {}: {error}", path.display()),
            ))
        }
    };
    let mut entries = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let entry: AuditEntry = serde_json::from_str(line).map_err(|error| {
            CoreError::kernel(
                "DATA_DIR_CORRUPT",
                format!("parse audit {}: {error}", path.display()),
            )
        })?;
        entries.push(entry);
    }
    Ok(entries)
}
