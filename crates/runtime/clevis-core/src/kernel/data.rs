use clevis_kernel_api::{
    ColumnSpec, DataError, DataErrorCode, KernelDataOp, KernelDataRequest, KernelDataResponse,
    VKernelId,
};
use clevis_manifest::{is_path_within, normalize_path};

use super::context::{CallOrigin, KernelCallContext};
use super::mapping::TableBinding;
use super::{normalize_namespace, KernelCore};
use crate::CoreError;

const INTERNAL_NAMESPACE: &str = "kernel";
const STATE_TABLE: &str = "_state";
const CONFIG_TABLE: &str = "_config";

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

impl KernelCore {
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
        match op {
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
                self.stores
                    .put(&binding.store_uid, &binding.physical_table, &key, &value)
                    .map_err(|_| engine_error())?;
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
                match self
                    .stores
                    .get(&binding.store_uid, &binding.physical_table, &key)
                    .map_err(|_| engine_error())?
                {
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
                let deleted = self
                    .stores
                    .delete(&binding.store_uid, &binding.physical_table, &key)
                    .map_err(|_| engine_error())?;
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
                let keys = self
                    .stores
                    .list(&binding.store_uid, &binding.physical_table, &prefix, limit)
                    .map_err(|_| engine_error())?;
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
                let binding =
                    self.resolve_or_allocate_path(ctx, vk_store_uid, &normalized, info)?;
                self.stores
                    .put(
                        &binding.store_uid,
                        &binding.physical_table,
                        key.as_bytes(),
                        &payload,
                    )
                    .map_err(|_| engine_error())?;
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
                match self
                    .stores
                    .get(&binding.store_uid, &binding.physical_table, key.as_bytes())
                    .map_err(|_| engine_error())?
                {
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
                let deleted = self
                    .stores
                    .delete(&binding.store_uid, &binding.physical_table, key.as_bytes())
                    .map_err(|_| engine_error())?;
                bincode_payload(&deleted)
            }
            KernelDataOp::PathList { path, prefix } => {
                let normalized = normalize_operation_path(&path, ctx)?;
                info.object = format!("path:{normalized}");
                let binding = match self.lookup_path(ctx, vk_store_uid, &normalized, info) {
                    Some(binding) => binding,
                    None => return bincode_payload(&Vec::<String>::new()),
                };
                let keys = self
                    .stores
                    .list(
                        &binding.store_uid,
                        &binding.physical_table,
                        prefix.as_bytes(),
                        0,
                    )
                    .map_err(|_| engine_error())?;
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
                match self
                    .stores
                    .get(&binding.store_uid, &binding.physical_table, &full_key)
                    .map_err(|_| engine_error())?
                {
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
                self.stores
                    .put(
                        &binding.store_uid,
                        &binding.physical_table,
                        &full_key,
                        &value,
                    )
                    .map_err(|_| engine_error())?;
                Ok(None)
            }
            KernelDataOp::StateDelete { key } => {
                info.object = format!("state:{}", ctx.caller_plugin_id);
                let binding = self.internal_table(ctx, vk_store_uid, STATE_TABLE, info)?;
                let full_key = state_full_key(&ctx.caller_plugin_id, &key)?;
                let deleted = self
                    .stores
                    .delete(&binding.store_uid, &binding.physical_table, &full_key)
                    .map_err(|_| engine_error())?;
                bincode_payload(&deleted)
            }
            KernelDataOp::StateList { prefix } => {
                info.object = format!("state:{}", ctx.caller_plugin_id);
                let binding = self.internal_table(ctx, vk_store_uid, STATE_TABLE, info)?;
                let full_prefix = state_prefix(&ctx.caller_plugin_id, &prefix);
                let keys = self
                    .stores
                    .list(&binding.store_uid, &binding.physical_table, &full_prefix, 0)
                    .map_err(|_| engine_error())?;
                let base = state_prefix(&ctx.caller_plugin_id, &[]);
                let logical: Vec<Vec<u8>> = keys
                    .into_iter()
                    .map(|key| key[base.len()..].to_vec())
                    .collect();
                bincode_payload(&logical)
            }
            KernelDataOp::ConfigGet => {
                info.object = format!("config:{}", ctx.caller_plugin_id);
                let binding = self.internal_table(ctx, vk_store_uid, CONFIG_TABLE, info)?;
                match self
                    .stores
                    .get(
                        &binding.store_uid,
                        &binding.physical_table,
                        ctx.caller_plugin_id.as_bytes(),
                    )
                    .map_err(|_| engine_error())?
                {
                    Some(value) => Ok(Some(value)),
                    None => Err(DataError::new(
                        DataErrorCode::NotFound,
                        "data key not found",
                    )),
                }
            }
            KernelDataOp::ConfigSet { value } => {
                info.object = format!("config:{}", ctx.caller_plugin_id);
                let binding = self.internal_table(ctx, vk_store_uid, CONFIG_TABLE, info)?;
                self.stores
                    .put(
                        &binding.store_uid,
                        &binding.physical_table,
                        ctx.caller_plugin_id.as_bytes(),
                        &value,
                    )
                    .map_err(|_| engine_error())?;
                Ok(None)
            }
            KernelDataOp::ConfigDelete => {
                info.object = format!("config:{}", ctx.caller_plugin_id);
                let binding = self.internal_table(ctx, vk_store_uid, CONFIG_TABLE, info)?;
                let deleted = self
                    .stores
                    .delete(
                        &binding.store_uid,
                        &binding.physical_table,
                        ctx.caller_plugin_id.as_bytes(),
                    )
                    .map_err(|_| engine_error())?;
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
                validate_user_namespace_and_table(&namespace, &table)?;
                validate_columns(&columns)?;
                if schema_version == 0 {
                    return Err(DataError::new(
                        DataErrorCode::Validation,
                        "schema_version must be >= 1",
                    ));
                }
                let mut mapping = self.mapping.lock().map_err(|_| engine_error())?;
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
                let binding = mapping
                    .store_binding(ctx.vk_id.as_str())
                    .map(|binding| binding.store_uid.clone())
                    .ok_or_else(|| engine_error())?;
                if binding != vk_store_uid {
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
                    columns,
                });
                next.save(&self.profile.mapping_file())
                    .map_err(|_| engine_error())?;
                *mapping = next;
                info.store_uid = Some(vk_store_uid.to_string());
                info.physical_table = Some(physical_table.clone());
                drop(mapping);
                self.stores
                    .create_table(vk_store_uid, &physical_table)
                    .map_err(|_| engine_error())?;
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
                validate_user_namespace_and_table(&namespace, &table)?;
                let mut mapping = self.mapping.lock().map_err(|_| engine_error())?;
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
                if to_version == from_version {
                    return Ok(None);
                }
                if to_version < from_version {
                    return Err(DataError::new(
                        DataErrorCode::SchemaMismatch,
                        "schema downgrade is refused",
                    ));
                }
                let mut next = mapping.clone();
                if let Some(binding) = next.find_table_mut(ctx.vk_id.as_str(), &namespace, &table) {
                    binding.schema_version = to_version;
                }
                next.save(&self.profile.mapping_file())
                    .map_err(|_| engine_error())?;
                *mapping = next;
                Ok(None)
            }
            KernelDataOp::TxBegin
            | KernelDataOp::TxCommit { .. }
            | KernelDataOp::TxAbort { .. } => Err(DataError::new(
                DataErrorCode::Validation,
                "transactions are not implemented in P3",
            )),
            KernelDataOp::BlobPut { key, bytes } => {
                info.object = format!("blob:{key}");
                validate_blob_key(&key)?;
                let blob_uid = self.resolve_or_allocate_blob(ctx, &key, info)?;
                self.stores
                    .blob_put(&blob_uid, &bytes)
                    .map_err(|_| engine_error())?;
                Ok(None)
            }
            KernelDataOp::BlobGet { key } => {
                info.object = format!("blob:{key}");
                validate_blob_key(&key)?;
                let blob_uid = self
                    .lookup_blob(ctx, &key, info)
                    .ok_or_else(|| DataError::new(DataErrorCode::NotFound, "blob not found"))?;
                match self
                    .stores
                    .blob_get(&blob_uid)
                    .map_err(|_| engine_error())?
                {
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
                    .map_err(|_| engine_error())?;
                bincode_payload(&deleted)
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
        let mapping = self.mapping.lock().map_err(|_| engine_error())?;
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
        let mapping = self.mapping.lock().map_err(|_| engine_error())?;
        let binding = mapping
            .find_table(&ctx.vk_id, INTERNAL_NAMESPACE, table)
            .ok_or_else(engine_error)?;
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
        let mut mapping = self.mapping.lock().map_err(|_| engine_error())?;
        if let Some(binding) = mapping.find_path(&ctx.vk_id, normalized) {
            info.store_uid = Some(binding.store_uid.clone());
            info.physical_table = Some(binding.physical_table.clone());
            return Ok(binding);
        }
        let store_binding = mapping
            .store_binding(ctx.vk_id.as_str())
            .map(|binding| binding.store_uid.clone())
            .ok_or_else(engine_error)?;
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
        next.save(&self.profile.mapping_file())
            .map_err(|_| engine_error())?;
        *mapping = next;
        drop(mapping);
        self.stores
            .create_table(vk_store_uid, &physical_table)
            .map_err(|_| engine_error())?;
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
        let mut mapping = self.mapping.lock().map_err(|_| engine_error())?;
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
            .map_err(|_| engine_error())?;
        *mapping = next;
        info.physical_table = Some(blob_uid.clone());
        Ok(blob_uid)
    }

    pub(crate) fn kernel_service_call(
        &self,
        vk_id: &VKernelId,
        caller_id: &str,
        service: &str,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, CoreError> {
        let object = format!("{service}/{method}");
        let record = self.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        if !record
            .kernel_services
            .iter()
            .any(|selected| selected == service)
        {
            let _ = self.audit_event(
                vk_id.as_str(),
                caller_id,
                "kernel.service_call",
                &object,
                None,
                None,
                "PERMISSION_DENIED",
                "service is not selected by this v-kernel",
            );
            return Err(CoreError::PermissionDenied {
                caller: caller_id.to_string(),
                service: format!("kernel:{service}"),
            });
        }
        let enabled = self
            .meta
            .lock()
            .map(|meta| meta.kernel_services.iter().any(|id| id == service))
            .unwrap_or(false);
        if !enabled {
            let _ = self.audit_event(
                vk_id.as_str(),
                caller_id,
                "kernel.service_call",
                &object,
                None,
                None,
                "KERNEL_SERVICE_UNAVAILABLE",
                "kernel service is not enabled in kernel.json",
            );
            return Err(CoreError::NotSupported(format!(
                "KERNEL_SERVICE_UNAVAILABLE: kernel service {service} is not enabled by the kernel"
            )));
        }
        let _ = self.audit_event(
            vk_id.as_str(),
            caller_id,
            "kernel.service_call",
            &object,
            None,
            None,
            "NOT_SUPPORTED",
            &format!("payload_bytes={}", payload.len()),
        );
        Err(CoreError::NotSupported(format!(
            "KERNEL_SERVICE_UNAVAILABLE: kernel-public service {service} is declared but not implemented until P4"
        )))
    }
}

fn engine_error() -> DataError {
    DataError::new(DataErrorCode::Engine, "data engine operation failed")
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
                format!("path {normalized} is outside caller mount {normalized_mount}"),
            ));
        }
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
    }
}
