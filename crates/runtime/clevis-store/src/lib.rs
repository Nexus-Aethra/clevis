//! Crash-safe persistent store engine for kernel-managed opaque v-kernel
//! stores (P4).
//!
//! Each opaque `store_uid` maps to `<data_dir>/stores/<store_uid>/db/` containing
//! a binary snapshot (`store.db`), an append-only checksummed WAL
//! (`store.wal`), small store metadata (`store.meta`) and an exclusive lock
//! file (`store.lock`). Logical tables hold ordered byte-key/byte-value rows
//! (an in-memory B-tree index is rebuilt on open). Transactions stage changes
//! in memory and commit as one atomic WAL record, so multi-table updates are
//! all-or-nothing and torn tails recover by truncating to the last valid
//! frame. Snapshot corruption and missing files fail closed.

mod compat;
mod error;
mod manager;
mod store;

pub use error::{map_io, StoreError};
pub use manager::{BackupFile, BackupInfo, StoreManager};
pub use store::{ColumnDef, Store, StoreStats, TableSchema};

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}
