# Clevis Direct ABI Minimal Prototype (design 07)

Branch: `feat/direct-abi-prototype` (isolated worktree off clevis `main@1b65220`).
This is a standalone minimal prototype of the direct same-process C ABI from
`shallow-infra/docs/design/07_CLEVIS_DIRECT_ABI_AND_MEMORY_SERVICE.md`. It does
not modify or replace the existing routed ABI v6 / HostApi v11 path and does
not touch memory ABI v0, engine/model/backend plugin layout, or shallow-infra.

## What was implemented

### 1. Pure C ABI v1 (`crates/foundation/clevis-abi`)

Added to `clevis-abi/src/lib.rs` and exported as a standalone C header
`crates/foundation/clevis-abi/include/clevis_direct_abi.h`:

- `CLEVIS_DIRECT_ABI_VERSION = 1`, descriptor symbol
  `clevis_plugin_direct_v1` (`const ClevisDirectDescriptor* fn(void)`).
- Fixed-width C structs, opaque pointers, no STL/exceptions across the boundary:

| Struct | Size (64-bit) | Key fields |
| --- | ---: | --- |
| `ClevisDirectDescriptor` | 112 | `struct_size`, `direct_abi_version`, `interface_hash`, `artifact_hash[32]`, plugin id/version ptr+len, `capabilities`, `service_count`, `services`, `host_services_abi_version` |
| `ClevisDirectService` | 48 | `struct_size`, `api_version`, service path ptr+len, `vtable`, `vtable_size`, `capabilities` |
| `ClevisHostServices` | 64 | `struct_size`, `abi_version`, `host_ctx`, `plugin_generation`, plugin id ptr+len, `log`/`metric`/`report_error` callbacks |

- Direct status codes `0..10` (`OK`, `INVALID_ARGUMENT`, `NOT_FOUND`,
  `PERMISSION_DENIED`, `UNSUPPORTED_VERSION`, `STALE_GENERATION`, `BUSY`,
  `OUT_OF_MEMORY`, `DEVICE_ERROR`, `NOT_SUPPORTED`, `INTERNAL`) and capability
  bits `DIRECT_CAP_THREAD_SAFE` / `DIRECT_CAP_REENTRANT_CALLBACKS`.
- Each service `vtable` begins with `{u32 struct_size; u32 abi_version;}`
  (checked by the loader); the test contract adds opaque-context create/destroy
  and direct function pointers.
- Rust layout tests assert sizes/offsets and C++ fixtures assert the same sizes
  with `static_assert`.

### 2. Manifest direct declarations (`crates/foundation/clevis-manifest`)

Minimal line syntax added to `Manifest::parse` (old manifests unchanged):

```text
direct provide <path> <api_version> abi <direct_abi_version> trust trusted-native symbol <symbol>
direct import  <path> <api_version> abi <direct_abi_version> trust trusted-native required|optional
```

Validation rules:

- `backend native` and `layer v-kernel` required in v0;
- `trust` must be `trusted-native`;
- each direct provide/import must pair with a regular `provide`/`import` with
  the same path and api version; import `required` must equal regular import
  non-optional;
- duplicate direct paths rejected; direct declarations are folded into
  `Manifest::interface_hash()` (existing manifests without direct declarations
  keep the same hash).

### 3. Loader/registry (`crates/runtime/clevis-core/src/direct/{mod,types,registry,validation}.rs`)

`DirectRegistry` + `DirectPlugin` + `DirectServiceHandle`:

- Load-time one-shot validation: artifact SHA-256 (expected hash and non-zero
  embedded descriptor hash), manifest/descriptor identity, interface hash,
  direct ABI version, struct sizes, service paths/api versions exactly matching
  manifest, vtable header/ABI/size, optional strict signature verification via
  `clevis-trust::verify_library`, descriptor symbol from manifest.
- Execution-domain policy: only `DirectExecution::NativeLocal` (same process,
  native backend, v-kernel, trusted-native). `Process`, `Wasm`, `Worker`,
  `PluginBridge`, `RemoteGroup(_)` are rejected with `DirectError::PolicyDenied`.
  `DirectExecution::from_runtime_target` maps `BackendKind` +
  `bridge_protocol::ExecutionTarget` for a future Runtime hook.
- Dependency resolution: required direct imports resolve once at load against
  already-loaded providers (path + api version); missing required dependency
  fails load with `DependencyMissing`; optional missing imports are skipped.
  Resolved imports pin the provider generation handle.
- Hot path: handles are opaque, generation-bound, and give direct vtable
  pointers. No `HostApi.invoke`, bincode, per-call routing, or per-call
  authorization is used. HostServices callbacks (`log`/`metric`/`report_error`)
  and `plugin_generation` are injected directly.
- Lifecycle: service/import handles increment refcounts; `unload` returns
  `DirectError::Busy` while any handle (including dependent plugin imports)
  exists; after drain the library is closed; old handles cannot be looked up;
  reload creates a new monotonically increasing generation and old-generation
  plugin checks return `STALE_GENERATION`.

### 4. Two C++ cdylib fixtures (`crates/runtime/clevis-core/tests/fixtures`)

- `direct_provider.cpp`: exports both legacy `clevis_plugin_descriptor` /
  `clevis_plugin_entry` (ABI v6, HostApi v11, `CAP_SYNC`) and
  `clevis_plugin_direct_v1`; direct vtable implements opaque create/destroy,
  add, divide (zero divisor returns `INVALID_ARGUMENT` and reports through
  HostServices), call counter, legacy counter, generation check, atomic
  thread-check loop.
- `direct_consumer.cpp`: exports direct descriptor/vtable; binds a
  `ClevisDirectService` C descriptor once and calls provider vtable functions
  directly (mutex-protected); also keeps valid legacy exports.

Integration test `crates/runtime/clevis-core/tests/direct_abi.rs` compiles the
fixtures at test time with `g++ -std=c++17 -O2 -shared -fPIC -fvisibility=hidden`
and passes the manifest-computed interface hash via `-DTEST_INTERFACE_HASH`.

## Test log (2026-12-28, wpp-To-be-filled-by-O-E-M)

Toolchain used: `/home/wpp/.rustup/toolchains/1.101.0-x86_64-unknown-linux-gnu/bin`
(prefix `PATH`; default stable shim unavailable), `g++ 15.2.0`.

Commands and results:

- `cargo check -p clevis-abi -p clevis-manifest -p clevis-core` — pass.
- `cargo test -p clevis-abi -p clevis-manifest` — abi 3 passed; manifest 25
  passed (including 2 new direct parse/validation/hash tests).
- `cargo test -p clevis-core --test direct_abi` — 2 passed:
  - `direct_two_cpp_cdylibs_bypass_routed_path_and_follow_lifecycle`:
    two C++ `.so` direct calls (add/divide/error code), HostServices callback
    counts, legacy `inspect_library` still succeeds, zero HostApi/bincode/legacy
    invoke counters, 8-thread atomic direct calls (16,000 calls), Busy drain
    lifecycle, unload/reload generation 3 + stale generation check.
  - `rejects_hash_abi_interface_dependency_trust_and_execution_mismatches`:
    expected/embedded artifact hash, direct ABI, interface hash, missing
    dependency, missing/wrong symbol, strict unsigned trust, all non-native
    execution domains, process manifest policy rejection.
- `cargo test -p clevis-core` — full package: unit 27 passed; direct_abi 2;
  kernel_p3 6; kernel_p4 4 (existing tests took ~149s); kernel_p5 3;
  remote_generation 2; all passed (old RPC/v-kernel/worker paths compatible).
  After splitting the module into `direct/{mod,types,registry,validation}.rs`
  (each file < 600 lines), `cargo check -p clevis-core` and the direct_abi
  integration tests were re-run and passed.
- `cargo check --workspace` — pass.
- `cargo fmt --all -- --check` — pass after `cargo fmt --all`.

## Limitations / open questions

- The prototype is a standalone `DirectRegistry` API and is not yet wired into
  `Runtime::load_plugin`/`PluginSpec` manifest ingestion or host CLI config; a
  future change must call `validate_direct_policy` from the runtime load path.
- Signature verification uses existing `clevis-trust::verify_library` when a
  trust store is supplied or `TrustMode::Strict`; default `DirectLoadOptions`
  is permissive for unsigned test fixtures. Production must default to strict
  signed/trusted-native policy and ensure system-plugin signing flow.
- Only `layer v-kernel` direct declarations are accepted in v0; other layers
  remain rejected by manifest validation and loader policy.
- The vtable internal layout is a service contract (only header struct_size +
  abi_version are validated by the loader). No formal IDL/versioned method table
  generator exists yet.
- Optional direct imports are parsed/validated and skipped when missing, but
  only the required-dependency path is covered by the core integration test.
- Focused on Linux x86_64 in this worktree; Windows dll loading/ABI tests and
  cross-platform pointer-width layouts are untested.
- No memory service (`ClevisMemoryService`), engine/model/backend plugin
  reorg, or v-kernel host integration changes were made, per scope freeze.
