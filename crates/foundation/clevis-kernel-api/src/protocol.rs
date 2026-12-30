use serde::{Deserialize, Serialize};

/// Version of the logical kernel data request/response protocol (§3.3).
pub const KERNEL_DATA_PROTOCOL_VERSION: u32 = 1;

/// Field names that must never appear in a kernel data request payload.
///
/// The Rust types below have no such fields; deserialization rejects them as
/// unknown fields through `#[serde(deny_unknown_fields)]`. This constant is
/// exported for kernel audit/tests and documentation.
pub const RESERVED_DATA_REQUEST_FIELDS: &[&str] = &[
    "vkernel",
    "vkernel_id",
    "store_uid",
    "physical_table",
    "physical_path",
    "sql",
];

/// Logical data request. Identity comes only from the kernel call context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelDataRequest {
    pub version: u32,
    pub request_id: u64,
    pub op: KernelDataOp,
}

/// Encodes a request with the shared bincode wire format.
pub fn encode_request(request: &KernelDataRequest) -> Result<Vec<u8>, bincode::Error> {
    bincode::serialize(request)
}

pub fn decode_request(bytes: &[u8]) -> Result<KernelDataRequest, bincode::Error> {
    bincode::deserialize(bytes)
}

pub fn encode_response(response: &KernelDataResponse) -> Result<Vec<u8>, bincode::Error> {
    bincode::serialize(response)
}

pub fn decode_response(bytes: &[u8]) -> Result<KernelDataResponse, bincode::Error> {
    bincode::deserialize(bytes)
}

impl KernelDataRequest {
    pub fn new(request_id: u64, op: KernelDataOp) -> Self {
        Self {
            version: KERNEL_DATA_PROTOCOL_VERSION,
            request_id,
            op,
        }
    }

    /// Validates the protocol version. Identity/mapping checks belong to the
    /// kernel data broker, not to this crate.
    pub fn validate(&self) -> Result<(), DataError> {
        if self.version != KERNEL_DATA_PROTOCOL_VERSION {
            return Err(DataError::validation(format!(
                "unsupported kernel data protocol version {}",
                self.version
            )));
        }
        Ok(())
    }
}

/// Logical data operations (design §3.3, including v2.1 plugin config ops).
///
/// No variant contains v-kernel/store/physical/SQL fields. Namespace defaults
/// to `default` when omitted. All operations are evaluated by the kernel
/// against the call context's v-kernel binding and mapping registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum KernelDataOp {
    // Logical tables: namespace may be omitted (default).
    TablePut {
        namespace: Option<String>,
        table: String,
        key: Vec<u8>,
        schema_version: u32,
        value: Vec<u8>,
    },
    TableGet {
        namespace: Option<String>,
        table: String,
        key: Vec<u8>,
    },
    TableDelete {
        namespace: Option<String>,
        table: String,
        key: Vec<u8>,
    },
    TableList {
        namespace: Option<String>,
        table: String,
        prefix: Vec<u8>,
        limit: u32,
    },
    // Logical path namespace (/common/storage semantics); path must be inside
    // the caller's mount and is mapped by the kernel.
    PathPut {
        path: String,
        key: String,
        payload: Vec<u8>,
    },
    PathGet {
        path: String,
        key: String,
    },
    PathDelete {
        path: String,
        key: String,
    },
    PathList {
        path: String,
        prefix: String,
    },
    // Plugin state/config logical rows. Caller/schema/v-kernel identity comes
    // from the kernel context; config rows live in the physical store's
    // logical `_config` table, never in JSON metadata or clevis.conf.
    StateGet {
        key: Vec<u8>,
    },
    StateSet {
        key: Vec<u8>,
        value: Vec<u8>,
    },
    StateDelete {
        key: Vec<u8>,
    },
    StateList {
        prefix: Vec<u8>,
    },
    ConfigGet,
    ConfigSet {
        value: Vec<u8>,
    },
    ConfigDelete,
    // Declarative schema: only the kernel executes physical DDL.
    SchemaDeclare {
        namespace: Option<String>,
        table: String,
        schema_version: u32,
        columns: Vec<ColumnSpec>,
    },
    SchemaMigrate {
        namespace: Option<String>,
        table: String,
        from_version: u32,
        to_version: u32,
    },
    // Transactions: the kernel binds the handle to one v-kernel/store.
    TxBegin,
    TxCommit {
        tx_id: u64,
    },
    TxAbort {
        tx_id: u64,
    },
    // Logical blobs; blob keys map to kernel-managed blob storage.
    BlobPut {
        key: String,
        bytes: Vec<u8>,
    },
    BlobGet {
        key: String,
    },
    BlobDelete {
        key: String,
    },
    // Capability/permission introspection handled at the host kernel_data_call
    // entry (not by storage engines). Tail-appended so existing bincode variant
    // ordinals never change. `target` defaults to the calling plugin itself.
    CheckPermission {
        target: Option<String>,
        service: String,
    },
}

/// Logical column declaration. Contains no physical SQL fragments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnSpec {
    pub name: String,
    pub logical_type: String,
    pub nullable: bool,
    pub indexed: bool,
}

/// Kernel data error codes (§3.3). Messages must never expose another
/// v-kernel's identity/store/path or physical table names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DataErrorCode {
    #[serde(rename = "DATA_NOT_FOUND")]
    NotFound,
    #[serde(rename = "DATA_TABLE_NOT_MAPPED")]
    TableNotMapped,
    #[serde(rename = "DATA_SCHEMA_MISMATCH")]
    SchemaMismatch,
    #[serde(rename = "DATA_ACCESS_DENIED")]
    AccessDenied,
    #[serde(rename = "DATA_LIMIT_EXCEEDED")]
    LimitExceeded,
    #[serde(rename = "DATA_TX_CONFLICT")]
    TxConflict,
    #[serde(rename = "DATA_VALIDATION")]
    Validation,
    #[serde(rename = "DATA_ENGINE")]
    Engine,
}

impl DataErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "DATA_NOT_FOUND",
            Self::TableNotMapped => "DATA_TABLE_NOT_MAPPED",
            Self::SchemaMismatch => "DATA_SCHEMA_MISMATCH",
            Self::AccessDenied => "DATA_ACCESS_DENIED",
            Self::LimitExceeded => "DATA_LIMIT_EXCEEDED",
            Self::TxConflict => "DATA_TX_CONFLICT",
            Self::Validation => "DATA_VALIDATION",
            Self::Engine => "DATA_ENGINE",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "DATA_NOT_FOUND" => Some(Self::NotFound),
            "DATA_TABLE_NOT_MAPPED" => Some(Self::TableNotMapped),
            "DATA_SCHEMA_MISMATCH" => Some(Self::SchemaMismatch),
            "DATA_ACCESS_DENIED" => Some(Self::AccessDenied),
            "DATA_LIMIT_EXCEEDED" => Some(Self::LimitExceeded),
            "DATA_TX_CONFLICT" => Some(Self::TxConflict),
            "DATA_VALIDATION" => Some(Self::Validation),
            "DATA_ENGINE" => Some(Self::Engine),
            _ => None,
        }
    }
}

impl std::fmt::Display for DataErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataError {
    pub code: DataErrorCode,
    pub message: String,
}

impl DataError {
    pub fn new(code: DataErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn validation(message: impl Into<String>) -> Self {
        Self::new(DataErrorCode::Validation, message)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelDataResponse {
    pub version: u32,
    pub request_id: u64,
    pub ok: bool,
    pub payload: Option<Vec<u8>>,
    pub error: Option<DataError>,
}

impl KernelDataResponse {
    pub fn success(request_id: u64) -> Self {
        Self {
            version: KERNEL_DATA_PROTOCOL_VERSION,
            request_id,
            ok: true,
            payload: None,
            error: None,
        }
    }

    pub fn success_with_payload(request_id: u64, payload: Vec<u8>) -> Self {
        Self {
            version: KERNEL_DATA_PROTOCOL_VERSION,
            request_id,
            ok: true,
            payload: Some(payload),
            error: None,
        }
    }

    pub fn failure(request_id: u64, error: DataError) -> Self {
        Self {
            version: KERNEL_DATA_PROTOCOL_VERSION,
            request_id,
            ok: false,
            payload: None,
            error: Some(error),
        }
    }

    pub fn into_result(self) -> Result<Option<Vec<u8>>, DataError> {
        if self.ok {
            Ok(self.payload)
        } else {
            Err(self.error.unwrap_or_else(|| {
                DataError::new(DataErrorCode::Engine, "kernel data call failed")
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ops() -> Vec<KernelDataOp> {
        vec![
            KernelDataOp::TablePut {
                namespace: None,
                table: "items".into(),
                key: b"k".to_vec(),
                schema_version: 1,
                value: b"v".to_vec(),
            },
            KernelDataOp::TableGet {
                namespace: Some("app".into()),
                table: "items".into(),
                key: b"k".to_vec(),
            },
            KernelDataOp::TableDelete {
                namespace: None,
                table: "items".into(),
                key: b"k".to_vec(),
            },
            KernelDataOp::TableList {
                namespace: None,
                table: "items".into(),
                prefix: b"p".to_vec(),
                limit: 10,
            },
            KernelDataOp::PathPut {
                path: "/common/storage/data".into(),
                key: "k".into(),
                payload: b"p".to_vec(),
            },
            KernelDataOp::PathGet {
                path: "/common/storage/data".into(),
                key: "k".into(),
            },
            KernelDataOp::PathDelete {
                path: "/common/storage/data".into(),
                key: "k".into(),
            },
            KernelDataOp::PathList {
                path: "/common/storage/data".into(),
                prefix: "k".into(),
            },
            KernelDataOp::StateGet { key: b"k".to_vec() },
            KernelDataOp::StateSet {
                key: b"k".to_vec(),
                value: b"v".to_vec(),
            },
            KernelDataOp::StateDelete { key: b"k".to_vec() },
            KernelDataOp::StateList {
                prefix: b"p".to_vec(),
            },
            KernelDataOp::ConfigGet,
            KernelDataOp::ConfigSet {
                value: b"cfg".to_vec(),
            },
            KernelDataOp::ConfigDelete,
            KernelDataOp::SchemaDeclare {
                namespace: None,
                table: "items".into(),
                schema_version: 1,
                columns: vec![ColumnSpec {
                    name: "id".into(),
                    logical_type: "bytes".into(),
                    nullable: false,
                    indexed: true,
                }],
            },
            KernelDataOp::SchemaMigrate {
                namespace: None,
                table: "items".into(),
                from_version: 1,
                to_version: 2,
            },
            KernelDataOp::TxBegin,
            KernelDataOp::TxCommit { tx_id: 7 },
            KernelDataOp::TxAbort { tx_id: 7 },
            KernelDataOp::BlobPut {
                key: "logo".into(),
                bytes: vec![1, 2, 3],
            },
            KernelDataOp::BlobGet { key: "logo".into() },
            KernelDataOp::BlobDelete { key: "logo".into() },
        ]
    }

    #[test]
    fn bincode_roundtrips_request_ops_and_responses() {
        for (index, op) in sample_ops().into_iter().enumerate() {
            let request = KernelDataRequest::new(index as u64 + 1, op);
            request.validate().unwrap();
            let bytes = encode_request(&request).unwrap();
            let decoded = decode_request(&bytes).unwrap();
            assert_eq!(decoded, request);
        }
        let response = KernelDataResponse::success_with_payload(42, b"ok".to_vec());
        let bytes = encode_response(&response).unwrap();
        let decoded = decode_response(&bytes).unwrap();
        assert_eq!(decoded, response);
        assert_eq!(decoded.into_result().unwrap(), Some(b"ok".to_vec()));

        let failure =
            KernelDataResponse::failure(9, DataError::new(DataErrorCode::AccessDenied, "denied"));
        let decoded = decode_response(&encode_response(&failure).unwrap()).unwrap();
        let error = decoded.into_result().unwrap_err();
        assert_eq!(error.code, DataErrorCode::AccessDenied);
        assert_eq!(error.code.as_str(), "DATA_ACCESS_DENIED");
    }

    #[test]
    fn json_roundtrips_and_rejects_unknown_or_reserved_fields() {
        let request = KernelDataRequest::new(
            7,
            KernelDataOp::TableGet {
                namespace: None,
                table: "items".into(),
                key: b"k".to_vec(),
            },
        );
        let value: serde_json::Value = serde_json::to_value(&request).unwrap();
        let object = value.as_object().unwrap();
        assert_eq!(
            object.keys().map(String::as_str).collect::<Vec<_>>().len(),
            3
        );
        assert!(object.contains_key("version"));
        assert!(object.contains_key("request_id"));
        assert!(object.contains_key("op"));

        let json = serde_json::to_string(&request).unwrap();
        for field in RESERVED_DATA_REQUEST_FIELDS.iter().chain(["extra"].iter()) {
            let mut injected: serde_json::Value = serde_json::from_str(&json).unwrap();
            injected
                .as_object_mut()
                .unwrap()
                .insert((*field).into(), serde_json::json!("forged"));
            let error = serde_json::from_value::<KernelDataRequest>(injected).unwrap_err();
            assert!(
                error.to_string().contains("unknown field"),
                "field {field}: {error}"
            );

            let mut variant_injected: serde_json::Value = serde_json::from_str(&json).unwrap();
            variant_injected["op"]["TableGet"]
                .as_object_mut()
                .unwrap()
                .insert((*field).into(), serde_json::json!("forged"));
            let error = serde_json::from_value::<KernelDataRequest>(variant_injected).unwrap_err();
            assert!(
                error.to_string().contains("unknown field"),
                "nested field {field}: {error}"
            );
        }

        // Every struct variant must reject unknown identity/physical fields.
        for op in sample_ops() {
            let value = serde_json::to_value(&op).unwrap();
            let Some((variant, inner)) = value.as_object().and_then(|object| object.iter().next())
            else {
                continue;
            };
            if inner.as_object().is_none() {
                continue;
            }
            let mut injected = value.clone();
            injected[variant]
                .as_object_mut()
                .unwrap()
                .insert("vkernel_id".into(), serde_json::json!("alpha"));
            assert!(
                serde_json::from_value::<KernelDataOp>(injected).is_err(),
                "variant {variant} accepted reserved vkernel_id field"
            );
        }
        let op_json = serde_json::to_value(KernelDataOp::ConfigSet { value: vec![1] }).unwrap();
        let mut injected = op_json.clone();
        injected["ConfigSet"]
            .as_object_mut()
            .unwrap()
            .insert("vkernel_id".into(), serde_json::json!("alpha"));
        assert!(serde_json::from_value::<KernelDataOp>(injected).is_err());

        let response = KernelDataResponse::success(1);
        let mut response_json = serde_json::to_value(&response).unwrap();
        response_json
            .as_object_mut()
            .unwrap()
            .insert("store_uid".into(), serde_json::json!("store-0001"));
        assert!(serde_json::from_value::<KernelDataResponse>(response_json).is_err());
    }

    #[test]
    fn validates_protocol_version_and_error_codes() {
        let mut request = KernelDataRequest::new(1, KernelDataOp::TxBegin);
        assert!(request.validate().is_ok());
        request.version = 2;
        assert_eq!(
            request.validate().unwrap_err().code,
            DataErrorCode::Validation
        );

        for code in [
            DataErrorCode::NotFound,
            DataErrorCode::TableNotMapped,
            DataErrorCode::SchemaMismatch,
            DataErrorCode::AccessDenied,
            DataErrorCode::LimitExceeded,
            DataErrorCode::TxConflict,
            DataErrorCode::Validation,
            DataErrorCode::Engine,
        ] {
            assert_eq!(DataErrorCode::parse(code.as_str()), Some(code));
        }
        assert_eq!(DataErrorCode::parse("UNKNOWN"), None);
    }
}
