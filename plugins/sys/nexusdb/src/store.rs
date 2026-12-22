mod applied;
mod audit;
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
pub(super) const SCHEMA_VERSION: u32 = 3;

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
        let base_statements = [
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
        for statement in base_statements {
            sql(session.execute(statement, &[]))?;
        }
        let version = current_schema_version(&mut session)?;
        let mut version = match version {
            Some(version) => version,
            None => {
                sql(session.execute(
                    "INSERT INTO meta (meta_key, meta_value) VALUES (?, ?)",
                    &[SqlValue::from("schema_version"), SqlValue::from("1")],
                ))?;
                1
            }
        };
        while version < SCHEMA_VERSION {
            let next = version + 1;
            match next {
                2 => migrate_v1_to_v2(&mut session)?,
                3 => migrate_v2_to_v3(&mut session)?,
                other => {
                    return Err(StoreError::Invalid(format!(
                        "unknown schema migration target: {other}"
                    )))
                }
            }
            sql(session.execute(
                "UPDATE meta SET meta_value = ? WHERE meta_key = ?",
                &[
                    SqlValue::from(next.to_string()),
                    SqlValue::from("schema_version"),
                ],
            ))?;
            version = next;
        }
        // Migration staging tables are only needed until schema_version reaches
        // SCHEMA_VERSION. Leaving them across an interrupted run is safe; they
        // are removed once the version marker proves migration completed.
        let _ = exec_sql(&mut session, "DROP TABLE plugins_stage_v2", &[]);
        let _ = exec_sql(&mut session, "DROP TABLE plugins_stage_v3", &[]);
        let _ = exec_sql(
            &mut session,
            "DELETE FROM meta WHERE meta_key = ?",
            &[SqlValue::from(MIGRATION_PHASE_KEY)],
        );
        Ok(())
    }

    pub fn schema_status(&self) -> Result<crate::rpc::types::SchemaStatusResponse> {
        let mut session = self.sql_session()?;
        let current = current_schema_version(&mut session)?.unwrap_or(0);
        let pending: Vec<u32> = ((current + 1)..=SCHEMA_VERSION).collect();
        Ok(crate::rpc::types::SchemaStatusResponse {
            current_version: current,
            latest_version: SCHEMA_VERSION,
            pending,
        })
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

fn current_schema_version(session: &mut SqlSession) -> Result<Option<u32>> {
    let result = sql(session.query(
        "SELECT meta_value FROM meta WHERE meta_key = ? LIMIT 1",
        &[SqlValue::from("schema_version")],
    ))?;
    let Some(row) = result.rows.first() else {
        return Ok(None);
    };
    let raw = sql(row.get::<String>("meta_value"))?;
    let version: u32 = raw
        .parse()
        .map_err(|_| StoreError::Invalid(format!("invalid schema_version: {raw}")))?;
    Ok(Some(version))
}

fn migrate_v1_to_v2(session: &mut SqlSession) -> Result<()> {
    // Embedded SQL rejects DDL inside transactions and ALTER TABLE, so the
    // migration is staged: a persistent stage table is filled first, the
    // target table is rebuilt from it idempotently, and a phase marker allows
    // a crash at any statement to be resumed without losing plugin rows.
    match meta_get(session, MIGRATION_PHASE_KEY)?.as_deref() {
        Some("v2_done") => return Ok(()),
        Some("v2_stage_ready") => {}
        _ => {
            let _ = exec_sql(session, "DROP TABLE plugins_stage_v2", &[]);
            exec_sql(
                session,
                "CREATE TABLE plugins_stage_v2 (
                    plugin_id TEXT PRIMARY KEY,
                    version TEXT NOT NULL,
                    mount TEXT,
                    manifest_path TEXT NOT NULL,
                    library_path TEXT NOT NULL,
                    enabled BOOLEAN NOT NULL,
                    auto_load BOOLEAN NOT NULL,
                    artifact_hash TEXT NOT NULL,
                    state_schema INT NOT NULL,
                    priority INT NOT NULL,
                    concurrency INT NOT NULL,
                    declared_mount TEXT,
                    updated_at BIGINT NOT NULL
                )",
                &[],
            )?;
            for (
                plugin_id,
                version,
                mount,
                manifest_path,
                library_path,
                enabled,
                auto_load,
                updated_at,
            ) in query_v1_rows(session, "plugins")?
            {
                let row = (
                    plugin_id,
                    version,
                    mount.clone(),
                    manifest_path,
                    library_path,
                    enabled,
                    auto_load,
                    String::new(),
                    1i64,
                    0i64,
                    1i64,
                    mount,
                    updated_at,
                );
                insert_v2_values(session, "plugins_stage_v2", &row, "")?;
            }
            meta_set(session, MIGRATION_PHASE_KEY, "v2_stage_ready")?;
        }
    }
    let staged = query_v2_rows(session, "plugins_stage_v2")?;
    let _ = exec_sql(session, "DROP TABLE plugins", &[]);
    exec_sql(
        session,
        "CREATE TABLE plugins (
            plugin_id TEXT PRIMARY KEY,
            version TEXT NOT NULL,
            mount TEXT,
            manifest_path TEXT NOT NULL,
            library_path TEXT NOT NULL,
            enabled BOOLEAN NOT NULL,
            auto_load BOOLEAN NOT NULL,
            artifact_hash TEXT NOT NULL,
            state_schema INT NOT NULL,
            priority INT NOT NULL,
            concurrency INT NOT NULL,
            declared_mount TEXT,
            updated_at BIGINT NOT NULL
        )",
        &[],
    )?;
    for row in &staged {
        insert_v2_values(session, "plugins", row, "")?;
    }
    exec_sql(
        session,
        "CREATE TABLE IF NOT EXISTS audit (
            seq BIGINT PRIMARY KEY,
            timestamp_ms BIGINT NOT NULL,
            actor TEXT NOT NULL,
            action TEXT NOT NULL,
            target TEXT NOT NULL,
            outcome TEXT NOT NULL,
            detail TEXT NOT NULL
        )",
        &[],
    )?;
    exec_sql(
        session,
        "CREATE TABLE IF NOT EXISTS applied_resources (
            namespace TEXT NOT NULL,
            kind TEXT NOT NULL,
            name TEXT NOT NULL,
            spec_hash TEXT NOT NULL,
            UNIQUE(namespace, kind, name)
        )",
        &[],
    )?;
    meta_set(session, MIGRATION_PHASE_KEY, "v2_done")?;
    Ok(())
}

fn migrate_v2_to_v3(session: &mut SqlSession) -> Result<()> {
    match meta_get(session, MIGRATION_PHASE_KEY)?.as_deref() {
        Some("v3_done") => return Ok(()),
        Some("v3_stage_ready") => {}
        _ => {
            let _ = exec_sql(session, "DROP TABLE plugins_stage_v3", &[]);
            exec_sql(
                session,
                "CREATE TABLE plugins_stage_v3 (
                    plugin_id TEXT PRIMARY KEY,
                    version TEXT NOT NULL,
                    mount TEXT,
                    manifest_path TEXT NOT NULL,
                    library_path TEXT NOT NULL,
                    enabled BOOLEAN NOT NULL,
                    auto_load BOOLEAN NOT NULL,
                    artifact_hash TEXT NOT NULL,
                    state_schema INT NOT NULL,
                    priority INT NOT NULL,
                    concurrency INT NOT NULL,
                    declared_mount TEXT,
                    updated_at BIGINT NOT NULL
                )",
                &[],
            )?;
            for row in query_v2_rows(session, "plugins")? {
                insert_v2_values(session, "plugins_stage_v3", &row, "")?;
            }
            meta_set(session, MIGRATION_PHASE_KEY, "v3_stage_ready")?;
        }
    }
    let staged = query_v2_rows(session, "plugins_stage_v3")?;
    let _ = exec_sql(session, "DROP TABLE plugins", &[]);
    exec_sql(
        session,
        "CREATE TABLE plugins (
            plugin_id TEXT PRIMARY KEY,
            version TEXT NOT NULL,
            mount TEXT,
            manifest_path TEXT NOT NULL,
            library_path TEXT NOT NULL,
            enabled BOOLEAN NOT NULL,
            auto_load BOOLEAN NOT NULL,
            artifact_hash TEXT NOT NULL,
            state_schema INT NOT NULL,
            priority INT NOT NULL,
            concurrency INT NOT NULL,
            declared_mount TEXT,
            trust_class TEXT NOT NULL,
            updated_at BIGINT NOT NULL
        )",
        &[],
    )?;
    for row in &staged {
        // Trust is never inferred from a previous mount path.
        insert_v2_values(session, "plugins", row, "ordinary")?;
    }
    exec_sql(
        session,
        "CREATE TABLE IF NOT EXISTS scope_policies (
            scope TEXT PRIMARY KEY,
            required_trust TEXT NOT NULL,
            default_grants TEXT NOT NULL,
            updated_at BIGINT NOT NULL
        )",
        &[],
    )?;
    let seeded = sql(session.query(
        "SELECT scope FROM scope_policies WHERE scope = ? LIMIT 1",
        &[SqlValue::from("/system")],
    ))?
    .rows
    .first()
    .is_some();
    if !seeded {
        exec_sql(
            session,
            "INSERT INTO scope_policies (scope, required_trust, default_grants, updated_at) VALUES (?, ?, ?, ?)",
            &[
                SqlValue::from("/system"),
                SqlValue::from("system"),
                SqlValue::from("[]"),
                SqlValue::from(schema::now_ms()),
            ],
        )?;
    }
    meta_set(session, MIGRATION_PHASE_KEY, "v3_done")?;
    Ok(())
}

const MIGRATION_PHASE_KEY: &str = "migration_phase";

fn exec_sql(session: &mut SqlSession, query: &str, params: &[SqlValue]) -> Result<()> {
    sql(session.execute(query, params))?;
    Ok(())
}

fn meta_get(session: &mut SqlSession, key: &str) -> Result<Option<String>> {
    let result = sql(session.query(
        "SELECT meta_value FROM meta WHERE meta_key = ? LIMIT 1",
        &[SqlValue::from(key)],
    ))?;
    match result.rows.first() {
        Some(row) => Ok(Some(sql(row.get::<String>("meta_value"))?)),
        None => Ok(None),
    }
}

fn meta_set(session: &mut SqlSession, key: &str, value: &str) -> Result<()> {
    if meta_get(session, key)?.is_some() {
        exec_sql(
            session,
            "UPDATE meta SET meta_value = ? WHERE meta_key = ?",
            &[SqlValue::from(value), SqlValue::from(key)],
        )?;
    } else {
        exec_sql(
            session,
            "INSERT INTO meta (meta_key, meta_value) VALUES (?, ?)",
            &[SqlValue::from(key), SqlValue::from(value)],
        )?;
    }
    Ok(())
}

type V1Row = (
    String,
    String,
    Option<String>,
    String,
    String,
    bool,
    bool,
    i64,
);
type V2Row = (
    String,
    String,
    Option<String>,
    String,
    String,
    bool,
    bool,
    String,
    i64,
    i64,
    i64,
    Option<String>,
    i64,
);

fn query_v1_rows(session: &mut SqlSession, table: &str) -> Result<Vec<V1Row>> {
    let query = format!(
        "SELECT plugin_id, version, mount, manifest_path, library_path, enabled, auto_load, updated_at FROM {table}"
    );
    sql(session.query(&query, &[]))?
        .rows
        .into_iter()
        .map(|row| {
            Ok((
                sql(row.get::<String>("plugin_id"))?,
                sql(row.get::<String>("version"))?,
                sql(row.get::<Option<String>>("mount"))?,
                sql(row.get::<String>("manifest_path"))?,
                sql(row.get::<String>("library_path"))?,
                sql(row.get::<bool>("enabled"))?,
                sql(row.get::<bool>("auto_load"))?,
                sql(row.get::<i64>("updated_at"))?,
            ))
        })
        .collect()
}

fn query_v2_rows(session: &mut SqlSession, table: &str) -> Result<Vec<V2Row>> {
    let query = format!(
        "SELECT plugin_id, version, mount, manifest_path, library_path, enabled, auto_load, artifact_hash, state_schema, priority, concurrency, declared_mount, updated_at FROM {table}"
    );
    sql(session.query(&query, &[]))?
        .rows
        .into_iter()
        .map(|row| {
            Ok((
                sql(row.get::<String>("plugin_id"))?,
                sql(row.get::<String>("version"))?,
                sql(row.get::<Option<String>>("mount"))?,
                sql(row.get::<String>("manifest_path"))?,
                sql(row.get::<String>("library_path"))?,
                sql(row.get::<bool>("enabled"))?,
                sql(row.get::<bool>("auto_load"))?,
                sql(row.get::<Option<String>>("artifact_hash"))?.unwrap_or_default(),
                sql(row.get::<Option<i64>>("state_schema"))?.unwrap_or(1),
                sql(row.get::<Option<i64>>("priority"))?.unwrap_or(0),
                sql(row.get::<Option<i64>>("concurrency"))?.unwrap_or(1),
                sql(row.get::<Option<String>>("declared_mount"))?,
                sql(row.get::<i64>("updated_at"))?,
            ))
        })
        .collect()
}

fn insert_v2_values(
    session: &mut SqlSession,
    table: &str,
    row: &V2Row,
    trust_class: &str,
) -> Result<()> {
    if trust_class.is_empty() {
        let query = format!(
            "INSERT INTO {table} (plugin_id, version, mount, manifest_path, library_path, enabled, auto_load, artifact_hash, state_schema, priority, concurrency, declared_mount, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
        );
        exec_sql(
            session,
            &query,
            &[
                SqlValue::from(row.0.as_str()),
                SqlValue::from(row.1.as_str()),
                SqlValue::from(row.2.clone()),
                SqlValue::from(row.3.as_str()),
                SqlValue::from(row.4.as_str()),
                SqlValue::from(row.5),
                SqlValue::from(row.6),
                SqlValue::from(row.7.as_str()),
                SqlValue::from(row.8),
                SqlValue::from(row.9),
                SqlValue::from(row.10),
                SqlValue::from(row.11.clone()),
                SqlValue::from(row.12),
            ],
        )?;
    } else {
        let query = format!(
            "INSERT INTO {table} (plugin_id, version, mount, manifest_path, library_path, enabled, auto_load, artifact_hash, state_schema, priority, concurrency, declared_mount, trust_class, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
        );
        exec_sql(
            session,
            &query,
            &[
                SqlValue::from(row.0.as_str()),
                SqlValue::from(row.1.as_str()),
                SqlValue::from(row.2.clone()),
                SqlValue::from(row.3.as_str()),
                SqlValue::from(row.4.as_str()),
                SqlValue::from(row.5),
                SqlValue::from(row.6),
                SqlValue::from(row.7.as_str()),
                SqlValue::from(row.8),
                SqlValue::from(row.9),
                SqlValue::from(row.10),
                SqlValue::from(row.11.clone()),
                SqlValue::from(trust_class),
                SqlValue::from(row.12),
            ],
        )?;
    }
    Ok(())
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
