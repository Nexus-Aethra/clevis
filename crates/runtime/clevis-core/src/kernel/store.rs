use clevis_store::{StoreError, StoreManager as EngineManager, TableSchema};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::super::CoreError;
use super::fsutil::atomic_write;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreStat {
    pub store_uid: String,
    pub tables: usize,
    pub rows: usize,
    pub bytes: u64,
}

/// Kernel-facing wrapper around the crash-safe `clevis-store` engine. All
/// physical store paths are derived from opaque store uids and never returned
/// to v-kernel plugins.
pub(crate) struct StoreManager {
    engine: EngineManager,
    data_dir: PathBuf,
}

impl StoreManager {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            engine: EngineManager::new(data_dir),
            data_dir: data_dir.to_path_buf(),
        }
    }

    pub fn blobs_root(&self) -> PathBuf {
        self.data_dir.join("blobs")
    }

    pub fn store_exists(&self, uid: &str) -> bool {
        self.engine.store_exists(uid)
    }

    pub fn open_store(&self, uid: &str) -> Result<Arc<clevis_store::Store>, StoreError> {
        self.engine.open_store(uid)
    }

    pub fn create_store(&self, uid: &str) -> Result<(), StoreError> {
        self.engine.create_store(uid)
    }

    pub fn remove_store(&self, uid: &str) -> Result<(), StoreError> {
        self.engine.remove_store(uid)
    }

    pub fn close_store(&self, uid: &str) -> Result<(), StoreError> {
        self.engine.close_store(uid)
    }

    pub fn backup_store(
        &self,
        uid: &str,
        dest_dir: &Path,
    ) -> Result<clevis_store::BackupInfo, StoreError> {
        self.engine.backup_store(uid, dest_dir)
    }

    pub fn verify_backup(&self, backup_dir: &Path) -> Result<clevis_store::BackupInfo, StoreError> {
        self.engine.verify_backup(backup_dir)
    }

    pub fn restore_store(&self, uid: &str, backup_dir: &Path) -> Result<(), StoreError> {
        self.engine.restore_store(uid, backup_dir)
    }

    pub fn create_table(
        &self,
        uid: &str,
        table: &str,
        schema: TableSchema,
    ) -> Result<(), StoreError> {
        let store = self.engine.open_store(uid)?;
        store.create_table(table, schema)
    }

    pub fn drop_table(&self, uid: &str, table: &str) -> Result<bool, StoreError> {
        let store = self.engine.open_store(uid)?;
        store.drop_table(table)
    }

    pub fn table_schema(&self, uid: &str, table: &str) -> Result<TableSchema, StoreError> {
        let store = self.engine.open_store(uid)?;
        store.table_schema(table)
    }

    pub fn get(&self, uid: &str, table: &str, key: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
        let store = self.engine.open_store(uid)?;
        store.get(table, key)
    }

    pub fn put(&self, uid: &str, table: &str, key: &[u8], value: &[u8]) -> Result<(), StoreError> {
        let store = self.engine.open_store(uid)?;
        store.put(table, key, value)
    }

    pub fn delete(&self, uid: &str, table: &str, key: &[u8]) -> Result<bool, StoreError> {
        let store = self.engine.open_store(uid)?;
        store.delete(table, key)
    }

    pub fn list(
        &self,
        uid: &str,
        table: &str,
        prefix: &[u8],
        limit: u32,
    ) -> Result<Vec<Vec<u8>>, StoreError> {
        let store = self.engine.open_store(uid)?;
        store.list(table, prefix, limit)
    }

    pub fn list_rows(&self, uid: &str, table: &str) -> Result<Vec<(Vec<u8>, Vec<u8>)>, StoreError> {
        let store = self.engine.open_store(uid)?;
        store.list_rows(table)
    }

    pub fn begin_tx(&self, uid: &str) -> Result<u64, StoreError> {
        let store = self.engine.open_store(uid)?;
        store.begin_tx()
    }

    pub fn commit_tx(&self, uid: &str, tx_id: u64) -> Result<usize, StoreError> {
        let store = self.engine.open_store(uid)?;
        store.commit_tx(tx_id)
    }

    pub fn abort_tx(&self, uid: &str, tx_id: u64) -> Result<(), StoreError> {
        let store = self.engine.open_store(uid)?;
        store.abort_tx(tx_id)
    }

    pub fn tx_get(
        &self,
        uid: &str,
        tx_id: u64,
        table: &str,
        key: &[u8],
    ) -> Result<Option<Vec<u8>>, StoreError> {
        let store = self.engine.open_store(uid)?;
        store.tx_get(tx_id, table, key)
    }

    pub fn tx_put(
        &self,
        uid: &str,
        tx_id: u64,
        table: &str,
        key: &[u8],
        value: &[u8],
    ) -> Result<(), StoreError> {
        let store = self.engine.open_store(uid)?;
        store.tx_put(tx_id, table, key, value)
    }

    pub fn tx_delete(
        &self,
        uid: &str,
        tx_id: u64,
        table: &str,
        key: &[u8],
    ) -> Result<bool, StoreError> {
        let store = self.engine.open_store(uid)?;
        store.tx_delete(tx_id, table, key)
    }

    pub fn tx_list(
        &self,
        uid: &str,
        tx_id: u64,
        table: &str,
        prefix: &[u8],
        limit: u32,
    ) -> Result<Vec<Vec<u8>>, StoreError> {
        let store = self.engine.open_store(uid)?;
        store.tx_list(tx_id, table, prefix, limit)
    }

    pub fn replace_table(
        &self,
        uid: &str,
        table: &str,
        schema: TableSchema,
        rows: Vec<(Vec<u8>, Vec<u8>)>,
    ) -> Result<(), StoreError> {
        let store = self.engine.open_store(uid)?;
        store.replace_table(table, schema, rows)
    }

    pub fn migrate_table(
        &self,
        uid: &str,
        table: &str,
        from_version: u32,
        to_version: u32,
        transform: &mut dyn FnMut(&[u8], &[u8]) -> Result<Option<(Vec<u8>, Vec<u8>)>, String>,
    ) -> Result<usize, StoreError> {
        let store = self.engine.open_store(uid)?;
        store.migrate_table(table, from_version, to_version, transform)
    }

    pub fn stats(&self, store_uids: &[String]) -> Result<Vec<StoreStat>, CoreError> {
        let mut stats = Vec::new();
        for uid in store_uids {
            let store = self
                .engine
                .open_store(uid)
                .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
            let store_stats = store
                .stats()
                .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
            stats.push(StoreStat {
                store_uid: store_stats.store_uid,
                tables: store_stats.tables,
                rows: store_stats.rows,
                bytes: store_stats.bytes,
            });
        }
        Ok(stats)
    }

    pub fn blob_path(&self, blob_uid: &str) -> Result<PathBuf, StoreError> {
        if blob_uid.is_empty()
            || blob_uid.len() > 96
            || !blob_uid
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(StoreError::Invalid("invalid blob identifier".into()));
        }
        Ok(self.blobs_root().join(blob_uid))
    }

    pub fn blob_put(&self, blob_uid: &str, bytes: &[u8]) -> Result<(), StoreError> {
        let path = self.blob_path(blob_uid)?;
        atomic_write(&path, bytes).map_err(|error| {
            if error.contains("No space left") || error.contains("os error 28") {
                StoreError::StorageFull(error)
            } else {
                StoreError::Io(error)
            }
        })
    }

    pub fn blob_get(&self, blob_uid: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let path = self.blob_path(blob_uid)?;
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(StoreError::Io(format!("read blob: {error}"))),
        }
    }

    pub fn blob_delete(&self, blob_uid: &str) -> Result<bool, StoreError> {
        let path = self.blob_path(blob_uid)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(StoreError::Io(format!("delete blob: {error}"))),
        }
    }
}
