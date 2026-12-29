//! Minimal same-process direct C ABI loader/registry (design 07).
//!
//! This module deliberately does not replace the routed `HostApi` path. It
//! loads a C ABI descriptor exported by a trusted same-process native plugin,
//! validates artifact/ABI/interface/dependency invariants once at load time,
//! and exposes opaque generation-bound service handles whose vtables are
//! called directly without HostApi/bincode/per-call routing.

mod registry;
mod types;
mod validation;

pub use registry::DirectRegistry;
pub use types::{
    DirectError, DirectExecution, DirectLoadOptions, DirectMetrics, DirectPlugin,
    DirectServiceHandle, ResolvedImport,
};
pub use validation::{validate_direct_policy, validate_direct_policy_with_options};
