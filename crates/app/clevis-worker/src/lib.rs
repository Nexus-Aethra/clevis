//! Out-of-process plugin worker for the plugin-bridge system plugin.
//!
//! The bridge worker transport is Unix-domain-socket based (peer credentials
//! and the bridge socket are Unix-only). The full implementation lives in
//! [`unix`]; on Windows the crate still builds as a host/tooling dependency but
//! `run` reports an explicit unsupported error instead of pretending to work.

#[cfg(unix)]
mod unix;

#[cfg(unix)]
pub use unix::run;

#[cfg(windows)]
pub fn run(
    _socket_path: &str,
    _group_id: &str,
    _worker_id: &str,
    _token: &str,
) -> Result<(), String> {
    Err(
        "clevis-worker bridge transport (Unix domain sockets + SO_PEERCRED) is only supported on Unix-like systems"
            .into(),
    )
}
