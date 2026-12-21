mod control;
mod kv;
mod records;
mod schema;

use nexusdb::sql::{SqlSession, SqlValue};
use nexusdb::{Database, EmbeddedOptions, NexusDb, Table};
use schema::{engine_error, sql};
use std::path::Path;
use thiserror::Error;

const DB_NAME: &str = "clevis";
const KV_TABLE: &str = "kv";
const SHARD_MARKER: &str = ".clevis-shards";
pub(super) const RECORD_FORMAT_VERSION: i64 = 1;
pub(super) const SNAPSHOT_RETENTION: usize = 64;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("nexusdb error: {0}")]
    Engine(String),
    #[error("sql error: {0}")]
    Sql(String),
    #[error("invalid request: {0}")]
    Invalid(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("store is closed")]
    Closed,
}

type Result<T> = std::result::Result<T, StoreError>;

pub struct Store {
    table: Option<Table>,
    database: Option<Database>,
    db: Option<NexusDb>,
}

impl Store {
    #[allow(dead_code)]
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_shards(data_dir, 1)
    }

    pub fn open_with_shards(data_dir: impl AsRef<Path>, shards: usize) -> Result<Self> {
        if shards == 0 {
            return Err(StoreError::Invalid("shard count must be >= 1".into()));
        }
        let data_dir = data_dir.as_ref();
        check_shard_marker(data_dir, shards)?;
        let mut options = EmbeddedOptions::new(data_dir.to_path_buf());
        options.num_shards = shards;
        let db = NexusDb::open(options).map_err(engine_error)?;
        let database = db.ensure_database(DB_NAME).map_err(engine_error)?;
        let table = match database.create_table(KV_TABLE) {
            Ok(table) => table,
            Err(error) if error.to_string().contains("already exists") => database.table(KV_TABLE),
            Err(error) => return Err(StoreError::Engine(error.to_string())),
        };
        let store = Self {
            table: Some(table),
            database: Some(database),
            db: Some(db),
        };
        store.init_schema()?;
        write_shard_marker(data_dir, shards)?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<()> {
        let mut session = self.sql_session()?;
        let statements = [
            "CREATE TABLE IF NOT EXISTS plugins (
                plugin_id TEXT PRIMARY KEY,
                version TEXT NOT NULL,
                mount TEXT,
                manifest_path TEXT NOT NULL,
                library_path TEXT NOT NULL,
                enabled BOOLEAN NOT NULL,
                auto_load BOOLEAN NOT NULL,
                updated_at BIGINT NOT NULL
            )",
            "CREATE TABLE IF NOT EXISTS paths (
                path TEXT PRIMARY KEY,
                plugin_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                version INT NOT NULL
            )",
            "CREATE TABLE IF NOT EXISTS grants (
                plugin_id TEXT NOT NULL,
                service TEXT NOT NULL,
                UNIQUE(plugin_id, service)
            )",
            "CREATE TABLE IF NOT EXISTS records (
                namespace TEXT NOT NULL,
                record_key TEXT NOT NULL,
                format_version INT NOT NULL,
                schema_version INT NOT NULL,
                payload BLOB NOT NULL,
                updated_at BIGINT NOT NULL,
                UNIQUE(namespace, record_key)
            )",
            "CREATE TABLE IF NOT EXISTS snapshots (
                seq BIGINT PRIMARY KEY,
                timestamp_ms BIGINT NOT NULL,
                reason TEXT NOT NULL,
                payload TEXT NOT NULL
            )",
            "CREATE TABLE IF NOT EXISTS meta (
                meta_key TEXT PRIMARY KEY,
                meta_value TEXT NOT NULL
            )",
        ];
        for statement in statements {
            sql(session.execute(statement, &[]))?;
        }
        let meta_exists = sql(session.query(
            "SELECT meta_key FROM meta WHERE meta_key = ? LIMIT 1",
            &[SqlValue::from("schema_version")],
        ))?
        .rows
        .first()
        .is_some();
        if !meta_exists {
            sql(session.execute(
                "INSERT INTO meta (meta_key, meta_value) VALUES (?, ?)",
                &[SqlValue::from("schema_version"), SqlValue::from("1")],
            ))?;
        }
        Ok(())
    }

    fn sql_session(&self) -> Result<SqlSession> {
        let db = self.db.as_ref().ok_or(StoreError::Closed)?;
        db.sql(DB_NAME).map_err(engine_error)
    }

    fn table(&self) -> Result<&Table> {
        self.table.as_ref().ok_or(StoreError::Closed)
    }

    pub fn flush(&self) -> Result<()> {
        self.db
            .as_ref()
            .ok_or(StoreError::Closed)?
            .flush()
            .map_err(engine_error)
    }

    #[allow(dead_code)]
    pub fn close(mut self) -> Result<()> {
        self.shutdown()
    }

    fn shutdown(&mut self) -> Result<()> {
        self.table.take();
        self.database.take();
        if let Some(db) = self.db.take() {
            db.close().map_err(engine_error)?;
        }
        Ok(())
    }

    fn get_raw(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.table()?.get(key).map_err(engine_error)
    }

    fn set_raw(&self, key: &[u8], value: &[u8]) -> Result<()> {
        self.table()?.set(key, value).map_err(engine_error)
    }

    fn delete_raw(&self, key: &[u8]) -> Result<bool> {
        self.table()?.del(key).map_err(engine_error)
    }

    fn list_prefix(&self, prefix: &[u8]) -> Result<Vec<Vec<u8>>> {
        self.table()?.list_prefix(prefix).map_err(engine_error)
    }
}

fn check_shard_marker(data_dir: &Path, shards: usize) -> Result<()> {
    let marker = data_dir.join(SHARD_MARKER);
    if marker.exists() {
        let text = std::fs::read_to_string(&marker)
            .map_err(|error| StoreError::Io(format!("read {}: {error}", marker.display())))?;
        let stored: usize = text.trim().parse().map_err(|_| {
            StoreError::Invalid(format!("invalid shard marker {}", marker.display()))
        })?;
        if stored != shards {
            return Err(StoreError::Invalid(format!(
                "shard count mismatch for {}: data dir was created with {} shard(s), config asks for {}",
                data_dir.display(),
                stored,
                shards
            )));
        }
        return Ok(());
    }
    if data_dir.exists() {
        let mut entries = std::fs::read_dir(data_dir)
            .map_err(|error| StoreError::Io(format!("read {}: {error}", data_dir.display())))?;
        let has_entries = entries.next().is_some();
        if has_entries && shards != 1 {
            return Err(StoreError::Invalid(format!(
                "{} contains existing data without a shard marker (assumed 1 shard); refusing shards={}",
                data_dir.display(),
                shards
            )));
        }
    }
    Ok(())
}

fn write_shard_marker(data_dir: &Path, shards: usize) -> Result<()> {
    let marker = data_dir.join(SHARD_MARKER);
    if !marker.exists() {
        std::fs::create_dir_all(data_dir)
            .map_err(|error| StoreError::Io(format!("create {}: {error}", data_dir.display())))?;
        std::fs::write(&marker, format!("{shards}\n"))
            .map_err(|error| StoreError::Io(format!("write {}: {error}", marker.display())))?;
    }
    Ok(())
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests;
