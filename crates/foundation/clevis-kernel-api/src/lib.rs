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
