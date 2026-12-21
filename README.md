<div align="center">
  <img src="doc/assets/readme-banner.svg" alt="CLEVIS — Native Plugin Kernel" width="100%" />
</div>

<p align="center">
  <b>CLEVIS</b> 是一个面向 Agent 系统的 Rust 原生插件内核：稳定 C ABI、路径化结构化 RPC、无中断代际热重载、SQL + KV 控制面、声明式 apply 与工业级 TUI。
</p>

<p align="center">
  <img src="https://img.shields.io/badge/RUST-2021-7aa2f7?style=for-the-badge&amp;labelColor=0b0e14" alt="Rust 2021" />
  <img src="https://img.shields.io/badge/ABI-v5-9ece6a?style=for-the-badge&amp;labelColor=0b0e14" alt="ABI v5" />
  <img src="https://img.shields.io/badge/NATIVEBACKEND-RTLD__LOCAL%20%7C%20RTLD__NOW-e0af68?style=for-the-badge&amp;labelColor=0b0e14" alt="NativeBackend" />
  <img src="https://img.shields.io/badge/WORKSPACE-12%20MEMBERS-bb9af7?style=for-the-badge&amp;labelColor=0b0e14" alt="Workspace 12 members" />
  <img src="https://img.shields.io/badge/STATUS-ACTIVE%20DEVELOPMENT-7dcfff?style=for-the-badge&amp;labelColor=0b0e14" alt="Status" />
</p>

<p align="center">
  <img src="https://img.shields.io/badge/CRATES-8-3b4261?style=flat-square&amp;labelColor=0b0e14" alt="8 crates" />
  <img src="https://img.shields.io/badge/PLUGINS-4-3b4261?style=flat-square&amp;labelColor=0b0e14" alt="4 plugins" />
  <img src="https://img.shields.io/badge/IDL-.clevis-7aa2f7?style=flat-square&amp;labelColor=0b0e14" alt="IDL .clevis" />
  <img src="https://img.shields.io/badge/RPC-BINCODE-7aa2f7?style=flat-square&amp;labelColor=0b0e14" alt="RPC bincode" />
  <img src="https://img.shields.io/badge/CODEGEN-RUST-7aa2f7?style=flat-square&amp;labelColor=0b0e14" alt="Rust codegen" />
  <img src="https://img.shields.io/badge/PANIC_GUARD-CATCH__UNWIND-f7768e?style=flat-square&amp;labelColor=0b0e14" alt="Panic guard" />
  <img src="https://img.shields.io/badge/HOT_RELOAD-GENERATION-9ece6a?style=flat-square&amp;labelColor=0b0e14" alt="Hot reload" />
  <img src="https://img.shields.io/badge/ROLLBACK-ENABLED-9ece6a?style=flat-square&amp;labelColor=0b0e14" alt="Rollback" />
  <img src="https://img.shields.io/badge/DRAIN-LEASE-e0af68?style=flat-square&amp;labelColor=0b0e14" alt="Drain lease" />
  <img src="https://img.shields.io/badge/RETIRE-REAPER-e0af68?style=flat-square&amp;labelColor=0b0e14" alt="Retire reaper" />
  <img src="https://img.shields.io/badge/RESIDENT__RETIRED-EXPLICIT-f7768e?style=flat-square&amp;labelColor=0b0e14" alt="ResidentRetired" />
  <img src="https://img.shields.io/badge/SNAPSHOT-ARCSWAP-bb9af7?style=flat-square&amp;labelColor=0b0e14" alt="ArcSwap snapshot" />
</p>

<p align="center">
  <img src="https://img.shields.io/badge/NEXUSDB-rev%204615a6e-e0af68?style=flat-square&amp;labelColor=0b0e14" alt="NexusDB rev" />
  <img src="https://img.shields.io/badge/STORAGE-SQL%20%2B%20KV-9ece6a?style=flat-square&amp;labelColor=0b0e14" alt="SQL + KV" />
  <img src="https://img.shields.io/badge/SQL_TABLES-6-7dcfff?style=flat-square&amp;labelColor=0b0e14" alt="6 SQL tables" />
  <img src="https://img.shields.io/badge/KV_TABLE-kv-7dcfff?style=flat-square&amp;labelColor=0b0e14" alt="KV table" />
  <img src="https://img.shields.io/badge/SYSTEM_MOUNT-%2Fsystem%2Fnexusdb-e0af68?style=flat-square&amp;labelColor=0b0e14" alt="System mount" />
  <img src="https://img.shields.io/badge/SHARDS-MARKER%20LOCK-bb9af7?style=flat-square&amp;labelColor=0b0e14" alt="Shard marker lock" />
  <img src="https://img.shields.io/badge/SNAPSHOTS-RETAIN%2064-bb9af7?style=flat-square&amp;labelColor=0b0e14" alt="Snapshots retain 64" />
  <img src="https://img.shields.io/badge/GRANTS-SQL%20AUTHORITY-f7768e?style=flat-square&amp;labelColor=0b0e14" alt="Grants SQL authority" />
  <img src="https://img.shields.io/badge/SYSTEM_PATHS-RESERVED-f7768e?style=flat-square&amp;labelColor=0b0e14" alt="System paths reserved" />
  <img src="https://img.shields.io/badge/APPLY-YAML-7aa2f7?style=flat-square&amp;labelColor=0b0e14" alt="Apply YAML" />
  <img src="https://img.shields.io/badge/BOOTSTRAP-CLEVIS.CONF-7aa2f7?style=flat-square&amp;labelColor=0b0e14" alt="Bootstrap config" />
  <img src="https://img.shields.io/badge/ENV_EXPANSION-DOLLAR__VAR-7aa2f7?style=flat-square&amp;labelColor=0b0e14" alt="Env expansion" />
</p>

<p align="center">
  <img src="https://img.shields.io/badge/HOST-CLEVIS__HOST-3b4261?style=flat-square&amp;labelColor=0b0e14" alt="clevis-host" />
  <img src="https://img.shields.io/badge/CLI-CLEVIS-3b4261?style=flat-square&amp;labelColor=0b0e14" alt="clevis-cli" />
  <img src="https://img.shields.io/badge/TUI-TOKYO%20NIGHT-3b4261?style=flat-square&amp;labelColor=0b0e14" alt="TUI Tokyo Night" />
  <img src="https://img.shields.io/badge/CONTROL-UNIX%20SOCKET-3b4261?style=flat-square&amp;labelColor=0b0e14" alt="Unix socket" />
  <img src="https://img.shields.io/badge/OS-LINUX-3b4261?style=flat-square&amp;labelColor=0b0e14" alt="Linux" />
  <img src="https://img.shields.io/badge/TOOLCHAIN-1.98.1-3b4261?style=flat-square&amp;labelColor=0b0e14" alt="Toolchain 1.98.1" />
  <img src="https://img.shields.io/badge/EDITION-2021-3b4261?style=flat-square&amp;labelColor=0b0e14" alt="Edition 2021" />
</p>

---

## 01 // 系统定位

Clevis 不是业务插件集合，也不是脚本运行时，而是一套**可加载原生动态库的微内核**。它把插件生命周期、路径化接口、代际路由、权限边界、持久化控制面和可观测性拆成稳定层，让 Agent 的能力以独立 `.so` 的形式装卸、升级与回滚。

> **DESIGN PRINCIPLE //** 核心只负责插件装卸、更新、调用控制与接口路由；其余能力都以 `/system` 或业务插件形式接入。

| 维度 | 实现 |
| --- | --- |
| 原生边界 | `repr(C)` 固定宽度 ABI，ABI v5；Rust 动态库 `cdylib` |
| 调用模型 | 同步一元 RPC；bincode 帧；`RpcRequest / RpcResponse` |
| 接口定义 | 简洁行式 DSL `.clevis`：`struct`、`state`、`import`、`provide`、`rpc` |
| 代码生成 | `clevis rpc generate` 生成类型、客户端、常量与 `STATE_SCHEMA` |
| 热更新 | 不可变 `RegistrySnapshot`（`ArcSwap`）+ generation lease + drain/retire/reaper |
| 控制面 | SQL 表保存 `plugins / paths / grants / records / snapshots / meta` |
| 持久化 | 独立系统插件 `/system/nexusdb`，SQL 与 KV 混合存储 |
| 声明式控制 | `clevis apply -f resources.yaml` 动态控制挂载与权限 |
| 可观测性 | `clevis plugin status / snapshot / tui` |

---

## 02 // 能力矩阵

| 内核能力 | 状态 | 说明 |
| --- | --- | --- |
| NativeBackend | ✅ | `dlopen` + `RTLD_LOCAL \| RTLD_NOW`；入口符号 `clevis_plugin_entry` |
| ABI v5 | ✅ | `HostApi` 提供 invoke / reload / status / state / grant / revoke / permissions / plugin_mounts |
| 路径化路由 | ✅ | `/demo/a`、`/system/nexusdb` 等 VFS 风格服务路径 |
| 结构化 IDL | ✅ | `struct` 字段 + `rpc name(Input) -> Output`；基础类型、`list<T>`、`option<T>` |
| 类型化 RPC | ✅ | bincode `encode_typed / decode_typed`，保留旧 `bytes` 方法兼容 |
| 热重载 | ✅ | 新 generation 先健康检查，再原子切换路由 |
| 回滚 | ✅ | 旧 generation 保留在 retired 列表，可切回 |
| 安全退役 | ✅ | 活跃调用归零前不卸载；dlclose 失败显式 `ResidentRetired` |
| 权限存储 | ✅ | SQL `grants` 表为权威；Runtime 使用 `ArcSwap<PermissionStore>` |
| 权限边界 | ✅ | `/system/**` 服务不可授予普通插件；内部身份仅 bootstrap 注入 |
| 插件状态 | ✅ | `host.state_get/set/delete` → 宿主适配器 → KV `state\0...` |
| 系统持久化 | ✅ | `/system/nexusdb` 默认挂载，SQL + KV 混合，重启恢复 |
| 声明式 apply | ✅ | YAML `Plugin` / `Grant` 资源，动态改挂载、授权并写快照 |
| 配置与环境变量 | ✅ | `clevis.conf` 支持字面量、`$VAR`、`${VAR}`；shard 数标记锁 |
| TUI | ✅ | 聚焦两层路径预览、k9s 风格深色分层配色、500ms 自动刷新（只读） |

---

## 03 // 架构剖面

<div align="center">
  <img src="doc/assets/readme-architecture.svg" alt="Clevis system topology" width="100%" />
</div>

### 03.1 分层 Workspace

`crates/` 按依赖方向分三层，宿主不链接任何具体存储实现：

~~~text
crates/
  foundation/                        稳定契约层（不依赖运行时）
    clevis-abi/                      C ABI、错误码、HostApi / PluginApi
    clevis-rpc/                      RPC 帧、权限表、ControlSnapshot 等共享协议类型
    clevis-manifest/                 .clevis DSL 解析与校验
    clevis-codegen/                  Rust 绑定生成
  runtime/                           运行时层
    clevis-core/                     lib.rs · runtime.rs · loader.rs
    clevis-plugin-sdk/               插件导出宏、HostContext
  app/                               应用层
    clevis-host/                     main.rs · config.rs · adapter.rs · apply.rs · system/ · commands/
    clevis-cli/                      CLI 命令与 TUI
plugins/
  cli-control/                       /system/cli/*
  plugin-a/                          /demo/a（v1 / v2 feature）
  plugin-b/                          /demo/b
  system/nexusdb/                    /system/nexusdb（SQL + KV 混合存储）
~~~

依赖方向严格向下：`foundation → runtime → app`。插件依赖 `foundation` 与 `runtime`，不反向依赖宿主。

### 03.2 核心数据流

~~~text
Operator (CLI / TUI / YAML)
        │  Unix control socket
        ▼
clevis-host ── PluginStateStore ── ControlPlaneClient ── HostSystem
        │
        ▼
clevis-core
  ├─ RegistrySnapshot (ArcSwap)          无锁热路径读取
  ├─ Lease.active_calls                  保护在途调用
  ├─ Generation Manager                  Prepare / Commit / Drain / Retire
  └─ NativeLoader                        dlopen + HostApi v5
        │
        ▼
Plugin .so ── /demo/a · /demo/b · /system/cli-control · /system/nexusdb
~~~

---

## 04 // 协议与插件开发

### 04.1 `.clevis` 插件清单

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

### 04.2 生成绑定

~~~bash
clevis rpc generate plugins/plugin-a
clevis rpc check    plugins/plugin-a
~~~

生成内容包含：

- `pub const STATE_SCHEMA: u32`；
- `types` 模块：带 `Serialize / Deserialize` 的结构体；
- `imports::<service>::Client`：类型化 RPC 客户端；
- `provides::<service>`：路径与方法常量。

### 04.3 插件侧入口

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
        // 路径匹配 + 类型化解码 + 业务逻辑
        let _ = &self.host;
        Err(RpcError::new("NOT_FOUND", "unknown method"))
    }
}

export_plugin!(PluginA);
~~~

### 04.4 ABI v5 HostApi

| 回调 | 作用 |
| --- | --- |
| `invoke` | 插件调用其他路径服务，走宿主权限与路由 |
| `reload` | 控制插件请求加载新 generation |
| `status` | 获取当前与 retired generation 状态 |
| `state_get / state_set / state_delete` | 按插件 id 隔离的持久状态 |
| `grant / revoke` | 在线更新权限表 |
| `permissions` | 读取当前权限快照 |
| `plugin_mounts` | 读取 apply 设置的挂载覆盖，用于生成控制快照 |

---

## 05 // 热重载与代际生命周期

~~~text
           ┌──────────┐   load + health check   ┌──────────┐
candidate →│ Preparing │ ──────────────────────▶ │ Accepting │← current
           └──────────┘                         └────┬─────┘
                                                     │ reload / rollback
                                                     ▼
                                               ┌──────────┐
                                               │ Draining │  新请求不再进入
                                               └────┬─────┘
                                                    │ active_calls == 0
                                                    ▼
                                               ┌──────────┐
                                               │ Retired  │  资源释放 / dlclose
                                               └────┬─────┘
                                        ┌───────────┴───────────┐
                                        ▼                       ▼
                                  ┌──────────┐          ┌─────────────────┐
                                  │ Unloaded │          │ ResidentRetired │
                                  └──────────┘          └─────────────────┘
~~~

状态说明：

| 状态 | 行为 |
| --- | --- |
| `preparing` | 候选 generation 加载、ABI 校验、构造 |
| `accepting` | 可接收新 lease |
| `draining` | 不再接收新请求，等待活跃调用完成 |
| `retired` | 已关闭实例，等待 reaper 卸载 |
| `unloaded` | `.so` 已从进程映射中移除 |
| `resident_retired` | `dlclose` 失败或活跃线程阻止卸载，显式暴露 |

热重载保证：

- 旧请求在旧 generation 上自然完成；
- 新请求进入新 generation；
- 候选加载失败或健康检查失败时保留当前 generation；
- 失败候选不会污染当前路由；
- 回滚窗口内可切回旧 generation。

---

## 06 // 系统存储插件：NexusDB

`/system/nexusdb` 是默认挂载的系统插件（crate `clevis-system-nexusdb`，依赖 NexusDB 固定 rev `4615a6e`）。宿主不直接链接 NexusDB，核心只依赖 `StateStore` 抽象，由宿主 `PluginStateStore` 适配器把 `host.state_*` 转发到 `/system/nexusdb/host`。

### 06.1 服务职责

| 服务 | 后端 | 权限 |
| --- | --- | --- |
| `/system/nexusdb/host` | KV `kv` | 仅内部 `host` |
| `/system/nexusdb/control` | SQL 表 | 仅内部 `host` |
| `/system/nexusdb/record` | SQL `records` | 仅内部 `host` |
| `/system/nexusdb/kv` | KV `kv` | 仅内部 `host` |
| `/system/nexusdb/admin` | SQL + KV | 仅内部 `host` |

普通插件不能获得 `/system/**` 授权，也不调用存储插件的内部服务；它们只通过 `host.state_get/set/delete` 访问自己命名空间的持久状态。

### 06.2 SQL 表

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

### 06.3 KV 布局

| 物理 key | 写入方 | Value |
| --- | --- | --- |
| `state\0{plugin_id}\0{key}` | `/system/nexusdb/host` | 插件私有状态字节 |
| `config\0{plugin_id}` | `/system/nexusdb/host` | 插件配置快照 |
| `kv/{namespace}/{key}` | `/system/nexusdb/kv` | 任意二进制 value |

### 06.4 配置与 Shard 锁

~~~conf
# clevis.conf
plugin_dir ./plugins
data_dir ./.clevis-data
control_socket ./.clevis-control.sock
db_shards 1

# 也可以引用环境变量
# plugin_dir ${CLEVIS_PLUGIN_DIR}
# data_dir ${CLEVIS_DATA_DIR}
# db_shards ${CLEVIS_DB_SHARDS}
~~~

- 配置优先级：CLI > 配置文件 > 环境变量兜底 > 默认值；
- `clevis.conf` 只承担 bootstrap 定位职责，每次启动不会反过来覆盖 DB 控制面状态；
- 插件目录扫描只写入有差异的 `plugins / paths`，保留 apply 管理的 `mount / enabled / autoLoad`；
- 普通插件 `config\0{plugin_id}` 仅在首次或显式提供新配置时写入，后续启动读取 DB 已有配置而不覆盖；
- `db_shards` 默认 `1`，范围 `1..=available_parallelism()`；首次打开数据目录写入 `.clevis-shards` 标记，之后配置不一致会直接失败，不静默丢数据；
- NexusDB 路由为 `hash % shards` 且不持久化路由位置，已有数据目录不支持直接修改 shard 数。

---

## 07 // 权限模型与声明式 Apply

### 07.1 权限模型

- 内部身份 `host` 获得全部 `/system/nexusdb/*` 服务；
- 内部身份 `cli`、`cli-control` 获得 `/system/cli/*` 服务；
- 以上 bootstrap 权限只存在内存中，不写入 SQL `grants`；
- 普通插件授权以 SQL `grants` 表为权威：`(plugin_id, service)`；
- `host.grant` 回调与 apply 都拒绝把 `/system/**` 服务授予普通插件；
- 在线 `clevis grant / revoke` 立即更新 Runtime `ArcSwap<PermissionStore>`，无需重启；
- `clevis-control` 快照通过宿主 `permissions` 回调读取当前权限。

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

行为：

- `Plugin` 以 `metadata.name` 为 plugin id；省略字段保留现有值；
- `mount` 动态覆盖挂载位置，写入 `paths` 表、DB 快照和 TUI 快照（通过 `plugin_mounts` 回调），reload / 重启后仍保留；
- 新插件提供 `manifest` 后自动加载；已加载插件修改 `library / manifest` 触发 reload；
- `Grant.services` 是该插件的完整普通授权集合，apply 替换旧授权并立即生效；
- 拒绝 `/system/**` 授权、拒绝将挂载放入 `/system`、拒绝操作 `host / cli / cli-control`；
- 每次 apply 追加一条 `apply` 快照。

---

## 08 // CLI 与 TUI

### 08.1 命令矩阵

| 命令 | 作用 |
| --- | --- |
| `clevis rpc generate <plugin-dir>` | 从 `.clevis` 生成 Rust 类型与客户端 |
| `clevis rpc check <plugin-dir>` | 校验生成绑定是否最新 |
| `clevis grant <id> <service> --socket PATH` | 在线授予服务权限并写入 SQL |
| `clevis revoke <id> <service> --socket PATH` | 在线撤销服务权限 |
| `clevis apply -f FILE --socket PATH` | 提交 YAML 声明式资源 |
| `clevis plugin reload <id> --library PATH --manifest FILE` | 触发无中断热重载 |
| `clevis plugin status --socket PATH` | 输出 Runtime generation 状态 |
| `clevis snapshot --socket PATH` | 输出控制面快照（与 TUI 同源） |
| `clevis tui attach --socket PATH` | 打开只读控制台 |
| `clevis-host serve --config clevis.conf` | 启动宿主与控制 socket |
| `clevis-host state-demo` | 演示默认挂载、SQL/KV 持久化、重开恢复 |

### 08.2 TUI 预览

<div align="center">
  <table>
    <tr>
      <td align="center"><b>焦点树 · 两层路径预览</b><br/><img src="doc/assets/tui-tree-layers-120x36.png" alt="TUI tree layers" width="560" /></td>
      <td align="center"><b>插件详情 · Inspector</b><br/><img src="doc/assets/tui-detail-120x36.png" alt="TUI plugin detail" width="560" /></td>
    </tr>
    <tr>
      <td align="center"><b>服务列表 · 接口视图</b><br/><img src="doc/assets/tui-list-120x36.png" alt="TUI list" width="560" /></td>
      <td align="center"><b>搜索过滤</b><br/><img src="doc/assets/tui-search-120x36.png" alt="TUI search" width="560" /></td>
    </tr>
  </table>
</div>

TUI 设计要点：Tokyo-night 风格深色分层配色、无树形连接符、选中行深蓝底 + 左侧蓝标记、围绕焦点显示两层路径预览、500ms 自动刷新、首版只读。

---

## 09 // 快速开始与验证

### 09.1 环境

- Linux（NativeBackend 使用 Unix `dlopen` / Unix control socket）；
- Rust toolchain `1.98.1`（workspace edition 2021）；
- NexusDB 通过 Git 固定 rev `4615a6e` 构建。

### 09.2 构建与演示

~~~bash
# 构建整个 workspace（含 cli、host、插件）
cargo build --release --workspace

# 一键验收：stage 1 双插件 RPC；stage 2 热重载 / rollback / retire；
# stage 3 默认挂载 nexusdb、SQL+KV 持久化、在线 grant/revoke、apply、重启恢复
./scripts/demo.sh
~~~

演示脚本会在 `.clevis/plugins` 组装插件包，并写入使用环境变量的 `.clevis/clevis.conf`：

~~~bash
clevis-host serve --config .clevis/clevis.conf
~~~

### 09.3 手工验证清单

| 检查项 | 命令 / 期望 |
| --- | --- |
| 单元测试 | `cargo test --workspace` 全部通过 |
| 依赖边界 | `cargo tree -p clevis-host \| grep nexusdb` 为空 |
| 生成绑定 | `clevis rpc check plugins/plugin-a` 等四个插件通过 |
| 默认系统挂载 | 启动后服务包含 `/system/nexusdb/*` |
| 配置与环境变量 | 字面量 / `$VAR` / `${VAR}` 均可解析；缺失变量启动报错 |
| Shard 锁 | 同一数据目录改 shard 数报 `shard count mismatch` |
| 权限边界 | 普通插件申请 `/system/nexusdb/*` 授予被拒绝 |
| Apply | 改挂载为 `/team/alpha/a` 后 `clevis snapshot` 立即显示，重启保持 |
| 热重载 | 旧 in-flight 调用在 v1 完成，新调用走 v2，失败候选不影响当前 generation |

---

## 10 // 仓库导航

| 路径 | 内容 |
| --- | --- |
| [crates/foundation](crates/foundation) | `clevis-abi`、`clevis-rpc`、`clevis-manifest`、`clevis-codegen` |
| [crates/runtime](crates/runtime) | `clevis-core`、`clevis-plugin-sdk` |
| [crates/app](crates/app) | `clevis-host`、`clevis-cli`（含 TUI） |
| [plugins/system/nexusdb](plugins/system/nexusdb) | SQL + KV 系统存储插件 |
| [plugins/cli-control](plugins/cli-control) | `/system/cli/*` 控制面插件 |
| [plugins/plugin-a](plugins/plugin-a)、[plugins/plugin-b](plugins/plugin-b) | 演示与测试插件 |
| [doc/clevis-design.md](doc/clevis-design.md) | 总体设计文档 |
| [doc/rpc-v1.md](doc/rpc-v1.md) | RPC 协议、编码与权限说明 |
| [doc/storage-plugin.md](doc/storage-plugin.md) | NexusDB 系统插件、SQL/KV、配置、apply |
| [doc/code-layout.md](doc/code-layout.md) | 代码分层与模块拆分 |
| [doc/tui-design.md](doc/tui-design.md) | TUI 信息架构与视觉规范 |
| [experiments/native-unload](experiments/native-unload) | 原生动态库卸载实验与结果 |
| [research/rust-agent-plugin-frameworks.md](research/rust-agent-plugin-frameworks.md) | Rust Agent 插件框架与 FFI 调研 |

---

## 11 // 当前边界与路线

**已落地**

- ABI v5 + 原生 cdylib 插件装载；
- 路径化 RPC、类型化 IDL 与 Rust codegen；
- generation 热重载、rollback、drain/retire/reaper、ResidentRetired 暴露；
- NexusDB 系统插件 + SQL/KV 混合持久化 + shard 标记锁；
- SQL 控制面（插件注册表、路径、权限、版本化记录、快照）；
- `/system/**` 权限边界、在线 grant/revoke；
- YAML 声明式 apply 与 TUI 只读控制台。

**边界**

- NativeBackend 将插件视为可信原生代码，不做逐操作沙箱；
- 控制 socket 当前无 token 认证，仅适合受信任本机环境；
- TUI 首版只读，尚未接入 reload / rollback / revoke 等危险操作；
- `nexusdb` 系统插件不可热重载，生命周期跟随宿主进程；
- NexusDB 已有数据目录不支持直接修改 shard 数；
- 普通插件不开放任意 SQL，也不可获取 `/system/**` 服务授权。

**下一步**

- ProcessBackend / WasmBackend 隔离能力；
- 异步 RPC、stream、subscribe 与共享内存数据面；
- 控制 socket 认证、审计事件与 TUI 操作面；
- BuildBackend / 插件包不可变目录与签名校验；
- 离线数据迁移工具（按新 shard 数重建数据目录）。

---

<div align="center">
  <img src="doc/assets/readme-banner.svg" alt="CLEVIS" width="100%" />
  <p><sub>CLEVIS // NATIVE PLUGIN KERNEL // RUST // ABI v5</sub></p>
</div>
