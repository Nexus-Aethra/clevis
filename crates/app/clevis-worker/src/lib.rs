//! Out-of-process plugin worker runtime embedded by plugin-bridge.
//!
//! This crate is a library only; there is no standalone `clevis-worker`
//! binary. `plugin-bridge` links it and exports its process entry through the
//! host's generic `plugin-process` mechanism. The worker connects to the
//! bridge endpoint, loads native plugin libraries through
//! [`clevis_platform::library`], and tunnels every HostApi operation back
//! through worker host-call frames.

mod worker;

pub use worker::run;
