use crate::rpc::types::RecordGetResponse;
use nexusdb::sql::SqlValue;

use super::schema::{now_ms, sql, validate_namespace, validate_record_key};
use super::{Result, Store, RECORD_FORMAT_VERSION};

impl Store {
    // ---- structured records (SQL) ----

    pub fn record_put(
        &self,
        namespace: &str,
        key: &str,
        schema_version: u32,
        payload: &[u8],
    ) -> Result<bool> {
        validate_namespace(namespace)?;
        validate_record_key(key)?;
        let mut session = self.sql_session()?;
        sql(session.begin())?;
        let outcome = (|| -> Result<bool> {
            let exists = sql(session.query(
                "SELECT record_key FROM records WHERE namespace = ? AND record_key = ? LIMIT 1",
                &[SqlValue::from(namespace), SqlValue::from(key)],
            ))?
            .rows
            .first()
            .is_some();
            let now = now_ms();
            if exists {
                sql(session.execute(
                    "UPDATE records SET format_version = ?, schema_version = ?, payload = ?, updated_at = ? WHERE namespace = ? AND record_key = ?",
                    &[
                        SqlValue::from(RECORD_FORMAT_VERSION),
                        SqlValue::from(schema_version as i64),
                        SqlValue::from(payload.to_vec()),
                        SqlValue::from(now),
                        SqlValue::from(namespace),
                        SqlValue::from(key),
                    ],
                ))?;
            } else {
                sql(session.execute(
                    "INSERT INTO records (namespace, record_key, format_version, schema_version, payload, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
                    &[
                        SqlValue::from(namespace),
                        SqlValue::from(key),
                        SqlValue::from(RECORD_FORMAT_VERSION),
                        SqlValue::from(schema_version as i64),
                        SqlValue::from(payload.to_vec()),
                        SqlValue::from(now),
                    ],
                ))?;
            }
            Ok(true)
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

    pub fn record_get(&self, namespace: &str, key: &str) -> Result<RecordGetResponse> {
        validate_namespace(namespace)?;
        validate_record_key(key)?;
        let mut session = self.sql_session()?;
        let result = sql(session.query(
            "SELECT schema_version, payload FROM records WHERE namespace = ? AND record_key = ? LIMIT 1",
            &[SqlValue::from(namespace), SqlValue::from(key)],
        ))?;
        let Some(row) = result.rows.first() else {
            return Ok(RecordGetResponse {
                found: false,
                schema_version: 0,
                payload: Vec::new(),
            });
        };
        let schema_version = sql(row.get::<i64>("schema_version"))? as u32;
        let payload = sql(row.get::<Vec<u8>>("payload"))?;
        Ok(RecordGetResponse {
            found: true,
            schema_version,
            payload,
        })
    }

    pub fn record_delete(&self, namespace: &str, key: &str) -> Result<bool> {
        validate_namespace(namespace)?;
        validate_record_key(key)?;
        let mut session = self.sql_session()?;
        sql(session.begin())?;
        let outcome = (|| -> Result<bool> {
            let result = sql(session.execute(
                "DELETE FROM records WHERE namespace = ? AND record_key = ?",
                &[SqlValue::from(namespace), SqlValue::from(key)],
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

    pub fn record_list(&self, namespace: &str, prefix: &str) -> Result<Vec<String>> {
        validate_namespace(namespace)?;
        let mut session = self.sql_session()?;
        let result = sql(session.query(
            "SELECT record_key FROM records WHERE namespace = ? ORDER BY record_key",
            &[SqlValue::from(namespace)],
        ))?;
        let mut keys = Vec::new();
        for row in result.rows {
            let key = sql(row.get::<String>("record_key"))?;
            if key.starts_with(prefix) {
                keys.push(key);
            }
        }
        keys.sort();
        Ok(keys)
    }
}
