use crate::rpc::types::{AuditAppendRequest, AuditAppendResponse, AuditEvent, AuditListRequest};
use nexusdb::sql::SqlValue;

use super::schema::sql;
use super::{Result, Store, StoreError};

const AUDIT_RETENTION: i64 = 4096;

impl Store {
    pub fn append_audit(&self, request: &AuditAppendRequest) -> Result<AuditAppendResponse> {
        if request.actor.trim().is_empty() || request.action.trim().is_empty() {
            return Err(StoreError::Invalid(
                "audit actor and action must not be empty".into(),
            ));
        }
        let mut session = self.sql_session()?;
        let latest = sql(session.query("SELECT seq FROM audit ORDER BY seq DESC LIMIT 1", &[]))?;
        let seq = match latest.rows.first() {
            Some(row) => sql(row.get::<i64>("seq"))? as u64 + 1,
            None => 1,
        };
        sql(session.execute(
            "INSERT INTO audit (seq, timestamp_ms, actor, action, target, outcome, detail) VALUES (?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from(seq as i64),
                SqlValue::from(request.timestamp_ms.min(i64::MAX as u64) as i64),
                SqlValue::from(request.actor.as_str()),
                SqlValue::from(request.action.as_str()),
                SqlValue::from(request.target.as_str()),
                SqlValue::from(request.outcome.as_str()),
                SqlValue::from(request.detail.as_str()),
            ],
        ))?;
        let count = sql(session.query("SELECT COUNT(*) AS total FROM audit", &[]))?;
        let total = count
            .rows
            .first()
            .map(|row| sql(row.get::<i64>("total")).unwrap_or(0))
            .unwrap_or(0);
        if total > AUDIT_RETENTION {
            let cutoff = seq as i64 - AUDIT_RETENTION;
            sql(session.execute(
                "DELETE FROM audit WHERE seq <= ?",
                &[SqlValue::from(cutoff)],
            ))?;
        }
        Ok(AuditAppendResponse { seq })
    }

    pub fn list_audit(&self, request: &AuditListRequest) -> Result<Vec<AuditEvent>> {
        let limit = request.limit.min(1000) as usize;
        let mut session = self.sql_session()?;
        let result = sql(session.query(
            "SELECT seq, timestamp_ms, actor, action, target, outcome, detail FROM audit ORDER BY seq DESC",
            &[],
        ))?;
        let mut events = Vec::new();
        for row in result.rows {
            let event = AuditEvent {
                seq: sql(row.get::<i64>("seq"))? as u64,
                timestamp_ms: sql(row.get::<i64>("timestamp_ms"))? as u64,
                actor: sql(row.get::<String>("actor"))?,
                action: sql(row.get::<String>("action"))?,
                target: sql(row.get::<String>("target"))?,
                outcome: sql(row.get::<String>("outcome"))?,
                detail: sql(row.get::<String>("detail"))?,
            };
            if let Some(plugin_id) = &request.plugin_id {
                if &event.target != plugin_id && !event.target.starts_with(&format!("{plugin_id}:"))
                {
                    continue;
                }
            }
            if let Some(action) = &request.action {
                if &event.action != action {
                    continue;
                }
            }
            events.push(event);
            if events.len() >= limit {
                break;
            }
        }
        Ok(events)
    }
}
