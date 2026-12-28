//! System plugin that owns worker groups for out-of-process plugin execution.
//!
//! The bridge listens on a local byte-stream endpoint whose transport is
//! provided by [`clevis_platform::local`] (Unix-domain socket with
//! `SO_PEERCRED` on Unix, DACL-private named pipe with peer PID/SID checks on
//! Windows). It serves two kinds of peers:
//! - the host `BridgeClient` (control, policy, health, proxied RPC calls),
//! - `clevis-worker` processes (load/invoke/stream commands and HostApi
//!   callbacks tunneled back through the host `bridge_call` ABI).

mod bridge;
