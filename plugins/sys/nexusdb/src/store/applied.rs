use crate::rpc::types::{
    AppliedLoadRequest, AppliedLoadResponse, AppliedReplaceRequest, AppliedResourceRecord,
};
use nexusdb::sql::SqlValue;

use super::schema::sql;
use super::{Result, Store, StoreError};

impl Store {
    pub fn load_applied(&self, _request: &AppliedLoadRequest) -> Result<AppliedLoadResponse> {
        let mut session = self.sql_session()?;
        let result = sql(session.query(
            "SELECT namespace, kind, name, spec_hash FROM applied_resources ORDER BY namespace, kind, name",
            &[],
        ))?;
        let mut resources = Vec::new();
        for row in result.rows {
            resources.push(AppliedResourceRecord {
                namespace: sql(row.get::<String>("namespace"))?,
                kind: sql(row.get::<String>("kind"))?,
                name: sql(row.get::<String>("name"))?,
                spec_hash: sql(row.get::<String>("spec_hash"))?,
            });
        }
        Ok(AppliedLoadResponse { resources })
    }

    pub fn replace_applied(&self, request: &AppliedReplaceRequest) -> Result<bool> {
        let namespace = request.namespace.trim();
        if namespace.is_empty() {
            return Err(StoreError::Invalid("namespace must not be empty".into()));
        }
        for resource in &request.resources {
            if resource.namespace != namespace {
                return Err(StoreError::Invalid(format!(
                    "resource {} {} belongs to namespace {}, expected {}",
                    resource.kind, resource.name, resource.namespace, namespace
                )));
            }
        }
        let mut session = self.sql_session()?;
        sql(session.begin())?;
        let outcome = (|| -> Result<()> {
            sql(session.execute(
                "DELETE FROM applied_resources WHERE namespace = ?",
                &[SqlValue::from(namespace)],
            ))?;
            for resource in &request.resources {
                sql(session.execute(
                    "INSERT INTO applied_resources (namespace, kind, name, spec_hash) VALUES (?, ?, ?, ?)",
                    &[
                        SqlValue::from(resource.namespace.as_str()),
                        SqlValue::from(resource.kind.as_str()),
                        SqlValue::from(resource.name.as_str()),
                        SqlValue::from(resource.spec_hash.as_str()),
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
}
