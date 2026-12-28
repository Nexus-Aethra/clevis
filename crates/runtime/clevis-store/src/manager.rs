#[cfg(not(unix))]
use crate::compat::OpenOptionsModeExt;
use crate::error::{map_io, StoreError};
use crate::store::{
    create_store_files, verify_store_files, Store, META_FILE, SHARD_MARKER, SNAP_FILE, WAL_FILE,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const BACKUP_MANIFEST: &str = "backup-manifest.json";
const BACKUP_FORMAT_VERSION: u32 = 1;
static NONCE: AtomicU64 = AtomicU64::new(1);

fn unique_nonce() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        NONCE.fetch_add(1, Ordering::Relaxed)
    )
}

fn sha256_hex(path: &Path) -> Result<String, StoreError> {
    let mut file = File::open(path).map_err(|error| map_io("open backup file", error))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| map_io("read backup file", error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

fn sync_dir(path: &Path) -> Result<(), StoreError> {
    // Directory fsync is a Unix durability primitive. Windows cannot flush a
    // directory handle (FlushFileBuffers returns ERROR_ACCESS_DENIED); file
    // sync + atomic rename already provide the required crash consistency.
    #[cfg(unix)]
    {
        let dir = File::open(path).map_err(|error| map_io("open directory", error))?;
        dir.sync_all()
            .map_err(|error| map_io("sync directory", error))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn copy_file_sync(source: &Path, dest: &Path) -> Result<(u64, String), StoreError> {
    let mut reader = File::open(source).map_err(|error| map_io("open source file", error))?;
    let mut writer = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dest)
        .map_err(|error| map_io("create destination file", error))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| map_io("read source file", error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        writer
            .write_all(&buffer[..read])
            .map_err(|error| map_io("write destination file", error))?;
        size += read as u64;
    }
    writer
        .sync_all()
        .map_err(|error| map_io("sync destination file", error))?;
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    Ok((size, hex))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BackupFile {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct BackupInfo {
    pub store_uid: String,
    pub manifest_path: PathBuf,
    pub files: Vec<BackupFile>,
    pub total_bytes: u64,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupManifest {
    format_version: u32,
    engine: String,
    store_uid: String,
    created_at_ms: u64,
    files: Vec<BackupFile>,
}

pub struct StoreManager {
    stores_root: PathBuf,
    handles: Mutex<HashMap<String, Arc<Store>>>,
}

impl StoreManager {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            stores_root: data_dir.join("stores"),
            handles: Mutex::new(HashMap::new()),
        }
    }

    pub fn stores_root(&self) -> &Path {
        &self.stores_root
    }

    pub fn validate_uid(uid: &str) -> Result<(), StoreError> {
        if uid.is_empty()
            || uid.len() > 96
            || !uid
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(StoreError::Invalid("invalid data store identifier".into()));
        }
        Ok(())
    }

    pub fn store_dir(&self, uid: &str) -> PathBuf {
        self.stores_root.join(uid)
    }

    pub fn store_db_dir(&self, uid: &str) -> PathBuf {
        self.stores_root.join(uid).join("db")
    }

    pub fn store_exists(&self, uid: &str) -> bool {
        let db_dir = self.store_db_dir(uid);
        db_dir.join(SNAP_FILE).is_file()
    }

    pub fn create_store(&self, uid: &str) -> Result<(), StoreError> {
        Self::validate_uid(uid)?;
        {
            let handles = self
                .handles
                .lock()
                .map_err(|_| StoreError::Io("store manager lock poisoned".into()))?;
            if handles.contains_key(uid) {
                return Err(StoreError::Invalid("data store already exists".into()));
            }
        }
        let store_dir = self.store_dir(uid);
        if store_dir.exists() {
            return Err(StoreError::Invalid(
                "data store directory already exists".into(),
            ));
        }
        let db_dir = self.store_db_dir(uid);
        create_store_files(&db_dir, 1, crate::now_ms())?;
        if let Some(parent) = db_dir.parent() {
            sync_dir(parent)?;
        }
        if let Some(parent) = db_dir.parent().and_then(|path| path.parent()) {
            sync_dir(parent)?;
        }
        Ok(())
    }

    pub fn open_store(&self, uid: &str) -> Result<Arc<Store>, StoreError> {
        Self::validate_uid(uid)?;
        let mut handles = self
            .handles
            .lock()
            .map_err(|_| StoreError::Io("store manager lock poisoned".into()))?;
        if let Some(handle) = handles.get(uid) {
            return Ok(handle.clone());
        }
        let db_dir = self.store_db_dir(uid);
        if !db_dir.is_dir() {
            return Err(StoreError::NotFound(
                "store directory is unavailable".into(),
            ));
        }
        let lock = {
            let lock_path = db_dir.join(crate::store::LOCK_FILE);
            let file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .mode(0o600)
                .open(&lock_path)
                .map_err(|error| map_io("open store lock", error))?;
            if let Err(error) = clevis_platform::lock::try_lock_exclusive(&file) {
                if error.kind() == std::io::ErrorKind::WouldBlock {
                    return Err(StoreError::Locked("store is already open elsewhere".into()));
                }
                return Err(map_io("lock store", error));
            }
            file
        };
        let store = Arc::new(Store::open_locked(db_dir, uid.to_string(), lock)?);
        handles.insert(uid.to_string(), store.clone());
        Ok(store)
    }

    pub fn close_store(&self, uid: &str) -> Result<(), StoreError> {
        Self::validate_uid(uid)?;
        let mut handles = self
            .handles
            .lock()
            .map_err(|_| StoreError::Io("store manager lock poisoned".into()))?;
        handles.remove(uid);
        Ok(())
    }

    pub fn open_store_uids(&self) -> Vec<String> {
        self.handles
            .lock()
            .map(|handles| handles.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn remove_store(&self, uid: &str) -> Result<(), StoreError> {
        Self::validate_uid(uid)?;
        {
            let mut handles = self
                .handles
                .lock()
                .map_err(|_| StoreError::Io("store manager lock poisoned".into()))?;
            handles.remove(uid);
        }
        let store_dir = self.store_dir(uid);
        if !store_dir.exists() {
            return Ok(());
        }
        // Verify no live Store handle remains before deleting the directory.
        let db_dir = self.store_db_dir(uid);
        if db_dir.is_dir() {
            let lock_path = db_dir.join(crate::store::LOCK_FILE);
            let probe = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .mode(0o600)
                .open(&lock_path)
                .map_err(|error| map_io("open store lock", error))?;
            if clevis_platform::lock::try_lock_exclusive(&probe).is_err() {
                return Err(StoreError::Busy("store is still in use".into()));
            }
            let _ = clevis_platform::lock::unlock(&probe);
            drop(probe);
        }
        fs::remove_dir_all(&store_dir).map_err(|error| map_io("remove store directory", error))?;
        if let Some(parent) = store_dir.parent() {
            let _ = sync_dir(parent);
        }
        Ok(())
    }

    pub fn stats(&self, store_uids: &[String]) -> Result<Vec<StoreStatsAlias>, StoreError> {
        let mut stats = Vec::new();
        for uid in store_uids {
            let store = self.open_store(uid)?;
            stats.push(store.stats()?);
        }
        Ok(stats)
    }

    pub fn backup_store(&self, uid: &str, dest_dir: &Path) -> Result<BackupInfo, StoreError> {
        Self::validate_uid(uid)?;
        let store = self.open_store(uid)?;
        store.checkpoint()?;
        if store.active_tx_id()?.is_some() {
            return Err(StoreError::TxConflict(
                "cannot back up a store with an active transaction".into(),
            ));
        }
        drop(store);
        let db_dir = self.store_db_dir(uid);
        if dest_dir.exists() {
            let mut entries =
                fs::read_dir(dest_dir).map_err(|error| map_io("read backup destination", error))?;
            if entries.next().is_some() {
                return Err(StoreError::Invalid(
                    "backup destination is not empty".into(),
                ));
            }
        } else {
            fs::create_dir_all(dest_dir)
                .map_err(|error| map_io("create backup directory", error))?;
        }
        let mut files = Vec::new();
        let mut total_bytes = 0u64;
        for name in [SNAP_FILE, WAL_FILE, META_FILE, SHARD_MARKER] {
            let source = db_dir.join(name);
            if !source.is_file() {
                return Err(StoreError::Corrupt(
                    "store file missing during backup".into(),
                ));
            }
            let dest = dest_dir.join(name);
            let (size, sha256) = copy_file_sync(&source, &dest)?;
            total_bytes += size;
            files.push(BackupFile {
                name: name.to_string(),
                size,
                sha256,
            });
        }
        let manifest = BackupManifest {
            format_version: BACKUP_FORMAT_VERSION,
            engine: "nexusdb".into(),
            store_uid: uid.to_string(),
            created_at_ms: crate::now_ms(),
            files: files.clone(),
        };
        let mut bytes = serde_json::to_vec_pretty(&manifest)
            .map_err(|error| StoreError::Invalid(format!("encode backup manifest: {error}")))?;
        bytes.push(b'\n');
        let manifest_path = dest_dir.join(BACKUP_MANIFEST);
        let mut manifest_file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&manifest_path)
            .map_err(|error| map_io("create backup manifest", error))?;
        manifest_file
            .write_all(&bytes)
            .map_err(|error| map_io("write backup manifest", error))?;
        manifest_file
            .sync_all()
            .map_err(|error| map_io("sync backup manifest", error))?;
        drop(manifest_file);
        sync_dir(dest_dir)?;
        Ok(BackupInfo {
            store_uid: uid.to_string(),
            manifest_path,
            files,
            total_bytes,
            created_at_ms: manifest.created_at_ms,
        })
    }

    pub fn verify_backup(&self, backup_dir: &Path) -> Result<BackupInfo, StoreError> {
        let manifest_path = backup_dir.join(BACKUP_MANIFEST);
        let bytes = fs::read(&manifest_path)
            .map_err(|_| StoreError::Corrupt("backup manifest is missing".into()))?;
        let manifest: BackupManifest = serde_json::from_slice(&bytes)
            .map_err(|_| StoreError::Corrupt("backup manifest is invalid".into()))?;
        if manifest.format_version != BACKUP_FORMAT_VERSION || manifest.engine != "nexusdb" {
            return Err(StoreError::Corrupt("backup format is unsupported".into()));
        }
        let mut total_bytes = 0u64;
        for required in [SNAP_FILE, WAL_FILE, META_FILE, SHARD_MARKER] {
            if !manifest.files.iter().any(|file| file.name == required) {
                return Err(StoreError::Corrupt(
                    "backup is missing a required file".into(),
                ));
            }
        }
        for file in &manifest.files {
            if file.name.contains('/') || file.name.contains("..") {
                return Err(StoreError::Corrupt("backup file name is invalid".into()));
            }
            let path = backup_dir.join(&file.name);
            let meta = fs::symlink_metadata(&path)
                .map_err(|_| StoreError::Corrupt("backup file is missing".into()))?;
            if !meta.file_type().is_file() || meta.len() != file.size {
                return Err(StoreError::Corrupt("backup file size mismatch".into()));
            }
            let digest = sha256_hex(&path)?;
            if digest != file.sha256 {
                return Err(StoreError::Corrupt("backup file checksum mismatch".into()));
            }
            total_bytes += file.size;
        }
        Ok(BackupInfo {
            store_uid: manifest.store_uid,
            manifest_path,
            files: manifest.files,
            total_bytes,
            created_at_ms: manifest.created_at_ms,
        })
    }

    pub fn restore_store(&self, uid: &str, backup_dir: &Path) -> Result<(), StoreError> {
        Self::validate_uid(uid)?;
        let info = self.verify_backup(backup_dir)?;
        if let Some(parent) = self.stores_root.parent() {
            let _ = parent;
        }
        {
            let mut handles = self
                .handles
                .lock()
                .map_err(|_| StoreError::Io("store manager lock poisoned".into()))?;
            handles.remove(uid);
        }
        let target_dir = self.store_dir(uid);
        if target_dir.exists() {
            let db_dir = self.store_db_dir(uid);
            if db_dir.is_dir() {
                let lock_path = db_dir.join(crate::store::LOCK_FILE);
                let probe = OpenOptions::new()
                    .create(true)
                    .read(true)
                    .write(true)
                    .mode(0o600)
                    .open(&lock_path)
                    .map_err(|error| map_io("open store lock", error))?;
                if clevis_platform::lock::try_lock_exclusive(&probe).is_err() {
                    return Err(StoreError::Busy("store is still in use".into()));
                }
                let _ = clevis_platform::lock::unlock(&probe);
                drop(probe);
            }
        }
        fs::create_dir_all(&self.stores_root)
            .map_err(|error| map_io("create stores directory", error))?;
        let staging_root = self
            .stores_root
            .join(format!(".restore-{uid}-{}", unique_nonce()));
        let staging_db = staging_root.join("db");
        fs::create_dir_all(&staging_db).map_err(|error| map_io("create restore staging", error))?;
        let copy_result = (|| -> Result<(), StoreError> {
            for file in &info.files {
                let source = backup_dir.join(&file.name);
                let dest = staging_db.join(&file.name);
                let mut reader =
                    File::open(&source).map_err(|error| map_io("open backup file", error))?;
                let mut bytes = Vec::new();
                reader
                    .read_to_end(&mut bytes)
                    .map_err(|error| map_io("read backup file", error))?;
                if bytes.len() as u64 != file.size || sha256_bytes(&bytes) != file.sha256 {
                    return Err(StoreError::Corrupt("backup changed during restore".into()));
                }
                let mut writer = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(&dest)
                    .map_err(|error| map_io("create restored file", error))?;
                writer
                    .write_all(&bytes)
                    .map_err(|error| map_io("write restored file", error))?;
                writer
                    .sync_all()
                    .map_err(|error| map_io("sync restored file", error))?;
            }
            sync_dir(&staging_db)?;
            verify_store_files(&staging_db)
        })();
        if let Err(error) = copy_result {
            let _ = fs::remove_dir_all(&staging_root);
            return Err(error);
        }
        let prev = self
            .stores_root
            .join(format!(".prev-{uid}-{}", unique_nonce()));
        let had_target = target_dir.exists();
        if had_target {
            if let Err(error) = fs::rename(&target_dir, &prev) {
                let _ = fs::remove_dir_all(&staging_root);
                return Err(map_io("preserve previous store", error));
            }
        }
        if let Err(error) = fs::rename(&staging_root, &target_dir) {
            if had_target {
                let _ = fs::rename(&prev, &target_dir);
            }
            let _ = fs::remove_dir_all(&staging_root);
            return Err(map_io("activate restored store", error));
        }
        let _ = sync_dir(&self.stores_root);
        if had_target {
            let _ = fs::remove_dir_all(&prev);
        }
        Ok(())
    }
}

pub type StoreStatsAlias = crate::StoreStats;

fn sha256_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TableSchema;
    use tempfile::tempdir;

    #[test]
    fn backup_restore_roundtrip_and_corrupt_backup_rolls_back() {
        let root = tempdir().unwrap();
        let stores_root = root.path().join("stores");
        let manager = StoreManager::new(root.path());
        manager.create_store("store-1").unwrap();
        {
            let store = manager.open_store("store-1").unwrap();
            store
                .create_table(
                    "t",
                    TableSchema {
                        version: 1,
                        columns: Vec::new(),
                    },
                )
                .unwrap();
            store.put("t", b"k", b"original").unwrap();
            store.checkpoint().unwrap();
        }
        let backup = root.path().join("backup");
        let info = manager.backup_store("store-1", &backup).unwrap();
        assert_eq!(info.store_uid, "store-1");
        assert!(info.total_bytes > 0);
        {
            let store = manager.open_store("store-1").unwrap();
            store.put("t", b"k", b"mutated").unwrap();
        }
        let corrupted = root.path().join("backup-corrupt");
        fs::create_dir_all(&corrupted).unwrap();
        for entry in fs::read_dir(&backup).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), corrupted.join(entry.file_name())).unwrap();
        }
        let snap = corrupted.join(SNAP_FILE);
        let mut bytes = fs::read(&snap).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x55;
        fs::write(&snap, bytes).unwrap();
        let error = manager.restore_store("store-1", &corrupted).unwrap_err();
        assert!(matches!(error, StoreError::Corrupt(_)), "{error:?}");
        {
            let store = manager.open_store("store-1").unwrap();
            assert_eq!(store.get("t", b"k").unwrap(), Some(b"mutated".to_vec()));
        }
        manager.restore_store("store-1", &backup).unwrap();
        {
            let store = manager.open_store("store-1").unwrap();
            assert_eq!(store.get("t", b"k").unwrap(), Some(b"original".to_vec()));
        }
        manager.remove_store("store-1").unwrap();
        assert!(matches!(
            manager.open_store("store-1").unwrap_err(),
            StoreError::NotFound(_)
        ));
        assert!(!stores_root.join("store-1").exists());
    }
}
