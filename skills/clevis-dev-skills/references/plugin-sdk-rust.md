# Rust 插件 SDK 与接口调用参考

> 基线：2026-12-29 `main`（HostApi v11-only，生命周期 close/initial 同步交接）。源码：`crates/foundation/clevis-abi/src/lib.rs`、`crates/runtime/clevis-plugin-sdk/src/*`、`crates/runtime/clevis-core/src/loader.rs`、`plugins/example/plugin-a/src/lib.rs`。
> ABI 双版本号：**`ABI_VERSION = 6`**（descriptor 与 `HostApi.abi_version` 字段都填 6） + **`HOST_API_VERSION = 11`**（当前唯一支持标准：descriptor 必须是 `api_min = api_max = 11`；`negotiate_host_api` 对所有旧范围返回 `None`）。

## 目录
1. ABI v6 契约（descriptor / PluginApi / HostApi v11 / 协商规则）
2. 插件目录与 `Cargo.toml`
3. 最小完整 Rust 插件
4. `Plugin` trait 与生命周期
5. `HostContext` 接口调用速查
6. 错误码与编解码约定
7. 实例池、热重载、状态迁移、能力位
8. 示例索引

## 1. ABI v6 契约

### 1.1 C 返回状态码与能力位

| 状态码 | 值 | 能力位 | 含义 |
|---|---:|---|---|
| `STATUS_OK` | 0 | `CAP_SYNC = 1<<0` | 必需；loader 要求必须声明 |
| `STATUS_BUFFER_TOO_SMALL` | 1 | `CAP_STREAM = 1<<1` | 支持 `Plugin::stream` |
| `STATUS_ERROR` | 2 | `CAP_STATE_MIGRATION = 1<<2` | 支持 `Plugin::migrate_state` |
| `STATUS_PERMISSION_DENIED` | 3 | `CAP_EVENTS = 1<<3` | 使用事件总线 |
| `STATUS_NOT_FOUND` | 4 | `CAP_SHM = 1<<4` | 使用共享内存 region |
| `STATUS_UNAVAILABLE` | 5 | `CAP_KERNEL_SERVICE = 1<<5` | `layer kernel-public` 必需 |
| `STATUS_NOT_SUPPORTED` | 6 | | |
| `STATUS_CANCELLED` | 7 | | |
| `STATUS_TIMEOUT` | 8 | | |

### 1.2 `PluginDescriptor`（`clevis_plugin_descriptor()` 导出）

```rust
#[repr(C)]
pub struct PluginDescriptor {
    pub descriptor_size: u32,        // 必须 == size_of::<PluginDescriptor>()
    pub abi_version: u32,            // 必须 == 6
    pub interface_hash: u64,         // 非零时必须等于 manifest 计算的 interface_hash
    pub api_min: u32, pub api_max: u32, // HostApi 范围；当前 SDK = 11..=11
    pub capabilities: u64,           // 能力位，必须含 CAP_SYNC
    pub plugin_id_ptr: *const u8, pub plugin_id_len: usize,
    pub version_ptr: *const u8, pub version_len: usize,
    pub artifact_hash: [u8; 32],     // 全零 = 未嵌入（宿主实算 .so SHA-256 校验）；非零必须匹配
    pub state_schema_version: u32,   // 非零时必须等于 manifest `state N`
    pub reserved: u32,
}
```

加载校验（`loader.rs`）：descriptor size / `abi_version == 6` / API 协商 / id&version 非空且与 manifest 匹配 / `interface_hash` 与 manifest 匹配 / `state_schema_version` 与 manifest 匹配 / `artifact_hash` 匹配（非零时）/ 能力包含 `CAP_SYNC` / 层策略（`kernel-public` 需 system trust + effective API 11 + `CAP_KERNEL_SERVICE`；`kernel-internal` 需 system trust；`v-kernel` 无额外要求）。

**HostApi 协商规则**（`negotiate_host_api`，v11-only）：
- 当前 SDK 导出精确 `api_min = api_max = 11`；host 接受 `api_min == 11 && api_max >= 11` 的前向范围并解析为 `Some(11)`（`11..=12` 也可协商）。
- **所有 `api_min < 11` 的旧范围**（如 `1..=9`、`9..=11`、`10..=11`、`10..=10`、`1..=10`）→ `None`，loader 与内嵌 worker 运行时以 `AbiMismatch` 拒绝；必须用当前 SDK 重编。
- `api_min > 11` 同样拒绝。

### 1.3 `PluginApi`（`clevis_plugin_entry()` 导出，宏生成）

字段：`abi_version`、`create(host_api, host_ctx, config_ptr, config_len) -> *mut c_void`、`invoke(instance, req_ptr, req_len, resp_ptr, resp_cap, resp_len) -> c_int`、`health(instance) -> c_int`、`deactivate(instance)`、`destroy(instance)`、`stream(...)`（同 invoke 缓冲模式，返回 bincode `Vec<Vec<u8>>`）、`migrate_state(instance, from_schema, to_schema, input..., output...) -> c_int`。
注意：**`PluginApi` 没有 `status` 函数**；运行时状态通过 `HostApi.status`（SDK `HostContext::status()`）获取。

### 1.4 `HostApi` v11 字段（append-only，尾部顺序固定）

- 基础：`abi_version`（=6）、`invoke`、`reload`、`status`、`state_get/state_set/state_delete`、`grant/revoke`（当前宿主直接 `NOT_SUPPORTED`，请用 CLI 控制面）、`permissions`、`plugin_mounts`、`event_publish/event_subscribe/event_poll/event_unsubscribe`、`shm_create/shm_map/shm_unmap`、`invoke_async/task_await/task_status/task_cancel`、`invoke_stream/stream_next/stream_cancel`、`caller_id`、`caller_mount`。
- v9 尾部：`interfaces_list`、`gateway_invoke`、`gateway_audit`（仅受信 `/common/clevis-gateway` 使用，宿主校验 caller）。
- v11 追加顺序：`vkernel_id` → `kernel_data_call` → `kernel_service_call` → `bridge_call`。

SDK 通过 `HostContext` 暴露全部方法（见 §5）；`HostContext::raw_handle()` 返回原始 `(HostApi, *mut c_void)` 供系统插件特殊场景使用。

worker 进程内（plugin-bridge group）：`shm_*`、gateway 回调、v-kernel 回调返回 `NOT_SUPPORTED`，`grant/revoke` 与 `bridge_call` 返回 `PERMISSION_DENIED`；普通 invoke/state/event/async/stream/caller 通过 bridge 隧道回宿主。详见 `worker-vkernel.md`。

## 2. 插件目录与 `Cargo.toml`

```text
my-plugin/
├── Cargo.toml
├── plugin.clevis
└── src/
    ├── lib.rs
    └── generated/rpc/mod.rs   # 由 clevis rpc generate 生成，勿手改
```

```toml
[package]
name = "clevis-plugin-a"      # → 产物 libclevis_plugin_a.so
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]       # 必须是 cdylib

[dependencies]
clevis-plugin-sdk = { path = "../../../crates/runtime/clevis-plugin-sdk" }
clevis-rpc = { path = "../../../crates/foundation/clevis-rpc" }
```

- `clevis-plugin-sdk` 已 re-export `clevis_abi`、`clevis_rpc`（`serde`）、`clevis_kernel_api`；显式依赖 `clevis-rpc` 用于 `decode_typed/encode_typed/RpcRequest/RpcError`。
- Cargo 包名 `-` 会变成 `_`，默认 `.so` 是 `lib<name_with_underscores>.so`。
- 目录放在仓库 `plugins/example/<id>/` 时 path 依赖通常是 `../../../crates/...`；独立仓库请按实际相对路径调整。

## 3. 最小完整 Rust 插件

清单 `plugin.clevis`：

```clevis
plugin demo 0.1.0
description Minimal demo plugin
mount /team/demo
state 1

struct EchoRequest {
  message: string
}

struct EchoResponse {
  message: string
}

import /demo/b 1 {
  description Ping dependency provided by plugin-b
  ping
}

provide /team/demo 1 {
  description Echo service
  rpc ping(bytes) -> bytes
  rpc call_b(bytes) -> bytes
  rpc echo(EchoRequest) -> EchoResponse
  stream chunks(bytes) -> bytes
}
```

先运行 `clevis rpc generate <plugin-dir>` 生成 `src/generated/rpc/mod.rs`，再写 `src/lib.rs`：

```rust
#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{decode_typed, encode_typed, RpcError, RpcRequest};
use rpc::imports::demo_b::Client as BClient;
use rpc::provides::team_demo;
use rpc::types::{EchoRequest, EchoResponse};

struct DemoPlugin {
    host: HostContext,
}

impl Plugin for DemoPlugin {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC
        | clevis_plugin_sdk::clevis_abi::CAP_STREAM;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self { host })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        if request.service == team_demo::PATH && request.method == team_demo::PING {
            return Ok(b"pong".to_vec());
        }
        if request.service == team_demo::PATH && request.method == team_demo::ECHO {
            let input: EchoRequest = decode_typed(&request.payload)?;
            return encode_typed(&EchoResponse { message: input.message });
        }
        if request.service == team_demo::PATH && request.method == team_demo::CALL_B {
            // 调 import 声明的接口（同步；Client 内部走 HostContext::invoke）
            let reply = BClient::new(&self.host).ping(b"hi".to_vec())?;
            return Ok(reply);
        }
        Err(RpcError::new("NOT_FOUND", "unknown method"))
    }

    fn stream(&mut self, request: RpcRequest) -> Result<Vec<Vec<u8>>, RpcError> {
        if request.service == team_demo::PATH && request.method == team_demo::CHUNKS {
            return Ok(vec![b"chunk-1".to_vec(), b"chunk-2".to_vec()]);
        }
        Err(RpcError::new("NOT_FOUND", "unknown stream method"))
    }
}

export_plugin!(DemoPlugin, "demo", "0.1.0");
```

说明：
- 生成模块名 = 完整 path 中字母数字转小写、其余字符转 `_` 并去首尾 `_`（`/demo/a` → `demo_a`，`/team/demo` → `team_demo`，根路径 → `root`）；`provides::<模块名>::PATH` 是 logical path，`<METHOD>` 是方法名，`<METHOD>_KIND` 是 kind 字符串。
- 宏 `export_plugin!(Type, "plugin-id", "version")` 导出 `clevis_plugin_descriptor` 与 `clevis_plugin_entry`，固定 `api_min=api_max=11`、`artifact_hash=[0u8;32]`；`new` 的 `config` 是插件配置字节（`clevis config get/set`）。
- 插件 panic 会被宏 `catch_unwind` 捕获成 `PANIC` RPC 错误，不会跨 C ABI unwind。

## 4. `Plugin` trait 与生命周期

```rust
pub trait Plugin {
    const INTERFACE_HASH: u64 = 0;
    const STATE_SCHEMA: u32 = 1;
    const CAPABILITIES: u64 = clevis_abi::CAP_SYNC;

    fn new(host: HostContext, config: &[u8]) -> Result<Self, RpcError> where Self: Sized;
    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError>;

    fn health(&mut self) -> Result<(), RpcError> { Ok(()) }         // health check（reload 候选检查等）
    fn deactivate(&mut self) {}                                     // 停止接受新调用时回调
    fn stream(&mut self, _r: RpcRequest) -> Result<Vec<Vec<u8>>, RpcError> {
        Err(RpcError::new("NOT_SUPPORTED", "plugin does not implement streaming RPC"))
    }
    fn migrate_state(&mut self, _from: u32, _to: u32, _snapshot: &[u8]) -> Result<Vec<u8>, RpcError> {
        Err(RpcError::new("NOT_SUPPORTED", "plugin does not implement state migration"))
    }
}
```

- `invoke` 返回的是**业务 payload**（正常 `Ok(Vec<u8>)`，错误 `Err(RpcError { code, message })`）；外层 `RpcResponse` 由宏包装。
- `stream` 返回完整 chunk 列表（宿主按流式交给调用方）；`stream` kind 的方法在 `Plugin::stream` 里分发，不要放进 `invoke`。
- `migrate_state`：输入/输出是 `Vec<(Vec<u8>, Vec<u8>)>` 的 bincode 快照（key/value 列表），schema 降级会被拒绝；示例见 `plugins/example/plugin-a/src/lib.rs`。
- 状态保存/恢复使用清单生命周期块（不是 trait 方法）：`close { rpc close(bytes) -> bytes }` 在重载/回滚交接前及卸载时调用，把内存状态持久化到 `HostContext::state_*` 或 `/common/storage`；标准 `initial { rpc initial(bytes) -> bytes }` 在加载/重载后自动调用，用于读回恢复状态（`reason=load/reload`，重载/回滚失败恢复旧代时 `reason=rollback`）。其他 `initial` 方法只能外部调用。自动 `initial` 执行时不要把 RPC 调回自身 provide 路由（路由尚未提交且实例池被占用），直接调用内部函数或依赖服务。

## 5. `HostContext` 接口调用速查

| 类别 | 方法（`clevis_plugin_sdk::HostContext`） |
|---|---|
| 同步调用 | `invoke(service, method, payload: Vec<u8>) -> Result<Vec<u8>, RpcError>`（自动构造 RpcRequest、递增 id、解码 RpcResponse；响应 buffer 不足自动扩容重试） |
| 异步 | `invoke_async(service, method, payload) -> Result<u64 /*TaskHandle*/, _>`；`await_task(id) -> Result<Vec<u8>, _>`；`task_state(id) -> Result<u32, _>`（0 pending / 1 running / 2 finished / 3 cancelled / 4 failed）；`cancel_task(id) -> Result<bool, _>` |
| 流式 | `invoke_stream(service, method, payload) -> Result<u64 /*StreamHandle*/, _>`；`stream_next(id) -> Result<Option<Vec<u8>>, _>`（结束 `None`）；`cancel_stream(id) -> Result<bool, _>` |
| 事件 | `event_publish(topic: &str, payload: &[u8]) -> Result<(), _>`；`event_subscribe(topic) -> Result<u64, _>`；`event_poll(sub_id, timeout_ms) -> Result<Option<Vec<u8>>, _>`；`event_unsubscribe(sub_id) -> Result<bool, _>`（topic 按段匹配授权，at-most-once） |
| 插件 state | `state_get(key: &str) -> Result<Option<Vec<u8>>, _>`；`state_set(key, value: &[u8]) -> Result<(), _>`；`state_delete(key) -> Result<bool, _>`（按插件隔离持久化） |
| 调用方身份 | `caller_id() -> Result<String, _>`；`caller_mount() -> Result<Option<String>, _>`（嵌套调用按栈恢复；构造期间 caller 为自身；内部身份无 mount） |
| 权限/挂载 | `permissions() -> Result<PermissionStore, _>`；`plugin_mounts() -> Result<HashMap<String,String>, _>`；`grant/revoke` 当前宿主禁用（`NOT_SUPPORTED`），走 CLI |
| SHM | `shm_create(size) -> Result<u64, _>`；`shm_map(id) -> Result<SharedMapping<'_>, _>`（`as_slice/as_mut_slice/ptr/len`）；`shm_unmap(id) -> Result<bool, _>`；region 绑定 generation 生命周期 |
| 运行期 | `status() -> Result<RuntimeStatus, _>`（HostApi status，不是 Plugin::status）；`reload(ReloadRequest) -> Result<ReloadReport, _>`（一般控制插件用） |
| 网关 | `interfaces_list() -> Result<Vec<InterfaceCatalogEntry>, _>`；`gateway_invoke(service, method, payload, timeout_ms, version: Option<u32>) -> Result<Vec<u8>, _>`；`gateway_audit(action, target, outcome, detail)`（主要给 `/common/clevis-gateway`；宿主会校验 caller 身份，普通插件调用被拒） |
| v-kernel | `vkernel_id() -> Result<Option<String>, _>`；`kernel_data_call(&KernelDataRequest) -> Result<KernelDataResponse, _>`；`kernel_service_call(service, method, payload: &[u8]) -> Result<Vec<u8>, _>`（仅内核/v-kernel 场景；身份来自宿主上下文，请求不得带物理 store/路径/SQL） |
| bridge | `bridge_call(&[u8]) -> Result<Vec<u8>, _>`（仅宿主控制的 `plugin-bridge` 系统插件可调用；普通插件/worker 内插件不要调用） |
| 原始句柄 | `abi_version() -> u32`；`raw_handle() -> (HostApi, *mut c_void)` |

调用已有接口的方式：
1. 优先用 `clevis rpc generate` 生成的 `rpc::imports::<svc>::Client`（封装同步 `host.invoke`；参数/返回都是 `Vec<u8>`，结构化类型需自己 `encode_typed`/`decode_typed`）。
2. 异步/流/事件/state/调用方直接用上表 `HostContext` 方法。
3. 是否可调用成功由宿主判定：manifest import + grant（详见 `mount-routing-permissions.md` §6）。生成代码里只有同步 client；async/stream 需手写 `invoke_async`/`invoke_stream`。

`/common/storage` 使用示例（来自 `storage-demo` / `common/storage`）：
- 清单 `import /common/storage 1 { description ... rpc put(StoragePutRequest) -> bool ... }`，请求结构里的 `path` 填调用方自己 mount 下的路径（storage 通过 `caller_id` + `caller_mount` 校验归属；`host`/`cli` 可管理任意路径）。

## 6. 错误码与编解码约定

- RPC 错误是字符串 code：`NOT_FOUND`、`PERMISSION_DENIED`、`POLICY_DENIED`、`NOT_SUPPORTED`、`INVALID_REQUEST`、`PROTOCOL_ERROR`/`UNSUPPORTED_VERSION`、`TIMEOUT`、`CANCELLED`、`STATE_MIGRATION_FAILED`、`PANIC`、`ENCODE`/`DECODE` 等。宿主层会映射为对应错误；未知方法返回 `NOT_FOUND`。
- 结构化负载：`clevis_rpc::encode_typed(&value)?` / `decode_typed::<T>(&bytes)?`，bincode 1.3；字段顺序按 manifest `struct` 声明顺序。兼容旧 `bytes` 方法（直接传原始字节）。
- 协议版本：宏构造的 `RpcRequest.version = RPC_VERSION(1)`；宿主拒绝不匹配版本（`PROTOCOL_ERROR`/`UNSUPPORTED_VERSION`）。
- `clevis call` 的 `--payload` 传 UTF-8 原始字节、`--hex` 传任意字节；返回 `ok/payload/payload_hex/bytes`。

## 7. 实例池、热重载、状态迁移、能力位

- `concurrency N` 让同一 generation 拥有 N 个实例；宿主按调用取空闲实例，所以插件共享状态应放 `HostContext::state_*` 或 storage，不要依赖实例内存跨调用保存（除非 `concurrency 1`）。
- 热重载：新 generation 先加载并健康检查，随后阻断旧代新租约并排空活跃调用，同步执行旧代 `close` → 可选状态迁移 → 候选自动 `initial` → 原子切换路由；失败回滚旧代并调用旧代 `initial(rollback)`。`concurrency N` 下每个本地实例都会收到 close/initial。远端 worker generation 在候选覆盖 worker 槽前先 close 旧代，失败恢复旧 worker 槽并 initial。
- `state` schema 升级：变更清单 `state N` 后 reload，宿主调用 `migrate_state(from,to,snapshot)`（必须声明 `CAP_STATE_MIGRATION` 并实现）；降级拒绝；失败 `STATE_MIGRATION_FAILED`。
- `CAPABILITIES` 要覆盖实际使用的能力：`CAP_SYNC`（必须）、`CAP_STREAM`（实现 `stream`）、`CAP_STATE_MIGRATION`、`CAP_EVENTS`、`CAP_SHM`、`CAP_KERNEL_SERVICE`（kernel-public）。
- 插件配置：`new(host, config)` 收到 `clevis config set` 保存的原始字节；首次启动或显式更新时写入。

## 8. 示例索引

| 路径 | 演示内容 |
|---|---|
| `plugins/example/plugin-a/src/lib.rs` | 最全：typed struct、import client、state、stream、state migration、多能力位、v2 feature 热重载 |
| `plugins/example/plugin-b/src/lib.rs` | 最简被依赖插件、大响应 buffer |
| `plugins/example/storage-demo` | 调 `/common/storage`、内存状态 `remember`/`recall`、标准 `initial` 自动恢复与 `close` 持久化 |
| `plugins/example/plugin-bridge-probe/src/lib.rs` | worker/bridge 探针：sync/async/stream/event/state/host_call/crash |
| `plugins/ui/ui-demo`、`plugins/common/storage`、`plugins/common/clevis-gateway` | 真实系统/公共插件实现参考 |

常见坑：
- 生成文件 `src/generated/rpc/mod.rs` 过期会让 `INTERFACE_HASH` 与 manifest 不一致（loader `ABI_MISMATCH`）：改清单后必须 `clevis rpc generate`。
- 用 `RpcError::new(code, message)`，不要返回带堆栈的 panic 信息；权限类错误由宿主产生，不要自己伪造。
- 生成 client 的 payload 是 `Vec<u8>`（例：`ping(b"hello".to_vec())`）；需要类型化时先 `encode_typed(&req)?` 再调用并 `decode_typed(&reply)?`。
- 插件目录内别放第二个 `.so`（包括备份 `.so`），否则发现失败。