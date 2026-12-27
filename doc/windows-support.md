# Windows compatibility (Phase 0)

This document records the implemented Windows compatibility layer, how it was verified, and the remaining gaps. It targets `main` as of Clevis `0cc447e`; the old draft branch `feat/windows-support` is not used.

## Implemented in Phase 0

- **Platform layer (`crates/foundation/clevis-platform`)**:
  - dynamic library naming/loading (`*.dll`, absolute path + `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS` on Windows), OS CSPRNG, private directory/file creation with a protected user+SYSTEM DACL, atomic private file writes, and portable path conversion helpers
  - known-folder defaults (`%LOCALAPPDATA%\Clevis`, `%APPDATA%\Clevis\clevis.conf`, `%APPDATA%\Clevis\autostart`)
  - shared anonymous memory via `VirtualAlloc` / `VirtualFree`
  - control-plane IPC abstraction: Unix domain socket on Unix, loopback TCP (`127.0.0.1:0`) plus a `<endpoint>.port` sidecar on Windows (Phase 0 transition)
  - executable lookup without a shell (`PATH` + `PATHEXT`), interactive desktop session detection, system locale, and UTF-8 console code page helpers
- **Core/trust/host/CLI/UI**: portable `libloading`, private key/token handling, host control listener/stream refactor, Windows library discovery (`.dll`), Windows config defaults, `clevis.exe` resolution, UI control client, system locale detection, Windows fallback fonts, and a non-Linux screenshot stub.
- **Build/package/manifest**: DLL-expected cargo/npm/local artifacts, Windows environment variable allow-list in clean build environments, host target triple in provenance, `find_program`-based command checks, a Unicode (`GetModuleFileNameW`/`CreateProcessW`/`MessageBoxW`) Windows launcher and MinGW/NSIS tool discovery with `CLEVIS_MINGW_GCC` / `CLEVIS_MAKENSIS` overrides, UTF-8 BOM manifest loading, and strict portable artifact path validation.
- **Plugins**: removed hardcoded `.so` artifact hints from gateway manifests; `r-gpui` uses platform desktop-session detection.
- **NexusDB blockers**: fixed in Nexus-Aethra/NexusDB PR #77 (`fix/windows-compat`, commit `8b0f232505629a666491e87b9611f3425d796cc3`): cross-platform `FileAt` in vector extents, non-Linux pager fallback visibility, shared SQL conversion helpers / parser availability for embedded SQL on Windows, and a missing `Read` import in the PLE importer. Clevis pins that commit.

## Verification

- Linux: `cargo test --workspace --lib --bins --locked` passes.
- Windows target compile checks (cross-compiled on Linux, no Windows linker):
  - `cargo check --workspace --all-targets --locked --target x86_64-pc-windows-msvc` passes.
  - `cargo check --workspace --all-targets --locked --target x86_64-pc-windows-gnu` passes.
- Windows GNU binaries built with MinGW and run under Wine 11:
  - `clevis_plugin_a.dll` exports `clevis_plugin_entry` and `clevis_plugin_descriptor`.
  - `clevis-host.exe serve` loaded `nexusdb`, `cli-control`, `plugin-a`, and `plugin-b` DLLs; `clevis.exe plugin status` and `clevis.exe snapshot` authenticated through the token and returned live service state; NexusDB created its shard/WAL files under the Windows data directory.
  - `cargo test --target x86_64-pc-windows-gnu --workspace --lib --bins` (Wine runner) passes for all test binaries except `clevis-ui-gpui`, whose binary cannot start in the Wine prefix because `icuuc.dll` is not installed there.
- Windows CI workflow `.github/workflows/windows.yml` runs `cargo check --workspace --all-targets --locked` and `cargo test --workspace --lib --bins --locked` on `windows-latest`.

## Known gaps / not yet verified on real Windows

- **Control transport**: Windows currently uses token-authenticated loopback TCP with a private `.port` sidecar. The final design (named pipe with DACL + peer PID/SID verification) is not implemented; `peer_is_same_user()` on Windows currently enforces loopback only, so the 64-byte random token remains mandatory. Named pipe work belongs to Phase 1.
- **Real Windows validation**: DACL behavior, Windows Terminal/console UTF-8, GPUI window creation/IME/DPI, screenshot capture, NSIS installer execution, and packaging tool discovery have only been cross-compiled or smoke-tested under Wine, not on a real Windows host.
- **UI**: `capture_window` / `window_geometry` are stubs on non-Linux platforms and return an error.
- **Host lifecycle**: graceful console Ctrl/Ctrl-C shutdown handling and Windows-specific logging/PID handling are not implemented (Phase 1).
- **Plugin-specific hardening**: NexusDB plugin explicit close/error reporting, atomic marker writes and absolute data dir handling, plus DLL locking/immutable-directory hot-reload behavior remain follow-up work.
- **`plugin-bridge` / `clevis-worker`**: not part of this branch. Those changes are deliberately isolated from PR #10 (`feat/plugin-bridge`) and must be layered after it merges.
