use crate::rpc::types::{
    AppendSnapshotResponse, ControlLoadResponse, GrantRecord, PathRecord, PluginRecord,
    ScopePoliciesLoadResponse, ScopePolicyRecord, SnapshotMeta, SnapshotResponse, StatsResponse,
};
use nexusdb::sql::{SqlSession, SqlValue};
use std::collections::BTreeMap;

use super::schema::{now_ms, sql, validate_plugin_id};
use super::{Result, Store, StoreError, SNAPSHOT_RETENTION};

impl Store {
    // ---- control plane (SQL) ----

    pub fn load_control(&self) -> Result<ControlLoadResponse> {
        let mut session = self.sql_session()?;
        let mut plugins = Vec::new();
        for row in sql(session.query(
            "SELECT plugin_id, version, mount, manifest_path, library_path, enabled, auto_load, artifact_hash, state_schema, priority, concurrency, declared_mount, trust_class FROM plugins ORDER BY plugin_id",
            &[],
        ))?
        .rows
        {
            plugins.push(PluginRecord {
                plugin_id: sql(row.get::<String>("plugin_id"))?,
                version: sql(row.get::<String>("version"))?,
                mount: sql(row.get::<Option<String>>("mount"))?,
                manifest_path: sql(row.get::<String>("manifest_path"))?,
                library_path: sql(row.get::<String>("library_path"))?,
                enabled: sql(row.get::<bool>("enabled"))?,
                auto_load: sql(row.get::<bool>("auto_load"))?,
                artifact_hash: sql(row.get::<Option<String>>("artifact_hash"))?.unwrap_or_default(),
                state_schema: sql(row.get::<Option<i64>>("state_schema"))?.unwrap_or(1) as u32,
                priority: sql(row.get::<Option<i64>>("priority"))?.unwrap_or(0) as u32,
                concurrency: sql(row.get::<Option<i64>>("concurrency"))?.unwrap_or(1) as u32,
                declared_mount: sql(row.get::<Option<String>>("declared_mount"))?,
                trust_class: sql(row.get::<String>("trust_class"))?,
            });
        }
        let mut paths = Vec::new();
        for row in sql(session.query(
            "SELECT path, plugin_id, kind, version FROM paths ORDER BY path",
            &[],
        ))?
        .rows
        {
            paths.push(PathRecord {
                path: sql(row.get::<String>("path"))?,
                plugin_id: sql(row.get::<String>("plugin_id"))?,
                kind: sql(row.get::<String>("kind"))?,
                version: sql(row.get::<i64>("version"))? as u32,
            });
        }
        let mut grants_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for row in sql(session.query(
            "SELECT plugin_id, service FROM grants ORDER BY plugin_id, service",
            &[],
        ))?
        .rows
        {
            let plugin_id = sql(row.get::<String>("plugin_id"))?;
            let service = sql(row.get::<String>("service"))?;
            grants_map.entry(plugin_id).or_default().push(service);
        }
        let grants = grants_map
            .into_iter()
            .map(|(plugin_id, services)| GrantRecord {
                plugin_id,
                services,
            })
            .collect();
        Ok(ControlLoadResponse {
            plugins,
            paths,
            grants,
        })
    }

    pub fn put_plugin(&self, record: &PluginRecord) -> Result<bool> {
        validate_plugin_id(&record.plugin_id)?;
        let mut session = self.sql_session()?;
        let exists = sql(session.query(
            "SELECT plugin_id FROM plugins WHERE plugin_id = ? LIMIT 1",
            &[SqlValue::from(record.plugin_id.as_str())],
        ))?
        .rows
        .first()
        .is_some();
        let now = now_ms();
        let params = [
            SqlValue::from(record.version.as_str()),
            SqlValue::from(record.mount.clone()),
            SqlValue::from(record.manifest_path.as_str()),
            SqlValue::from(record.library_path.as_str()),
            SqlValue::from(record.enabled),
            SqlValue::from(record.auto_load),
            SqlValue::from(record.artifact_hash.as_str()),
            SqlValue::from(record.state_schema as i64),
            SqlValue::from(record.priority as i64),
            SqlValue::from(record.concurrency as i64),
            SqlValue::from(record.declared_mount.clone()),
            SqlValue::from(record.trust_class.as_str()),
            SqlValue::from(now),
        ];
        if exists {
            sql(session.execute(
                "UPDATE plugins SET version = ?, mount = ?, manifest_path = ?, library_path = ?, enabled = ?, auto_load = ?, artifact_hash = ?, state_schema = ?, priority = ?, concurrency = ?, declared_mount = ?, trust_class = ?, updated_at = ? WHERE plugin_id = ?",
                &[
                    params[0].clone(),
                    params[1].clone(),
                    params[2].clone(),
                    params[3].clone(),
                    params[4].clone(),
                    params[5].clone(),
                    params[6].clone(),
                    params[7].clone(),
                    params[8].clone(),
                    params[9].clone(),
                    params[10].clone(),
                    params[11].clone(),
                    params[12].clone(),
                    SqlValue::from(record.plugin_id.as_str()),
                ],
            ))?;
        } else {
            sql(session.execute(
                "INSERT INTO plugins (plugin_id, version, mount, manifest_path, library_path, enabled, auto_load, artifact_hash, state_schema, priority, concurrency, declared_mount, trust_class, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    SqlValue::from(record.plugin_id.as_str()),
                    params[0].clone(),
                    params[1].clone(),
                    params[2].clone(),
                    params[3].clone(),
                    params[4].clone(),
                    params[5].clone(),
                    params[6].clone(),
                    params[7].clone(),
                    params[8].clone(),
                    params[9].clone(),
                    params[10].clone(),
                    params[11].clone(),
                    params[12].clone(),
                ],
            ))?;
        }
        Ok(true)
    }

    pub fn delete_plugin(&self, plugin_id: &str) -> Result<bool> {
        validate_plugin_id(plugin_id)?;
        let mut session = self.sql_session()?;
        sql(session.begin())?;
        let outcome = (|| -> Result<bool> {
            sql(session.execute(
                "DELETE FROM paths WHERE plugin_id = ?",
                &[SqlValue::from(plugin_id)],
            ))?;
            sql(session.execute(
                "DELETE FROM grants WHERE plugin_id = ?",
                &[SqlValue::from(plugin_id)],
            ))?;
            let result = sql(session.execute(
                "DELETE FROM plugins WHERE plugin_id = ?",
                &[SqlValue::from(plugin_id)],
            ))?;
            Ok(result.affected > 0)
        })();
        match outcome {
            Ok(value) => {
                sql(session.commit())?;
                Ok(value)
            }
            Err(error) => {
                let _ = session.rollback();
                Err(error)
            }
        }
    }

    pub fn replace_paths(&self, plugin_id: &str, paths: &[PathRecord]) -> Result<bool> {
        validate_plugin_id(plugin_id)?;
        for path in paths {
            if path.plugin_id != plugin_id {
                return Err(StoreError::Invalid(format!(
                    "path {} belongs to {}, expected {}",
                    path.path, path.plugin_id, plugin_id
                )));
            }
        }
        let mut session = self.sql_session()?;
        sql(session.begin())?;
        let outcome = (|| -> Result<()> {
            sql(session.execute(
                "DELETE FROM paths WHERE plugin_id = ?",
                &[SqlValue::from(plugin_id)],
            ))?;
            for path in paths {
                insert_path(&mut session, path)?;
            }
            Ok(())
        })();
        match outcome {
            Ok(()) => {
                sql(session.commit())?;
                Ok(true)
            }
            Err(error) => {
                let _ = session.rollback();
                Err(error)
            }
        }
    }

    pub fn replace_all_paths(&self, paths: &[PathRecord]) -> Result<bool> {
        let mut session = self.sql_session()?;
        sql(session.begin())?;
        let outcome = (|| -> Result<()> {
            sql(session.execute("DELETE FROM paths", &[]))?;
            for path in paths {
                insert_path(&mut session, path)?;
            }
            Ok(())
        })();
        match outcome {
            Ok(()) => {
                sql(session.commit())?;
                Ok(true)
            }
            Err(error) => {
                let _ = session.rollback();
                Err(error)
            }
        }
    }

    pub fn replace_grants(&self, grants: &[GrantRecord]) -> Result<bool> {
        let mut session = self.sql_session()?;
        sql(session.begin())?;
        let outcome = (|| -> Result<()> {
            sql(session.execute("DELETE FROM grants", &[]))?;
            for grant in grants {
                validate_plugin_id(&grant.plugin_id)?;
                for service in &grant.services {
                    if service.trim().is_empty() {
                        continue;
                    }
                    sql(session.execute(
                        "INSERT INTO grants (plugin_id, service) VALUES (?, ?)",
                        &[
                            SqlValue::from(grant.plugin_id.as_str()),
                            SqlValue::from(service.as_str()),
                        ],
                    ))?;
                }
            }
            Ok(())
        })();
        match outcome {
            Ok(()) => {
                sql(session.commit())?;
                Ok(true)
            }
            Err(error) => {
                let _ = session.rollback();
                Err(error)
            }
        }
    }

    pub fn load_scope_policies(&self) -> Result<ScopePoliciesLoadResponse> {
        let mut session = self.sql_session()?;
        let mut policies = Vec::new();
        for row in sql(session.query(
            "SELECT scope, required_trust, default_grants, updated_at FROM scope_policies ORDER BY scope",
            &[],
        ))?
        .rows
        {
            let raw_grants = sql(row.get::<String>("default_grants"))?;
            let default_grants: Vec<String> = serde_json::from_str(&raw_grants)
                .map_err(|error| StoreError::Invalid(format!("scope default_grants: {error}")))?;
            policies.push(ScopePolicyRecord {
                scope: sql(row.get::<String>("scope"))?,
                required_trust: sql(row.get::<String>("required_trust"))?,
                default_grants,
                updated_at: sql(row.get::<i64>("updated_at"))? as u64,
            });
        }
        Ok(ScopePoliciesLoadResponse { policies })
    }

    pub fn put_scope_policy(&self, policy: &ScopePolicyRecord) -> Result<bool> {
        if policy.scope.trim().is_empty() {
            return Err(StoreError::Invalid("empty scope".into()));
        }
        let grants = serde_json::to_string(&policy.default_grants)
            .map_err(|error| StoreError::Invalid(format!("encode default_grants: {error}")))?;
        let mut session = self.sql_session()?;
        sql(session.begin())?;
        let outcome = (|| -> Result<()> {
            let exists = sql(session.query(
                "SELECT scope FROM scope_policies WHERE scope = ? LIMIT 1",
                &[SqlValue::from(policy.scope.as_str())],
            ))?
            .rows
            .first()
            .is_some();
            if exists {
                sql(session.execute(
                    "UPDATE scope_policies SET required_trust = ?, default_grants = ?, updated_at = ? WHERE scope = ?",
                    &[
                        SqlValue::from(policy.required_trust.as_str()),
                        SqlValue::from(grants.as_str()),
                        SqlValue::from(policy.updated_at as i64),
                        SqlValue::from(policy.scope.as_str()),
                    ],
                ))?;
            } else {
                sql(session.execute(
                    "INSERT INTO scope_policies (scope, required_trust, default_grants, updated_at) VALUES (?, ?, ?, ?)",
                    &[
                        SqlValue::from(policy.scope.as_str()),
                        SqlValue::from(policy.required_trust.as_str()),
                        SqlValue::from(grants.as_str()),
                        SqlValue::from(policy.updated_at as i64),
                    ],
                ))?;
            }
            Ok(())
        })();
        match outcome {
            Ok(()) => {
                sql(session.commit())?;
                Ok(true)
            }
            Err(error) => {
                let _ = session.rollback();
                Err(error)
            }
        }
    }

    pub fn delete_scope_policy(&self, scope: &str) -> Result<bool> {
        if scope == "/system" {
            return Err(StoreError::Invalid(
                "the /system scope policy cannot be removed".into(),
            ));
        }
        let mut session = self.sql_session()?;
        sql(session.begin())?;
        let outcome = (|| -> Result<bool> {
            let result = sql(session.execute(
                "DELETE FROM scope_policies WHERE scope = ?",
                &[SqlValue::from(scope)],
            ))?;
            Ok(result.affected > 0)
        })();
        match outcome {
            Ok(value) => {
                sql(session.commit())?;
                Ok(value)
            }
            Err(error) => {
                let _ = session.rollback();
                Err(error)
            }
        }
    }

    pub fn append_snapshot(
        &self,
        timestamp_ms: u64,
        reason: &str,
        payload: &[u8],
    ) -> Result<AppendSnapshotResponse> {
        let mut session = self.sql_session()?;
        let latest =
            sql(session.query("SELECT seq FROM snapshots ORDER BY seq DESC LIMIT 1", &[]))?;
        let seq = match latest.rows.first() {
            Some(row) => sql(row.get::<i64>("seq"))? as u64 + 1,
            None => 1,
        };
        let timestamp = i64::try_from(timestamp_ms)
            .map_err(|_| StoreError::Invalid("timestamp out of range".into()))?;
        let seq_i64 = i64::try_from(seq)
            .map_err(|_| StoreError::Invalid("snapshot seq out of range".into()))?;
        sql(session.execute(
            "INSERT INTO snapshots (seq, timestamp_ms, reason, payload) VALUES (?, ?, ?, ?)",
            &[
                SqlValue::from(seq_i64),
                SqlValue::from(timestamp),
                SqlValue::from(reason),
                SqlValue::from(String::from_utf8_lossy(payload).into_owned()),
            ],
        ))?;
        let seqs = sql(session.query("SELECT seq FROM snapshots ORDER BY seq DESC", &[]))?;
        if seqs.rows.len() > SNAPSHOT_RETENTION {
            let cutoff = sql(seqs.rows[SNAPSHOT_RETENTION].get::<i64>("seq"))?;
            sql(session.execute(
                "DELETE FROM snapshots WHERE seq <= ?",
                &[SqlValue::from(cutoff)],
            ))?;
        }
        Ok(AppendSnapshotResponse { seq })
    }

    pub fn latest_snapshot(&self) -> Result<SnapshotResponse> {
        let mut session = self.sql_session()?;
        let result = sql(session.query(
            "SELECT seq, timestamp_ms, reason, payload FROM snapshots ORDER BY seq DESC LIMIT 1",
            &[],
        ))?;
        let Some(row) = result.rows.first() else {
            return Ok(empty_snapshot());
        };
        Ok(SnapshotResponse {
            found: true,
            seq: sql(row.get::<i64>("seq"))? as u64,
            timestamp_ms: sql(row.get::<i64>("timestamp_ms"))? as u64,
            reason: sql(row.get::<String>("reason"))?,
            payload: sql(row.get::<String>("payload"))?.into_bytes(),
        })
    }

    pub fn get_snapshot(&self, seq: u64) -> Result<SnapshotResponse> {
        let mut session = self.sql_session()?;
        let result = sql(session.query(
            "SELECT seq, timestamp_ms, reason, payload FROM snapshots WHERE seq = ? LIMIT 1",
            &[SqlValue::from(seq as i64)],
        ))?;
        let Some(row) = result.rows.first() else {
            return Ok(empty_snapshot());
        };
        Ok(SnapshotResponse {
            found: true,
            seq: sql(row.get::<i64>("seq"))? as u64,
            timestamp_ms: sql(row.get::<i64>("timestamp_ms"))? as u64,
            reason: sql(row.get::<String>("reason"))?,
            payload: sql(row.get::<String>("payload"))?.into_bytes(),
        })
    }

    pub fn list_snapshots(&self, limit: u32) -> Result<Vec<SnapshotMeta>> {
        let mut session = self.sql_session()?;
        let result = sql(session.query(
            "SELECT seq, timestamp_ms, reason FROM snapshots ORDER BY seq DESC",
            &[],
        ))?;
        let mut snapshots = Vec::new();
        for row in result.rows.into_iter().take(limit as usize) {
            snapshots.push(SnapshotMeta {
                seq: sql(row.get::<i64>("seq"))? as u64,
                timestamp_ms: sql(row.get::<i64>("timestamp_ms"))? as u64,
                reason: sql(row.get::<String>("reason"))?,
            });
        }
        Ok(snapshots)
    }

    pub fn stats(&self) -> Result<StatsResponse> {
        Ok(StatsResponse {
            plugins: self.count_table("plugins")?,
            paths: self.count_table("paths")?,
            grants: self.count_table("grants")?,
            records: self.count_table("records")?,
            snapshots: self.count_table("snapshots")?,
            state_keys: self.list_prefix(b"state\0")?.len() as u64,
            config_keys: self.list_prefix(b"config\0")?.len() as u64,
            kv_keys: self.list_prefix(b"kv/")?.len() as u64,
        })
    }

    fn count_table(&self, table: &str) -> Result<u64> {
        let mut session = self.sql_session()?;
        let sql_text = format!("SELECT COUNT(*) AS total FROM {table}");
        let result = sql(session.query(&sql_text, &[]))?;
        let Some(row) = result.rows.first() else {
            return Ok(0);
        };
        Ok(sql(row.get::<i64>("total"))? as u64)
    }
}

fn empty_snapshot() -> SnapshotResponse {
    SnapshotResponse {
        found: false,
        seq: 0,
        timestamp_ms: 0,
        reason: String::new(),
        payload: Vec::new(),
    }
}

fn insert_path(session: &mut SqlSession, path: &PathRecord) -> Result<()> {
    validate_plugin_id(&path.plugin_id)?;
    if path.path.trim().is_empty() {
        return Err(StoreError::Invalid("empty path".into()));
    }
    sql(session.execute(
        "INSERT INTO paths (path, plugin_id, kind, version) VALUES (?, ?, ?, ?)",
        &[
            SqlValue::from(path.path.as_str()),
            SqlValue::from(path.plugin_id.as_str()),
            SqlValue::from(path.kind.as_str()),
            SqlValue::from(path.version as i64),
        ],
    ))?;
    Ok(())
}
