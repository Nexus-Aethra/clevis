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

/// Soft cap on audit rows kept in the kernel control store. Pruning runs on
/// startup and every `AUDIT_PRUNE_INTERVAL` appends, so the table stays
/// between `AUDIT_RETENTION` and `AUDIT_RETENTION + AUDIT_PRUNE_INTERVAL - 1`
/// rows while audited operations run at ~18 entries/s.
const AUDIT_RETENTION: usize = 20_000;
/// Appends allowed above the retention cap before pruning again.
const AUDIT_PRUNE_INTERVAL: u32 = 256;

pub(crate) struct AuditLog {
    control: Arc<ControlStore>,
    next_seq: u64,
    appended_since_prune: u32,
    retention: usize,
    prune_interval: u32,
}

impl AuditLog {
    pub fn open(control: Arc<ControlStore>) -> Result<Self, CoreError> {
        Self::open_with_retention(control, AUDIT_RETENTION, AUDIT_PRUNE_INTERVAL)
    }

    fn open_with_retention(
        control: Arc<ControlStore>,
        retention: usize,
        prune_interval: u32,
    ) -> Result<Self, CoreError> {
        let next_seq = control
            .latest_audit_seq()?
            .map(|seq| seq.saturating_add(1))
            .unwrap_or(1)
            .max(1);
        // Drop legacy / pre-retention overflow once on startup so an existing
        // oversized audit table shrinks back to the retention cap. Checkpoint
        // afterwards so the deletion WAL records (and any old oversized WAL)
        // are folded into the snapshot instead of being replayed on every
        // later start.
        let removed = control.prune_audit_to(retention)?;
        if removed > 0 {
            control.checkpoint()?;
        }
        Ok(Self {
            control,
            next_seq,
            appended_since_prune: 0,
            retention,
            prune_interval,
        })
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
        self.appended_since_prune = self.appended_since_prune.saturating_add(1);
        if self.appended_since_prune >= self.prune_interval {
            self.appended_since_prune = 0;
            // Retention maintenance is best-effort: the audit entry is
            // already durable, so a prune failure must not fail the caller's
            // audited operation. Log it so silent unbounded growth is visible.
            if let Err(error) = self.control.prune_audit_to(self.retention) {
                eprintln!("clevis kernel audit retention prune failed: {error}");
            }
        }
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
#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::store::StoreManager as KernelStoreManager;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_control() -> (Arc<ControlStore>, std::path::PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("clevis-audit-log-{}-{nanos}", std::process::id()));
        let stores = KernelStoreManager::new(&dir);
        let (store, _created) = ControlStore::open(&stores).unwrap();
        (Arc::new(store), dir)
    }

    fn append_one(log: &mut AuditLog) -> AuditEntry {
        log.append("default", "cli", "test.op", "plugin", None, None, "ok", "")
            .unwrap()
    }

    #[test]
    fn audit_log_resumes_seq_prunes_and_checkpoints() {
        let (control, dir) = test_control();
        let mut log = AuditLog::open_with_retention(control.clone(), 5, 2).unwrap();
        for _ in 0..3 {
            append_one(&mut log);
        }
        assert_eq!(control.latest_audit_seq().unwrap(), Some(3));

        // Reopening derives next_seq from the newest row, not from seq 1.
        let mut reopened = AuditLog::open_with_retention(control.clone(), 5, 2).unwrap();
        assert_eq!(append_one(&mut reopened).seq, 4);
        for _ in 0..8 {
            append_one(&mut reopened);
        }
        let kept = control.load_audit_entries_desc(100, |_| true).unwrap();
        // Soft cap: at most retention + prune_interval - 1 rows remain.
        assert_eq!(kept.len(), 6);
        assert_eq!(kept.first().unwrap().seq, 12);
        assert_eq!(kept.last().unwrap().seq, 7);
        assert_eq!(control.latest_audit_seq().unwrap(), Some(12));

        // Startup pruning above the cap checkpoints the store, truncating the WAL.
        let wal = dir
            .join("stores")
            .join("kernel-control")
            .join("db")
            .join("store.wal");
        assert!(std::fs::metadata(&wal).unwrap().len() > 24);
        let pruned = AuditLog::open_with_retention(control.clone(), 3, 2).unwrap();
        assert_eq!(std::fs::metadata(&wal).unwrap().len(), 24);
        assert_eq!(
            control
                .load_audit_entries_desc(100, |_| true)
                .unwrap()
                .len(),
            3
        );

        // Appending after the startup checkpoint keeps the WAL usable and
        // continues the sequence.
        let mut post = AuditLog::open_with_retention(control.clone(), 3, 2).unwrap();
        assert_eq!(append_one(&mut post).seq, 13);
        assert_eq!(control.latest_audit_seq().unwrap(), Some(13));

        drop(post);
        drop(pruned);
        drop(reopened);
        drop(log);
        drop(control);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
