use clevis_kernel_api::{
    ColumnSpec, DataError, DataErrorCode, KernelDataOp, KernelDataRequest, KernelDataResponse,
    VKernelId,
};
use clevis_manifest::{is_path_within, normalize_path};
use clevis_store::StoreError;

use super::context::{CallOrigin, KernelCallContext};
use super::mapping::TableBinding;
use super::schema::store_schema;
use super::tx::{tx_key, ActiveTxBinding};
use super::{normalize_namespace, KernelCore};

const INTERNAL_NAMESPACE: &str = "kernel";
const STATE_TABLE: &str = "_state";
const CONFIG_TABLE: &str = "_config";
const TRUSTED_DATA_CALLERS: &[&str] = &["host", "cli", "cli-control"];

struct AuditInfo {
    op: &'static str,
    object: String,
    store_uid: Option<String>,
    physical_table: Option<String>,
}

fn failure(request_id: u64, code: DataErrorCode, message: impl Into<String>) -> KernelDataResponse {
    KernelDataResponse::failure(request_id, DataError::new(code, message))
}

fn bincode_payload<T: serde::Serialize>(value: &T) -> Result<Option<Vec<u8>>, DataError> {
    bincode::serialize(value)
        .map(Some)
        .map_err(|_| DataError::new(DataErrorCode::Engine, "failed to encode data response"))
}

fn store_error_to_data(error: StoreError) -> DataError {
    match error {
        StoreError::Migration(reason) => DataError::new(
            DataErrorCode::Engine,
            format!("schema migration failed: {reason}"),
        ),
        StoreError::Invalid(message) => DataError::new(DataErrorCode::Validation, message),
        StoreError::TxConflict(_) => DataError::new(
            DataErrorCode::TxConflict,
            "transaction conflict on the data store",
        ),
        StoreError::NotFound(_) => DataError::new(DataErrorCode::NotFound, "data object not found"),
        other => DataError::new(DataErrorCode::Engine, other.public_message()),
    }
}

impl KernelCore {
    fn map_store_error(&self, ctx: &KernelCallContext, error: StoreError) -> DataError {
        let degraded = matches!(
            error,
            StoreError::Corrupt(_)
                | StoreError::Locked(_)
                | StoreError::Busy(_)
                | StoreError::StorageFull(_)
                | StoreError::Io(_)
                | StoreError::ReadOnly(_)
        );
        if degraded {
            if let Ok(mut degraded) = self.degraded.lock() {
                degraded.insert(ctx.vk_id.as_str().to_string(), error.public_message());
            }
        }
        store_error_to_data(error)
    }

    fn active_tx_for(&self, ctx: &KernelCallContext) -> Option<ActiveTxBinding> {
        self.active_txs
            .lock()
            .ok()
            .and_then(|txs| txs.get(&tx_key(&ctx.vk_id, &ctx.caller_plugin_id)).cloned())
    }

    pub(crate) fn execute_host_data_call(
        &self,
        vk_id: &VKernelId,
        caller_id: &str,
        mount: Option<String>,
        request: KernelDataRequest,
    ) -> KernelDataResponse {
        let ctx = KernelCallContext {
            vk_id: vk_id.clone(),
            caller_plugin_id: caller_id.to_string(),
            mount,
            origin: CallOrigin::HostApi,
        };
        self.execute_data_request_inner(&ctx, request, None)
    }

    pub(crate) fn execute_admin_data_call(
        &self,
        vk_id: &VKernelId,
        caller_id: &str,
        origin: CallOrigin,
        request: KernelDataRequest,
    ) -> KernelDataResponse {
        let ctx = KernelCallContext {
            vk_id: vk_id.clone(),
            caller_plugin_id: caller_id.to_string(),
            mount: None,
            origin,
        };
        self.execute_data_request_inner(&ctx, request, None)
    }

    /// Strict JSON decoding of a `KernelDataRequest`. Unknown/reserved fields
    /// (including vkernel_id/store_uid/physical_table/physical_path/sql) are
    /// rejected by serde deny_unknown_fields and audited as DATA_VALIDATION.
    pub(crate) fn execute_json_data_request(
        &self,
        vk_id: &VKernelId,
        caller_id: &str,
        origin: CallOrigin,
        json: &str,
    ) -> KernelDataResponse {
        match serde_json::from_str::<KernelDataRequest>(json) {
            Ok(request) => self.execute_admin_data_call(vk_id, caller_id, origin, request),
            Err(error) => {
                let message = format!("invalid kernel data request: {error}");
                let _ = self.audit_event(
                    vk_id.as_str(),
                    caller_id,
                    "data.json_validate",
                    "kernel_data",
                    None,
                    None,
                    "DATA_VALIDATION",
                    &message,
                );
                KernelDataResponse::failure(0, DataError::validation(message))
            }
        }
    }

    pub(crate) fn execute_data_request_inner(
        &self,
        ctx: &KernelCallContext,
        request: KernelDataRequest,
        extra_detail: Option<&str>,
    ) -> KernelDataResponse {
        if let Err(error) = request.validate() {
            let op_name = op_label(&request.op);
            let _ = self.audit_event(
                ctx.vk_id.as_str(),
                &ctx.caller_plugin_id,
                op_name,
                "kernel_data",
                None,
                None,
                error.code.as_str(),
                &error.message,
            );
            return KernelDataResponse::failure(request.request_id, error);
        }
        let record = match self.vk_record(&ctx.vk_id) {
            Some(record) => record,
            None => {
                let _ = self.audit_event(
                    ctx.vk_id.as_str(),
                    &ctx.caller_plugin_id,
                    op_label(&request.op),
                    "kernel_data",
                    None,
                    None,
                    "DATA_ACCESS_DENIED",
                    "v-kernel context is not registered",
                );
                return failure(
                    request.request_id,
                    DataErrorCode::AccessDenied,
                    "v-kernel context is not registered",
                );
            }
        };
        let store_uid = record.store_binding.store_uid.clone();
        let mut info = AuditInfo {
            op: op_label(&request.op),
            object: "kernel_data".to_string(),
            store_uid: None,
            physical_table: None,
        };
        let result = self.execute_op(ctx, &store_uid, request.op, &mut info);
        match result {
            Ok(payload) => {
                if let Ok(mut degraded) = self.degraded.lock() {
                    degraded.remove(ctx.vk_id.as_str());
                }
                let mut response = KernelDataResponse::success(request.request_id);
                response.payload = payload;
                let detail = extra_detail.unwrap_or("");
                let _ = self.audit_event(
                    ctx.vk_id.as_str(),
                    &ctx.caller_plugin_id,
                    info.op,
                    &info.object,
                    info.store_uid.as_deref(),
                    info.physical_table.as_deref(),
                    "ok",
                    detail,
                );
                response
            }
            Err(error) => {
                let mut detail = error.message.clone();
                if let Some(extra) = extra_detail {
                    detail.push_str("; ");
                    detail.push_str(extra);
                }
                let _ = self.audit_event(
                    ctx.vk_id.as_str(),
                    &ctx.caller_plugin_id,
                    info.op,
                    &info.object,
                    info.store_uid.as_deref(),
                    info.physical_table.as_deref(),
                    error.code.as_str(),
                    &detail,
                );
                KernelDataResponse::failure(request.request_id, error)
            }
        }
    }

    fn execute_op(
        &self,
        ctx: &KernelCallContext,
        vk_store_uid: &str,
        op: KernelDataOp,
        info: &mut AuditInfo,
    ) -> Result<Option<Vec<u8>>, DataError> {
        let active_tx = self.active_tx_for(ctx);
        if let Some(tx) = &active_tx {
            if tx.store_uid != vk_store_uid {
                return Err(DataError::new(
                    DataErrorCode::AccessDenied,
                    "transaction binding does not belong to this v-kernel store",
                ));
            }
        }
        let has_tx = active_tx.is_some();
        match op {
            KernelDataOp::TxBegin => {
                info.object = "tx:begin".into();
                if has_tx {
                    return Err(DataError::new(
                        DataErrorCode::TxConflict,
                        "a transaction is already active for this caller",
                    ));
                }
                let tx_id = self
                    .stores
                    .begin_tx(vk_store_uid)
                    .map_err(|error| self.map_store_error(ctx, error))?;
                self.active_txs
                    .lock()
                    .map_err(|_| {
                        DataError::new(DataErrorCode::Engine, "transaction lock poisoned")
                    })?
                    .insert(
                        tx_key(&ctx.vk_id, &ctx.caller_plugin_id),
                        ActiveTxBinding {
                            tx_id,
                            store_uid: vk_store_uid.to_string(),
                        },
                    );
                info.store_uid = Some(vk_store_uid.to_string());
                bincode_payload(&tx_id)
            }
            KernelDataOp::TxCommit { tx_id } => {
                info.object = format!("tx:{tx_id}");
                let binding = self.active_tx_for(ctx).ok_or_else(|| {
                    DataError::new(DataErrorCode::TxConflict, "no active transaction")
                })?;
                if binding.tx_id != tx_id {
                    return Err(DataError::new(
                        DataErrorCode::TxConflict,
                        "transaction id does not match the active transaction",
                    ));
                }
                info.store_uid = Some(vk_store_uid.to_string());
                let outcome = self.stores.commit_tx(vk_store_uid, tx_id);
                self.active_txs
                    .lock()
                    .map_err(|_| {
                        DataError::new(DataErrorCode::Engine, "transaction lock poisoned")
                    })?
                    .remove(&tx_key(&ctx.vk_id, &ctx.caller_plugin_id));
                outcome.map_err(|error| self.map_store_error(ctx, error))?;
                bincode_payload(&true)
            }
            KernelDataOp::TxAbort { tx_id } => {
                info.object = format!("tx:{tx_id}");
                let binding = self.active_tx_for(ctx).ok_or_else(|| {
                    DataError::new(DataErrorCode::TxConflict, "no active transaction")
                })?;
                if binding.tx_id != tx_id {
                    return Err(DataError::new(
                        DataErrorCode::TxConflict,
                        "transaction id does not match the active transaction",
                    ));
                }
                info.store_uid = Some(vk_store_uid.to_string());
                let outcome = self.stores.abort_tx(vk_store_uid, tx_id);
                self.active_txs
                    .lock()
                    .map_err(|_| {
                        DataError::new(DataErrorCode::Engine, "transaction lock poisoned")
                    })?
                    .remove(&tx_key(&ctx.vk_id, &ctx.caller_plugin_id));
                outcome.map_err(|error| self.map_store_error(ctx, error))?;
                bincode_payload(&true)
            }
            KernelDataOp::TablePut {
                namespace,
                table,
                key,
                schema_version,
                value,
            } => {
                let namespace = normalize_namespace(namespace.as_deref().unwrap_or(""));
                info.object = format!("table:{namespace}/{table}");
                let binding = self.lookup_table(ctx, vk_store_uid, &namespace, &table, info)?;
                if schema_version != binding.schema_version {
                    return Err(DataError::new(
                        DataErrorCode::SchemaMismatch,
                        format!(
                            "schema version mismatch for logical table {namespace}/{table}: expected {}, got {schema_version}",
                            binding.schema_version
                        ),
                    ));
                }
                if let Some(tx) = &active_tx {
                    self.stores
                        .tx_put(
                            &binding.store_uid,
                            tx.tx_id,
                            &binding.physical_table,
                            &key,
                            &value,
                        )
                        .map_err(|error| self.map_store_error(ctx, error))?;
                } else {
                    self.stores
                        .put(&binding.store_uid, &binding.physical_table, &key, &value)
                        .map_err(|error| self.map_store_error(ctx, error))?;
                }
                Ok(None)
            }
            KernelDataOp::TableGet {
                namespace,
                table,
                key,
            } => {
                let namespace = normalize_namespace(namespace.as_deref().unwrap_or(""));
                info.object = format!("table:{namespace}/{table}");
                let binding = self.lookup_table(ctx, vk_store_uid, &namespace, &table, info)?;
                let value = if let Some(tx) = &active_tx {
                    self.stores
                        .tx_get(&binding.store_uid, tx.tx_id, &binding.physical_table, &key)
                        .map_err(|error| self.map_store_error(ctx, error))?
                } else {
                    self.stores
                        .get(&binding.store_uid, &binding.physical_table, &key)
                        .map_err(|error| self.map_store_error(ctx, error))?
                };
                match value {
                    Some(value) => Ok(Some(value)),
                    None => Err(DataError::new(
                        DataErrorCode::NotFound,
                        "data key not found",
                    )),
                }
            }
            KernelDataOp::TableDelete {
                namespace,
                table,
                key,
            } => {
                let namespace = normalize_namespace(namespace.as_deref().unwrap_or(""));
                info.object = format!("table:{namespace}/{table}");
                let binding = self.lookup_table(ctx, vk_store_uid, &namespace, &table, info)?;
                let deleted = if let Some(tx) = &active_tx {
                    self.stores
                        .tx_delete(&binding.store_uid, tx.tx_id, &binding.physical_table, &key)
                        .map_err(|error| self.map_store_error(ctx, error))?
                } else {
                    self.stores
                        .delete(&binding.store_uid, &binding.physical_table, &key)
                        .map_err(|error| self.map_store_error(ctx, error))?
                };
                bincode_payload(&deleted)
            }
            KernelDataOp::TableList {
                namespace,
                table,
                prefix,
                limit,
            } => {
                let namespace = normalize_namespace(namespace.as_deref().unwrap_or(""));
                info.object = format!("table:{namespace}/{table}");
                let binding = self.lookup_table(ctx, vk_store_uid, &namespace, &table, info)?;
                let keys = if let Some(tx) = &active_tx {
                    self.stores
                        .tx_list(
                            &binding.store_uid,
                            tx.tx_id,
                            &binding.physical_table,
                            &prefix,
                            limit,
                        )
                        .map_err(|error| self.map_store_error(ctx, error))?
                } else {
                    self.stores
                        .list(&binding.store_uid, &binding.physical_table, &prefix, limit)
                        .map_err(|error| self.map_store_error(ctx, error))?
                };
                bincode_payload(&keys)
            }
            KernelDataOp::PathPut { path, key, payload } => {
                let normalized = normalize_operation_path(&path, ctx)?;
                info.object = format!("path:{normalized}");
                if key.len() > 1024 {
                    return Err(DataError::new(
                        DataErrorCode::LimitExceeded,
                        "path key exceeds limit",
                    ));
                }
                if has_tx {
                    let binding = self
                        .lookup_path(ctx, vk_store_uid, &normalized, info)
                        .ok_or_else(|| {
                            DataError::new(
                                DataErrorCode::TxConflict,
                                "cannot allocate a new logical path during a transaction",
                            )
                        })?;
                    let tx = active_tx.as_ref().unwrap();
                    self.stores
                        .tx_put(
                            &binding.store_uid,
                            tx.tx_id,
                            &binding.physical_table,
                            key.as_bytes(),
                            &payload,
                        )
                        .map_err(|error| self.map_store_error(ctx, error))?;
                    return Ok(None);
                }
                let binding =
                    self.resolve_or_allocate_path(ctx, vk_store_uid, &normalized, info)?;
                self.stores
                    .put(
                        &binding.store_uid,
                        &binding.physical_table,
                        key.as_bytes(),
                        &payload,
                    )
                    .map_err(|error| self.map_store_error(ctx, error))?;
                Ok(None)
            }
            KernelDataOp::PathGet { path, key } => {
                let normalized = normalize_operation_path(&path, ctx)?;
                info.object = format!("path:{normalized}");
                let binding = match self.lookup_path(ctx, vk_store_uid, &normalized, info) {
                    Some(binding) => binding,
                    None => {
                        return Err(DataError::new(
                            DataErrorCode::NotFound,
                            "data key not found",
                        ))
                    }
                };
                let value = if let Some(tx) = &active_tx {
                    self.stores.tx_get(
                        &binding.store_uid,
                        tx.tx_id,
                        &binding.physical_table,
                        key.as_bytes(),
                    )
                } else {
                    self.stores
                        .get(&binding.store_uid, &binding.physical_table, key.as_bytes())
                }
                .map_err(|error| self.map_store_error(ctx, error))?;
                match value {
                    Some(value) => Ok(Some(value)),
                    None => Err(DataError::new(
                        DataErrorCode::NotFound,
                        "data key not found",
                    )),
                }
            }
            KernelDataOp::PathDelete { path, key } => {
                let normalized = normalize_operation_path(&path, ctx)?;
                info.object = format!("path:{normalized}");
                let binding = match self.lookup_path(ctx, vk_store_uid, &normalized, info) {
                    Some(binding) => binding,
                    None => return bincode_payload(&false),
                };
                let deleted = if let Some(tx) = &active_tx {
                    self.stores.tx_delete(
                        &binding.store_uid,
                        tx.tx_id,
                        &binding.physical_table,
                        key.as_bytes(),
                    )
                } else {
                    self.stores
                        .delete(&binding.store_uid, &binding.physical_table, key.as_bytes())
                }
                .map_err(|error| self.map_store_error(ctx, error))?;
                bincode_payload(&deleted)
            }
            KernelDataOp::PathList { path, prefix } => {
                let normalized = normalize_operation_path(&path, ctx)?;
                info.object = format!("path:{normalized}");
                let binding = match self.lookup_path(ctx, vk_store_uid, &normalized, info) {
                    Some(binding) => binding,
                    None => return bincode_payload(&Vec::<String>::new()),
                };
                let keys = if let Some(tx) = &active_tx {
                    self.stores.tx_list(
                        &binding.store_uid,
                        tx.tx_id,
                        &binding.physical_table,
                        prefix.as_bytes(),
                        0,
                    )
                } else {
                    self.stores.list(
                        &binding.store_uid,
                        &binding.physical_table,
                        prefix.as_bytes(),
                        0,
                    )
                }
                .map_err(|error| self.map_store_error(ctx, error))?;
                let strings: Vec<String> = keys
                    .into_iter()
                    .map(|key| String::from_utf8_lossy(&key).into_owned())
                    .collect();
                bincode_payload(&strings)
            }
            KernelDataOp::StateGet { key } => {
                info.object = format!("state:{}", ctx.caller_plugin_id);
                let binding = self.internal_table(ctx, vk_store_uid, STATE_TABLE, info)?;
                let full_key = state_full_key(&ctx.caller_plugin_id, &key)?;
                let value = if let Some(tx) = &active_tx {
                    self.stores.tx_get(
                        &binding.store_uid,
                        tx.tx_id,
                        &binding.physical_table,
                        &full_key,
                    )
                } else {
                    self.stores
                        .get(&binding.store_uid, &binding.physical_table, &full_key)
                }
                .map_err(|error| self.map_store_error(ctx, error))?;
                match value {
                    Some(value) => Ok(Some(value)),
                    None => Err(DataError::new(
                        DataErrorCode::NotFound,
                        "data key not found",
                    )),
                }
            }
            KernelDataOp::StateSet { key, value } => {
                info.object = format!("state:{}", ctx.caller_plugin_id);
                let binding = self.internal_table(ctx, vk_store_uid, STATE_TABLE, info)?;
                let full_key = state_full_key(&ctx.caller_plugin_id, &key)?;
                if let Some(tx) = &active_tx {
                    self.stores
                        .tx_put(
                            &binding.store_uid,
                            tx.tx_id,
                            &binding.physical_table,
                            &full_key,
                            &value,
                        )
                        .map_err(|error| self.map_store_error(ctx, error))?;
                } else {
                    self.stores
                        .put(
                            &binding.store_uid,
                            &binding.physical_table,
                            &full_key,
                            &value,
                        )
                        .map_err(|error| self.map_store_error(ctx, error))?;
                }
                Ok(None)
            }
            KernelDataOp::StateDelete { key } => {
                info.object = format!("state:{}", ctx.caller_plugin_id);
                let binding = self.internal_table(ctx, vk_store_uid, STATE_TABLE, info)?;
                let full_key = state_full_key(&ctx.caller_plugin_id, &key)?;
                let deleted = if let Some(tx) = &active_tx {
                    self.stores.tx_delete(
                        &binding.store_uid,
                        tx.tx_id,
                        &binding.physical_table,
                        &full_key,
                    )
                } else {
                    self.stores
                        .delete(&binding.store_uid, &binding.physical_table, &full_key)
                }
                .map_err(|error| self.map_store_error(ctx, error))?;
                bincode_payload(&deleted)
            }
            KernelDataOp::StateList { prefix } => {
                info.object = format!("state:{}", ctx.caller_plugin_id);
                let binding = self.internal_table(ctx, vk_store_uid, STATE_TABLE, info)?;
                let full_prefix = state_prefix(&ctx.caller_plugin_id, &prefix);
                let keys = if let Some(tx) = &active_tx {
                    self.stores.tx_list(
                        &binding.store_uid,
                        tx.tx_id,
                        &binding.physical_table,
                        &full_prefix,
                        0,
                    )
                } else {
                    self.stores
                        .list(&binding.store_uid, &binding.physical_table, &full_prefix, 0)
                }
                .map_err(|error| self.map_store_error(ctx, error))?;
                let base = state_prefix(&ctx.caller_plugin_id, &[]);
                let logical: Vec<Vec<u8>> = keys
                    .into_iter()
                    .map(|key| key.get(base.len()..).unwrap_or(&[]).to_vec())
                    .collect();
                bincode_payload(&logical)
            }
            KernelDataOp::ConfigGet => {
                info.object = format!("config:{}", ctx.caller_plugin_id);
                let binding = self.internal_table(ctx, vk_store_uid, CONFIG_TABLE, info)?;
                let value = if let Some(tx) = &active_tx {
                    self.stores.tx_get(
                        &binding.store_uid,
                        tx.tx_id,
                        &binding.physical_table,
                        ctx.caller_plugin_id.as_bytes(),
                    )
                } else {
                    self.stores.get(
                        &binding.store_uid,
                        &binding.physical_table,
                        ctx.caller_plugin_id.as_bytes(),
                    )
                }
                .map_err(|error| self.map_store_error(ctx, error))?;
                match value {
                    Some(value) => Ok(Some(value)),
                    None => Err(DataError::new(
                        DataErrorCode::NotFound,
                        "data key not found",
                    )),
                }
            }
            KernelDataOp::ConfigSet { value } => {
                info.object = format!("config:{}", ctx.caller_plugin_id);
                if ctx.origin == CallOrigin::HostApi {
                    return Err(DataError::new(
                        DataErrorCode::AccessDenied,
                        "plugin configuration is managed by the kernel",
                    ));
                }
                let binding = self.internal_table(ctx, vk_store_uid, CONFIG_TABLE, info)?;
                if let Some(tx) = &active_tx {
                    self.stores
                        .tx_put(
                            &binding.store_uid,
                            tx.tx_id,
                            &binding.physical_table,
                            ctx.caller_plugin_id.as_bytes(),
                            &value,
                        )
                        .map_err(|error| self.map_store_error(ctx, error))?;
                } else {
                    self.stores
                        .put(
                            &binding.store_uid,
                            &binding.physical_table,
                            ctx.caller_plugin_id.as_bytes(),
                            &value,
                        )
                        .map_err(|error| self.map_store_error(ctx, error))?;
                }
                Ok(None)
            }
            KernelDataOp::ConfigDelete => {
                info.object = format!("config:{}", ctx.caller_plugin_id);
                if ctx.origin == CallOrigin::HostApi {
                    return Err(DataError::new(
                        DataErrorCode::AccessDenied,
                        "plugin configuration is managed by the kernel",
                    ));
                }
                let binding = self.internal_table(ctx, vk_store_uid, CONFIG_TABLE, info)?;
                let deleted = if let Some(tx) = &active_tx {
                    self.stores.tx_delete(
                        &binding.store_uid,
                        tx.tx_id,
                        &binding.physical_table,
                        ctx.caller_plugin_id.as_bytes(),
                    )
                } else {
                    self.stores.delete(
                        &binding.store_uid,
                        &binding.physical_table,
                        ctx.caller_plugin_id.as_bytes(),
                    )
                }
                .map_err(|error| self.map_store_error(ctx, error))?;
                bincode_payload(&deleted)
            }
            KernelDataOp::SchemaDeclare {
                namespace,
                table,
                schema_version,
                columns,
            } => {
                let namespace = normalize_namespace(namespace.as_deref().unwrap_or(""));
                info.object = format!("schema:{namespace}/{table}");
                if has_tx {
                    return Err(DataError::new(
                        DataErrorCode::TxConflict,
                        "schema changes are not allowed inside a transaction",
                    ));
                }
                validate_user_namespace_and_table(&namespace, &table)?;
                validate_columns(&columns)?;
                if schema_version == 0 {
                    return Err(DataError::new(
                        DataErrorCode::Validation,
                        "schema_version must be >= 1",
                    ));
                }
                let mut mapping = self
                    .mapping
                    .lock()
                    .map_err(|_| DataError::new(DataErrorCode::Engine, "mapping lock poisoned"))?;
                if let Some(existing) = mapping.find_table(&ctx.vk_id, &namespace, &table) {
                    info.store_uid = Some(existing.store_uid.clone());
                    info.physical_table = Some(existing.physical_table.clone());
                    if existing.schema_version != schema_version {
                        return Err(DataError::new(
                            DataErrorCode::SchemaMismatch,
                            format!(
                                "logical table {namespace}/{table} is already at schema version {}; use schema.migrate",
                                existing.schema_version
                            ),
                        ));
                    }
                    return Ok(None);
                }
                let store_binding = mapping
                    .store_binding(ctx.vk_id.as_str())
                    .map(|binding| binding.store_uid.clone())
                    .ok_or_else(|| {
                        DataError::new(DataErrorCode::Engine, "v-kernel store is not mapped")
                    })?;
                if store_binding != vk_store_uid {
                    return Err(DataError::new(
                        DataErrorCode::AccessDenied,
                        "v-kernel store binding mismatch",
                    ));
                }
                let physical_table = mapping.allocate_physical_table();
                let mut next = mapping.clone();
                next.logical_table_bindings.push(TableBinding {
                    vk_id: ctx.vk_id.as_str().to_string(),
                    namespace: namespace.clone(),
                    logical_table: table.clone(),
                    store_uid: vk_store_uid.to_string(),
                    physical_table: physical_table.clone(),
                    schema_version,
                    columns: columns.clone(),
                });
                self.stores
                    .create_table(
                        vk_store_uid,
                        &physical_table,
                        store_schema(schema_version, &columns),
                    )
                    .map_err(|error| self.map_store_error(ctx, error))?;
                if let Err(error) = next.save(&self.profile.mapping_file()) {
                    let _ = self.stores.drop_table(vk_store_uid, &physical_table);
                    return Err(DataError::new(DataErrorCode::Engine, error.to_string()));
                }
                *mapping = next;
                info.store_uid = Some(vk_store_uid.to_string());
                info.physical_table = Some(physical_table);
                Ok(None)
            }
            KernelDataOp::SchemaMigrate {
                namespace,
                table,
                from_version,
                to_version,
            } => {
                let namespace = normalize_namespace(namespace.as_deref().unwrap_or(""));
                info.object = format!("schema:{namespace}/{table}");
                if has_tx {
                    return Err(DataError::new(
                        DataErrorCode::TxConflict,
                        "schema changes are not allowed inside a transaction",
                    ));
                }
                validate_user_namespace_and_table(&namespace, &table)?;
                let mut mapping = self
                    .mapping
                    .lock()
                    .map_err(|_| DataError::new(DataErrorCode::Engine, "mapping lock poisoned"))?;
                let existing = mapping
                    .find_table(&ctx.vk_id, &namespace, &table)
                    .ok_or_else(|| {
                        DataError::new(
                            DataErrorCode::TableNotMapped,
                            format!("logical table {namespace}/{table} is not mapped"),
                        )
                    })?;
                info.store_uid = Some(existing.store_uid.clone());
                info.physical_table = Some(existing.physical_table.clone());
                if existing.schema_version != from_version {
                    return Err(DataError::new(
                        DataErrorCode::SchemaMismatch,
                        format!(
                            "logical table {namespace}/{table} is at schema version {}, not {from_version}",
                            existing.schema_version
                        ),
                    ));
                }
                if to_version < from_version {
                    return Err(DataError::new(
                        DataErrorCode::SchemaMismatch,
                        "schema downgrade is refused",
                    ));
                }
                if to_version == from_version {
                    return Ok(None);
                }
                let hook = self.migrations.lock().ok().and_then(|registry| {
                    registry.get(&namespace, &table, from_version, to_version)
                });
                let old_store_schema = self
                    .stores
                    .table_schema(&existing.store_uid, &existing.physical_table)
                    .map_err(|error| self.map_store_error(ctx, error))?;
                if old_store_schema.version != from_version {
                    return Err(DataError::new(
                        DataErrorCode::SchemaMismatch,
                        format!(
                            "physical schema version {} disagrees with mapping version {from_version}",
                            old_store_schema.version
                        ),
                    ));
                }
                let old_rows = self
                    .stores
                    .list_rows(&existing.store_uid, &existing.physical_table)
                    .map_err(|error| self.map_store_error(ctx, error))?;
                let mut transform =
                    |key: &[u8], value: &[u8]| -> Result<Option<(Vec<u8>, Vec<u8>)>, String> {
                        match &hook {
                            Some(hook) => hook(key, value),
                            None => Ok(Some((key.to_vec(), value.to_vec()))),
                        }
                    };
                self.stores
                    .migrate_table(
                        &existing.store_uid,
                        &existing.physical_table,
                        from_version,
                        to_version,
                        &mut transform,
                    )
                    .map_err(|error| self.map_store_error(ctx, error))?;
                let mut next = mapping.clone();
                if let Some(binding) = next.find_table_mut(ctx.vk_id.as_str(), &namespace, &table) {
                    binding.schema_version = to_version;
                }
                if let Err(error) = next.save(&self.profile.mapping_file()) {
                    // Restore the physical table to the pre-migration schema and rows.
                    let _ = self.stores.replace_table(
                        &existing.store_uid,
                        &existing.physical_table,
                        old_store_schema,
                        old_rows,
                    );
                    return Err(DataError::new(
                        DataErrorCode::Engine,
                        format!("schema migration mapping update failed: {error}"),
                    ));
                }
                *mapping = next;
                Ok(None)
            }
            KernelDataOp::BlobPut { key, bytes } => {
                info.object = format!("blob:{key}");
                validate_blob_key(&key)?;
                let blob_uid = self.resolve_or_allocate_blob(ctx, &key, info)?;
                self.stores
                    .blob_put(&blob_uid, &bytes)
                    .map_err(|error| self.map_store_error(ctx, error))?;
                Ok(None)
            }
            KernelDataOp::BlobGet { key } => {
                info.object = format!("blob:{key}");
                validate_blob_key(&key)?;
                let blob_uid = self
                    .lookup_blob(ctx, &key, info)
                    .ok_or_else(|| DataError::new(DataErrorCode::NotFound, "blob not found"))?;
                let bytes = self
                    .stores
                    .blob_get(&blob_uid)
                    .map_err(|error| self.map_store_error(ctx, error))?;
                match bytes {
                    Some(bytes) => Ok(Some(bytes)),
                    None => Err(DataError::new(DataErrorCode::NotFound, "blob not found")),
                }
            }
            KernelDataOp::BlobDelete { key } => {
                info.object = format!("blob:{key}");
                validate_blob_key(&key)?;
                let Some(blob_uid) = self.lookup_blob(ctx, &key, info) else {
                    return bincode_payload(&false);
                };
                let deleted = self
                    .stores
                    .blob_delete(&blob_uid)
                    .map_err(|error| self.map_store_error(ctx, error))?;
                bincode_payload(&deleted)
            }
            KernelDataOp::CheckPermission { .. } => {
                info.object = "permission.check".into();
                Err(DataError::new(
                    DataErrorCode::AccessDenied,
                    "permission introspection requires host capability query context",
                ))
            }
        }
    }

    fn lookup_table(
        &self,
        ctx: &KernelCallContext,
        vk_store_uid: &str,
        namespace: &str,
        table: &str,
        info: &mut AuditInfo,
    ) -> Result<TableBinding, DataError> {
        if namespace == INTERNAL_NAMESPACE {
            return Err(DataError::new(
                DataErrorCode::AccessDenied,
                "kernel-internal namespace is not accessible",
            ));
        }
        let mapping = self
            .mapping
            .lock()
            .map_err(|_| DataError::new(DataErrorCode::Engine, "mapping lock poisoned"))?;
        let binding = mapping
            .find_table(&ctx.vk_id, namespace, table)
            .ok_or_else(|| {
                DataError::new(
                    DataErrorCode::TableNotMapped,
                    format!("logical table {namespace}/{table} is not mapped"),
                )
            })?;
        if binding.store_uid != vk_store_uid {
            return Err(DataError::new(
                DataErrorCode::AccessDenied,
                "logical table binding does not belong to this v-kernel",
            ));
        }
        info.store_uid = Some(binding.store_uid.clone());
        info.physical_table = Some(binding.physical_table.clone());
        Ok(binding)
    }

    fn internal_table(
        &self,
        ctx: &KernelCallContext,
        vk_store_uid: &str,
        table: &str,
        info: &mut AuditInfo,
    ) -> Result<TableBinding, DataError> {
        let mapping = self
            .mapping
            .lock()
            .map_err(|_| DataError::new(DataErrorCode::Engine, "mapping lock poisoned"))?;
        let binding = mapping
            .find_table(&ctx.vk_id, INTERNAL_NAMESPACE, table)
            .ok_or_else(|| DataError::new(DataErrorCode::Engine, "internal table is not mapped"))?;
        if binding.store_uid != vk_store_uid {
            return Err(DataError::new(
                DataErrorCode::AccessDenied,
                "internal table binding mismatch",
            ));
        }
        info.store_uid = Some(binding.store_uid.clone());
        info.physical_table = Some(binding.physical_table.clone());
        Ok(binding)
    }

    fn lookup_path(
        &self,
        ctx: &KernelCallContext,
        vk_store_uid: &str,
        normalized: &str,
        info: &mut AuditInfo,
    ) -> Option<super::mapping::PathBinding> {
        let mapping = self.mapping.lock().ok()?;
        let binding = mapping.find_path(&ctx.vk_id, normalized)?;
        if binding.store_uid != vk_store_uid {
            return None;
        }
        info.store_uid = Some(binding.store_uid.clone());
        info.physical_table = Some(binding.physical_table.clone());
        Some(binding)
    }

    fn resolve_or_allocate_path(
        &self,
        ctx: &KernelCallContext,
        vk_store_uid: &str,
        normalized: &str,
        info: &mut AuditInfo,
    ) -> Result<super::mapping::PathBinding, DataError> {
        if let Some(binding) = self.lookup_path(ctx, vk_store_uid, normalized, info) {
            return Ok(binding);
        }
        let mut mapping = self
            .mapping
            .lock()
            .map_err(|_| DataError::new(DataErrorCode::Engine, "mapping lock poisoned"))?;
        if let Some(binding) = mapping.find_path(&ctx.vk_id, normalized) {
            info.store_uid = Some(binding.store_uid.clone());
            info.physical_table = Some(binding.physical_table.clone());
            return Ok(binding);
        }
        let store_binding = mapping
            .store_binding(ctx.vk_id.as_str())
            .map(|binding| binding.store_uid.clone())
            .ok_or_else(|| DataError::new(DataErrorCode::Engine, "v-kernel store is not mapped"))?;
        if store_binding != vk_store_uid {
            return Err(DataError::new(
                DataErrorCode::AccessDenied,
                "path binding mismatch",
            ));
        }
        let physical_table = mapping.allocate_physical_table();
        let namespace = mapping.allocate_path_namespace();
        let binding = super::mapping::PathBinding {
            vk_id: ctx.vk_id.as_str().to_string(),
            path_prefix: normalized.to_string(),
            namespace,
            store_uid: vk_store_uid.to_string(),
            physical_table: physical_table.clone(),
        };
        let mut next = mapping.clone();
        next.path_namespaces.push(binding.clone());
        self.stores
            .create_table(
                vk_store_uid,
                &physical_table,
                clevis_store::TableSchema {
                    version: 1,
                    columns: Vec::new(),
                },
            )
            .map_err(|error| self.map_store_error(ctx, error))?;
        if let Err(error) = next.save(&self.profile.mapping_file()) {
            let _ = self.stores.drop_table(vk_store_uid, &physical_table);
            return Err(DataError::new(DataErrorCode::Engine, error.to_string()));
        }
        *mapping = next;
        info.store_uid = Some(vk_store_uid.to_string());
        info.physical_table = Some(physical_table);
        Ok(binding)
    }

    fn lookup_blob(
        &self,
        ctx: &KernelCallContext,
        key: &str,
        info: &mut AuditInfo,
    ) -> Option<String> {
        let mapping = self.mapping.lock().ok()?;
        let binding = mapping.find_blob(&ctx.vk_id, key)?;
        info.physical_table = Some(binding.blob_uid.clone());
        Some(binding.blob_uid)
    }

    fn resolve_or_allocate_blob(
        &self,
        ctx: &KernelCallContext,
        key: &str,
        info: &mut AuditInfo,
    ) -> Result<String, DataError> {
        if let Some(blob_uid) = self.lookup_blob(ctx, key, info) {
            return Ok(blob_uid);
        }
        let mut mapping = self
            .mapping
            .lock()
            .map_err(|_| DataError::new(DataErrorCode::Engine, "mapping lock poisoned"))?;
        if let Some(binding) = mapping.find_blob(&ctx.vk_id, key) {
            info.physical_table = Some(binding.blob_uid.clone());
            return Ok(binding.blob_uid);
        }
        let blob_uid = mapping.allocate_blob();
        let mut next = mapping.clone();
        next.blob_bindings.push(super::mapping::BlobBinding {
            vk_id: ctx.vk_id.as_str().to_string(),
            key: key.to_string(),
            blob_uid: blob_uid.clone(),
        });
        next.save(&self.profile.mapping_file())
            .map_err(|error| DataError::new(DataErrorCode::Engine, error.to_string()))?;
        *mapping = next;
        info.physical_table = Some(blob_uid.clone());
        Ok(blob_uid)
    }
}

fn normalize_operation_path(path: &str, ctx: &KernelCallContext) -> Result<String, DataError> {
    let normalized = normalize_path(path).ok_or_else(|| {
        DataError::new(
            DataErrorCode::Validation,
            format!("invalid logical path: {path}"),
        )
    })?;
    if let Some(mount) = &ctx.mount {
        let normalized_mount = normalize_path(mount).ok_or_else(|| {
            DataError::new(DataErrorCode::AccessDenied, "caller mount is not valid")
        })?;
        if !is_path_within(&normalized_mount, &normalized) {
            return Err(DataError::new(
                DataErrorCode::AccessDenied,
                "logical path is outside the caller mount",
            ));
        }
    } else if ctx.origin == CallOrigin::HostApi
        && !TRUSTED_DATA_CALLERS.contains(&ctx.caller_plugin_id.as_str())
    {
        return Err(DataError::new(
            DataErrorCode::AccessDenied,
            "caller has no mounted path",
        ));
    }
    Ok(normalized)
}

fn state_prefix(plugin_id: &str, suffix: &[u8]) -> Vec<u8> {
    let mut key = Vec::with_capacity(plugin_id.len() + 1 + suffix.len());
    key.extend_from_slice(plugin_id.as_bytes());
    key.push(0);
    key.extend_from_slice(suffix);
    key
}

fn state_full_key(plugin_id: &str, key: &[u8]) -> Result<Vec<u8>, DataError> {
    if key.is_empty() {
        return Err(DataError::new(
            DataErrorCode::Validation,
            "state key must not be empty",
        ));
    }
    Ok(state_prefix(plugin_id, key))
}

fn validate_user_namespace_and_table(namespace: &str, table: &str) -> Result<(), DataError> {
    if namespace == INTERNAL_NAMESPACE || namespace.starts_with('_') {
        return Err(DataError::new(
            DataErrorCode::Validation,
            "namespace is reserved",
        ));
    }
    if namespace.len() > 128 || namespace.contains('/') || namespace.contains('\0') {
        return Err(DataError::new(
            DataErrorCode::Validation,
            "invalid logical namespace",
        ));
    }
    if table.is_empty()
        || table.len() > 128
        || table.starts_with('_')
        || !table
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        return Err(DataError::new(
            DataErrorCode::Validation,
            "invalid logical table name",
        ));
    }
    Ok(())
}

fn validate_columns(columns: &[ColumnSpec]) -> Result<(), DataError> {
    let mut seen = std::collections::BTreeSet::new();
    for column in columns {
        if column.name.is_empty()
            || column.name.len() > 128
            || !column
                .name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err(DataError::new(
                DataErrorCode::Validation,
                "invalid logical column name",
            ));
        }
        if column.logical_type.is_empty()
            || column.logical_type.len() > 64
            || !column.logical_type.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(byte, b'_' | b'-' | b'(' | b')' | b',' | b' ')
            })
            || column.logical_type.contains(';')
            || column.logical_type.contains('"')
            || column.logical_type.contains('\'')
        {
            return Err(DataError::new(
                DataErrorCode::Validation,
                "invalid logical column type",
            ));
        }
        if !seen.insert(column.name.clone()) {
            return Err(DataError::new(
                DataErrorCode::Validation,
                "duplicate logical column name",
            ));
        }
    }
    Ok(())
}

fn validate_blob_key(key: &str) -> Result<(), DataError> {
    if key.is_empty() || key.len() > 256 || key.contains('\0') {
        return Err(DataError::new(
            DataErrorCode::Validation,
            "invalid blob key",
        ));
    }
    Ok(())
}

fn op_label(op: &KernelDataOp) -> &'static str {
    match op {
        KernelDataOp::TablePut { .. } => "table.put",
        KernelDataOp::TableGet { .. } => "table.get",
        KernelDataOp::TableDelete { .. } => "table.delete",
        KernelDataOp::TableList { .. } => "table.list",
        KernelDataOp::PathPut { .. } => "path.put",
        KernelDataOp::PathGet { .. } => "path.get",
        KernelDataOp::PathDelete { .. } => "path.delete",
        KernelDataOp::PathList { .. } => "path.list",
        KernelDataOp::StateGet { .. } => "state.get",
        KernelDataOp::StateSet { .. } => "state.set",
        KernelDataOp::StateDelete { .. } => "state.delete",
        KernelDataOp::StateList { .. } => "state.list",
        KernelDataOp::ConfigGet => "config.get",
        KernelDataOp::ConfigSet { .. } => "config.set",
        KernelDataOp::ConfigDelete => "config.delete",
        KernelDataOp::SchemaDeclare { .. } => "schema.declare",
        KernelDataOp::SchemaMigrate { .. } => "schema.migrate",
        KernelDataOp::TxBegin => "tx.begin",
        KernelDataOp::TxCommit { .. } => "tx.commit",
        KernelDataOp::TxAbort { .. } => "tx.abort",
        KernelDataOp::BlobPut { .. } => "blob.put",
        KernelDataOp::BlobGet { .. } => "blob.get",
        KernelDataOp::BlobDelete { .. } => "blob.delete",
        KernelDataOp::CheckPermission { .. } => "permission.check",
    }
}
