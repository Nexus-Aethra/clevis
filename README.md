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
| Native boundary | `repr(C)` fixed-width ABI, ABI v5; Rust `cdylib` plugins |
| Call model | Synchronous unary RPC; bincode frames; `RpcRequest / RpcResponse` |
| Interface definition | Concise line DSL `.clevis`: `struct`, `state`, `import`, `provide`, `rpc` |
| Code generation | `clevis rpc generate` emits types, clients, constants and `STATE_SCHEMA` |
| Hot update | Immutable `RegistrySnapshot` (`ArcSwap`) + generation lease + drain/retire/reaper |
| Control plane | SQL tables `plugins / paths / grants / records / snapshots / meta` |
| Persistence | Dedicated system plugin `/system/nexusdb` with SQL + KV hybrid storage |
| Declarative control | `clevis apply -f resources.yaml` dynamically changes mounts and grants |
| Observability | `clevis plugin status / snapshot / tui` |

---

## 02 // Capability Matrix

| Kernel capability | Status | Notes |
| --- | --- | --- |
| NativeBackend | ✅ | `dlopen` + `RTLD_LOCAL / RTLD_NOW`; entry symbol `clevis_plugin_entry` |
| ABI v5 | ✅ | `HostApi` exposes invoke / reload / status / state / grant / revoke / permissions / plugin_mounts |
| Path-based routing | ✅ | VFS-style service paths such as `/demo/a` and `/system/nexusdb` |
| Structured IDL | ✅ | `struct` fields + `rpc name(Input) -> Output`; primitives, `list<T>`, `option<T>` |
| Typed RPC | ✅ | bincode `encode_typed / decode_typed`; legacy `bytes` methods stay compatible |
| Hot reload | ✅ | Candidate generation passes health check before atomic route swap |
| Rollback | ✅ | Previous generation is kept in the retired list and can be restored |
| Safe retirement | ✅ | Never unload while active calls remain; failed dlclose surfaces `ResidentRetired` |
| Permission storage | ✅ | SQL `grants` is authoritative; Runtime uses `ArcSwap<PermissionStore>` |
| Permission boundary | ✅ | `/system/**` services cannot be granted to ordinary plugins; internal identities use bootstrap grants only |
| Plugin state | ✅ | `host.state_get/set/delete` → host adapter → KV `state\0...` |
| System persistence | ✅ | `/system/nexusdb` mounted by default, SQL + KV, restored across restarts |
| Declarative apply | ✅ | YAML `Plugin` / `Grant` resources change mounts and grants and append snapshots |
| Config & env vars | ✅ | `clevis.conf` supports literals, `$VAR` and `${VAR}`; shard count is marker-locked |
| TUI | ✅ | Focused two-layer path preview, k9s-inspired dark layered palette, 500 ms refresh (read-only) |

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
    clevis-manifest/                 .clevis DSL parser and validation
    clevis-codegen/                  Rust binding generator
  runtime/                           runtime layer
    clevis-core/                     lib.rs · runtime.rs · loader.rs
    clevis-plugin-sdk/               export macro, HostContext, panic guard
  app/                               application layer
    clevis-host/                     main.rs · config.rs · adapter.rs · apply.rs · system/ · commands/
    clevis-cli/                      CLI commands and TUI
plugins/
  cli-control/                       /system/cli/*
  plugin-a/                          /demo/a (v1 / v2 feature)
  plugin-b/                          /demo/b
  system/nexusdb/                    /system/nexusdb (SQL + KV hybrid store)
~~~

Dependency direction is strictly downward: `foundation → runtime → app`. Plugins depend on `foundation` and `runtime` and never on the host.

### 03.2 Core Data Flow

~~~text
Operator (CLI / TUI / YAML)
        │  Unix control socket
        ▼
clevis-host ── PluginStateStore ── ControlPlaneClient ── HostSystem
        │
        ▼
clevis-core
  ├─ RegistrySnapshot (ArcSwap)          lock-free hot path reads
  ├─ Lease.active_calls                  protects in-flight calls
  ├─ Generation Manager                  Prepare / Commit / Drain / Retire
  └─ NativeLoader                        dlopen + HostApi v5
        │
        ▼
Plugin .so ── /demo/a · /demo/b · /system/cli-control · /system/nexusdb
~~~

---

## 04 // Protocol & Plugin Development

### 04.1 `.clevis` Manifest

~~~clevis
plugin plugin-a 0.1.0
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
  ping
}

provide /demo/a 1 {
  rpc ping(bytes) -> bytes
  rpc call_b(bytes) -> bytes
  rpc remember(RememberRequest) -> RememberResponse
  rpc recall(RememberRequest) -> RememberResponse
}
~~~

### 04.2 Generated Bindings

~~~bash
clevis rpc generate plugins/plugin-a
clevis rpc check    plugins/plugin-a
~~~

Generated code includes:

- `pub const STATE_SCHEMA: u32`;
- a `types` module with `Serialize / Deserialize` structs;
- typed clients in `imports::<service>::Client`;
- path and method constants in `provides::<service>`.

### 04.3 Plugin-side Entry Point

~~~rust
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{RpcError, RpcRequest};

struct PluginA {
    host: HostContext,
}

impl Plugin for PluginA {
    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self { host })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        // path dispatch + typed decode + business logic
        let _ = &self.host;
        Err(RpcError::new("NOT_FOUND", "unknown method"))
    }
}

export_plugin!(PluginA);
~~~

### 04.4 ABI v5 HostApi

| Callback | Purpose |
| --- | --- |
| `invoke` | Call another route with host permission checks and routing |
| `reload` | Request a new generation load from a control plugin |
| `status` | Read current and retired generation state |
| `state_get / state_set / state_delete` | Per-plugin isolated durable state |
| `grant / revoke` | Update the runtime permission table online |
| `permissions` | Read the current permission snapshot |
| `plugin_mounts` | Read apply-managed mount overrides for control snapshots |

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

- Old requests finish on the old generation;
- New requests route to the new generation;
- Failed candidate load or health check keeps the current generation;
- Failed candidates never pollute current routes;
- Previous generation can be restored within the rollback window.

---

## 06 // System Storage Plugin: NexusDB

`/system/nexusdb` is mounted by default as a system plugin (crate `clevis-system-nexusdb`, pinned NexusDB rev `4615a6e`). The host does not link NexusDB directly; core depends only on the `StateStore` abstraction, and the host `PluginStateStore` adapter forwards `host.state_*` to `/system/nexusdb/host`.

### 06.1 Service Responsibilities

| Service | Backend | Permission |
| --- | --- | --- |
| `/system/nexusdb/host` | KV `kv` | internal `host` only |
| `/system/nexusdb/control` | SQL tables | internal `host` only |
| `/system/nexusdb/record` | SQL `records` | internal `host` only |
| `/system/nexusdb/kv` | KV `kv` | internal `host` only |
| `/system/nexusdb/admin` | SQL + KV | internal `host` only |

Ordinary plugins can never be granted `/system/**` services; they access durable state only through `host.state_get/set/delete`.

### 06.2 SQL Tables

~~~sql
plugins    (plugin_id PK, version, mount, manifest_path, library_path,
            enabled, auto_load, updated_at)
paths      (path PK, plugin_id, kind, version)
grants     (plugin_id, service, UNIQUE(plugin_id, service))
records    (namespace, record_key, format_version, schema_version,
            payload BLOB, updated_at, UNIQUE(namespace, record_key))
snapshots  (seq PK, timestamp_ms, reason, payload TEXT / JSON)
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

## 07 // Permission Model & Declarative Apply

### 07.1 Permission Model

- Internal `host` gets all `/system/nexusdb/*` services;
- Internal `cli` and `cli-control` get `/system/cli/*` services;
- Those bootstrap grants live in memory only and are not written to SQL `grants`;
- Ordinary plugin grants are stored in SQL `grants` as `(plugin_id, service)`;
- `host.grant` and apply both reject granting `/system/**` services to ordinary plugins;
- Online `clevis grant / revoke` updates runtime `ArcSwap<PermissionStore>` immediately without restart;
- `cli-control` snapshots read the current permission table through the host `permissions` callback.

### 07.2 YAML Apply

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
- Every apply appends an `apply` snapshot.

---

## 08 // CLI & TUI

### 08.1 Command Matrix

| Command | Purpose |
| --- | --- |
| `clevis rpc generate <plugin-dir>` | Generate Rust types and clients from `.clevis` |
| `clevis rpc check <plugin-dir>` | Verify generated bindings are up to date |
| `clevis grant <id> <service> --socket PATH` | Grant a service online and persist to SQL |
| `clevis revoke <id> <service> --socket PATH` | Revoke a service online |
| `clevis apply -f FILE --socket PATH` | Submit declarative YAML resources |
| `clevis plugin reload <id> --library PATH --manifest FILE` | Trigger uninterrupted hot reload |
| `clevis plugin status --socket PATH` | Print runtime generation state |
| `clevis snapshot --socket PATH` | Print the control snapshot (same source as TUI) |
| `clevis tui attach --socket PATH` | Open the read-only console |
| `clevis-host serve --config clevis.conf` | Start host and Unix control socket |
| `clevis-host state-demo` | Demo default mount, SQL/KV persistence and reopen recovery |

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

TUI design: Tokyo-night inspired dark layered palette, no tree connector glyphs, deep blue selected row with a left blue marker, two-layer path preview around focus, 500 ms auto refresh, read-only first version.

---

## 09 // Quick Start & Verification

### 09.1 Environment

- Linux (NativeBackend uses `dlopen` and Unix control socket);
- Rust toolchain `1.98.1` (workspace edition 2021);
- NexusDB is built from a pinned Git rev `4615a6e`.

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
~~~

The demo assembles plugin packages under `.clevis/plugins` and writes an environment-variable `.clevis/clevis.conf`:

~~~bash
clevis-host serve --config .clevis/clevis.conf
~~~

### 09.3 Manual Checklist

| Check | Command / Expectation |
| --- | --- |
| Unit tests | `cargo test --workspace` passes |
| Dependency boundary | `cargo tree -p clevis-host` contains no `nexusdb` |
| Generated bindings | `clevis rpc check` passes for all four plugins |
| Default system mount | Services include `/system/nexusdb/*` after startup |
| Config & env vars | literal / `$VAR` / `${VAR}` all resolve; missing env var fails startup |
| Shard lock | Reopening a data dir with another shard count reports `shard count mismatch` |
| Permission boundary | Ordinary plugin requesting `/system/nexusdb/*` is rejected |
| Apply | Changing mount to `/team/alpha/a` appears immediately in `clevis snapshot` and survives restart |
| Hot reload | Old in-flight calls complete on v1, new calls use v2, failed candidates keep the current generation |

---

## 10 // Repository Map

| Path | Contents |
| --- | --- |
| [crates/foundation](crates/foundation) | `clevis-abi`, `clevis-rpc`, `clevis-manifest`, `clevis-codegen` |
| [crates/runtime](crates/runtime) | `clevis-core`, `clevis-plugin-sdk` |
| [crates/app](crates/app) | `clevis-host`, `clevis-cli` (including TUI) |
| [plugins/system/nexusdb](plugins/system/nexusdb) | SQL + KV system storage plugin |
| [plugins/cli-control](plugins/cli-control) | `/system/cli/*` control-plane plugin |
| [plugins/plugin-a](plugins/plugin-a), [plugins/plugin-b](plugins/plugin-b) | Demo and test plugins |
| [doc/clevis-design.md](doc/clevis-design.md) | Overall design document |
| [doc/rpc-v1.md](doc/rpc-v1.md) | RPC protocol, encoding and permissions |
| [doc/storage-plugin.md](doc/storage-plugin.md) | NexusDB plugin, SQL/KV, config, apply |
| [doc/code-layout.md](doc/code-layout.md) | Layering and module split |
| [doc/tui-design.md](doc/tui-design.md) | TUI information architecture and visual system |
| [experiments/native-unload](experiments/native-unload) | Native library unload experiments and raw results |
| [research/rust-agent-plugin-frameworks.md](research/rust-agent-plugin-frameworks.md) | Rust agent plugin framework and FFI research |

---

## 11 // Boundaries & Roadmap

**Landed**

- ABI v5 + native cdylib loading;
- Path-based RPC, typed IDL and Rust codegen;
- Generation hot reload, rollback, drain/retire/reaper, explicit `ResidentRetired`;
- NexusDB system plugin + SQL/KV hybrid persistence + shard marker lock;
- SQL control plane (plugin registry, paths, grants, versioned records, snapshots);
- `/system/**` permission boundary and online grant/revoke;
- YAML declarative apply and read-only TUI console.

**Boundaries**

- NativeBackend treats plugins as trusted native code and does not sandbox individual operations;
- The control socket currently has no token authentication and is suited to trusted local hosts only;
- The first TUI version is read-only; reload/rollback/revoke actions are not wired into the TUI yet;
- The `nexusdb` system plugin is not hot-reloadable and lives for the host process lifetime;
- NexusDB cannot change shard count in place on an existing data dir;
- Ordinary plugins have no arbitrary SQL access and can never receive `/system/**` grants.

**Next**

- ProcessBackend / WasmBackend isolation;
- Async RPC, stream, subscribe and shared-memory data plane;
- Control socket authentication, audit events and TUI actions;
- BuildBackend / immutable plugin package directories and signature verification;
- Offline data migration tool to rebuild a data dir with a new shard count.

---

<div align="center">
  <img src="doc/assets/readme-banner.svg" alt="CLEVIS" width="100%" />
  <p><sub>CLEVIS // NATIVE PLUGIN KERNEL // RUST // ABI v5 · <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a></sub></p>
</div>
