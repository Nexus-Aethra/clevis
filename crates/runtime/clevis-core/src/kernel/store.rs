use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::super::CoreError;
use super::fsutil::{atomic_write, unique_nonce};

const STORE_MAGIC: &[u8; 16] = b"CLEVISP3STORE01\n";
const STORE_FILE_NAME: &str = "store.db";

fn engine_error(detail: impl Into<String>) -> CoreError {
    CoreError::kernel("DATA_ENGINE", detail)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreStat {
    pub store_uid: String,
    pub tables: usize,
    pub rows: usize,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default)]
struct StoreTables {
    tables: BTreeMap<String, BTreeMap<Vec<u8>, Vec<u8>>>,
}

struct StoreHandle {
    uid: String,
    file: PathBuf,
    tables: Mutex<StoreTables>,
}

impl StoreHandle {
    fn read<R>(&self, call: impl FnOnce(&StoreTables) -> R) -> Result<R, CoreError> {
        let guard = self
            .tables
            .lock()
            .map_err(|_| engine_error("data store lock poisoned"))?;
        Ok(call(&guard))
    }

    fn mutate<R>(&self, call: impl FnOnce(&mut StoreTables) -> R) -> Result<R, CoreError> {
        let mut guard = self
            .tables
            .lock()
            .map_err(|_| engine_error("data store lock poisoned"))?;
        let value = call(&mut guard);
        persist_store(&self.file, &guard)?;
        Ok(value)
    }

    fn stats(&self) -> Result<StoreStat, CoreError> {
        self.read(|tables| {
            let mut rows = 0usize;
            for table in tables.tables.values() {
                rows += table.len();
            }
            let bytes = fs::metadata(&self.file).map(|meta| meta.len()).unwrap_or(0);
            StoreStat {
                store_uid: self.uid.clone(),
                tables: tables.tables.len(),
                rows,
                bytes,
            }
        })
    }
}

pub(crate) struct StoreManager {
    data_dir: PathBuf,
    handles: Mutex<HashMap<String, Arc<StoreHandle>>>,
}

impl StoreManager {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            handles: Mutex::new(HashMap::new()),
        }
    }

    fn validate_uid(uid: &str) -> Result<(), CoreError> {
        if uid.is_empty()
            || uid.len() > 96
            || !uid
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(engine_error("invalid data store identifier"));
        }
        Ok(())
    }

    pub fn stores_root(&self) -> PathBuf {
        self.data_dir.join("stores")
    }

    pub fn blobs_root(&self) -> PathBuf {
        self.data_dir.join("blobs")
    }

    pub fn store_db_dir(&self, uid: &str) -> PathBuf {
        self.stores_root().join(uid).join("db")
    }

    /// Allocates the opaque physical store directory and empty store file.
    pub fn create_store(&self, uid: &str) -> Result<(), CoreError> {
        Self::validate_uid(uid)?;
        let db_dir = self.store_db_dir(uid);
        fs::create_dir_all(&db_dir)
            .map_err(|error| engine_error(format!("create data store directory: {error}")))?;
        let file = db_dir.join(STORE_FILE_NAME);
        if !file.exists() {
            let empty = StoreTables::default();
            persist_store(&file, &empty)?;
        }
        Ok(())
    }

    fn open_store(&self, uid: &str) -> Result<Arc<StoreHandle>, CoreError> {
        Self::validate_uid(uid)?;
        {
            let handles = self
                .handles
                .lock()
                .map_err(|_| engine_error("store manager lock poisoned"))?;
            if let Some(handle) = handles.get(uid) {
                return Ok(handle.clone());
            }
        }
        let db_dir = self.store_db_dir(uid);
        let file = db_dir.join(STORE_FILE_NAME);
        if !file.is_file() {
            return Err(engine_error("data store is unavailable"));
        }
        let tables = load_store(&file)?;
        let _ = db_dir;
        let handle = Arc::new(StoreHandle {
            uid: uid.to_string(),
            file,
            tables: Mutex::new(tables),
        });
        let mut handles = self
            .handles
            .lock()
            .map_err(|_| engine_error("store manager lock poisoned"))?;
        handles.insert(uid.to_string(), handle.clone());
        Ok(handle)
    }

    pub fn remove_store(&self, uid: &str) -> Result<(), CoreError> {
        Self::validate_uid(uid)?;
        {
            let mut handles = self
                .handles
                .lock()
                .map_err(|_| engine_error("store manager lock poisoned"))?;
            handles.remove(uid);
        }
        let dir = self.stores_root().join(uid);
        match fs::remove_dir_all(&dir) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(engine_error(format!("remove data store: {error}"))),
        }
    }

    pub fn create_table(&self, uid: &str, table: &str) -> Result<(), CoreError> {
        let handle = self.open_store(uid)?;
        handle.mutate(|tables| {
            tables.tables.entry(table.to_string()).or_default();
        })
    }

    pub fn get(&self, uid: &str, table: &str, key: &[u8]) -> Result<Option<Vec<u8>>, CoreError> {
        let handle = self.open_store(uid)?;
        handle.read(|tables| {
            tables
                .tables
                .get(table)
                .and_then(|rows| rows.get(key))
                .cloned()
        })
    }

    pub fn put(&self, uid: &str, table: &str, key: &[u8], value: &[u8]) -> Result<(), CoreError> {
        let handle = self.open_store(uid)?;
        handle.mutate(|tables| {
            tables
                .tables
                .entry(table.to_string())
                .or_default()
                .insert(key.to_vec(), value.to_vec());
        })
    }

    pub fn delete(&self, uid: &str, table: &str, key: &[u8]) -> Result<bool, CoreError> {
        let handle = self.open_store(uid)?;
        handle.mutate(|tables| {
            tables
                .tables
                .get_mut(table)
                .and_then(|rows| rows.remove(key))
                .is_some()
        })
    }

    pub fn list(
        &self,
        uid: &str,
        table: &str,
        prefix: &[u8],
        limit: u32,
    ) -> Result<Vec<Vec<u8>>, CoreError> {
        let handle = self.open_store(uid)?;
        handle.read(|tables| {
            let mut keys: Vec<Vec<u8>> = tables
                .tables
                .get(table)
                .map(|rows| {
                    rows.keys()
                        .filter(|key| key.starts_with(prefix))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            keys.sort();
            if limit > 0 {
                keys.truncate(limit as usize);
            }
            keys
        })
    }

    pub fn stats(&self, store_uids: &[String]) -> Result<Vec<StoreStat>, CoreError> {
        let mut stats = Vec::new();
        for uid in store_uids {
            let handle = self.open_store(uid)?;
            stats.push(handle.stats()?);
        }
        Ok(stats)
    }

    pub fn blob_path(&self, blob_uid: &str) -> Result<PathBuf, CoreError> {
        if blob_uid.is_empty()
            || blob_uid.len() > 96
            || !blob_uid
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(engine_error("invalid blob identifier"));
        }
        Ok(self.blobs_root().join(blob_uid))
    }

    pub fn blob_put(&self, blob_uid: &str, bytes: &[u8]) -> Result<(), CoreError> {
        let path = self.blob_path(blob_uid)?;
        atomic_write(&path, bytes).map_err(|error| engine_error(format!("write blob: {error}")))
    }

    pub fn blob_get(&self, blob_uid: &str) -> Result<Option<Vec<u8>>, CoreError> {
        let path = self.blob_path(blob_uid)?;
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(engine_error("read blob failed")),
        }
    }

    pub fn blob_delete(&self, blob_uid: &str) -> Result<bool, CoreError> {
        let path = self.blob_path(blob_uid)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(engine_error("delete blob failed")),
        }
    }
}

fn persist_store(path: &Path, tables: &StoreTables) -> Result<(), CoreError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| engine_error(format!("create data store directory: {error}")))?;
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(STORE_MAGIC);
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&(tables.tables.len() as u64).to_le_bytes());
    for (name, rows) in &tables.tables {
        bytes.extend_from_slice(&(name.len() as u32).to_le_bytes());
        bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(&(rows.len() as u64).to_le_bytes());
        for (key, value) in rows {
            bytes.extend_from_slice(&(key.len() as u32).to_le_bytes());
            bytes.extend_from_slice(key);
            bytes.extend_from_slice(&(value.len() as u32).to_le_bytes());
            bytes.extend_from_slice(value);
        }
    }
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(STORE_FILE_NAME);
    let temp = path.with_file_name(format!(".{name}.tmp-{}", unique_nonce()));
    let write_result = (|| -> Result<(), CoreError> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|error| engine_error(format!("create data store file: {error}")))?;
        file.write_all(&bytes)
            .map_err(|error| engine_error(format!("write data store: {error}")))?;
        file.sync_all()
            .map_err(|error| engine_error(format!("fsync data store: {error}")))?;
        drop(file);
        fs::rename(&temp, path)
            .map_err(|error| engine_error(format!("replace data store: {error}")))?;
        if let Some(parent) = path.parent() {
            let _ = File::open(parent).and_then(|dir| dir.sync_all());
        }
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    write_result
}

fn load_store(path: &Path) -> Result<StoreTables, CoreError> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|mut file| file.read_to_end(&mut bytes))
        .map_err(|_| engine_error("read data store failed"))?;
    let mut cursor = 0usize;
    fn take<'a>(bytes: &'a [u8], cursor: &mut usize, len: usize) -> Result<&'a [u8], CoreError> {
        if bytes.len().saturating_sub(*cursor) < len {
            return Err(engine_error("data store is truncated"));
        }
        let slice = &bytes[*cursor..*cursor + len];
        *cursor += len;
        Ok(slice)
    }
    if take(&bytes, &mut cursor, STORE_MAGIC.len())? != STORE_MAGIC {
        return Err(engine_error("data store has an invalid header"));
    }
    let version = u32::from_le_bytes(
        take(&bytes, &mut cursor, 4)?
            .try_into()
            .map_err(|_| engine_error("data store has an invalid version"))?,
    );
    if version != 1 {
        return Err(engine_error("data store version is unsupported"));
    }
    let table_count = u64::from_le_bytes(
        take(&bytes, &mut cursor, 8)?
            .try_into()
            .map_err(|_| engine_error("data store has an invalid table count"))?,
    );
    let mut tables = StoreTables::default();
    for _ in 0..table_count {
        let name_len = u32::from_le_bytes(
            take(&bytes, &mut cursor, 4)?
                .try_into()
                .map_err(|_| engine_error("data store has an invalid table name"))?,
        ) as usize;
        let name = String::from_utf8(take(&bytes, &mut cursor, name_len)?.to_vec())
            .map_err(|_| engine_error("data store table name is invalid"))?;
        let row_count = u64::from_le_bytes(
            take(&bytes, &mut cursor, 8)?
                .try_into()
                .map_err(|_| engine_error("data store has an invalid row count"))?,
        );
        let mut rows = BTreeMap::new();
        for _ in 0..row_count {
            let key_len = u32::from_le_bytes(
                take(&bytes, &mut cursor, 4)?
                    .try_into()
                    .map_err(|_| engine_error("data store has an invalid key"))?,
            ) as usize;
            let key = take(&bytes, &mut cursor, key_len)?.to_vec();
            let value_len = u32::from_le_bytes(
                take(&bytes, &mut cursor, 4)?
                    .try_into()
                    .map_err(|_| engine_error("data store has an invalid value"))?,
            ) as usize;
            let value = take(&bytes, &mut cursor, value_len)?.to_vec();
            rows.insert(key, value);
        }
        tables.tables.insert(name, rows);
    }
    if cursor != bytes.len() {
        return Err(engine_error("data store has trailing bytes"));
    }
    Ok(tables)
}
