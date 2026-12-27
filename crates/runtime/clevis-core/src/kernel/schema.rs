use clevis_kernel_api::ColumnSpec;
use clevis_store::{ColumnDef, TableSchema};
use std::collections::HashMap;
use std::sync::Arc;

/// Kernel-side migration hook executed inside an engine table migration. It
/// may rewrite or drop rows; any error aborts the whole migration without
/// writing the WAL.
pub(crate) type MigrationHook =
    Arc<dyn Fn(&[u8], &[u8]) -> Result<Option<(Vec<u8>, Vec<u8>)>, String> + Send + Sync>;

#[derive(Clone, Default)]
pub(crate) struct MigrationRegistry {
    hooks: HashMap<(String, String, u32, u32), MigrationHook>,
}

impl MigrationRegistry {
    pub fn register(
        &mut self,
        namespace: &str,
        table: &str,
        from_version: u32,
        to_version: u32,
        hook: MigrationHook,
    ) {
        self.hooks.insert(
            (
                namespace.to_string(),
                table.to_string(),
                from_version,
                to_version,
            ),
            hook,
        );
    }

    pub fn get(
        &self,
        namespace: &str,
        table: &str,
        from_version: u32,
        to_version: u32,
    ) -> Option<MigrationHook> {
        self.hooks
            .get(&(
                namespace.to_string(),
                table.to_string(),
                from_version,
                to_version,
            ))
            .cloned()
    }
}

pub(crate) fn store_schema(version: u32, columns: &[ColumnSpec]) -> TableSchema {
    TableSchema {
        version,
        columns: columns
            .iter()
            .map(|column| ColumnDef {
                name: column.name.clone(),
                logical_type: column.logical_type.clone(),
                nullable: column.nullable,
                indexed: column.indexed,
            })
            .collect(),
    }
}
