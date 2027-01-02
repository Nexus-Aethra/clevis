#[cfg(not(unix))]
use crate::compat::OpenOptionsModeExt;
use crate::error::{map_io, StoreError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub(crate) const SNAP_FILE: &str = "store.db";
pub(crate) const WAL_FILE: &str = "store.wal";
pub(crate) const META_FILE: &str = "store.meta";
pub(crate) const LOCK_FILE: &str = "store.lock";
pub(crate) const SHARD_MARKER: &str = ".clevis-shards";
const SNAP_MAGIC: &[u8; 16] = b"CLEVISSTORE0001\n";
const WAL_MAGIC: &[u8; 16] = b"CLEVISWAL000001\n";
const WAL_HEADER_LEN: usize = 24;
const STORE_FORMAT_VERSION: u32 = 1;
const STORE_ENGINE: &str = "nexusdb";
const MAX_FRAME_BYTES: usize = 256 * 1024 * 1024;

static NONCE: AtomicU64 = AtomicU64::new(1);

fn unique_nonce() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        NONCE.fetch_add(1, Ordering::Relaxed)
    )
}

fn dir_sync(path: &Path) -> Result<(), StoreError> {
    // See manager::sync_dir: directory fsync is Unix-only; Windows rejects
    // FlushFileBuffers on directory handles with ERROR_ACCESS_DENIED.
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    pub logical_type: String,
    pub nullable: bool,
    pub indexed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TableSchema {
    pub version: u32,
    pub columns: Vec<ColumnDef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreStats {
    pub store_uid: String,
    pub tables: usize,
    pub rows: usize,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoreMeta {
    format_version: u32,
    engine: String,
    shard_count: u32,
    created_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredTable {
    schema: TableSchema,
    rows: BTreeMap<Vec<u8>, Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SnapshotBody {
    generation: u64,
    tables: BTreeMap<String, StoredTable>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum WalOp {
    Put {
        table: String,
        key: Vec<u8>,
        value: Vec<u8>,
    },
    Delete {
        table: String,
        key: Vec<u8>,
    },
    CreateTable {
        table: String,
        schema: TableSchema,
    },
    DropTable {
        table: String,
    },
    ReplaceTable {
        table: String,
        schema: TableSchema,
        rows: Vec<(Vec<u8>, Vec<u8>)>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WalRecord {
    tx_id: Option<u64>,
    ops: Vec<WalOp>,
}

#[derive(Debug)]
struct WalWriter {
    file: File,
    offset: u64,
}

impl WalWriter {
    fn write_record(&mut self, record: &WalRecord, sync: bool) -> Result<(), StoreError> {
        let payload = bincode::serialize(record)
            .map_err(|error| StoreError::Invalid(format!("encode WAL record: {error}")))?;
        if payload.len() > MAX_FRAME_BYTES {
            return Err(StoreError::Invalid("WAL record exceeds size limit".into()));
        }
        let crc = crc32fast::hash(&payload);
        let mut frame = Vec::with_capacity(8 + payload.len());
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(&crc.to_le_bytes());
        frame.extend_from_slice(&payload);
        let start = self.offset;
        let write = (|| -> Result<(), StoreError> {
            self.file
                .seek(SeekFrom::Start(start))
                .map_err(|error| map_io("seek WAL", error))?;
            self.file
                .write_all(&frame)
                .map_err(|error| map_io("write WAL", error))?;
            if sync {
                self.file
                    .sync_data()
                    .map_err(|error| map_io("sync WAL", error))?;
            }
            Ok(())
        })();
        if let Err(error) = write {
            // Roll back any partially written frame so the next attempt starts
            // from the last durable offset.
            let _ = self.file.set_len(start);
            let _ = self.file.seek(SeekFrom::Start(start));
            let _ = self.file.sync_data();
            return Err(error);
        }
        self.offset = start + frame.len() as u64;
        Ok(())
    }
}

#[derive(Debug, Default)]
struct TableOverlay {
    puts: BTreeMap<Vec<u8>, Vec<u8>>,
    deletes: BTreeSet<Vec<u8>>,
}

impl TableOverlay {
    fn is_empty(&self) -> bool {
        self.puts.is_empty() && self.deletes.is_empty()
    }
}

#[derive(Debug)]
struct ActiveTx {
    id: u64,
    overlay: BTreeMap<String, TableOverlay>,
}

#[derive(Debug)]
struct StoreInner {
    generation: u64,
    tables: BTreeMap<String, StoredTable>,
    wal: WalWriter,
    active_tx: Option<ActiveTx>,
    next_tx_id: u64,
    poisoned: Option<String>,
}

fn apply_op(tables: &mut BTreeMap<String, StoredTable>, op: &WalOp) -> Result<(), StoreError> {
    match op {
        WalOp::Put { table, key, value } => {
            let entry = tables.get_mut(table).ok_or_else(|| {
                StoreError::Corrupt(format!("WAL references missing table {table}"))
            })?;
            entry.rows.insert(key.clone(), value.clone());
        }
        WalOp::Delete { table, key } => {
            let entry = tables.get_mut(table).ok_or_else(|| {
                StoreError::Corrupt(format!("WAL references missing table {table}"))
            })?;
            entry.rows.remove(key);
        }
        WalOp::CreateTable { table, schema } => {
            tables.insert(
                table.clone(),
                StoredTable {
                    schema: schema.clone(),
                    rows: BTreeMap::new(),
                },
            );
        }
        WalOp::DropTable { table } => {
            tables.remove(table);
        }
        WalOp::ReplaceTable {
            table,
            schema,
            rows,
        } => {
            let mut map = BTreeMap::new();
            for (key, value) in rows {
                map.insert(key.clone(), value.clone());
            }
            tables.insert(
                table.clone(),
                StoredTable {
                    schema: schema.clone(),
                    rows: map,
                },
            );
        }
    }
    Ok(())
}

fn encode_snapshot(
    generation: u64,
    tables: &BTreeMap<String, StoredTable>,
) -> Result<Vec<u8>, StoreError> {
    let body = SnapshotBody {
        generation,
        tables: tables.clone(),
    };
    let payload = bincode::serialize(&body)
        .map_err(|error| StoreError::Invalid(format!("encode snapshot: {error}")))?;
    let mut bytes = Vec::with_capacity(16 + 8 + 4 + payload.len());
    bytes.extend_from_slice(SNAP_MAGIC);
    bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&crc32fast::hash(&payload).to_le_bytes());
    bytes.extend_from_slice(&payload);
    Ok(bytes)
}

fn decode_snapshot(bytes: &[u8]) -> Result<SnapshotBody, StoreError> {
    if bytes.len() < 28 {
        return Err(StoreError::Corrupt("snapshot is truncated".into()));
    }
    if &bytes[..16] != SNAP_MAGIC {
        return Err(StoreError::Corrupt("snapshot header is invalid".into()));
    }
    let len = u64::from_le_bytes(bytes[16..24].try_into().unwrap()) as usize;
    let crc = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    if bytes.len() != 28 + len {
        return Err(StoreError::Corrupt("snapshot length is invalid".into()));
    }
    let payload = &bytes[28..];
    if crc32fast::hash(payload) != crc {
        return Err(StoreError::Corrupt("snapshot checksum mismatch".into()));
    }
    let body: SnapshotBody = bincode::deserialize(payload)
        .map_err(|error| StoreError::Corrupt(format!("decode snapshot: {error}")))?;
    if body.generation == 0 {
        return Err(StoreError::Corrupt("snapshot generation is invalid".into()));
    }
    Ok(body)
}

fn write_wal_header(path: &Path, generation: u64) -> Result<(), StoreError> {
    let mut bytes = Vec::with_capacity(WAL_HEADER_LEN);
    bytes.extend_from_slice(WAL_MAGIC);
    bytes.extend_from_slice(&generation.to_le_bytes());
    let parent = path
        .parent()
        .ok_or_else(|| StoreError::Io("WAL path has no parent".into()))?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(WAL_FILE);
    let temp = parent.join(format!(".{name}.tmp-{}", unique_nonce()));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temp)
        .map_err(|error| map_io("create WAL", error))?;
    file.write_all(&bytes)
        .map_err(|error| map_io("write WAL header", error))?;
    file.sync_all()
        .map_err(|error| map_io("sync WAL header", error))?;
    drop(file);
    fs::rename(&temp, path).map_err(|error| map_io("replace WAL", error))?;
    dir_sync(parent)?;
    Ok(())
}

fn snapshot_temp_write(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let parent = path
        .parent()
        .ok_or_else(|| StoreError::Io("snapshot path has no parent".into()))?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(SNAP_FILE);
    let temp = parent.join(format!(".{name}.tmp-{}", unique_nonce()));
    let write = (|| -> Result<(), StoreError> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|error| map_io("create snapshot", error))?;
        file.write_all(bytes)
            .map_err(|error| map_io("write snapshot", error))?;
        file.sync_all()
            .map_err(|error| map_io("sync snapshot", error))?;
        drop(file);
        fs::rename(&temp, path).map_err(|error| map_io("replace snapshot", error))?;
        dir_sync(parent)?;
        Ok(())
    })();
    if write.is_err() {
        let _ = fs::remove_file(&temp);
    }
    write
}

fn acquire_lock(db_dir: &Path) -> Result<File, StoreError> {
    let lock_path = db_dir.join(LOCK_FILE);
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
    Ok(file)
}

pub(crate) fn create_store_files(
    db_dir: &Path,
    shard_count: u32,
    created_at_ms: u64,
) -> Result<(), StoreError> {
    fs::create_dir_all(db_dir).map_err(|error| map_io("create store directory", error))?;
    let snapshot = encode_snapshot(1, &BTreeMap::new())?;
    snapshot_temp_write(&db_dir.join(SNAP_FILE), &snapshot)?;
    write_wal_header(&db_dir.join(WAL_FILE), 1)?;
    let meta = StoreMeta {
        format_version: STORE_FORMAT_VERSION,
        engine: STORE_ENGINE.to_string(),
        shard_count,
        created_at_ms,
    };
    let mut meta_bytes = serde_json::to_vec_pretty(&meta)
        .map_err(|error| StoreError::Invalid(format!("encode store meta: {error}")))?;
    meta_bytes.push(b'\n');
    snapshot_temp_write(&db_dir.join(META_FILE), &meta_bytes)?;
    let marker = db_dir.join(SHARD_MARKER);
    if !marker.exists() {
        fs::write(&marker, format!("{shard_count}\n"))
            .map_err(|error| map_io("write shard marker", error))?;
        let _ = dir_sync(db_dir);
    }
    Ok(())
}

pub(crate) fn verify_store_files(db_dir: &Path) -> Result<(), StoreError> {
    let lock = acquire_lock(db_dir)?;
    let store = Store::open_locked(db_dir.to_path_buf(), String::new(), lock)?;
    drop(store);
    Ok(())
}

#[derive(Debug)]
pub struct Store {
    pub(crate) uid: String,
    pub(crate) db_dir: PathBuf,
    _lock: File,
    inner: Mutex<StoreInner>,
}

impl Store {
    pub(crate) fn open_locked(
        db_dir: PathBuf,
        uid: String,
        lock: File,
    ) -> Result<Self, StoreError> {
        let meta_path = db_dir.join(META_FILE);
        let meta_bytes = fs::read(&meta_path)
            .map_err(|_| StoreError::Corrupt("store metadata is missing".into()))?;
        let meta: StoreMeta = serde_json::from_slice(&meta_bytes)
            .map_err(|_| StoreError::Corrupt("store metadata is invalid".into()))?;
        if meta.format_version != STORE_FORMAT_VERSION || meta.engine != STORE_ENGINE {
            return Err(StoreError::Corrupt(format!(
                "unsupported store format {} / engine {}",
                meta.format_version, meta.engine
            )));
        }
        if meta.shard_count != 1 {
            return Err(StoreError::Corrupt("unsupported store shard count".into()));
        }
        let snapshot_path = db_dir.join(SNAP_FILE);
        let snapshot_bytes = fs::read(&snapshot_path)
            .map_err(|_| StoreError::Corrupt("store snapshot is missing".into()))?;
        let snapshot = decode_snapshot(&snapshot_bytes)?;
        let wal_path = db_dir.join(WAL_FILE);
        let wal_bytes = match fs::read(&wal_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(StoreError::Corrupt("store WAL is missing".into()));
            }
            Err(_) => return Err(StoreError::Corrupt("store WAL is unreadable".into())),
        };
        if wal_bytes.len() < WAL_HEADER_LEN || &wal_bytes[..16] != WAL_MAGIC {
            return Err(StoreError::Corrupt("store WAL header is invalid".into()));
        }
        let wal_generation = u64::from_le_bytes(wal_bytes[16..24].try_into().unwrap());
        let mut tables = snapshot.tables;
        let mut good_len = WAL_HEADER_LEN;
        if wal_generation == snapshot.generation {
            let mut offset = WAL_HEADER_LEN;
            while offset < wal_bytes.len() {
                if wal_bytes.len() - offset < 8 {
                    break;
                }
                let len =
                    u32::from_le_bytes(wal_bytes[offset..offset + 4].try_into().unwrap()) as usize;
                let crc = u32::from_le_bytes(wal_bytes[offset + 4..offset + 8].try_into().unwrap());
                if len > MAX_FRAME_BYTES || wal_bytes.len() - offset - 8 < len {
                    break;
                }
                let payload = &wal_bytes[offset + 8..offset + 8 + len];
                if crc32fast::hash(payload) != crc {
                    break;
                }
                let record: WalRecord = match bincode::deserialize(payload) {
                    Ok(record) => record,
                    Err(_) => break,
                };
                for op in &record.ops {
                    apply_op(&mut tables, op)?;
                }
                offset += 8 + len;
                good_len = offset;
            }
        } else if wal_generation > snapshot.generation {
            return Err(StoreError::Corrupt(
                "store WAL generation is ahead of snapshot".into(),
            ));
        } else {
            // Crash after snapshot replacement but before WAL replacement: the
            // snapshot already contains every committed operation.
            let _ = write_wal_header(&wal_path, snapshot.generation)?;
            good_len = WAL_HEADER_LEN;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&wal_path)
            .map_err(|error| map_io("open WAL", error))?;
        if file.metadata().map(|meta| meta.len() as usize).unwrap_or(0) != good_len {
            file.set_len(good_len as u64)
                .map_err(|error| map_io("truncate torn WAL tail", error))?;
        }
        file.seek(SeekFrom::Start(good_len as u64))
            .map_err(|error| map_io("seek WAL", error))?;
        Ok(Self {
            uid,
            db_dir,
            _lock: lock,
            inner: Mutex::new(StoreInner {
                generation: snapshot.generation,
                tables,
                wal: WalWriter {
                    file,
                    offset: good_len as u64,
                },
                active_tx: None,
                next_tx_id: 1,
                poisoned: None,
            }),
        })
    }

    pub fn uid(&self) -> &str {
        &self.uid
    }

    pub fn db_dir(&self) -> &Path {
        &self.db_dir
    }

    fn lock_inner(&self) -> Result<std::sync::MutexGuard<'_, StoreInner>, StoreError> {
        self.inner
            .lock()
            .map_err(|_| StoreError::Io("store lock poisoned".into()))
    }

    fn ensure_writable(inner: &StoreInner) -> Result<(), StoreError> {
        if let Some(reason) = &inner.poisoned {
            return Err(StoreError::Io(reason.clone()));
        }
        Ok(())
    }

    fn commit_ops(
        inner: &mut StoreInner,
        ops: Vec<WalOp>,
        tx_id: Option<u64>,
    ) -> Result<(), StoreError> {
        if ops.is_empty() {
            return Ok(());
        }
        let record = WalRecord { tx_id, ops };
        inner.wal.write_record(&record, true)?;
        for op in &record.ops {
            apply_op(&mut inner.tables, op)?;
        }
        Ok(())
    }

    fn reject_active_tx(inner: &StoreInner) -> Result<(), StoreError> {
        if inner.active_tx.is_some() {
            return Err(StoreError::TxConflict(
                "a transaction is active on this store".into(),
            ));
        }
        Ok(())
    }

    pub fn table_exists(&self, table: &str) -> Result<bool, StoreError> {
        let inner = self.lock_inner()?;
        Ok(inner.tables.contains_key(table))
    }

    pub fn table_schema(&self, table: &str) -> Result<TableSchema, StoreError> {
        let inner = self.lock_inner()?;
        inner
            .tables
            .get(table)
            .map(|table| table.schema.clone())
            .ok_or_else(|| StoreError::NotFound(format!("table {table} does not exist")))
    }

    pub fn create_table(&self, table: &str, schema: TableSchema) -> Result<(), StoreError> {
        if table.is_empty() || table.len() > 128 {
            return Err(StoreError::Invalid("invalid table name".into()));
        }
        let mut inner = self.lock_inner()?;
        Self::ensure_writable(&inner)?;
        Self::reject_active_tx(&inner)?;
        if inner.tables.contains_key(table) {
            return Err(StoreError::Invalid(format!("table {table} already exists")));
        }
        Self::commit_ops(
            &mut inner,
            vec![WalOp::CreateTable {
                table: table.to_string(),
                schema,
            }],
            None,
        )
    }

    pub fn drop_table(&self, table: &str) -> Result<bool, StoreError> {
        let mut inner = self.lock_inner()?;
        Self::ensure_writable(&inner)?;
        Self::reject_active_tx(&inner)?;
        if !inner.tables.contains_key(table) {
            return Ok(false);
        }
        Self::commit_ops(
            &mut inner,
            vec![WalOp::DropTable {
                table: table.to_string(),
            }],
            None,
        )?;
        Ok(true)
    }

    pub fn put(&self, table: &str, key: &[u8], value: &[u8]) -> Result<(), StoreError> {
        let mut inner = self.lock_inner()?;
        Self::ensure_writable(&inner)?;
        Self::reject_active_tx(&inner)?;
        if !inner.tables.contains_key(table) {
            return Err(StoreError::NotFound(format!(
                "table {table} does not exist"
            )));
        }
        Self::commit_ops(
            &mut inner,
            vec![WalOp::Put {
                table: table.to_string(),
                key: key.to_vec(),
                value: value.to_vec(),
            }],
            None,
        )
    }

    pub fn get(&self, table: &str, key: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
        let inner = self.lock_inner()?;
        let entry = inner
            .tables
            .get(table)
            .ok_or_else(|| StoreError::NotFound(format!("table {table} does not exist")))?;
        Ok(entry.rows.get(key).cloned())
    }

    pub fn delete(&self, table: &str, key: &[u8]) -> Result<bool, StoreError> {
        let mut inner = self.lock_inner()?;
        Self::ensure_writable(&inner)?;
        Self::reject_active_tx(&inner)?;
        let exists = {
            let entry = inner
                .tables
                .get(table)
                .ok_or_else(|| StoreError::NotFound(format!("table {table} does not exist")))?;
            entry.rows.contains_key(key)
        };
        if !exists {
            return Ok(false);
        }
        Self::commit_ops(
            &mut inner,
            vec![WalOp::Delete {
                table: table.to_string(),
                key: key.to_vec(),
            }],
            None,
        )?;
        Ok(true)
    }

    pub fn list(&self, table: &str, prefix: &[u8], limit: u32) -> Result<Vec<Vec<u8>>, StoreError> {
        let inner = self.lock_inner()?;
        let entry = inner
            .tables
            .get(table)
            .ok_or_else(|| StoreError::NotFound(format!("table {table} does not exist")))?;
        let mut keys = Vec::new();
        for key in entry.rows.range(prefix.to_vec()..).map(|(key, _)| key) {
            if !key.starts_with(prefix) {
                break;
            }
            keys.push(key.clone());
            if limit > 0 && keys.len() >= limit as usize {
                break;
            }
        }
        Ok(keys)
    }

    pub fn list_rows(&self, table: &str) -> Result<Vec<(Vec<u8>, Vec<u8>)>, StoreError> {
        let inner = self.lock_inner()?;
        let entry = inner
            .tables
            .get(table)
            .ok_or_else(|| StoreError::NotFound(format!("table {table} does not exist")))?;
        Ok(entry
            .rows
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect())
    }
    /// Visits rows in descending key order without cloning the table; the
    /// visitor returns `false` to stop early. Used for "newest N" queries
    /// such as the append-only audit table where keys are monotonic counters.
    pub fn visit_rows_rev<F>(&self, table: &str, mut visit: F) -> Result<(), StoreError>
    where
        F: FnMut(&[u8], &[u8]) -> bool,
    {
        let inner = self.lock_inner()?;
        let entry = inner
            .tables
            .get(table)
            .ok_or_else(|| StoreError::NotFound(format!("table {table} does not exist")))?;
        for (key, value) in entry.rows.iter().rev() {
            if !visit(key, value) {
                break;
            }
        }
        Ok(())
    }

    pub fn row_count(&self, table: &str) -> Result<usize, StoreError> {
        let inner = self.lock_inner()?;
        let entry = inner
            .tables
            .get(table)
            .ok_or_else(|| StoreError::NotFound(format!("table {table} does not exist")))?;
        Ok(entry.rows.len())
    }

    pub fn begin_tx(&self) -> Result<u64, StoreError> {
        let mut inner = self.lock_inner()?;
        Self::ensure_writable(&inner)?;
        if inner.active_tx.is_some() {
            return Err(StoreError::TxConflict(
                "a transaction is already active on this store".into(),
            ));
        }
        let id = inner.next_tx_id;
        inner.next_tx_id = inner.next_tx_id.wrapping_add(1).max(1);
        inner.active_tx = Some(ActiveTx {
            id,
            overlay: BTreeMap::new(),
        });
        Ok(id)
    }

    fn require_tx<'a>(
        inner: &'a mut StoreInner,
        tx_id: u64,
    ) -> Result<&'a mut ActiveTx, StoreError> {
        match &inner.active_tx {
            Some(tx) if tx.id == tx_id => Ok(inner.active_tx.as_mut().unwrap()),
            Some(_) => Err(StoreError::TxConflict(
                "transaction id does not match active transaction".into(),
            )),
            None => Err(StoreError::TxConflict("no active transaction".into())),
        }
    }

    pub fn tx_put(
        &self,
        tx_id: u64,
        table: &str,
        key: &[u8],
        value: &[u8],
    ) -> Result<(), StoreError> {
        let mut inner = self.lock_inner()?;
        Self::ensure_writable(&inner)?;
        if !inner.tables.contains_key(table) {
            return Err(StoreError::NotFound(format!(
                "table {table} does not exist"
            )));
        }
        let tx = Self::require_tx(&mut inner, tx_id)?;
        let overlay = tx.overlay.entry(table.to_string()).or_default();
        overlay.deletes.remove(key);
        overlay.puts.insert(key.to_vec(), value.to_vec());
        Ok(())
    }

    pub fn tx_get(
        &self,
        tx_id: u64,
        table: &str,
        key: &[u8],
    ) -> Result<Option<Vec<u8>>, StoreError> {
        let inner = self.lock_inner()?;
        let entry = inner
            .tables
            .get(table)
            .ok_or_else(|| StoreError::NotFound(format!("table {table} does not exist")))?;
        let active = match &inner.active_tx {
            Some(tx) if tx.id == tx_id => tx,
            Some(_) => {
                return Err(StoreError::TxConflict(
                    "transaction id does not match active transaction".into(),
                ))
            }
            None => return Err(StoreError::TxConflict("no active transaction".into())),
        };
        if let Some(overlay) = active.overlay.get(table) {
            if let Some(value) = overlay.puts.get(key) {
                return Ok(Some(value.clone()));
            }
            if overlay.deletes.contains(key) {
                return Ok(None);
            }
        }
        Ok(entry.rows.get(key).cloned())
    }

    pub fn tx_delete(&self, tx_id: u64, table: &str, key: &[u8]) -> Result<bool, StoreError> {
        let mut inner = self.lock_inner()?;
        Self::ensure_writable(&inner)?;
        let exists = {
            let entry = inner
                .tables
                .get(table)
                .ok_or_else(|| StoreError::NotFound(format!("table {table} does not exist")))?;
            let mut exists = entry.rows.contains_key(key);
            if let Some(tx) = &inner.active_tx {
                if tx.id != tx_id {
                    return Err(StoreError::TxConflict(
                        "transaction id does not match active transaction".into(),
                    ));
                }
                if let Some(overlay) = tx.overlay.get(table) {
                    if overlay.puts.contains_key(key) {
                        exists = true;
                    } else if overlay.deletes.contains(key) {
                        exists = false;
                    }
                }
            }
            exists
        };
        if !exists {
            return Ok(false);
        }
        let tx = Self::require_tx(&mut inner, tx_id)?;
        let overlay = tx.overlay.entry(table.to_string()).or_default();
        overlay.puts.remove(key);
        overlay.deletes.insert(key.to_vec());
        Ok(true)
    }

    pub fn tx_list(
        &self,
        tx_id: u64,
        table: &str,
        prefix: &[u8],
        limit: u32,
    ) -> Result<Vec<Vec<u8>>, StoreError> {
        let inner = self.lock_inner()?;
        let entry = inner
            .tables
            .get(table)
            .ok_or_else(|| StoreError::NotFound(format!("table {table} does not exist")))?;
        let active = match &inner.active_tx {
            Some(tx) if tx.id == tx_id => tx,
            Some(_) => {
                return Err(StoreError::TxConflict(
                    "transaction id does not match active transaction".into(),
                ))
            }
            None => return Err(StoreError::TxConflict("no active transaction".into())),
        };
        let mut keys: BTreeSet<Vec<u8>> = entry
            .rows
            .range(prefix.to_vec()..)
            .take_while(|(key, _)| key.starts_with(prefix))
            .map(|(key, _)| key.clone())
            .collect();
        if let Some(overlay) = active.overlay.get(table) {
            for key in &overlay.deletes {
                keys.remove(key);
            }
            for key in overlay.puts.keys() {
                if key.starts_with(prefix) {
                    keys.insert(key.clone());
                }
            }
        }
        let mut out = Vec::new();
        for key in keys {
            out.push(key);
            if limit > 0 && out.len() >= limit as usize {
                break;
            }
        }
        Ok(out)
    }

    pub fn commit_tx(&self, tx_id: u64) -> Result<usize, StoreError> {
        let mut inner = self.lock_inner()?;
        Self::ensure_writable(&inner)?;
        let tx = match inner.active_tx.take() {
            Some(tx) if tx.id == tx_id => tx,
            Some(tx) => {
                inner.active_tx = Some(tx);
                return Err(StoreError::TxConflict(
                    "transaction id does not match active transaction".into(),
                ));
            }
            None => return Err(StoreError::TxConflict("no active transaction".into())),
        };
        let mut ops = Vec::new();
        for (table, overlay) in &tx.overlay {
            if overlay.is_empty() {
                continue;
            }
            if !inner.tables.contains_key(table) {
                return Err(StoreError::Corrupt("transaction table disappeared".into()));
            }
            for key in &overlay.deletes {
                ops.push(WalOp::Delete {
                    table: table.clone(),
                    key: key.clone(),
                });
            }
            for (key, value) in &overlay.puts {
                ops.push(WalOp::Put {
                    table: table.clone(),
                    key: key.clone(),
                    value: value.clone(),
                });
            }
        }
        let count = ops.len();
        // The active transaction was taken above: a failed commit leaves the
        // store with no active transaction (caller treats it as aborted).
        Self::commit_ops(&mut inner, ops, Some(tx_id))?;
        Ok(count)
    }

    pub fn abort_tx(&self, tx_id: u64) -> Result<(), StoreError> {
        let mut inner = self.lock_inner()?;
        match &inner.active_tx {
            Some(tx) if tx.id == tx_id => {
                inner.active_tx = None;
                Ok(())
            }
            Some(_) => Err(StoreError::TxConflict(
                "transaction id does not match active transaction".into(),
            )),
            None => Err(StoreError::TxConflict("no active transaction".into())),
        }
    }

    pub fn active_tx_id(&self) -> Result<Option<u64>, StoreError> {
        Ok(self.lock_inner()?.active_tx.as_ref().map(|tx| tx.id))
    }

    pub fn replace_table(
        &self,
        table: &str,
        schema: TableSchema,
        rows: Vec<(Vec<u8>, Vec<u8>)>,
    ) -> Result<(), StoreError> {
        let mut inner = self.lock_inner()?;
        Self::ensure_writable(&inner)?;
        Self::reject_active_tx(&inner)?;
        if !inner.tables.contains_key(table) {
            return Err(StoreError::NotFound(format!(
                "table {table} does not exist"
            )));
        }
        let mut sorted = rows;
        sorted.sort_by(|left, right| left.0.cmp(&right.0));
        Self::commit_ops(
            &mut inner,
            vec![WalOp::ReplaceTable {
                table: table.to_string(),
                schema,
                rows: sorted,
            }],
            None,
        )
    }

    /// Runs a full-table schema migration atomically: the transform callback
    /// sees every committed row; any error aborts without writing the WAL, and
    /// success writes one atomic ReplaceTable record (data + schema version).
    pub fn migrate_table(
        &self,
        table: &str,
        from_version: u32,
        to_version: u32,
        transform: &mut dyn FnMut(&[u8], &[u8]) -> Result<Option<(Vec<u8>, Vec<u8>)>, String>,
    ) -> Result<usize, StoreError> {
        let mut inner = self.lock_inner()?;
        Self::ensure_writable(&inner)?;
        Self::reject_active_tx(&inner)?;
        let table_data = inner
            .tables
            .get(table)
            .ok_or_else(|| StoreError::NotFound(format!("table {table} does not exist")))?;
        if table_data.schema.version != from_version {
            return Err(StoreError::Invalid("schema version mismatch".into()));
        }
        if to_version <= from_version {
            return Err(StoreError::Invalid("schema downgrade is refused".into()));
        }
        let mut new_rows: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
        let mut count = 0usize;
        for (key, value) in &table_data.rows {
            match transform(key, value).map_err(StoreError::Migration)? {
                Some((new_key, new_value)) => {
                    new_rows.insert(new_key, new_value);
                    count += 1;
                }
                None => {}
            }
        }
        let mut schema = table_data.schema.clone();
        schema.version = to_version;
        let rows: Vec<(Vec<u8>, Vec<u8>)> = new_rows.into_iter().collect();
        Self::commit_ops(
            &mut inner,
            vec![WalOp::ReplaceTable {
                table: table.to_string(),
                schema,
                rows,
            }],
            None,
        )?;
        Ok(count)
    }

    pub fn checkpoint(&self) -> Result<(), StoreError> {
        let mut inner = self.lock_inner()?;
        Self::ensure_writable(&inner)?;
        Self::reject_active_tx(&inner)?;
        let next_generation = inner.generation + 1;
        let snapshot = encode_snapshot(next_generation, &inner.tables)?;
        let snapshot_path = self.db_dir.join(SNAP_FILE);
        snapshot_temp_write(&snapshot_path, &snapshot)?;
        inner.generation = next_generation;
        let wal_path = self.db_dir.join(WAL_FILE);
        if let Err(error) = write_wal_header(&wal_path, next_generation) {
            inner.poisoned = Some("store checkpoint failed; reopen store".into());
            return Err(error);
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&wal_path)
            .map_err(|error| map_io("open WAL", error))?;
        file.seek(SeekFrom::Start(WAL_HEADER_LEN as u64))
            .map_err(|error| map_io("seek WAL", error))?;
        inner.wal = WalWriter {
            file,
            offset: WAL_HEADER_LEN as u64,
        };
        Ok(())
    }

    pub fn flush(&self) -> Result<(), StoreError> {
        let inner = self.lock_inner()?;
        let file = inner
            .wal
            .file
            .try_clone()
            .map_err(|error| map_io("clone WAL handle", error))?;
        file.sync_all().map_err(|error| map_io("sync WAL", error))
    }

    pub fn stats(&self) -> Result<StoreStats, StoreError> {
        let inner = self.lock_inner()?;
        let mut rows = 0usize;
        for table in inner.tables.values() {
            rows += table.rows.len();
        }
        let mut bytes = 0u64;
        for name in [SNAP_FILE, WAL_FILE, META_FILE] {
            if let Ok(meta) = fs::metadata(self.db_dir.join(name)) {
                bytes += meta.len();
            }
        }
        Ok(StoreStats {
            store_uid: self.uid.clone(),
            tables: inner.tables.len(),
            rows,
            bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn open_temp(uid: &str) -> (tempfile::TempDir, Store) {
        let dir = tempdir().unwrap();
        let db_dir = dir.path().join("stores").join(uid).join("db");
        create_store_files(&db_dir, 1, 1).unwrap();
        let lock = acquire_lock(&db_dir).unwrap();
        let store = Store::open_locked(db_dir, uid.to_string(), lock).unwrap();
        (dir, store)
    }

    fn schema(version: u32) -> TableSchema {
        TableSchema {
            version,
            columns: vec![ColumnDef {
                name: "id".into(),
                logical_type: "bytes".into(),
                nullable: false,
                indexed: true,
            }],
        }
    }

    #[test]
    fn transaction_commit_abort_and_multi_table_atomicity() {
        let (_dir, store) = open_temp("store-a");
        store.create_table("t1", schema(1)).unwrap();
        store.create_table("t2", schema(1)).unwrap();
        let tx = store.begin_tx().unwrap();
        store.tx_put(tx, "t1", b"k", b"v1").unwrap();
        store.tx_put(tx, "t2", b"k", b"v2").unwrap();
        assert_eq!(store.tx_get(tx, "t1", b"k").unwrap(), Some(b"v1".to_vec()));
        assert_eq!(
            store.get("t1", b"k").unwrap(),
            None,
            "uncommitted write hidden"
        );
        store.abort_tx(tx).unwrap();
        assert_eq!(store.get("t1", b"k").unwrap(), None);
        assert_eq!(store.get("t2", b"k").unwrap(), None);

        let tx = store.begin_tx().unwrap();
        store.tx_put(tx, "t1", b"a", b"1").unwrap();
        store.tx_put(tx, "t1", b"b", b"2").unwrap();
        store.tx_put(tx, "t2", b"c", b"3").unwrap();
        store.tx_delete(tx, "t1", b"b").unwrap();
        assert_eq!(store.commit_tx(tx).unwrap(), 3);
        assert_eq!(store.get("t1", b"a").unwrap(), Some(b"1".to_vec()));
        assert_eq!(store.get("t1", b"b").unwrap(), None);
        assert_eq!(store.get("t2", b"c").unwrap(), Some(b"3".to_vec()));
    }

    #[test]
    fn committed_data_survives_reopen_and_torn_wal_tail_is_recovered() {
        let dir = tempdir().unwrap();
        let db_dir = dir.path().join("stores").join("store-a").join("db");
        create_store_files(&db_dir, 1, 1).unwrap();
        {
            let lock = acquire_lock(&db_dir).unwrap();
            let store = Store::open_locked(db_dir.clone(), "store-a".into(), lock).unwrap();
            store.create_table("t", schema(1)).unwrap();
            store.put("t", b"k", b"durable").unwrap();
            let tx = store.begin_tx().unwrap();
            store.tx_put(tx, "t", b"uncommitted", b"x").unwrap();
            store.commit_tx(tx).unwrap();
        }
        // Simulate a torn tail frame from a crashed uncommitted write.
        let wal_path = db_dir.join(WAL_FILE);
        let mut bytes = fs::read(&wal_path).unwrap();
        bytes.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef, 0x01, 0x02]);
        fs::write(&wal_path, &bytes).unwrap();
        let lock = acquire_lock(&db_dir).unwrap();
        let reopened = Store::open_locked(db_dir.clone(), "store-a".into(), lock).unwrap();
        assert_eq!(reopened.get("t", b"k").unwrap(), Some(b"durable".to_vec()));
        assert_eq!(
            reopened.get("t", b"uncommitted").unwrap(),
            Some(b"x".to_vec())
        );
        assert_eq!(
            fs::metadata(&wal_path).unwrap().len() as usize,
            bytes.len() - 6,
            "torn tail truncated"
        );
    }

    #[test]
    fn snapshot_corruption_and_missing_wal_fail_closed() {
        let (dir, store) = open_temp("store-a");
        store.create_table("t", schema(1)).unwrap();
        store.put("t", b"k", b"v").unwrap();
        let db_dir = dir.path().join("stores/store-a/db");
        drop(store);
        let snap = db_dir.join(SNAP_FILE);
        let mut bytes = fs::read(&snap).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        fs::write(&snap, bytes).unwrap();
        let lock = acquire_lock(&db_dir).unwrap();
        let error = Store::open_locked(db_dir.clone(), "store-a".into(), lock).unwrap_err();
        assert!(matches!(error, StoreError::Corrupt(_)), "{error:?}");

        let (dir2, store2) = open_temp("store-b");
        drop(store2);
        let db_dir2 = dir2.path().join("stores/store-b/db");
        fs::remove_file(db_dir2.join(WAL_FILE)).unwrap();
        let lock = acquire_lock(&db_dir2).unwrap();
        let error = Store::open_locked(db_dir2, "store-b".into(), lock).unwrap_err();
        assert!(matches!(error, StoreError::Corrupt(_)), "{error:?}");
    }

    #[test]
    fn schema_migration_is_atomic_and_rejects_downgrade() {
        let (_dir, store) = open_temp("store-a");
        store.create_table("t", schema(1)).unwrap();
        store.put("t", b"a", b"old").unwrap();
        store.put("t", b"b", b"old").unwrap();
        let mut fail_after = 0;
        let error = store
            .migrate_table("t", 1, 2, &mut |key, value| {
                if key == b"b" {
                    return Err("injected migration failure".into());
                }
                let mut next = value.to_vec();
                next.extend_from_slice(b"-v2");
                Ok(Some((key.to_vec(), next)))
            })
            .unwrap_err();
        assert!(matches!(error, StoreError::Migration(_)), "{error:?}");
        assert_eq!(store.get("t", b"a").unwrap(), Some(b"old".to_vec()));
        assert_eq!(store.table_schema("t").unwrap().version, 1);

        let _ = fail_after;
        let moved = store
            .migrate_table("t", 1, 2, &mut |key, value| {
                let mut next = value.to_vec();
                next.extend_from_slice(b"-v2");
                Ok(Some((key.to_vec(), next)))
            })
            .unwrap();
        assert_eq!(moved, 2);
        assert_eq!(store.get("t", b"a").unwrap(), Some(b"old-v2".to_vec()));
        assert_eq!(store.table_schema("t").unwrap().version, 2);
        let error = store
            .migrate_table("t", 2, 1, &mut |key, value| {
                Ok(Some((key.to_vec(), value.to_vec())))
            })
            .unwrap_err();
        assert!(matches!(error, StoreError::Invalid(_)), "{error:?}");
        fail_after += 1;
        let _ = fail_after;
    }

    #[test]
    fn checkpoint_compacts_wal_and_reopen_preserves_state() {
        let dir = tempdir().unwrap();
        let db_dir = dir.path().join("stores/store-c/db");
        create_store_files(&db_dir, 1, 1).unwrap();
        let lock = acquire_lock(&db_dir).unwrap();
        let store = Store::open_locked(db_dir.clone(), "store-c".into(), lock).unwrap();
        store.create_table("t", schema(1)).unwrap();
        for index in 0..50u8 {
            store.put("t", &[index], &[index; 16]).unwrap();
        }
        assert!(fs::metadata(db_dir.join(WAL_FILE)).unwrap().len() > WAL_HEADER_LEN as u64);
        store.checkpoint().unwrap();
        assert_eq!(
            fs::metadata(db_dir.join(WAL_FILE)).unwrap().len(),
            WAL_HEADER_LEN as u64
        );
        drop(store);
        let lock = acquire_lock(&db_dir).unwrap();
        let reopened = Store::open_locked(db_dir, "store-c".into(), lock).unwrap();
        assert_eq!(reopened.list("t", b"", 0).unwrap().len(), 50);
        assert_eq!(reopened.get("t", &[3]).unwrap(), Some(vec![3u8; 16]));
    }

    #[test]
    fn store_lock_rejects_second_opener() {
        let (dir, store) = open_temp("store-a");
        let db_dir = dir.path().join("stores/store-a/db");
        let error = acquire_lock(&db_dir).unwrap_err();
        assert!(matches!(error, StoreError::Locked(_)), "{error:?}");
        drop(store);
    }

    #[test]
    fn visit_rows_rev_returns_newest_rows_and_stops_early() {
        let (_dir, store) = open_temp("store-a");
        store.create_table("t", schema(1)).unwrap();
        for index in 0..5u8 {
            store.put("t", &[index], &[index]).unwrap();
        }
        assert_eq!(store.row_count("t").unwrap(), 5);
        let mut seen = Vec::new();
        store
            .visit_rows_rev("t", |key, value| {
                seen.push((key.to_vec(), value.to_vec()));
                true
            })
            .unwrap();
        let keys: Vec<u8> = seen.iter().map(|(key, _)| key[0]).collect();
        assert_eq!(keys, vec![4, 3, 2, 1, 0]);
        assert_eq!(seen[0].1, vec![4]);

        let mut limited = Vec::new();
        store
            .visit_rows_rev("t", |key, _value| {
                limited.push(key[0]);
                limited.len() < 2
            })
            .unwrap();
        assert_eq!(limited, vec![4, 3]);
        assert!(matches!(
            store.row_count("missing").unwrap_err(),
            StoreError::NotFound(_)
        ));
    }

    #[test]
    fn map_io_maps_storage_full_to_data_store_full() {
        let full = map_io(
            "write WAL",
            std::io::Error::from(std::io::ErrorKind::StorageFull),
        );
        assert!(matches!(full, StoreError::StorageFull(_)), "{full:?}");
        assert_eq!(full.public_code(), "DATA_STORE_FULL");
        assert!(full.public_message().contains("disk space"));
    }
}
