<div align="center">
  <img src="doc/assets/readme-banner.svg" alt="CLEVIS — Native Plugin Kernel" width="100%" />
</div>

<p align="center">
  <b>English</b> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <b>CLEVIS</b> is a Rust native plugin kernel for agent systems: stable C ABI, path-based structured RPC, uninterrupted generation hot reload, an SQL + KV control plane, declarative apply, and an industrial TUI.
</p>

<div align="center">
  <img src="doc/assets/readme-tagboard.svg" alt="Clevis capability register — 49 technical tags" width="100%" />
</div>

---

## 01 // System Positioning

Clevis is not a collection of business plugins, nor a script runtime. It is a microkernel that loads native shared libraries and turns agent capabilities into independent `.so` plugins with lifecycle, namespaces, permissions and observability built in.

> **DESIGN PRINCIPLE //** The core owns plugin loading, upgrades, call control and interface routing only. Everything else is mounted as a `/system` or business plugin.

| Dimension | Implementation |
| --- | --- |
| Native boundary | `repr(C)` fixed-width ABI, ABI v6 + static `PluginDescriptor`; Rust `cdylib` plugins |
| Call model | Unary RPC plus async task handles, response streams, event bus and shared mmap regions; bincode frames |
| Interface definition | Concise line DSL `.clevis`: `struct`, `state`, `import`, `provide`, `rpc / rpc_async / stream / subscribe / mmap`, `priority`, `concurrency`, `backend` |
| Code generation | `clevis rpc generate` and `clevis sdk generate` emit Rust / C / C++ / TypeScript / Python / Go SDKs + stable IR JSON |
| Hot update | Immutable `RegistrySnapshot` (`ArcSwap`) + generation pool + service-set changes + drain/retire/reaper |
| Control plane | SQL tables `plugins / paths / grants / records / snapshots / audit / applied_resources / meta` |
| Persistence | Dedicated system plugin `/system/nexusdb` with SQL schema v3 + KV hybrid storage |
| Control plane (Kernel) | Single `clevis-host serve` Kernel host; Kernel/v-kernel control methods (`kernel.*`, `vkernel.*`), token-protected control socket and plugin-process worker isolation; legacy HostSystem control/apply APIs removed |
| Observability | `clevis` CLI, `clevis tui` operational console, snapshots/replay/restore, audit log and generation history |

---

## 02 // Capability Matrix

| Kernel capability | Status | Notes |
| --- | --- | --- |
| NativeBackend | ✅ | `dlopen` + `RTLD_LOCAL / RTLD_NOW`; descriptor + ABI validation; multi-instance generation pool |
| ABI v6 | ✅ | Static `PluginDescriptor` (id/version/interface hash/state schema/capabilities); `HostApi` v11 with `caller_id` identity, `caller_mount` effective mount and gateway callbacks `interfaces_list` / `gateway_invoke` / `gateway_audit` |
| Path-based routing | ✅ | Effective mounted routes + logical interface routes; segment-boundary mount validation; priority-based provider selection; aggregate-node prefix grants |
| Structured IDL | ✅ | `struct` fields + `rpc/rpc_async/stream/subscribe/mmap` declarations; stable IR JSON export |
| Typed RPC | ✅ | bincode `encode_typed / decode_typed`; protocol version validation and legacy `bytes` compatibility |
| Legacy: Hot reload | ✅ | Service-set changes, mount remount and config changes reload atomically; reload blocks new leases, drains, runs old `close`, candidate automatic `initial`, then switches routes; failed candidates restore old generation state (or fail closed as `resident_retired`) |
| Rollback | ✅ | Synchronized rollback drains and `close`s the current generation, restores the previous generation (including remote worker slot and its `initial` state restore), then retires the old current generation; snapshot restore also switches routes back |
| Safe retirement | ✅ | No unload while active calls remain; explicit `resident_retired` when dlclose/drain cannot finish |
| v-kernel lifecycle | ✅ | Kernel-global plugin catalog + per-v-kernel pinned installs; `vkernel install/uninstall/config get\|set/start/stop` and grant/revoke; running instances hot-reconcile add/remove/re-pin in place (rebuild fallback) |
| Kernel-global plugin repository | ✅ | One kernel-wide plugin catalog and shared `LibraryCache` across all v-kernels; `clevis plugin load <package-dir>` publishes packages, `clevis plugin catalog` lists selectable plugins, and `clevis vkernel install/uninstall` pins plugins into an instance (running instances hot-reconcile add/remove/re-pin, with rebuild fallback and rollback on failure) |
| Plugin repository manager | ✅ | `/common/plugins-repo` maintains inventory and enable intent, file remote sources, and portable single/bundle ZIP export/import with SHA-256/interface verification, strict archive allowlists, transactional replace/rollback and idempotent byte-identical imports |
| CI/CD artifact builder | ✅ | `/common/cicd` resolves profiles/plans and builds installer artifacts (Linux DEB/RPM, Windows NSIS EXE); release workflow uses independent `clevis-packager` to scan the staged package repo and build selected installers (portable `plugin_bundle` ZIP is not part of the new release workflow) |
| Plugin process isolation | ✅ | `/system/plugin-bridge` routes plugin generations to worker groups by path policy; the plugin embeds the worker runtime and re-execs the host in generic `plugin-process` mode (no standalone `clevis-worker` binary); remote generation calls cross the bridge with host-side routing and authorization |
| Shared services & storage abstraction | ✅ | Protected `/common/**` namespace and host-managed `plugins/common`; `/common/storage` maps request path to a collision-free DB namespace, hiding DB/tables from callers while storage uses bootstrap permission on `/system/nexusdb/record` |
| Shared registry | ✅ | `/common/registry` enforces owner-namespace writes, resolves launch intents by stable id, persists via `/common/storage`, migrates v1 entries, and stores explicit localized text, PNG icons and desktop package metadata; registry v2 schema stays compatible while autostart registrations live in a separate versioned store |
| Controlled gateway | ✅ | Trusted provider `/common/clevis-gateway` v1 exposes `discover/describe/invoke` (JSON↔bincode/schema); checks real-caller grants + manifest import + `/system/**` system boundary, executes targets as the real caller, audits `gateway.*` actions, HostApi v11 |
| Desktop entry packaging | ✅ | `clevis-desktop` bootstraps the Kernel host (auto-creating profile and `default` v-kernel with `ui-bridge,ui-renderer`), opens the GPUI desktop window and supports Kernel-linked compact mode via `--compact` / `ui-renderer.window_mode` (900×640); installers bundle the R icon, desktop/Start Menu shortcuts (`Clevis`, `Clevis Compact`) and Linux `.desktop`/hicolor entries |
| Kernel desktop entry | ✅ | Installers ship `clevis-host` (Kernel host), `clevis-desktop` (GPUI launcher), CLI and plugins; no headless/legacy HostSystem mode or host startup autostart; `clevis-desktop --compact` works against an already-running Kernel by persisting `window_mode` into the default v-kernel; on Windows the launcher stays resident in the notification area with a tray menu to open the standard/compact window, restart `clevis-host` or exit, and repeated launches signal the running tray |
| Lifecycle interfaces | ✅ | Top-level `initial { ... }` exposes plugin-defined methods at `/common/initial/<plugin_id>`; standard `rpc initial(bytes) -> bytes` runs automatically after load/reload (and on rollback recovery) to restore state persisted by `close { ... }`; `close` receives `/common/close/<plugin_id>` before unload/reload/rollback retirement |
| Permission storage | ✅ | SQL `grants` explicit grants + `scope_policies` defaults; effective = direct + inherited; Runtime uses `ArcSwap` explicit/inherited stores |
| Permission boundary | ✅ | Explicit `trust_class`; ordinary plugins can never mount or receive `/system/**`; system admission requires verified signature unless from host-managed `system/**`; runtime guard blocks system calls |
| Aggregate-node scopes | ✅ | Grant on `/team/alpha` covers its whole subtree (segment boundary); scope policy grants inherited by plugins mounted below; remove/remount recomputes effective permissions |
| Legacy: System admission | ✅ | `plugin.admit` verifies signature/hash and promotes a plugin to `trust_class=system`; tampered artifacts fail closed on restart; audit recorded |
| Control socket auth | ✅ | Unix socket + token file mode 0600, peer UID check, authenticated `ControlEnvelope`; audit table records actions |
| Plugin state | ✅ | `host.state_get/set/delete` → host adapter → KV `state\0...`; schema migration hook on reload |
| System persistence | ✅ | `/system/nexusdb` mounted by default, SQL schema v3 migrations, `trust_class`, `scope_policies`, audit/applied tables, snapshots by seq |
| Declarative apply | ✅ | Multi-namespace YAML, dry-run, prune, `Delete`, mount routing, grant replacement, trust verification |
| Config management | ✅ | `clevis.conf` env refs + hot reload; plugin config get/set + hot apply; `retire_delay_ms`/`drain_timeout_ms`/default concurrency |
| Trust & supply chain | ✅ | SHA-256 artifact/interface hashes, Ed25519 detached signatures, permissive/strict trust policy, immutable install layout |
| Async / streaming RPC | ✅ | Host `TaskHandle`, response streams, event bus (subscribe/publish/poll), shared mmap regions; SDK host callbacks |
| BuildBackend | ✅ | Cargo / npm / Git / Local backends, provenance `artifact.json`, `clevis build`, install/update packages |
| Multi-language SDK | ✅ | Rust / C / C++ / TypeScript / Python / Go generators, modes client/server/both/types/docs, `sdk check` |
| Plugin backends | ◐ | Capability token authority + policy; Native executes; Process/Wasm capability tokens defined but execution isolation is Stage 3 |
| TUI | ✅ | Focused two-layer path preview, k9s-inspired dark palette, 500 ms refresh; command palette, actions, audit/history/config overlays |
| UI composition | ✅ | `/ui/bridge` hub with owner-scoped declarative surfaces and action callbacks; optional embedded `ui-renderer` plugin mounted at `/ui/render/r-gpui` (GPUI library, under the `/ui/render/*` renderer namespace) composes level-by-level folder navigation with compact breadcrumbs (for deep paths), an initial rooted directed dependency graph (`Clevis Host` root, zoom/pan and focus-highlighted import links), a dynamic Inspector brief with Open details opening the full multi-page detail, and collapsible Activity with remote plugin surfaces; `/ui/render/r-gpui` exposes self-screenshot plus agent-ready `elements` listing (including graph nodes, text inputs and category rows), stable-ID `click` dispatch and `type_text` single-line text injection; protocol v1 supports a backward-compatible `text_input` node (Enter submit, optional blur `change_action`, IME/CJK input); protocol v1 adds backward-compatible optional `image`/`svg` nodes (inline PNG/SVG base64 data URIs only), root-layer `overlay` (anchor/z/tween/motion, window-clipped, no OS window), `scroll` containers and `UiContribution.chrome` (`plain` hides the remote REMOTE marker); test-only `CLEVIS_UI_DEMO_FIXTURE=media` publishes three-column home surfaces with embedded PNG/SVG and a bottom-right pet overlay, verified by `scripts/e2e-ui-media.sh`; UI chrome localizes to English/Simplified Chinese via `CLEVIS_UI_LANG`/system locale with a CJK font fallback stack; design-system layer adds semantic tokens (spacing 4/8/12/16/24/32, radius 6/10/14/18, type 11/12/13/14/16/20, three elevations, focus ring, motion durations) and backward-compatible component nodes (`icon` set, `icon_button`, `avatar`, `section_header`, `list_row`, `toolbar`, `tabs`, `card`, `code_block`, `tool_call_card`, `empty_state`, `spinner`, `composer`) rendered by r-gpui |

---

## 03 // Architecture Profile

<div align="center">
  <img src="doc/assets/readme-architecture.svg" alt="Clevis system topology" width="100%" />
</div>

### 03.1 Layered Workspace

`crates/` is split into three dependency layers. The host never links any concrete storage engine:

~~~text
crates/
  foundation/                        stable contracts (no runtime dependency)
    clevis-abi/                      C ABI, status codes, HostApi / PluginApi
    clevis-rpc/                      RPC frames, permission table, ControlSnapshot types
    clevis-manifest/                 .clevis DSL parser, validation, mount/interface hashing
    clevis-codegen/                  IDL IR + Rust/C/C++/TypeScript/Python/Go generators
    clevis-trust/                    SHA-256 hashing, Ed25519 signatures, trust policy
    clevis-ui/                       declarative UI document protocol, validation and ordering
  runtime/                           runtime layer
    clevis-core/                     lib.rs · runtime.rs · loader.rs · host_api.rs · events.rs · regions.rs · tasks.rs · backend.rs
    clevis-plugin-sdk/               export macro, HostContext, descriptor/stream/event/shm helpers
    clevis-build/                    BuildBackend trait + Cargo/npm/Git/Local backends
  app/                               application layer
    clevis-host/                     Kernel control host (`serve`) + generic `plugin-process` entry
    clevis-desktop/                  cross-platform desktop launcher (opens Kernel and default v-kernel GPUI window; `--compact` small window)
    clevis-packager/                 standalone release packager for DEB/RPM/NSIS installers
    clevis-cli/                      CLI commands and actionable TUI
    clevis-ui-gpui/                  GPUI renderer library embedded by the ui-renderer v-kernel plugin
plugins/
  example/
    plugin-a/                        /demo/a (v1 / v2 feature core demo plugin)
    plugin-b/                        /demo/b (dependency demo plugin)
    storage-demo/                    /demo/storage-demo (persists via /common/storage, exercises initial/close hooks)
    gateway-client/                  /demo/gateway-client (ordinary gateway e2e caller and typed/echo/slow/cancelled target)
  sys/
    cli-control/                     /system/cli/* legacy control-plane plugin
    nexusdb/                         /system/nexusdb (SQL + KV hybrid store)
    plugin-bridge/                   /system/plugin-bridge (worker groups, path policies, embedded plugin-process runtime)
  common/
    storage/                         /common/storage (path-mapped shared storage using /system/nexusdb/record)
    storage-data/                    kernel-public storage facade
    registry/                        /common/registry (owner-namespaced shared registry)
    plugins-repo/                    /common/plugins-repo (inventory, enable intent, portable package export/import)
    cicd/                            /common/cicd (artifact selection, plugin bundles and native installers)
    clevis-gateway/                  /common/clevis-gateway (controlled interface discovery and real-caller checked invoke gateway)
  ui/
    ui-bridge/                       /ui/bridge (UI composition relay)
    ui-demo/                         /ui/ui-demo (demo UI contributor)
    render/
      r-gpui/                        /ui/render/r-gpui (optional embedded GPUI renderer + self-screenshot)
~~~

Dependency direction is strictly downward: `foundation → runtime → app`. Plugins depend on `foundation` and `runtime` and never on the host binary; `plugin-bridge` is the system-plugin exception that also embeds the `clevis-worker` library and starts workers by re-executing `clevis-host plugin-process` (there is no standalone `clevis-worker` binary).

### 03.2 Core Data Flow

~~~text
Operator (clevis-desktop / CLI / TUI)
        │  control IPC (Unix socket on Linux; loopback TCP + token on Windows)
        ▼
clevis-host serve ── Kernel (profile · metadata · catalog · stores · kernel-public services)
        │
        ├─ default v-kernel ── ui-bridge · ui-renderer · ui-demo · plugin-bridge
        └─ isolated v-kernel runtimes (independent plugins, grants, bridge socket and workers)
             │
             ▼
Plugin .so / .dll ── /ui/bridge · /ui/render/r-gpui · /ui/ui-demo · /system/plugin-bridge · /system/nexusdb · /system/storage-data
~~~

---

## 04 // Protocol & Plugin Development

### 04.1 `.clevis` Manifest

~~~clevis
plugin plugin-a 0.1.0
description Demo native plugin with RPC, state and streaming capabilities
mount /demo/a
state 1

struct RememberRequest {
  key: string
  value: string
}

struct RememberResponse {
  key: string
  value: string
}

import /demo/b 1 {
  description Ping dependency provided by plugin-b
  ping
}

provide /demo/a 1 {
  description Demo business service A exposed by plugin-a
  rpc ping(bytes) -> bytes
  rpc call_b(bytes) -> bytes
  rpc remember(RememberRequest) -> RememberResponse
  rpc recall(RememberRequest) -> RememberResponse
}
~~~

`description` is mandatory for the plugin and for every `import` / `provide` interface; it is carried into control snapshots, the stable IDL IR JSON and generated SDK documentation. Code generation bakes the plugin description and every interface description into the generated bindings (`PLUGIN_DESCRIPTION`, per-interface `DESCRIPTION`, `INTERFACES` metadata), and the build step records them in `artifact.json`, so an integrator can read capabilities without parsing the manifest. A plugin may only call the interfaces it declared under `import` (plus the interfaces it provides itself); any other call is rejected with `POLICY_DENIED` instead of being routed. Manifest extensions include `priority N`, `concurrency N`, `layer v-kernel|kernel-public|kernel-internal`, `requires kernel <service> <version>`, `backend native|process|wasm`, `build cargo|npm|git|local`, `artifact PATH`, optional imports (`import /path 1 optional { ... }`), lifecycle blocks `initial`/`close`, and method kinds `rpc`, `rpc_async`, `stream`, `subscribe`, `mmap`. The standard lifecycle method `rpc initial(bytes) -> bytes` is called automatically by the host; other `initial` methods remain external-only.

A multi-plugin repository may add a root-level `bundle.clevis` index while each listed directory keeps its own `plugin.clevis`:

~~~clevis
bundle clevis-banana 0.1.0
description Banana agent plugin bundle
plugins {
  plugins/agent/context
  plugins/agent/tools
}
~~~

When discovery finds a `bundle.clevis` (at the plugin root or in a subdirectory), it loads the listed plugin directories in manifest order and stops recursively scanning that bundle directory. It rejects missing directories/manifests, duplicate listed directories, duplicate plugin ids, duplicate mount/service paths across plugins and paths escaping the bundle root; errors name the bundle file and the plugin path. Directories without `bundle.clevis` keep the legacy recursive discovery, and `clevis rpc generate|check <bundle-dir>` processes every listed plugin.

### 04.2 Generated Bindings & SDKs

~~~bash
clevis rpc generate plugins/example/plugin-a
clevis rpc check    plugins/example/plugin-a
clevis idl export   plugins/example/plugin-a --out plugin-a.idl.json
clevis sdk generate plugins/example/plugin-a --lang rust --mode both --out sdk/rust
clevis sdk check    plugins/example/plugin-a --lang rust --mode both --out sdk/rust
~~~

Generated Rust code includes:

- `pub const STATE_SCHEMA`, `INTERFACE_HASH`, `PLUGIN_ID`, `PLUGIN_VERSION`;
- a `types` module with `Serialize / Deserialize` structs;
- typed clients in `imports::<service>::Client` (sync, async task handles and streams);
- path, method and kind constants in `provides::<service>`;
- `clevis sdk generate` additionally emits C, C++, TypeScript, Python and Go SDK files plus `sdk.json` with file hashes, interface hash and generator version.

The C++ output ships a self-contained C++17 runtime (`include/clevis_plugin.hpp`, exact `ABI 6` / `HostApi v11` layouts and bincode helpers) and, for `server`/`both` in-process mode, a compilable `src/plugin_main.cpp` entry point exporting `clevis_plugin_entry` / `clevis_plugin_descriptor` via `CLEVIS_PLUGIN_ENTRY`. Build with `g++ -std=c++17 -fPIC -shared -Iinclude src/*.cpp -o libplugin.so`; see [`doc/cpp-plugin-sdk.md`](doc/cpp-plugin-sdk.md) for the file matrix, wire tags (`Option` is a u8 tag, `Result`/enum is u32), two-stage buffers and the `g++`/`dlopen` round-trip test.

### 04.3 Plugin-side Entry Point

~~~rust
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{RpcError, RpcRequest};

struct PluginA {
    host: HostContext,
}

impl Plugin for PluginA {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self { host })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        // path dispatch + typed decode + business logic
        let _ = &self.host;
        Err(RpcError::new("NOT_FOUND", "unknown method"))
    }
}

export_plugin!(PluginA, "plugin-a", "0.1.0");
~~~

`export_plugin!` emits both `clevis_plugin_entry` and a static `clevis_plugin_descriptor` export. The loader verifies descriptor size, ABI version, API min/max, plugin id/version, interface hash, state schema and artifact digest before creating instances. The kernel keeps one global plugin repository/catalog and one shared `LibraryCache` for all v-kernels; `clevis plugin load <package-dir>` publishes into that repository, `clevis plugin catalog` lists loadable v-kernel plugins, and `clevis vkernel install <id> <plugin_id>` / `uninstall` attach a repository plugin to a specific instance (running instances hot-reconcile add/remove/re-pin, with rebuild fallback and rollback on failure). See `doc/rpc-v1.md` §9. In the desktop UI, **Settings → Core** shows the currently active instances and lets you switch between them to inspect each instance's mounted plugin tree (`vkernel.plugins`).

### 04.4 ABI v6 HostApi

| Callback | Purpose |
| --- | --- |
| `invoke` | Call another route with host permission checks and routing |
| `invoke_async / task_await / task_status / task_cancel` | Async RPC task handles bound to a generation lease |
| `invoke_stream / stream_next / stream_cancel` | Streaming RPC chunks |
| `reload` | Request a new generation load from a control plugin |
| `status` | Read current and retired generation state, tasks and streams |
| `state_get / state_set / state_delete` | Per-plugin isolated durable state |
| `grant / revoke` | Update the runtime permission table online |
| `permissions` | Read the current permission snapshot |
| `plugin_mounts` | Read apply-managed mount overrides for control snapshots |
| `event_publish / event_subscribe / event_poll / event_unsubscribe` | Host event bus with topic-pattern permissions |
| `shm_create / shm_map / shm_unmap` | Host-owned mmap shared regions bound to generation lifetime |
| `caller_id / caller_mount` | HostApi v7/v8 caller identity and effective mount path |
| `interfaces_list / gateway_invoke / gateway_audit` | HostApi v11 controlled-gateway callbacks (introduced on the v9 prefix): active interface catalog, real-caller-authorized unary forwarding and forced-actor audit |

Protocol validation rejects requests whose version does not match `RPC_VERSION`; `RpcRequest`, control envelopes and descriptor fields carry explicit versions. `export_plugin!` emits both `clevis_plugin_entry` and a static `clevis_plugin_descriptor` export. The loader verifies descriptor size, ABI version, API range, id/version, interface hash, state schema and artifact digest before creating instances. The current and only supported HostApi standard is **v11** (`ABI_VERSION` stays 6, descriptor `api_min=api_max=11`): after the gateway callbacks the tail is `vkernel_id`, `kernel_data_call`, `kernel_service_call` (multi-instance/v-kernel) then `bridge_call` (plugin-bridge/worker). There is no v9/v10 compatibility or effective-version downgrade: every legacy range (`1..=9`, `9..=11`, `10..=11`, `10..=10`, …) is rejected with `AbiMismatch` by both the loader and the embedded worker runtime; rebuild such plugins with the v11 SDK (see `doc/rpc-v1.md`).

---

## 05 // Hot Reload & Generation Lifecycle

~~~text
           ┌──────────┐   load + health check   ┌──────────┐
candidate →│ Preparing │ ──────────────────────▶ │ Accepting │← current
           └──────────┘                         └────┬─────┘
                                                     │ reload / rollback
                                                     ▼
                                               ┌──────────┐
                                               │ Draining │  no new leases
                                               └────┬─────┘
                                                    │ active_calls == 0
                                                    ▼
                                               ┌──────────┐
                                               │ Retired  │  release / dlclose
                                               └────┬─────┘
                                        ┌───────────┴───────────┐
                                        ▼                       ▼
                                  ┌──────────┐          ┌─────────────────┐
                                  │ Unloaded │          │ ResidentRetired │
                                  └──────────┘          └─────────────────┘
~~~

| State | Behavior |
| --- | --- |
| `preparing` | Candidate generation loaded, ABI-checked, constructed |
| `accepting` | Accepts new leases |
| `draining` | Stops accepting new calls; waits for active calls |
| `retired` | Instance closed; waits for the reaper to unload |
| `unloaded` | `.so` removed from process mappings |
| `resident_retired` | dlclose failed or active threads blocked unload; surfaced explicitly |

Hot reload guarantees:

- Old requests finish on the old generation; new requests wait during the handoff and then route to the new generation;
- Reload is a synchronized handoff: block new leases → drain in-flight calls → run old `close` → migrate state → run candidate automatic `initial` → switch routes; drain timeout or close error restores the old generation, close timeout marks it `resident_retired`, and candidate failure restores the old generation (including worker slot and its `initial` state) or fails closed as `resident_retired` if recovery fails; hook self-calls during handoff return an explicit `POLICY` error;
- For remote worker generations the old `close` runs before the candidate replaces the worker slot; candidate failure restores the old worker slot and runs its `initial` rollback hook;
- Candidate load, descriptor check, health check and optional state migration complete before commit;
- Service-set changes are allowed; routes are rebuilt atomically with provider conflict/priority checks;
- Failed candidates never pollute current routes and keep the current generation;
- Previous generation can be restored within the rollback window or via snapshot restore;
- Multiple plugin instances per generation (`concurrency N`) let independent calls run in parallel;
- Online `unload/disable` removes routes immediately, drains or returns `resident_retired`, and persists `enabled=false`.
- `reaper` threads hold only a weak runtime reference, so rollback windows never keep DB handles alive.

---

## 06 // System Storage Plugin: NexusDB

`/system/nexusdb` is mounted by default as a system plugin (crate `clevis-system-nexusdb`, pinned NexusDB rev `3138e8d`). The host does not link NexusDB directly; core depends only on the `StateStore` abstraction, and the host `PluginStateStore` adapter forwards `host.state_*` to `/system/nexusdb/host`.

### 06.1 Service Responsibilities

| Service | Backend | Permission |
| --- | --- | --- |
| `/system/nexusdb/host` | KV `kv` | internal `host` only (get/set/delete/list prefix) |
| `/system/nexusdb/control` | SQL tables | internal `host` only (plugins/paths/grants/scope policies, snapshots by seq, audit, applied resources) |
| `/system/nexusdb/record` | SQL `records` | `host` and bootstrap-authorized `storage` |
| `/system/nexusdb/kv` | KV `kv` | internal `host` only |
| `/system/nexusdb/admin` | SQL + KV | internal `host` only (`flush`, `stats`, `schema`) |

Ordinary plugins can never be granted `/system/**` services; they access durable state only through `host.state_get/set/delete`.

### 06.2 SQL Tables

~~~sql
schema v3 (meta.schema_version = 3; v1 -> v2 -> v3 rebuilds plugins without ALTER TABLE)
plugins    (plugin_id PK, version, mount, manifest_path, library_path,
            enabled, auto_load, artifact_hash, state_schema, priority,
            concurrency, declared_mount, trust_class, updated_at)
paths      (path PK, plugin_id, kind, version)
grants     (plugin_id, service, UNIQUE(plugin_id, service))  -- explicit grants, path subtree
scope_policies (scope PK, required_trust, default_grants TEXT / JSON, updated_at)
records    (namespace, record_key, format_version, schema_version,
            payload BLOB, updated_at, UNIQUE(namespace, record_key))
snapshots  (seq PK, timestamp_ms, reason, payload TEXT / JSON, retention 64)
audit      (seq PK, timestamp_ms, actor, action, target, outcome, detail)
applied_resources (namespace, kind, name, spec_hash, UNIQUE(namespace, kind, name))
meta       (meta_key PK, meta_value)
~~~

### 06.3 KV Layout

| Physical key | Writer | Value |
| --- | --- | --- |
| `state\0{plugin_id}\0{key}` | `/system/nexusdb/host` | Opaque plugin state bytes |
| `config\0{plugin_id}` | `/system/nexusdb/host` | Plugin config snapshot |
| `kv/{namespace}/{key}` | `/system/nexusdb/kv` | Arbitrary binary value |

### 06.4 Configuration & Shard Lock

~~~conf
# clevis.conf
plugin_dir ./plugins
data_dir ./.clevis-data
control_socket ./.clevis-control.sock
db_shards 1

# environment references are supported too
# plugin_dir ${CLEVIS_PLUGIN_DIR}
# data_dir ${CLEVIS_DATA_DIR}
# db_shards ${CLEVIS_DB_SHARDS}
~~~

- Precedence: CLI > config file > environment fallback > defaults;
- `clevis.conf` is bootstrap-only; it never overwrites authoritative control-plane state in the DB;
- Plugin discovery writes only changed `plugins / paths` records and preserves apply-managed `mount / enabled / autoLoad`;
- Ordinary plugin `config\0{plugin_id}` is written only on first init or explicit update; later startups reuse the DB value without overwriting;
- `db_shards` defaults to `1` and must be in `1..=available_parallelism()`; first open writes a `.clevis-shards` marker and later mismatches fail fast instead of silently losing data;
- NexusDB routes keys as `hash % shards` without persisting placement, so an existing data dir cannot change shard count in place.

---

## 07 // Permission Model & Legacy HostSystem Notes

> **Legacy note:** the legacy HostSystem control plane (SQL grant/scope/admit/apply/online hot-reload/autostart/launch methods) has been removed. Current control surface is Kernel/v-kernel (`kernel.*`, `vkernel.*`); see `skills/clevis-dev-skills/SKILL.md` and `doc/clevis-vkernel.md`. The subsections below document retained storage/runtime permission primitives and historical HostSystem behavior.

### 07.1 Permission Model

- Internal `host` gets all `/system/nexusdb/*` services; `cli` and `cli-control` get `/system/cli/*`; `cli` also gets `/ui/bridge`, `/ui/render` and `/common/initial`; `storage` gets `/system/nexusdb/record`; bootstrap grants stay in memory and, except the system grant for `storage`, are never written to SQL `grants`;
- Explicit grants are stored in SQL `grants` as `(plugin_id, service)`; a grant covers the node itself and its descendants on segment boundaries (`/team/alpha` matches `/team/alpha/a`, never `/team/alpha2`);
- Aggregate-node `scope_policies` define `default_grants` inherited by every plugin mounted below that scope; effective grants = explicit grants + ancestor policy defaults; scope writes run in explicit SQL transactions for crash durability;
- `clevis scope list|get|set|remove` manages aggregate policies; `/system` is seeded with `required_trust=system` and empty defaults (least privilege); default templates may not cover `/system/cli/grant` or `/system/cli/revoke`;
- `trust_class` is explicit (`ordinary`/`system`) and persisted in `plugins`; it is never inferred from a declaration or mount path. Host-managed packages under `<plugin_dir>/system/**` are system sources; other system plugins must be admitted with a verified signature;
- `clevis plugin admit <id> --mount /system/<path>` is an authenticated admin operation: it revalidates manifest/hash/signature, reloads with `system=true`, persists `trust_class`, writes snapshot/audit; plugins have no host callback for admission or remount;
- Ordinary plugins can never mount under `/system`, never receive `/system/**` grants, and the runtime rejects any `/system/**` call by an ordinary identity even if a malformed grant exists; `/` grants and wildcards are rejected;
- Controlled gateway `/common/clevis-gateway` (`plugins/common/clevis-gateway`, v1) exposes `discover/describe/invoke`: the real caller needs an explicit or scope-inherited grant on the gateway and, for plugin identities, a manifest `import` covering it; `invoke` checks targets with `runtime.allows` for the real caller (including the `/system/**` system boundary, so ordinary plugins still cannot call system services even with a malformed grant), forbids self-invocation, and runs targets with the real caller's `caller_id`/`caller_mount`; `gateway.discover/describe/invoke` audit events are written with a host-forced actor, see `doc/clevis-gateway.md`;
- Online `clevis grant / revoke` normalizes paths, updates runtime explicit grants (`ArcSwap`) immediately, reports `effective` after ancestor inheritance, and persists explicit grants (system explicit grants are only kept for system callers);
- Snapshot output includes `trust_class`, direct `grants`, `inherited_grants`, `effective_grants`, and `scope_policies`; snapshot restore never rewinds system plugins/trust and rejects tampered system artifacts on restart. TUI reads effective authorization through the authenticated control socket.

### 07.2 YAML Apply (legacy HostSystem; removed from current host)

~~~bash
clevis apply -f resources.yaml --socket .clevis/control.sock
~~~

~~~yaml
apiVersion: clevis/v1
kind: Plugin
metadata:
  name: plugin-a
spec:
  mount: /team/alpha/a
  manifest: plugin-a/plugin.clevis
  library: plugin-a/libclevis_plugin_a.so
  version: "0.1.0"
  enabled: true
  autoLoad: true
---
apiVersion: clevis/v1
kind: Grant
metadata:
  name: plugin-a
spec:
  services:
    - /demo/b
~~~

Semantics:

- `Plugin` uses `metadata.name` as the plugin id; omitted fields preserve existing values;
- `mount` overrides the display/mount path in SQL `paths`, DB snapshots and TUI snapshots (via `plugin_mounts`), and persists across reload and restart;
- A new plugin with `manifest` is loaded automatically; changing `library / manifest` of a loaded plugin triggers reload;
- `Grant.services` is the full desired ordinary grant set for that plugin; apply replaces old grants and takes effect immediately;
- `/system/**` grants, mounts under `/system`, and changes to `host / cli / cli-control` are rejected;
- Mount changes immediately rebuild real runtime routes (effective path = mount + suffix; logical interface path stays resolvable for imports);
- `--dry-run` validates and prints the plan without mutating runtime or DB;
- `--prune` deletes previously applied resources absent from the new document in the same namespace;
- `kind: Delete` with `spec.targetKind: Plugin|Grant` performs explicit deletion;
- Multiple namespaces (`metadata.namespace` or `--namespace`) are tracked independently in `applied_resources`;
- `Plugin` supports `priority` and `concurrency`; equal-priority providers/mount overlaps are rejected;
- Every apply appends an `apply` snapshot and audit event.

---

## 08 // CLI & TUI

### 08.1 Command Matrix (Kernel entry points)

> Legacy HostSystem commands (`plugin.reload/enable/unload` map to Kernel v-kernel restart/install/uninstall; `plugin disable/rollback`, `apply`, `plugin admit`, `scope`, `registry package`, `launch.package`, `autostart` return `NOT_SUPPORTED` on the Kernel host); see `skills/clevis-dev-skills/references/cli-workflows.md` for the full current CLI.

| Command | Purpose |
| --- | --- |
| `clevis rpc generate <plugin-dir|bundle-dir>` | Generate Rust types and clients from `.clevis` (all plugins for a bundle) |
| `clevis rpc check <plugin-dir|bundle-dir>` | Verify generated bindings are up to date (all plugins for a bundle) |
| `clevis plugin load <package-dir>` / `plugin catalog` | Publish plugin package into kernel-global catalog / list selectable plugins |
| `clevis vkernel install\|uninstall <id> <plugin>` | Pin/unpin kernel catalog plugins into a v-kernel instance |
| `clevis vkernel list\|status\|start\|stop <id>` | List/control v-kernel instances |
| `clevis plugin status --socket PATH` | Kernel catalog snapshot (`backend: kernel`); per-plugin `enabled` means installed in current v-kernel and `state` is instance-derived (`running`/`installed`/`available`) |
| `clevis audit [--limit N] [--plugin-id ID] [--action NAME]` | Query Kernel audit log (filtered by object/plugin and operation) |
| `clevis vkernel grant\|revoke <id> <plugin-id> <service>` | Grant/revoke service path access for a plugin inside one v-kernel |
| `clevis vkernel config get\|set <id> <plugin-id>` | Read/write persisted plugin config KV for a v-kernel instance (applied on next instance start) |
| `clevis build <source> [--backend cargo|npm|git|local]` | Build immutable signed-ready artifact package with provenance |
| `clevis trust keygen|sign|verify` | Ed25519 key generation, detached library signing, trust inspection |
| `clevis idl export`, `clevis sdk list|generate|check|pack` | Stable IR JSON and multi-language SDK generation |
| `clevis backend list|info|capabilities` | Inspect build backends and plugin backend/capability-token matrix |
| `clevis call <service> <method>` | Direct routed RPC call via authenticated host control |
| `clevis-desktop [--compact]` | Bootstraps Kernel host + `default` v-kernel and opens GPUI desktop/micro window |
| `clevis-packager --workspace DIR --config FILE --profile core --artifacts ...` | Independent release installer builder (DEB/RPM/NSIS) |
| `clevis-host serve [--config-root DIR] [--plugin-dir DIR] ...` | Single cross-platform Kernel host; auto-creates/starts default v-kernel |

| Windows preview | See [doc/windows-support.md](doc/windows-support.md) for Phase 0 Windows compatibility scope, verification and remaining gaps |

### 08.2 TUI Preview

<div align="center">
  <table>
    <tr>
      <td align="center"><b>Focused tree · two-layer path preview</b><br/><img src="doc/assets/tui-tree-layers-120x36.png" alt="TUI tree layers" width="560" /></td>
      <td align="center"><b>Plugin detail · Inspector</b><br/><img src="doc/assets/tui-detail-120x36.png" alt="TUI plugin detail" width="560" /></td>
    </tr>
    <tr>
      <td align="center"><b>Service list · interfaces</b><br/><img src="doc/assets/tui-list-120x36.png" alt="TUI list" width="560" /></td>
      <td align="center"><b>Search filter</b><br/><img src="doc/assets/tui-search-120x36.png" alt="TUI search" width="560" /></td>
    </tr>
  </table>
</div>

TUI design: Tokyo-night inspired dark layered palette, no tree connector glyphs, deep blue selected row with a left blue marker, two-layer path preview around focus, 500 ms auto refresh. It is now actionable: `: ` command palette, `R` reload, `B` rollback, `U` unload, `D` disable, `E` enable, `a` audit, `H` generation history, `c` config view, `?` help; aggregate-node detail shows trust domain, scope policy and covering subtree grants; `grant/revoke <caller> [path]` default to the selected node, `scope [path] [grants...]` updates scope defaults and `admit <id> /system/<path>` requires confirmation. Dangerous actions require a confirmation overlay.

---

## 09 // Quick Start & Verification

### 09.1 Environment

- Linux (NativeBackend uses `dlopen` and Unix control socket);
- Windows (`x86_64-pc-windows-msvc`, Rust 1.100.1 + MSVC Build Tools): single implementation for host/CLI/plugins/plugin-bridge/worker; see [doc/windows-support.md](doc/windows-support.md) for the platform layer, validation status and remaining gaps;
- Rust toolchain `1.100.1` (workspace edition 2021); GPUI 0.3 needs it;
- Linux GPUI linking needs `libxkbcommon-x11` development files;
- NexusDB is built from a pinned Git rev `3138e8d`.

### 09.2 Build & Demo

~~~bash
# Build the whole workspace (CLI, host, plugins)
cargo build --release --workspace

# End-to-end stages:
#   stage 1 dual-plugin RPC
#   stage 2 hot reload / rollback / retire
#   stage 3 default nexusdb mount, SQL+KV persistence, online grant/revoke,
#           apply, restart recovery
./scripts/demo.sh
./scripts/verify-extended.sh
./scripts/verify-permissions.sh
./scripts/verify-storage.sh    # /common/storage path mapping, synchronized close/initial memory-state handoff
./scripts/verify-vkernel.sh    # kernel-global repo catalog, vkernel create/start/stop and instance isolation
./scripts/verify-plugin-bridge.sh # plugin-bridge worker policy and remote generation routing
./scripts/verify-vkernel-bridge.sh # vkernel + plugin-bridge plugin-process worker isolation
./scripts/verify-registry.sh   # /common/registry v2, localization, v1 migration and persistence
./scripts/verify-gateway.sh    # /common/clevis-gateway trust/permissions, JSON↔bincode/schema and audit
./scripts/verify-package.sh    # launch, desktop entries, DEB/RPM/NSIS/portable packaging, autostart install/uninstall and restart trigger
./scripts/verify-autostart.sh  # autostart store/CLI, host restart triggers, disabled/failure isolation, removal
./scripts/verify-ui.sh     # UI bridge protocol, callbacks and composition
./scripts/verify-ui-conflicts.sh # bridge mount preflight and MOUNT_CONFLICT rejection
./scripts/demo-ui.sh       # host + grants + GPUI renderer window
# real GPUI Launch Guides page e2e (Xvfb/X11):
xvfb-run -a -s "-screen 0 2000x1200x24" ./scripts/e2e-ui-launch.sh
~~~

The demo assembles plugin packages under `.clevis/plugins` and writes an environment-variable `.clevis/clevis.conf`. `verify-extended.sh` additionally covers strict signatures, socket auth/permissions, mounted routing, config hot reload, snapshot replay/restore, prune/Delete/multi-namespace apply, build/install/restart, plugin state schema 1→2 migration, audit, benchmark and build backends/C/C++/Go/Python SDK checks. `verify-permissions.sh` covers aggregate-node subtree grants, scope-policy inheritance, system admission signatures, ordinary-plugin system denial, restart persistence and tampered-artifact fail-closed. `verify-registry.sh` covers `/common/registry` owner-namespace write isolation, privileged overrides, launch id conflicts/resolution and restart persistence. `verify-storage.sh` covers the protected `/common` shared namespace, storage system trust and DB grant, path-to-namespace mapping with caller isolation, external `initial` calls, synchronized `close`/`initial` memory-state handoff on reload, and `close` persistence before unload; `verify-p4.sh` covers the kernel repository, vkernel pin/upgrade/rollback and kernel-public services; `verify-p5.sh` covers the GPUI multi-window and Kernel/Data settings UI; `verify-vkernel-bridge.sh` covers plugin-process worker isolation. `verify-gateway.sh` covers `/common/clevis-gateway` trust classification, denial without grant/import, `discover/describe` with `input_schema`/query filtering, ungranted target and system-boundary denial, typed/optional/bytes calls, real caller/mount propagation, non-leaking argument errors, `NOT_FOUND/METHOD_NOT_FOUND/VERSION_MISMATCH/TIMEOUT/CANCELLED`, large-payload audit redaction, scope-inherited grants and `gateway.*` audit queries. `verify-ui.sh` covers `ui-bridge` contributor ownership, role separation, action callbacks (including `text_input` submit/change/error validation), multi-contributor composition, validation and unload cleanup; `scripts/e2e-ui-input.sh` (Xvfb/X11) verifies text-input rendering, keyboard/backspace/CJK input, Enter submit and `type_text` in a real GPUI window; `scripts/e2e-ui-launch.sh` (Xvfb/X11) verifies the Launch Guides category, empty state, entry metadata, UI package generation (host `launch.package`, output path/error feedback), autostart toggle and Core regression; `verify-autostart.sh` covers persisted autostart control, host startup/restart triggering, disabled/failure isolation and removal; `verify-package.sh` asserts DEB/RPM/NSIS/portable autostart content plus portable install/uninstall registration and a real host restart trigger; see `doc/desktop-packaging.md` and `doc/ui-bridge.md`:

~~~bash
clevis-host serve --plugin-dir .clevis/plugins --default-plugins ui-bridge,ui-renderer
~~~

### 09.3 Verification Checklist (Kernel & Historical HostSystem Notes)

> **Historical rows:** rows prefixed `Legacy` below record pre-removal HostSystem acceptance results and **do not pass** on the current Kernel-only host (those scripts are marked `LEGACY` at the top and are not run by CI/release). Current Kernel checks are Unit tests, Plugin repo & CI/CD, Desktop packaging, GPUI desktop entry and Control auth.

| Check | Command / Expectation |
| Current: Unit tests | `cargo test --workspace` passes |
| Dependency boundary | `cargo tree -p clevis-host` contains no `nexusdb` |
| Generated bindings | `clevis rpc check` passes for all plugins (including `initial`/`close` lifecycle constants and storage plugins) |
| Default system mount | Services include `/system/nexusdb/*` after startup; staging `plugins/common/storage` adds `/common/storage` |
| Legacy: Shared storage & lifecycle | `./scripts/verify-storage.sh` (legacy, not migrated) historical scope: transparent path→namespace mapping, cross-path rejection, external `/common/initial/storage-demo` call, and synchronized close/initial handoff preserving in-memory state across reload/disable |
| Current: Plugin repo & CI/CD | `clevis plugin load`/`catalog` and `clevis vkernel install` manage the kernel-global repository; `/common/plugins-repo` exports/imports portable single/bundle ZIPs with SHA-256/transaction checks; `/common/cicd` plans/builds selected `plugin_bundle` and `installer` targets (portable, DEB, RPM, Windows NSIS) |
| Legacy: Shared registry | `./scripts/verify-registry.sh` (legacy, not migrated) historical scope: owner isolation, privileged overrides, localized metadata, automatic v1→v2 migration, launch conflict/resolution and restart persistence |
| Legacy: Controlled gateway | `./scripts/verify-gateway.sh` (legacy, not migrated) historical scope: `/common/clevis-gateway` trust classification, grant/import and system-boundary denials, `discover/describe` (including `input_schema`), typed/optional/bytes calls, real caller and mount propagation, error paths, large-payload audit redaction and scope-inherited grants all behave as documented |
| Current: Desktop packaging | `scripts/verify-vkernel.sh` covers the Kernel host end-to-end; `scripts/verify-p4.sh` / `verify-p5.sh` cover Kernel repository and GPUI; `clevis-packager` builds installers from staged repo. Other legacy `verify-*.sh` / `demo*.sh` scripts still exercise removed HostSystem flows and are marked legacy at the top of each script (not run by CI/release). |
| Current: GPUI desktop entry | `clevis-desktop` opens the default v-kernel window (1640×920) and `--compact`/`window_mode=compact` switches an already-running Kernel to 900×640; verified under Xvfb with release host + `ui-renderer` |
| Legacy: Startup autostart | Removed with HostSystem (`launch.entries` returns empty list); historical `autostart_dir` config key is not accepted by the 9-key profile `clevis.conf` |
| Config & env vars | literal / `$VAR` / `${VAR}` all resolve; missing env var fails startup |
| Shard lock | Reopening a data dir with another shard count reports `shard count mismatch` |
| Permission boundary | Ordinary plugin requesting `/system/nexusdb/*` or `/system/agent-b` is rejected; runtime denies system calls even with malformed grants |
| Aggregate grant | `grant plugin-b /team/alpha` allows descendants; boundary `/team/alpha2` does not match; revoke removes access |
| Legacy: Scope policy | `scope set /team/alpha --default-grants /team/alpha/a` appears in `inherited_grants` and takes effect; removal revokes it; `/system` defaults update once for all system plugins |
| Legacy: System admission | Unsigned `plugin admit` is rejected; signed admission sets `trust_class=system`, route `/system/**`, survives restart; tampered library fails closed |
| Legacy: Apply | Changing mount to `/team/alpha/a` appears immediately in `clevis snapshot` and survives restart |
| Legacy: Hot reload | Old in-flight calls complete on v1, new calls use v2, failed candidates keep the current generation |
| Current: Control auth | Socket and token file are 0600; wrong token returns `AUTH_FAILED`; peer UID checked |
| Trust | `clevis trust verify plugin-a` passes under strict policy; unsigned packages rejected in strict mode |
| Snapshot restore | `clevis snapshot restore <seq>` reloads target route/config; `replay` only prints plan |
| State migration | Plugin state schema 1→2 reload preserves values through `migrate_state` hook |
| Install | `clevis build` + `plugin install` stores immutable package; restart loads `.clevis-packages` record |
| Benchmark | `clevis-host bench` passes parallel pool, async/stream/event/shm checks |
| UI shell & bridge | Home is blank except the floating settings orb; settings open into a category center with a left sidebar (`Core` default, other categories discovered from optional surface `category`, legacy surfaces default to `core`), a right content area that composes multiple `window: "settings"` surfaces without letting one `panel.grow` cover the sidebar, and a unified 220ms open/close shell animation that respects GPUI `reduce_motion` (`CLEVIS_UI_REDUCE_MOTION`). The local `Launch Guides` / “启动引导” category (`shell.settings.category.launch`) lists all registry launch entries and exposes stable-ID package/autostart buttons to `elements`/`click`; `./scripts/e2e-ui-launch.sh` verifies it in a real GPUI window. `./scripts/verify-ui-conflicts.sh` covers mount preflight and `MOUNT_CONFLICT` rejection (settings mounts are scoped by category). `./scripts/verify-ui.sh` passes; the optional embedded `ui-renderer` plugin (at `/ui/render/r-gpui`) composes folder-level navigation, zoomable rooted directed dependency graph, dynamic Inspector and opened plugin pages with `ui-demo` in one window, and exposes `clevis call /ui/render/r-gpui screenshot|elements|click|type_text` for self-screenshots, agent interaction and `text_input` single-line text injection (Enter submit and optional blur `change_action`); `xvfb-run -a -s "-screen 0 2000x1200x24" ./scripts/e2e-ui-media.sh` asserts with `CLEVIS_UI_DEMO_FIXTURE=media`: three-column `elements` (left `list_item` / center `text_input` / right `image`+`svg` / `overlay`), `type_text`, click image updates `last_media`, click overlay increments the counter, screenshot pixel assertions on `codex.png`/`pet-a.png`/`pet-b.png` (PNG quadrant colors, SVG purple/teal gradient, magenta pet bbox at bottom-right with >1px center shift between frames) and real X11 mouse clicks on the overlay; `CLEVIS_UI_LANG=zh` or zh_CN locale localizes chrome (including Launch Guides) to Simplified Chinese without changing element IDs/actions, and CJK fallback fonts render correctly |

---

## 10 // Repository Map

| Path | Contents |
| --- | --- |
| [crates/foundation](crates/foundation) | `clevis-abi`, `clevis-rpc`, `clevis-manifest`, `clevis-codegen`, `clevis-trust`, `clevis-ui` |
| [crates/runtime](crates/runtime) | `clevis-core`, `clevis-plugin-sdk`, `clevis-build` |
| [crates/app](crates/app) | `clevis-host`, `clevis-cli` (including TUI), `clevis-ui-gpui` (GPUI renderer library), `clevis-worker` (embedded worker runtime library) |
| [plugins/sys/nexusdb](plugins/sys/nexusdb) | SQL + KV system storage plugin |
| [plugins/sys/cli-control](plugins/sys/cli-control) | `/system/cli/*` control-plane plugin |
| [plugins/sys/plugin-bridge](plugins/sys/plugin-bridge) | `/system/plugin-bridge` worker groups, path policies and embedded plugin-process runtime |
| [plugins/example/plugin-a](plugins/example/plugin-a), [plugins/example/plugin-b](plugins/example/plugin-b), [plugins/example/storage-demo](plugins/example/storage-demo), [plugins/example/gateway-client](plugins/example/gateway-client) | Demo and test plugins (including the ordinary gateway e2e caller and echo target) |
| [plugins/common/storage](plugins/common/storage) | `/common/storage` shared storage abstraction (path mapping, bootstrap NexusDB record access) |
| [plugins/common/plugins-repo](plugins/common/plugins-repo) | `/common/plugins-repo` repository inventory, enable intent and portable plugin/bundle export/import |
| [plugins/common/cicd](plugins/common/cicd) | `/common/cicd` artifact selection and build plugin (plugin bundles, portable/DEB/RPM/NSIS installers) |
| [plugins/common/registry](plugins/common/registry) | `/common/registry` shared registry (owner namespaces, launch intent resolution, storage persistence) |
| [plugins/common/clevis-gateway](plugins/common/clevis-gateway) | `/common/clevis-gateway` controlled gateway (discover/describe/invoke, real-caller grant/import/system boundary, audit, JSON↔bincode/schema) |
| [plugins/ui/ui-bridge](plugins/ui/ui-bridge), [plugins/ui/ui-demo](plugins/ui/ui-demo), [plugins/ui/render/r-gpui](plugins/ui/render/r-gpui) | UI composition bridge, demo contributor and optional embedded renderer plugin |
| [scripts/demo.sh](scripts/demo.sh), [scripts/verify-extended.sh](scripts/verify-extended.sh), [scripts/verify-permissions.sh](scripts/verify-permissions.sh), [scripts/verify-storage.sh](scripts/verify-storage.sh), [scripts/verify-p4.sh](scripts/verify-p4.sh), [scripts/verify-p5.sh](scripts/verify-p5.sh), [scripts/verify-plugin-bridge.sh](scripts/verify-plugin-bridge.sh), [scripts/verify-vkernel.sh](scripts/verify-vkernel.sh), [scripts/verify-vkernel-bridge.sh](scripts/verify-vkernel-bridge.sh), [scripts/verify-registry.sh](scripts/verify-registry.sh), [scripts/verify-package.sh](scripts/verify-package.sh), [scripts/verify-autostart.sh](scripts/verify-autostart.sh), [scripts/verify-gateway.sh](scripts/verify-gateway.sh), [scripts/verify-ui.sh](scripts/verify-ui.sh), [scripts/e2e-ui-input.sh](scripts/e2e-ui-input.sh), [scripts/e2e-ui-launch.sh](scripts/e2e-ui-launch.sh), [scripts/e2e-ui-media.sh](scripts/e2e-ui-media.sh), [scripts/verify-ui-conflicts.sh](scripts/verify-ui-conflicts.sh), [scripts/demo-ui.sh](scripts/demo-ui.sh) | Core, extended, permission, shared-storage, registry/packaging/autostart, gateway and UI end-to-end verification/demo |
| [doc/clevis-design.md](doc/clevis-design.md) | Overall design document |
| [doc/common-storage.md](doc/common-storage.md) | `/common` shared namespace, registry v2/migration, storage path mapping and `initial`/`close` lifecycle handoff contract |
| [doc/cicd.md](doc/cicd.md) | `/common/cicd` configuration, profiles, artifact kinds and installer layouts |
| [doc/direct-abi-prototype.md](doc/direct-abi-prototype.md) | Experimental direct same-process C ABI v1 prototype: manifest declarations, `DirectRegistry` validation/lifecycle and Linux C++ fixture results |
| [doc/plugins-repo.md](doc/plugins-repo.md) | `/common/plugins-repo` portable plugin/bundle export/import format, policies and transaction rules |
| [doc/clevis-gateway.md](doc/clevis-gateway.md) | `/common/clevis-gateway` contract, permission model, JSON↔bincode/schema, audit and limits |
| [doc/desktop-packaging.md](doc/desktop-packaging.md) | Registry-driven launch, DEB/RPM/Windows/portable packaging, autostart registration/startup cycle, Launch Guides UI and localization |
| [doc/rpc-v1.md](doc/rpc-v1.md) | RPC protocol, encoding and permissions |
| [doc/storage-plugin.md](doc/storage-plugin.md) | NexusDB plugin, SQL/KV, config, apply |
| [doc/code-layout.md](doc/code-layout.md) | Layering and module split |
| [doc/tui-design.md](doc/tui-design.md) | TUI information architecture and visual system |
| [doc/ui-bridge.md](doc/ui-bridge.md) | Declarative UI protocol, `/ui/bridge` contract, optional embedded GPUI renderer plugin and security rules |
| [experiments/native-unload](experiments/native-unload) | Native library unload experiments and raw results |
| [research/rust-agent-plugin-frameworks.md](research/rust-agent-plugin-frameworks.md) | Rust agent plugin framework and FFI research |

---

## 11 // Boundaries & Roadmap

**Landed**

- ABI v6 + descriptor/interface hash/state schema validation + native cdylib loading;
- Path-based RPC with effective mount routing, aggregate-node subtree grants, scope-policy inheritance, explicit `trust_class`, signed system admission and runtime system-path guard; typed IDL IR and Rust/C/C++/TypeScript/Python/Go SDK generators;
- Generation hot reload (including service-set changes), rollback, drain/retire/reaper, explicit `ResidentRetired`, online unload/disable/enable;
- Instance-pool concurrency, async TaskHandle, streams, event bus, shared mmap regions and protocol version validation;
- NexusDB system plugin + SQL v3 migrations (`trust_class`, `scope_policies`) / KV persistence / shard marker lock / audit / applied resources / snapshot history;
- Signed artifacts (Ed25519 + SHA-256), permissive/strict trust policy, immutable installed package store, Cargo/npm/Git/Local BuildBackends;
- SQL control plane with token-authenticated 0600 Unix socket, audit trail, snapshot list/show/diff/replay/restore, scope policy management, system admission, config hot reload and plugin config editing;
- `/common/clevis-gateway` controlled gateway (discover/describe/invoke, real-caller grant/import/system boundary, real identity propagation, `gateway.*` audit, JSON↔bincode/schema) and HostApi v11;
- YAML apply with dry-run, prune, Delete, multi-namespace tracking and real mount/route enforcement;
- Actionable TUI with command palette, confirmations, generation history/audit/config overlays;
- Plugin state schema migration hook; capability token authority/policy for Native/Process/Wasm.

**Boundaries**

- NativeBackend treats plugins as trusted native code and does not sandbox individual operations;
- ProcessBackend / WasmBackend isolation execution is Stage 3; capability token issuance/policy and backend availability reporting are implemented, and non-native backends are rejected by this host build;
- SharedRegion is host-process zero-copy mmap (cross-process fd passing and zero-copy data-plane protocol are future work);
- NexusDB cannot change shard count in place on an existing data dir; SQL v1→v2→v3 migrations rebuild the plugins table; snapshot restore rewinds ordinary plugins/grants but never rewinds system trust or scope policies;
- Ordinary plugins never receive `/system/**` grants or arbitrary SQL access; `/system` is the only fixed trusted root (no magic `/sys` alias); system default templates exclude control-plane mutation paths (`/system/cli/grant|revoke`);
- State migration requires the plugin to implement `migrate_state`; schema downgrade is refused.

**Next**

- Stage 3 ProcessBackend and WasmBackend isolation runtimes behind the existing capability-token/backend contract;
- Cross-process SharedRegion fd passing and zero-copy RPC data plane;
- Offline data migration tool to rebuild a data dir with a new shard count;
- Richer multi-provider alias/standby controls and per-method RPC schema compatibility checks.

---

<div align="center">
  <img src="doc/assets/readme-banner.svg" alt="CLEVIS" width="100%" />
  <p><sub>CLEVIS // NATIVE PLUGIN KERNEL // RUST // ABI v6 · <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a></sub></p>
</div>
