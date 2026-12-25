//! Shared kernel/v-kernel logical data protocol types (P2 foundation).
//!
//! Design reference: `artifacts/multi-instance/design.md` §3.3 and §9.1.
//! This crate only defines serializable logical request/response types and
//! logical identity/mapping primitives. It deliberately does not contain a
//! physical `StoreManager`, kernel runtime, or any physical path/table
//! resolution logic.
//!
//! # Identity and physical fields
//!
//! Data requests never carry `vkernel`/`vkernel_id`, `store_uid`, physical
//! table names, physical paths, connection handles, or raw SQL. Identity is
//! always supplied by the kernel's own call context and mapping registry.
//! Request and response containers, operations and errors use
//! `#[serde(deny_unknown_fields)]` so unknown or reserved identity/physical
//! fields are rejected during deserialization.

mod mapping;
mod protocol;

pub use mapping::VKernelId;
pub use protocol::{
    decode_request, decode_response, encode_request, encode_response, ColumnSpec, DataError,
    DataErrorCode, KernelDataOp, KernelDataRequest, KernelDataResponse,
    KERNEL_DATA_PROTOCOL_VERSION, RESERVED_DATA_REQUEST_FIELDS,
};

/// Deterministic logical path namespace encoding retained from the legacy
/// storage service. The kernel data plane maps each (v-kernel, path) to its
/// own physical table; this helper lets kernel-public `storage-data` report
/// the canonical path namespace without exposing physical storage details.
pub fn namespace_for_path(path: &str) -> String {
    let mut out = String::with_capacity(5 + path.len() * 2);
    out.push_str("path_");
    for byte in path.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-') {
            out.push(*byte as char);
        } else {
            out.push('_');
            out.push(char::from_digit((byte >> 4) as u32, 16).unwrap_or('0'));
            out.push(char::from_digit((byte & 0x0f) as u32, 16).unwrap_or('0'));
        }
    }
    out
}

#[cfg(test)]
mod path_tests {
    use super::namespace_for_path;

    #[test]
    fn namespace_for_path_matches_legacy_encoding() {
        assert_eq!(
            namespace_for_path("/demo/storage-demo"),
            "path__2fdemo_2fstorage-demo"
        );
        assert_eq!(
            namespace_for_path("/demo/storage_2fdemo"),
            "path__2fdemo_2fstorage_5f2fdemo"
        );
        assert_ne!(
            namespace_for_path("/demo/a_b"),
            namespace_for_path("/demo/a_5fb")
        );
    }
}
