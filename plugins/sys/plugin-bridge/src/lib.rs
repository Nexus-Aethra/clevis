//! System plugin that owns worker groups for out-of-process plugin execution.
//!
//! The bridge listens on a local byte-stream endpoint whose transport is
//! provided by [`clevis_platform::local`] (Unix-domain socket with
//! `SO_PEERCRED` on Unix, DACL-private named pipe with peer PID/SID checks on
//! Windows). It serves two kinds of peers:
//! - the host `BridgeClient` (control, policy, health, proxied RPC calls),
//! - plugin-owned worker processes (load/invoke/stream commands and HostApi
//!   callbacks tunneled back through the host `bridge_call` ABI).

mod bridge;

use std::ffi::CStr;
use std::os::raw::{c_char, c_int};

/// Address anchor used to resolve the plugin's own loaded library path so the
/// plugin can re-exec the host binary in `plugin-process` mode for workers.
pub(crate) fn worker_process_anchor() -> *const () {
    clevis_plugin_process_entry as *const () as *const ()
}

fn worker_process_main(args: &[String]) -> Result<(), String> {
    let mut socket: Option<String> = None;
    let mut group: Option<String> = None;
    let mut worker_id: Option<String> = None;
    let mut token: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = Some(args.get(index).ok_or("--socket requires a value")?.clone());
            }
            "--group" => {
                index += 1;
                group = Some(args.get(index).ok_or("--group requires a value")?.clone());
            }
            "--worker-id" => {
                index += 1;
                worker_id = Some(
                    args.get(index)
                        .ok_or("--worker-id requires a value")?
                        .clone(),
                );
            }
            "--token" => {
                index += 1;
                token = Some(args.get(index).ok_or("--token requires a value")?.clone());
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let socket = socket.ok_or("worker process requires --socket")?;
    let group = group.ok_or("worker process requires --group")?;
    let token = token.ok_or("worker process requires --token")?;
    let worker_id = worker_id.unwrap_or_else(|| {
        format!(
            "{}-{}-{}",
            group,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        )
    });
    clevis_worker::run(&socket, &group, &worker_id, &token)
}

/// Generic host `plugin-process` entry exported by plugin-bridge. The host
/// loads this library in a fresh process and invokes this symbol; the plugin
/// owns all worker arguments and lifecycle behavior.
#[no_mangle]
pub unsafe extern "C" fn clevis_plugin_process_entry(
    argc: c_int,
    argv: *const *const c_char,
) -> c_int {
    if argc < 0 || (argc > 0 && argv.is_null()) {
        return 1;
    }
    let mut args = Vec::with_capacity(argc as usize);
    for index in 0..argc as isize {
        let raw = *argv.offset(index);
        if raw.is_null() {
            return 1;
        }
        let value = unsafe { CStr::from_ptr(raw) }
            .to_string_lossy()
            .into_owned();
        args.push(value);
    }
    match worker_process_main(&args) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("plugin-bridge worker process: {error}");
            1
        }
    }
}
