# Windows compatibility

This document records the Windows compatibility layer, how it is verified, and the remaining gaps. It reflects `main` after the Windows P0 fixes (platform abstractions for locks, local transport, worker processes and verified library loading).

## Platform layer (`crates/foundation/clevis-platform`)

`clevis-platform` is the single OS boundary: business crates should use its semantic APIs instead of `std::os::unix`, `std::os::windows`, `libc`, `windows-sys` or hardcoded OS paths.

- **`fs`**: dynamic library naming/loading (`LoadLibraryExW` with `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`), private directory/file creation with a protected user+SYSTEM DACL, atomic private file writes, portable path helpers and transient-sharing-violation retries for `replace_file`.
- **`random`**: OS CSPRNG `fill` / `token_hex` backed by `getrandom`. Control tokens, bridge tokens and worker tokens all use it; there are no `/dev/urandom` reads.
- **`lock`**: whole-file advisory exclusive locks with identical semantics on both platforms (`flock` on Unix, `LockFileEx` / `UnlockFileEx` over the whole range on Windows; contention maps to `ErrorKind::WouldBlock`). Used by `clevis-repo` (`RepoLock`, `DataDirLock`) and `clevis-store`; the busy-host / lock-contention tests run on Windows too.
- **`local`**: local byte-stream transport behind `plugin-bridge`, its embedded worker runtime and `BridgeClient`.
  - Unix: filesystem Unix-domain socket (`0600`, `SO_PEERCRED`). `accept` blocks in `poll` on the listener plus an `eventfd` wake handle (Linux; short poll timeout fallback on other Unix) and `LocalListener::close` wakes it with `Interrupted` so endpoints can be closed/reused cleanly.
  - Windows: named pipe `\\.\pipe\clevis-<hash>` (current user SID + logical endpoint path), protected DACL for the current user and SYSTEM, `PIPE_REJECT_REMOTE_CLIENTS`, overlapped I/O so a cloned handle can write while the original handle has a pending read, and peer identity from `GetNamedPipeClientProcessId` plus token-user SID comparison (`peer_credentials`). `LocalListener::close` signals a stop event, cancels any in-progress `ConnectNamedPipe` (`CancelIoEx`) and closes the idle pending pipe instance; the name is fully released once the accept thread has joined and every listener reference is dropped. Clients connect with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` and verify the server process belongs to the current user (`GetNamedPipeServerProcessId` + token SID) before exchanging any token.
- **`process`**: `ManagedChild` (`spawn_detached`), used by `plugin-bridge` to supervise its plugin-process worker children. Unix puts the child in its own process group and kills the group. Windows spawns with `CREATE_NO_WINDOW`, assigns the child to a Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, and terminates the tree with `TerminateJobObject`; dropping the job handle kills any remaining descendants (including when the host dies). If the Job Object cannot be created/configured/assigned, spawn fails closed (child killed and reaped, error returned) instead of silently degrading to single-process termination.
- **`library`**: `NativeLibrary::load_verified` opens the plugin file once, verifies its SHA-256 digest when an artifact hash is present, and loads exactly the verified bytes. Linux keeps the file descriptor open and loads through `/proc/self/fd/<fd>`; Windows copies the verified bytes (plus sibling `.dll` dependencies from the same package directory, matching the in-process loader's `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR` resolution; only the main artifact is hash-checked) into a fresh private directory (`%TEMP%\clevis-plugin-libs\<pid>-<random>`) and loads that copy with `LoadLibraryExW`, removing the directory after the library is unloaded. Copying sibling DLLs is fail-closed: any unreadable/un-copyable sibling DLL aborts the load with an error naming that file.
- **`ipc`**: control-plane transport. Unix uses a Unix-domain socket; Windows still uses a loopback TCP listener (`127.0.0.1:0`) published through `<endpoint>.port` with token authentication (the named-pipe control transport is the next step and can reuse `local`).
- **`paths` / `console` / `locale` / `memory`**: known-folder defaults (`%LOCALAPPDATA%\Clevis`, `%APPDATA%\Clevis\clevis.conf`, `%APPDATA%\Clevis\autostart`), `PATHEXT`-aware `find_program`, executable suffix resolution (`.exe`), desktop-session detection, UTF-8 console code pages, system locale and `VirtualAlloc` anonymous memory.

## Plugin bridge and workers

`plugins/sys/plugin-bridge` embeds the worker runtime crate `crates/app/clevis-worker` (library only) as a single cross-platform implementation (the old `windows_stub.rs` and standalone `clevis-worker` binary are removed):

- the bridge host preloads `plugin-bridge` after `nexusdb` and generates the bridge token through `clevis-platform::random`;
- there is no `clevis-worker.exe`: the plugin resolves its own loaded DLL path via `clevis-platform::library::current_module_path`, and re-execs the current host executable (`clevis-host.exe`) in the generic `plugin-process` mode to run its exported `clevis_plugin_process_entry`;
- workers run in Job Objects on Windows and process groups on Unix, and receive their token and endpoint as arguments from `plugin-bridge`;
- shutdown (`/system/plugin-bridge/control` `shutdown`) stops worker groups; the Job Object ensures no worker child survives.

## Verification

Verified on a real Windows host (`x86_64-pc-windows-msvc`, Rust `1.100.1`):

- `cargo check --workspace --all-targets --locked` passes.
- `cargo test --workspace --lib --bins --locked` passes (including the platform lock/pipe/process/library tests, the bridge-protocol client test, and the repo/profile/store/kernel lock tests that were previously `cfg(unix)`-only).
- `clevis-core --test remote_generation` (Runtime ↔ BridgeClient remote generation: policy routing, `ensure_remote`, remote invoke/async/stream, `POLICY_CONFLICT` fail-closed) runs on Windows too: the mock bridge now uses `clevis_platform::local` instead of a Unix-only listener.
- `kernel_p6::hot_install_routes_to_worker_group_and_fails_closed_without_worker` covers the v-kernel side end to end: `set_policy` routing through the bootstrapped bridge control service, a hot install whose worker load fails closed, and the guarantees that the running instance, plugin set and record stay untouched without any `vkernel.stop`/`vkernel.start`.
- `clevis-host demo`, `reload-demo`, `retire-demo` and `clevis rpc check` (after `rpc generate`) pass.
- `plugin-bridge` e2e on Windows: host `serve` with `plugin-bridge` installed; `set_policy` routes `/demo/probe` to `group:g1`; `plugin reload plugin-bridge-probe` commits; the probe runs inside one plugin-process worker child (host executable in `plugin-process` mode); `ping`, `state_set`, `state_get` (HostApi tunnel) and `host_call` (worker → local `plugin-b` invoke) succeed; `list_groups` reports `g1` `running`; after `shutdown` zero worker child processes remain.
- `.github/workflows/windows.yml` runs `cargo check --workspace --all-targets --locked` and `cargo test --workspace --lib --bins --locked` on `windows-latest`.
- Linux: the Unix implementations keep the previous `flock` / Unix-socket / `SO_PEERCRED` / `/proc/self/fd` behaviour; `cargo test --workspace --lib --bins --locked` is expected to remain green.

## Known gaps

- **OS matrix**: Linux and Windows are the supported targets. Other Unix systems are not validated; `clevis-platform::local`'s peer-credential check is Linux-only (`SO_PEERCRED`) and returns `Unsupported` elsewhere.
- **Control transport**: the control plane still uses token-authenticated loopback TCP with a `.port` sidecar on Windows; the final named-pipe transport with DACL + peer PID/SID verification is not wired into `clevis-platform::ipc` yet (`local` already implements those primitives).
- **Host lifecycle**: graceful console Ctrl-C / close handling and Windows-specific logging/PID handling are not implemented; terminating the host skips `shutdown_for_signal` (worker Job Objects still clean up their workers).
- **UI**: `capture_window` / `window_geometry` are stubs on non-Linux platforms; GPUI window creation/IME/DPI and screenshot capture have not been validated on a real Windows desktop.
- **Packaging**: Windows NSIS packaging requires `makensis` and MinGW gcc (`CLEVIS_MAKENSIS` / `CLEVIS_MINGW_GCC` overrides); the installer has not been built or executed on the verification host.
- **Scripts**: `scripts/*.sh` verification/e2e drivers remain bash-only; there are no PowerShell equivalents yet.
- **Kernel host**: `clevis-host serve` now uses the cross-platform control IPC (Unix domain socket on Linux, loopback TCP + token on Windows) and boots the default v-kernel instance.
- **Worker DLL lifecycle**: upgrading a plugin whose DLL is loaded by a worker relies on writing a new immutable package path (loaded DLLs cannot be overwritten on Windows); hot-reload-in-place semantics remain to be checked end to end on Windows.

## Earlier Phase 0 notes (superseded where noted)

- Platform layer originally added dynamic-library naming/loading, CSPRNG, private DACLs, loopback TCP control transport, known folders, `PATHEXT` lookup, UTF-8 console helpers, Windows fallback fonts and the non-Linux screenshot stub.
- NexusDB blockers from Phase 0 were fixed upstream (Nexus-Aethra/NexusDB PR #77, pinned rev `3138e8d` in `Cargo.lock`).
