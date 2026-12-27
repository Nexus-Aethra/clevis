//! System plugin that owns worker groups for out-of-process plugin execution.
//!
//! The full bridge implementation (Unix socket server, `clevis-worker`
//! process supervision, SO_PEERCRED peer authentication and the HostApi
//! tunnel) is Unix-only and lives in [`unix`].
//!
//! On Windows the cdylib still exports the stable Clevis ABI entry/descriptor
//! so the loader can inspect it, but every bridge RPC fails with a clear
//! `UNSUPPORTED` error; the bridge transport is not ported to named pipes in
//! this compatibility pass.

#[cfg(unix)]
mod unix;

#[cfg(windows)]
mod windows_stub;

#[cfg(windows)]
use windows_stub::PluginBridge;

// The macro invokes trait default methods (`health`, `stream`, ...) with
// method-call syntax, so the `Plugin` trait must be in scope at the expansion
// site on Windows. On Unix the same import lives in `unix.rs`.
#[cfg(windows)]
use clevis_plugin_sdk::Plugin;

// The Unix implementation exports the symbols from inside `unix` via the same
// macro; on Windows the stub type is exported here at the crate root.
#[cfg(windows)]
clevis_plugin_sdk::export_plugin!(PluginBridge, "plugin-bridge", "0.1.0");
