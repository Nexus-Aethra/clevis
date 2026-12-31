# Clevis RPC 与控制协议

当前协议：ABI v6、`HOST_API_VERSION = 11`（**唯一支持的 HostApi 标准**，SDK/模板/manifest 统一声明 `api_min=api_max=11`；不存在 v9/v10 兼容或降级，旧描述符一律 `AbiMismatch` 拒绝）、`RPC_VERSION = 1`、`CONTROL_PROTOCOL_VERSION = 1`。宿主与插件之间只传递序列化字节和不透明句柄，不跨动态库边界传递 Rust 类型。

## 1. 插件自描述文件

每个插件根目录包含 `plugin.clevis`，使用行式 DSL。元数据与结构示例：

```text
plugin plugin-a 0.1.0
description Demo native plugin for RPC, state and streams
mount /demo/a
state 2
priority 10
concurrency 4
backend native
build cargo
artifact libclevis_plugin_a.so

struct PingReq {
  id: u64
  text: string
}

import /demo/b 1 optional {
  description Optional ping dependency on plugin-b
  rpc ping(bytes) -> bytes
}

provide /demo/a 1 {
  description Demo business service A exposed by plugin-a
  rpc ping(PingReq) -> string
  rpc_async slow_ping(bytes) -> bytes
  stream watch(bytes) -> bytes
  subscribe events(string) -> bytes
  mmap buffer(u64) -> bytes
}
```

- `plugin`：插件 ID、版本；紧随其后的 `description` 必填，描述插件能力，供 Agent 发现与选择；`mount` 为挂载点；`state` 为状态 schema 版本。
- `import`/`provide` 块内必须提供 `description` 行（可带引号或直接写文本），描述接口能力；缺失或空描述会被 manifest 校验拒绝，并透传到快照、IDL IR 与 SDK 文档。生成代码会内嵌插件描述（`PLUGIN_DESCRIPTION`）与各接口描述（`DESCRIPTION` / `INTERFACES`），构建产物的 `artifact.json` 也会记录 `description` 与 `interfaces` 列表。
- 运行时按调用方清单做 fail-closed 校验：插件只能调用自己 `import` 声明的接口（路径按段边界继承，如 `/demo/b` 覆盖 `/demo/b/x` 但不覆盖 `/demo/b2`）以及自己 provide 的接口；判定按解析后的接口身份进行，remount 后的物理路径仍映射回声明的逻辑接口名；加载中与退役中的代同样按清单校验，未声明的调用返回 `POLICY_DENIED`，不会进入路由。宿主、CLI 等非插件身份（例如 `clevis call --as demo`）不是插件，继续按授权表判定。
- 顶层 `priority` 用于多 provider 选择（高者胜，等优先级多 provider 拒绝）；`concurrency` 设置 generation 实例池大小；`backend` 选择插件后端；`build`/`artifact` 供构建与 install 使用。
- `import` 声明依赖接口路径、版本、可选方法与 `optional` 缺失容忍；`provide` 声明提供接口和 version。
- 顶层 `initial { ... }` / `close { ... }` 声明生命周期接口：`initial` 生成 `/common/initial/<plugin_id>`（至少一个方法；自定义方法由外部调用触发，标准方法 `rpc initial(bytes) -> bytes` 由宿主在加载/重载时自动调用，用于从 `close` 持久化的状态恢复；签名不符会被 manifest 拒绝）；`close` 生成 `/common/close/<plugin_id>` 且必须恰好声明 `rpc close(bytes) -> bytes`。两者块内同样要求 `description`。
- 方法类型：`rpc`（同步一元）、`rpc_async`（异步 task）、`stream`（响应流）、`subscribe`（事件订阅）、`mmap`（共享内存）。类型支持 `bytes`、基础标量、`string`、结构体、`list`、`option`。
- 路径经规范化并校验段边界；插件在挂载点下的 provide 路径会映射为 effective 服务路径，调用插件时使用 logical 服务名。
- `/system/**` 与 `/common/**` 为受保护共享命名空间，普通插件不能挂载或 provide；`/common/initial/<自身 id>`、`/common/close/<自身 id>` 是生命周期虚拟服务例外（按插件 ID 隔离）。`/initial/**` 与 `/close/**` 顶层路径保留不可用。
- `clevis-rpc` 中的 `interface_hash()` 使用 FNV-1a 64 计算接口签名，不包含 state schema，因而状态 schema 迁移不会改变接口标识。

### 1.1 插件包清单 `bundle.clevis`

多插件仓库可在仓库根目录放置 `bundle.clevis`，显式列出包内插件目录；它只是索引，每个插件仍必须保留自己的 `plugin.clevis`：

```text
bundle clevis-banana 0.1.0
description Banana agent plugin bundle
plugins {
  plugins/agent/context
  plugins/agent/model
  plugins/agent/ui
}
```

- `bundle <id> <version>`、必填 `description` 与必填 `plugins { ... }` 块，支持 `#` 注释、空行与引号描述，风格与 `plugin.clevis` 一致。
- 列出的目录相对 `bundle.clevis` 所在根目录解析，并按清单顺序加载；禁止绝对路径、`..` 逃逸、反斜杠分隔符和空白字符，解析后的目录与清单经规范化后仍须位于 bundle 根目录内（阻止符号链接逃逸）。
- 加载时校验缺失目录/清单、重复列出同一目录、重复插件 ID、不同插件间重复 mount 或 provide 服务路径、非法插件清单，错误信息包含 `bundle.clevis` 路径与相关插件路径。
- 发现 `bundle.clevis` 后不再递归扫描该 bundle 目录，避免包内插件被重复发现；没有 `bundle.clevis` 的旧插件目录继续使用原有递归扫描。bundle 可位于 `plugin_dir` 顶层，也可作为子目录被发现。
- `clevis rpc generate <bundle-dir>` 与 `clevis rpc check <bundle-dir>` 会对该 bundle 内全部插件按清单顺序执行同样的校验与生成/检查。

## 2. 生成 RPC 绑定与多语言 SDK

```bash
clevis rpc generate plugins/example/plugin-a
clevis rpc check plugins/example/plugin-a
clevis idl export plugins/example/plugin-a --out plugin-a.idl.json
clevis sdk generate plugins/example/plugin-a --lang rust --mode both --out sdk/rust
clevis sdk check plugins/example/plugin-a --lang rust --mode both --out sdk/rust
```

- Rust 绑定生成于插件 `src/generated/rpc/mod.rs`，包含 `INTERFACE_HASH`、`STATE_SCHEMA`、`PLUGIN_ID`、`PLUGIN_VERSION`、类型、常量、同步/异步/流式客户端。
- `clevis-codegen` 提供稳定 IDL IR JSON 与 Rust / C / C++ / TypeScript / Python / Go 生成器，支持 `client / server / both / types / docs` 模式；输出含 `sdk.json` 文件 hash 与 interface hash。
- `clevis sdk pack` 可打包 SDK 目录。

## 3. 请求与响应

```rust
RpcRequest {
    version: u32,
    id: u64,
    service: String,
    method: String,
    payload: Vec<u8>,
}

RpcResponse {
    version: u32,
    id: u64,
    ok: bool,
    payload: Vec<u8>,
    error: Option<RpcError>,
}

RpcError {
    code: String,
    message: String,
}
```

- 编解码使用 bincode 1.3.3（little-endian、Fixint：`u64` 长度前缀与 `String`/`Vec<u8>` 均为 8 字节小端长度，`bool` 为 1 字节）；`version` 必须匹配 `RPC_VERSION`，否则返回 `PROTOCOL_ERROR`。
- 判别标签宽度必须与 serde/bincode 一致：`RpcResponse.error` 是 `Option<RpcError>`，其 `None/Some` 标签为 **1 字节 `u8`**（`0`/`1`）；而 `stream`/`migrate_state` 的返回值是 `Result<T, RpcError>`，普通枚举与 `Result` 的变体索引为 **4 字节 `u32`**（`Ok=0`/`Err=1`，Fixint 小端）。跨语言实现（如 C++ 运行时头）切勿把两者都写成 `u32` 或都写成 `u8`。
- 结构化方法通过 `encode_typed / decode_typed` 使用 bincode 类型化负载；兼容旧 `bytes` 方法。
- C++ 插件的零依赖运行时头与 `clevis_plugin_entry` 入口由 `clevis sdk generate --lang cpp` 生成，见 [`cpp-plugin-sdk.md`](cpp-plugin-sdk.md)。
- 错误码包含 `INVALID_REQUEST`、`NOT_FOUND`、`PERMISSION_DENIED`、`PROTOCOL_ERROR`、`NOT_SUPPORTED`、`CANCELLED`、`TIMEOUT`、`STATE_MIGRATION_FAILED` 等。

## 4. ABI v6 与 Descriptor

`PluginDescriptor` 通过导出的 `clevis_plugin_descriptor()` 返回静态引用，字段包括：

```rust
descriptor_size: u32,
abi_version: u32,
interface_hash: u64,
api_min: u32,
api_max: u32,
capabilities: u64,
plugin_id: &[u8],
version: &[u8],
artifact_hash: [u8; 32],
state_schema_version: u32,
```

加载前校验 size、ABI 版本、API 范围、id/version、interface hash、state schema、artifact hash 与能力位；artifact hash 为全零表示未嵌入，非零必须与库文件的 SHA-256 一致。

`PluginApi` 提供 create/destroy/invoke/health/status/deactivate/stream/migrate_state；`HostApi` v11 提供宿主路由、async task、stream、reload/status、state、grant/revoke/permissions、plugin_mounts、事件总线、共享内存等回调（其中网关三回调自 v9 起引入，当前仍在 v11 表内）。v7 新增 `caller_id`：返回当前同步/异步/流式调用的调用方身份（嵌套调用按栈恢复；插件构造期间回退为自身 ID），SDK 通过 `HostContext::caller_id()` 暴露。v8 新增 `caller_mount`：返回当前调用方作为挂载插件的生效 mount 路径，内部身份（`host`/`cli`/`cli-control`）返回 `NOT_FOUND`，SDK 通过 `HostContext::caller_mount() -> Result<Option<String>, RpcError>` 暴露；`/common/storage` 用 `caller_id + caller_mount` 校验请求 path 是否位于调用方 mount 内。v9 在 `HostApi` 末尾 append-only 追加 `interfaces_list`、`gateway_invoke`、`gateway_audit` 三个回调，只服务于宿主控制的受信任 provider `/common/clevis-gateway`（契约、权限与审计详见 `doc/clevis-gateway.md`）：`interfaces_list` 返回 bincode `Vec<InterfaceCatalogEntry>`；`gateway_invoke` 接收 bincode `GatewayInvokeRequest`、按真实调用方授权转发并返回 bincode `RpcResponse`；`gateway_audit` 接收 bincode `GatewayAuditRequest`，由宿主强制 actor 后写入审计。网关三回调在历史上于 HostApi v9 末尾 append-only 追加；当前宿主只提供合并后的 v11 函数表，`ABI_VERSION` 保持 6，任何 `api_min < 11` 的旧描述符（v8/v9/v10 以及 `9..=11`、`10..=11` 等跨段范围）都会在协商阶段被 `AbiMismatch` 拒绝，必须用 v11 SDK 重新编译，不存在 effective 版本降级。

v11 是多实例/v-kernel 与 plugin-bridge/worker 两条分支合并后的唯一当前布局（`ABI_VERSION` 仍为 6，append-only，字段顺序固定）。在网关回调之后，尾部依次为：

1. 多实例 / v-kernel 分支追加 `vkernel_id`（返回当前绑定逻辑 v-kernel id，内核作用域无活跃 v-kernel 时 `NOT_FOUND`）、`kernel_data_call`（bincode `KernelDataRequest`/`KernelDataResponse` 数据面）、`kernel_service_call`（调用 pinned kernel-public 服务方法）；
2. plugin-bridge / worker 进程插件分支追加 `bridge_call`（仅宿主控制的 `/system/plugin-bridge` 系统插件可调用，代 worker 进程内插件回放 HostApi 操作，载荷为 `clevis-bridge-protocol` 的 `BridgeHostCall`）。

因此 v11 的尾部顺序为 `vkernel_id` → `kernel_data_call` → `kernel_service_call` → `bridge_call`，`HostApi` 大小等于 `bridge_call` 偏移加一个函数指针大小。

**协商规则（仅 v11，无兼容层）**：`negotiate_host_api(api_min, api_max)` 仅在 `api_min == 11` 且 `api_max >= 11` 时返回 `Some(11)`（当前 SDK 与所有一方插件/模板/manifest 都声明精确的 `11..=11`；前向 `11..=n` 也接受并解析为 11）。其余范围一律返回 `None`：包括旧 SDK 的 `1..=9`、`9..=9`、v10 双布局的 `1..=10`/`9..=10`/`10..=10`，以及跨段的 `1..=11`/`9..=11`/`10..=11`。loader 与内嵌 worker 运行时都以 `AbiMismatch`（“incompatible HostApi range: host supports only HostApi v11 …”）拒绝，**请用 v11 SDK 重新编译所有旧版本插件**。

`layer kernel-public` 插件在 loader 中还要求 effective API 等于当前 `HOST_API_VERSION`（v11）且带 `CAP_KERNEL_SERVICE`；`clevis-repo` 对所有 layer（kernel-public/kernel-internal/v-kernel）的清单缺省值统一为 `api_min=api_max=11`，并在发布校验中拒绝任何非 v11 下限的范围。内嵌 worker 子进程内的 `HostApi` 同样为 v11 布局，但三个 v-kernel 回调返回 `STATUS_NOT_SUPPORTED`，`bridge_call` 返回 `STATUS_PERMISSION_DENIED`；worker 自身的描述符校验复用同一个 `negotiate_host_api`，同样拒绝一切旧范围。

`clevis-rpc` 同步新增 `InterfaceCatalogEntry / InterfaceMethodSpec / InterfaceTypeDef / InterfaceTypeField`、`GatewayInvokeRequest`、`GatewayAuditRequest` 与 `GATEWAY_PLUGIN_ID / GATEWAY_SERVICE_PATH / GATEWAY_INTERFACE_VERSION` 常量，并提供 `interface_catalog(manifest, mount_override)` 按 `effective_services` 生成接口目录（含 logical/effective 路径、provider、描述、方法与类型定义）。`ReloadRequest` 末尾新增可选字段 `#[serde(default)] interfaces: Vec<InterfaceCatalogEntry>`：旧控制面 JSON 缺少该字段时缺省为空并沿用旧 generation 的接口目录；`PluginSpec` 同步增加 `interfaces`，reload/remount 时按 logical→effective 映射重新生成并更新接口目录。

## 5. 调用流程

1. 调用方构造 `RpcRequest`（或控制信封 `ControlEnvelope`）。
2. 宿主校验协议版本。
3. 宿主按 effective 路由（挂载后）或 logical 路由解析 provider generation；多 provider 按 priority 选择。
4. 宿主检查调用方权限：路径按段边界匹配显式/继承授权；`/system/**` 只允许内部身份或 `trust_class=system` 插件且必须有匹配授权；普通插件需位于显式 mount 内。
5. 宿主从 generation 实例池取实例，经插件 API 调用；async/stream 由 TaskManager/Stream 表持有 generation lease。
6. 返回响应或流式分块；卸载/重载期间旧代 drain，新请求进入新代。

## 6. 控制面认证与权限

控制 socket 由 `clevis-host serve` 创建，默认权限 0600；每次启动生成随机 32 字节 token 并写入 `<socket>.token`（0600），父目录新建时 0700。请求使用 `ControlEnvelope { protocol, token, request }`：

- 协议版本必须等于 `CONTROL_PROTOCOL_VERSION`；
- 服务端通过 `SO_PEERCRED` 校验 peer UID 等于宿主 euid；
- token 采用常量时间比较；失败返回 `AUTH_FAILED` 并写审计；
- CLI 可通过 `--token`、`--token-file`、`CLEVIS_CONTROL_TOKEN` 或自动读取 `<socket>.token` 提供 token。

### 6.1 分层授权模型

- **显式授权**：SQL `grants` 表（`plugin_id, service`）保存调用方的直接授权；路径经规范化，`/**` 统一落为子树根；`/` 与任意其他通配符被拒绝。授权按段边界覆盖节点自身及后代（`/team/alpha` 覆盖 `/team/alpha/a`，不覆盖 `/team/alpha2`）。
- **聚合节点策略**：SQL `scope_policies` 表保存 `scope / required_trust / default_grants / updated_at`；挂载在 `scope` 子树内的插件继承全部祖先策略的 `default_grants`。有效权限 = 显式授权 + 继承授权 + 内部 bootstrap；快照分别给出 `grants / inherited_grants / effective_grants`。
- **信任分类**：`plugins.trust_class` 显式保存 `ordinary` 或 `system`。宿主受管目录 `<plugin_dir>/sys/**` 与 `<plugin_dir>/common/**` 是系统来源（无需外部签名）；其他插件只能经认证控制面 `plugin.admit` 校验签名、artifact hash 后提升为系统插件。`/common/**` 仅允许系统/宿主受管插件挂载与 provide，普通插件只能经显式或 scope 继承授权调用其中的共享服务（如 `/common/storage`）。
- **受控网关**：受信任 provider `/common/clevis-gateway`（`plugins/common/clevis-gateway`，v1）提供 `discover` / `describe` / `invoke` 三个一元 `rpc(bytes) -> bytes` JSON 方法。真实调用方必须对 `/common/clevis-gateway` 有显式或 scope 继承 grant，且插件身份的 manifest `import` 必须覆盖该路径（缺失返回 `POLICY_DENIED`）；HostApi v11 的网关回调会再次校验网关 system identity、当前真实调用方及其 grant/import。`invoke` 目标用 `runtime.allows` 检查真实调用方（显式+继承，并保留 `/system/**` 系统边界：普通插件即使有误写 grant 也不可调用系统服务），网关不得调用自身；目标以真实调用方的 `caller_id`/`caller_mount` 执行，不要求调用方声明目标接口 `import`。网关审计以 `gateway.discover` / `gateway.describe` / `gateway.invoke` 动作记入 SQL 审计，详见 `doc/clevis-gateway.md`。
- **系统边界**：`/system` 是固定受信根；普通插件不能挂载到 `/system/**` 或 `/common/**`、不能获得覆盖 `/system` 的授权；运行时在 `allows` 中再次检查 `/system/**` 调用方是否为内部身份或系统插件，即使权限表被错误写入也不会放行。系统 scope 的默认模板禁止覆盖 `/system/cli/grant` 与 `/system/cli/revoke` 等控制面写操作。
- **生命周期接口与同步交接**：热重载时运行时先阻断旧 generation 的新租约、排空活跃调用并同步调用 `/common/close/<plugin_id>::close`（负载为 JSON `{plugin_id,reason,timeout_ms}`），再迁移状态、调用候选 generation 的标准 `/common/initial/<plugin_id>::initial`（负载含 `plugin_id`/`reason`/`version`/`previous_version`/`timeout_ms`），全部成功后才切路由 commit。失败语义：drain 超时或 close 返回错误会中止更新并恢复旧 generation 为 `accepting`；close 超时把旧 generation 标记 `resident_retired`（不再接受新调用、不强行 dlclose）；候选失败时关闭候选并恢复旧代（远端恢复 worker 槽 + 旧代 `initial(reason=rollback)`），旧代恢复失败则标记 `resident_retired` 并返回 `rollback failed` 错误。交接期间 hook 若通过 RPC 调用自身路由会立即得到 `POLICY` 错误而不是等待超时。卸载时同样在排空后同步 close；`rollback_plugin` 先 pin 住旧 generation 防止 reload reaper 提前回收，再阻断新租约、排空并同步执行当前 generation close，随后恢复旧 generation（远端 `ensure_remote` 对相同 desired/spec 幂等跳过重复 Load，仅在槽位被覆盖时重载并调用旧代 `initial(reason=rollback)`），失败时恢复当前 generation（恢复失败 fail-closed 标记 `resident_retired`），成功后旧代由 reaper 回收。调用在独立线程中最多等待 `drain_timeout_ms`；`unload --force` 跳过 close。自动 `initial` 的权限与普通插件调用一致；自动 `initial` 在候选路由提交前执行并占用该 generation 实例池，回调不要通过 RPC 调回自身 provide 路由，应直接调用内部函数或依赖服务。调用矩阵、path 编码与 storage 见 `doc/common-storage.md`。
- **在线管理**：`clevis grant/revoke`、`clevis scope list|get|set|remove`、`clevis plugin admit` 均经认证控制 socket 执行；插件没有准入或 remount 的 HostApi 回调。`revoke` 只移除该路径的直接授权，响应返回祖先继承后的 `effective` 结果。
- **运行时**：`ArcSwap<PermissionStore>` 分别保存显式授权与 scope 继承授权，`invoke`、`invoke_async`、流与事件入口共用同一套路径匹配和系统守卫；策略或挂载变化后由宿主原子重算继承权限。
- **内部身份与引导授权**：bootstrap 授权只在内存中存在，除 `storage` 的系统授权外不写入 SQL `grants`；`host` 拥有 `/system/nexusdb/*`，`cli/cli-control` 拥有 `/system/cli/*`，`cli` 拥有 `/ui/bridge`、`/ui/render`、`/common/initial`（可外部调用任意 `/common/initial/<plugin_id>`）与 `/common/registry`，`host` 拥有 `/common/registry`，`storage` 拥有 `/system/nexusdb/record`，`registry` 拥有 `/common/storage`。普通插件使用 `/common/storage` 仍需显式授权或 scope 默认授权。
- **快照**：`ControlSnapshot` 包含插件的 `trust_class`、三类授权与 `scope_policies`；快照恢复只回退普通插件及其显式授权，不回退系统插件/信任，也不改写 scope 策略。

## 7. 异步、流、事件与共享内存

- `invoke_async` 返回 task id，`task_await/task_status/task_cancel` 管理任务；超时返回 `TIMEOUT`，取消返回 `CANCELLED`。
- `invoke_stream` 建立流，`stream_next` 分块读取至结束，`stream_cancel` 释放租约。
- 事件总线按 topic 模式（段匹配）授权：`event_publish / event_subscribe / event_poll / event_unsubscribe`，每订阅有界队列，at-most-once，peek 后 pop 避免 buffer 重试丢事件。
- 共享 region 由宿主以匿名 `mmap(MAP_SHARED|MAP_ANONYMOUS)` 创建，`shm_create / shm_map / shm_unmap` 绑定 generation 生命周期；跨进程 fd passing 留待后续。

## 8. v-kernel × plugin-bridge worker 进程插件共存

同一个 `clevis-host serve` 进程可以同时承载多个 v-kernel 与 worker-host 进程插件，隔离边界如下：

- **私有 bridge 实例**：每个运行中的 v-kernel 在其 `data_dir/run/` 下拥有独立本地端点 `bridge-<vk_id>.sock`（Unix 为 `0600` Unix socket、`run/` 目录 `0700`；Windows 为当前用户私有 DACL 的命名管道）、独立的 32 字节随机 token（`clevis_platform::random::token_hex(32)`，64 位小写 hex）与独立 worker 子进程；不同 v-kernel 的端点、token、worker 子进程与策略组互不共享。Unix socket 路径长度在 bind 前按 `sun_path` 上限（路径 ≤107 字节）预检，超长返回 `BRIDGE_INIT`。
- **worker 启动（插件自治）**：不存在独立的 `clevis-worker` 二进制，也不再有 `CLEVIS_WORKER` 环境变量、配置项或 core/host worker 路径解析。`plugin-bridge` 内嵌 worker 运行时库并导出通用进程入口 `clevis_plugin_process_entry`；需要子进程时由插件自身以当前宿主可执行文件（`std::env::current_exe()`）执行 `clevis-host plugin-process <plugin-bridge-library> --socket <sock> --group <g> --token <token>`（插件通过 `clevis_platform::library::current_module_path` 解析自身 library 路径），PPID 为 `clevis-host`。子进程的启动、参数、重启、回收与 token 均由 `plugin-bridge` 负责，宿主只提供与具体插件无关的 `plugin-process` 通用加载入口。
- **状态字段与迁移**：bridge 状态中的 `worker_path` 字段保留兼容名称，内容为展示用的完整 worker 启动命令（host 可执行文件 + `plugin-process` + 插件库路径），不再是独立 worker 二进制路径。旧配置中的 `bridge_worker` 键、`--bridge-worker` 参数与 `CLEVIS_WORKER` 环境变量已移除：配置文件里保留 `bridge_worker` 会按未知键报错，CLI 传入 `--bridge-worker` 会按未知参数处理，迁移时需删除。
- **自动预加载与显式去重**：v-kernel runtime 构建时，只要目录中存在系统插件 `plugin-bridge`（`/system/plugin-bridge`），就先于其它插件加载并安装该 runtime 私有的 `BridgeClient`，随后的 mounts/grants 循环自动授予其控制服务；目录中没有该构件时行为与纯 v-kernel 一致。若 `vk create --plugins ...,plugin-bridge` 显式列出它，bootstrap 优先复用该 v-kernel 已 pin 的构件，加载循环对 `plugin-bridge` 去重跳过，保证 `entries/loaded/mounts/grants` 与实际 `load_plugin` 都只有一份，不会触发 already loaded。
- **虚拟插件自动装配**：v-kernel runtime 构建时按当前 kernel catalog、实例 `kernel_services` 与可用 kernel service 版本自动装配虚拟插件，无需手工 `vkernel install`：artifact-backed 为 `storage`（选中并可用的 `storage-data`）、`registry`（依赖已装配的 `storage`）与 `clevis-gateway`，走正常动态库校验与加载路径；handler-backed 为 `nexusdb`（选中并可用的 `nexusdb` service，提供 `/system/nexusdb/{service,record,kv}`，隐藏 host/control/admin）与 `plugins-repo`（catalog 中 layer 为 `kernel-internal` 时提供只读 `/common/plugins-repo` 与宿主专用兄弟接口 `/common/plugins-repo-admin`，写方法在实例内返回 `NOT_SUPPORTED`），在进程内通过同一路由/权限/导入校验层执行。虚拟插件不写入实例记录的 `plugins`/`pins`，`VKernelInfo.plugins` 仍只反映用户选择；历史记录里显式选择的虚拟 id 由虚拟路径接管并按 id 去重，不重复加载。默认继承授权只覆盖虚拟 system 插件之间、且 import 指向本实例已装配虚拟提供者的接口（如 storage → `/system/nexusdb/record`、registry → `/common/storage`）；普通插件与 `storage-demo` 等仍需显式 grant 加 manifest import。
- **策略与状态持久化**：bridge 的执行策略（`ExecutionPolicy`，含 `path -> group:gN` 规则）与 worker epoch 通过该 v-kernel 的 `KernelMappedStateStore` 落到内核数据面（`state\0plugin-bridge\0<policy/epoch>`），按 v-kernel id 与调用方插件身份隔离；`vk stop/start` 重建 runtime 后策略与 epoch 保留，而每个 v-kernel 仍是独立存储命名空间。
- **路由与回退**：策略把某条服务路径（如 `/demo/probe`）指向 `group:gN` 后，该插件 generation 以 `Remote` 形态存在，调用经本 v-kernel 私有 socket 进入对应 worker 子进程，worker 内的 `HostApi` 回调再经同一 bridge 回放宿主能力（state/host_call/stream/event 等）；未配置策略时保持本地 `Local` 执行。其它 v-kernel 不继承该策略，也不会 spawn 对应 worker。
- **生命周期清理**：`/system/plugin-bridge/control shutdown` 会关闭该 v-kernel 的全部 worker 并删除 socket；`vk stop` 在 runtime shutdown 前先 `BridgeClient::shutdown()` 并删除 socket；宿主退出时清理所有 bridge worker。worker 崩溃由 bridge 按 epoch 自动重启，旧 generation 的幂等响应缓存按 `generation_id` 精确淘汰，不清空其它远程代缓存。
- **验证**：`scripts/verify-vkernel-bridge.sh` 在同一 host 内创建 alpha/beta 两个 v-kernel：alpha 经策略把 `/demo/probe` 路由到真实 `plugin-process` worker 子进程并验证 ping/state/host_call/stream，beta 显式 `--plugins plugin-a,plugin-b,plugin-bridge` 仍保持本地、无 beta worker、对 `/demo/probe` 的调用被拒绝（宿主授权门先于路由，实测为 `PERMISSION_DENIED`；若授权放行则路由缺失会返回 `NOT_FOUND`，脚本对两者按同一路由关键字断言）；同时校验数据面隔离、控制面 stop/start、socket/目录权限、伪造 HostHello 被拒以及退出后无残留进程。

## 9. Kernel 级全局插件仓库与实例引导装载

插件维护分成两个独立动作：**load 录入 kernel 全局仓库**，**install 装配到某个 v-kernel 实例**。`Kernel`（每个 host/data_dir 唯一）是这两者的全局权威，v-kernel 只是逻辑实例。

- **全局仓库与共享缓存**：kernel 拥有 `<data_dir>/kernel/repo` 的 `clevis-repo` 仓库、内存中的 `PluginCatalog` 以及全进程唯一的 `LibraryCache`。所有 v-kernel runtime 与 kernel-service runtime 都通过 `.with_library_cache(core.library_cache.clone())` 共享同一缓存；同一 `(artifact_sha256, abi_version, target)` 的已加载动态库只打开一次，多个实例共享映射，只有最后一个强引用释放后才 `dlclose`。`Kernel::plugin_repository_status()`（控制方法 `kernel.repo_status`）返回仓库是否初始化、revision、包条目数、catalog 条目数和 `library_cache {opens, live_entries, target}`。
- **load（入库）**：`clevis plugin load <package-dir> [--message TEXT] [--socket PATH]` 发送 v2 控制请求 `kernel.plugin_load {source, message}`，由 `Kernel::load_plugin_package` 校验并发布普通插件包到全局仓库，随后立即重建 kernel catalog，使所有实例无需重启即可看到新包；重复加载同一包是幂等的（不产生新 revision）。响应包含 `revision / revision_sha256 / unchanged / plugin_id / version / layer / trust_class / artifact_sha256 / manifest_sha256 / interface_hash / state_schema`。发布后 catalog 刷新失败时返回 `KERNEL_CATALOG_REFRESH_FAILED`（错误信息包含已提交 revision，仓库不回滚）；其它错误保留细分码：`KERNEL_REPO_NOT_INITIALIZED`、`VERSION_CONFLICT`、`PACKAGE_CONFLICT`、`TRUST_DENIED`、`LAYER_MISMATCH`、`KERNEL_SERVICE_UNAVAILABLE`、`PLUGIN_LOAD_FAILED`、`KERNEL_REPO_CORRUPT`、`RESERVED_PLUGIN_ID`、`PROTECTED_MOUNT`、`INVALID_PLUGIN_ID`、`MANIFEST_INVALID`、`KERNEL_BUSY`。
- **catalog（只读）**：`clevis plugin catalog [--socket PATH]` 调用现有 `kernel.plugins`，只列出 `layer=v-kernel` 的可用插件；内部插件与服务仍被隐藏。
- **install / uninstall（导入实例）**：`clevis vkernel install <id> <plugin_id>`（`clevis instance` 兼容别名同样可用）发送 `vkernel.install {id, plugin_id}`（别名 `vkernel.plugin_install`），由 kernel 级引导装载器 `Kernel::install_plugin` 执行：**仓库已初始化时以全局仓库 head 为唯一权威**，head 中不存在该插件直接返回 `PLUGIN_NOT_FOUND`，不会回退到 plugin-dir/catalog；仅当仓库未初始化时才回退 kernel catalog/plugin-dir。随后校验包与 manifest 哈希、`layer=v-kernel`、`requires` 对应的 kernel services 与可用版本，生成 `VKernelPin`，更新实例记录的 `plugins`/`pins`/`repo_revision`（仓库 install 为对应 head revision，catalog 回退为 `None`）并写审计 `vkernel.plugin_install`。重复安装同一 pin 幂等；新 revision 会更新 pin。install/uninstall 会清空旧的 `rollback` 快照，使之前的 upgrade 回滚点失效（避免回滚静默覆盖之后的插件选择）；卸载最后一个插件时 `repo_revision` 清空。上述选择/校验/运行时变更/挂载权限重算/记录持久化/审计回滚统一由 `clevis-core` 的 `InstanceController` 编排，kernel service 装载与 v-kernel 共用同一流水线。实例正在运行时，若记录变化是增量插件集变更（新增、卸载或同一插件的 pin 替换各一个），`InstanceController` 直接走热路径：`Runtime::load_plugin` / `unload_plugin` / `reload_plugin` 原地改 runtime，重算 `plugin_mounts` 与 cli/host 授权，再写控制存储记录并审计 `ok`，不会 `vkernel.stop`/`vkernel.start`；加载/替换失败只回收候选 generation，记录与旧 runtime 保持不变并审计 `error`，写记录失败则回滚刚做的 runtime 变更并审计 `rollback` / `rollback_failed`（回滚失败返回 `ROLLBACK_FAILED`）。需要整体重排（例如 `kernel_services` 变化或多插件同时变化）时回退为停止旧 runtime、持久化记录并以新插件集合重建，启动失败恢复旧记录并尝试重启旧 runtime，语义同上。实例停止时不做加载预检，只做静态选择校验（解析 pin、校验 trust/hash、descriptor/ABI 检查、requirements 与虚拟插件装配），失败则拒绝落盘，成功后清理旧的 failed 状态。实例停止时不加载 runtime，但在写盘前对整个更新后选择（包含已有插件，因此已有坏插件需先卸载）做预检 `validate_record_loadable`，失败则拒绝落盘，成功后清理旧的 failed 状态。`clevis vkernel uninstall <id> <plugin_id>`（`vkernel.uninstall`）从实例移除插件选择与 pin；实例不存在优先返回 `VKERNEL_NOT_FOUND`，未安装返回 `PLUGIN_NOT_INSTALLED`，卸载 kernel 注入的 `plugin-bridge` 返回 `PLUGIN_BOOTSTRAPPED`；对自动装配的虚拟插件（`storage`/`registry`/`clevis-gateway`/`nexusdb`/`plugins-repo`）执行 install/uninstall 返回 `PLUGIN_VIRTUAL_PROTECTED`（install 仍先做仓库/层校验，`plugin-bridge` 保持 `PLUGIN_BOOTSTRAPPED`）；预检清理 runtime 失败返回 `RUNTIME_SHUTDOWN_FAILED`。
- **目标解析**：与其它实例命令一致：payload 内 `id`/`vkernel` → v2 信封 `vkernel` target → 控制存储中的 current v-kernel 指针（`clevis vkernel switch`）。
- **实例插件树**：`vkernel.plugins`（别名 `vkernel.plugin_tree`）读取目标实例的 `VKernelPluginTreeResponse {format_version,id,display_name,enabled,running,phase,plugins}`；运行中实例返回 runtime 实际加载的插件（包括自动注入的 `plugin-bridge` 与自动装配的虚拟插件，虚拟节点 `state=loaded`，未 pin 时 `pinned=false`，layer 取自 catalog 或 `v-kernel`），停止实例返回自动装配计划与记录选择的并集并按 id 去重（`state=selected`）；每个节点带 `origin`（`selected` 显式选择 / `bootstrap` 内核引导 / `virtual` 自动装配）与 `backing`（`artifact` 原生插件 / `kernel` 进程内 handler）。`mount` 来自 runtime 挂载表、catalog 或 pinned 包的轻量 meta/manifest 查找（显示路径不重复计算包哈希，真正启动仍走完整哈希校验）；无法确定 trust 时统一为 `"unknown"`。响应不包含 `store_uid`、物理存储路径或插件状态/配置数据。
- **Settings → 核心 UI**：Core 分类新增 `clevis.core.instances` 表面，展示当前激活（running）的 v-kernel 实例列表和实例切换按钮；选择实例后经 UI worker 调用 `vkernel.plugins` 并按 `mount` 路径层级渲染该实例的插件树（trust/layer/pinned/state 标记，详情卡同时显示 origin/backing）。为避免超过 UI 节点预算，渲染最多 40 个插件和 60 个路径分组，截断时显示提示。
- **边界**：load 只改全局仓库/catalog；install 只改目标实例的 pin/选择与运行时，不修改其它实例；状态、配置、数据面仍经 kernel 映射按 v-kernel 隔离。跨平台测试见 `crates/runtime/clevis-core/tests/kernel_p6.rs`。

## 10. 声明式节点属性、apply 与 scope 约束

- **节点属性（scopes）**：控制存储新增 `scopes` 表，按 v-kernel 保存 `ScopePolicy { scope, required_trust?, default_grants[], execution? }`；`execution` 为 `local` 或 `worker-group:<id>`，属性变更触发的 reconcile（启动时与运行中）会把规则同步到 plugin-bridge 的 `ExecutionPolicy`（仅 `path_rules` 有差异时才 `set_policy`），并热重载「生效目标发生变化」的已加载插件（含降级回 local 与删除属性）。
- **属性约束**：`required_trust=system` 的 scope 覆盖到的普通插件在静态预检、runtime 构建、apply 预检、热装、热替换时被拒 `SCOPE_TRUST_DENIED`（`trusted`/`untrusted` 不再额外限制，所有条目此前已通过 trust store 校验）；对**已经运行**的插件是前瞻性约束（不会驱逐正在运行的旧插件，下一次重装/重启时生效）。`default_grants` 里的路径按插件自身 caller 身份加入其所在 v-kernel 运行时的权限表：start、热装/热替换/重建会重算，`scope set/remove` 与 apply 触发 reconcile 时也会从持久记录重算运行中权限表（新增授权立即生效，移除属性/缩减 grants 立即撤销），不写入持久 grants 表。
- **apply 流水线**：`clevis apply -f FILE [--vkernel ID] [--namespace NS] [--dry-run] [--prune]` 发送 `kernel.apply`（`/system/host/apply` 兼容转发）；`apiVersion: clevis/v1`，多文档 YAML，`kind` 支持 `ScopePolicy`、`Grant`、`Plugin`、`Delete`（Delete 仅支持 ScopePolicy）。目标实例解析顺序：`metadata.vkernel` → envelope `vkernel` → v2 信封 target → 非 default 的 namespace → current。属性/授权/删除变更在单个控制存储事务中提交（该阶段的校验或写入失败不会留下半应用状态），随后触发 reconcile；`prune` 只清理本次清单文档所在 namespace 内、从清单消失的已应用 ScopePolicy 记录。幂等口径：`ScopePolicy` 要求 spec hash 一致且 live scope 与清单一致（out-of-band `scope set/remove` 后重新 apply 会重新收敛）；`Grant` 仅比对 spec hash；`Plugin` 比对 applied spec hash 且安装状态满足（install 已装 / uninstall 未装）。
- **Plugin kind**：`spec: { plugin_id, action?: install|uninstall }`（action 缺省 `install`）声明式挂载/卸载实例插件，走与 `vkernel.install` / `vkernel.uninstall` 相同的 `InstanceController` 流水线与热协调。plan 阶段按与 install/uninstall 相同的门预检所有 Plugin 文档：`resolve_install_entry`（仓库权威）、`layer=v-kernel`、`plugin-bridge` 的 `PLUGIN_BOOTSTRAPPED`、虚拟插件的 `PLUGIN_VIRTUAL_PROTECTED`、`requires` 校验，以及按「本清单生效后的 scope 集合」（含同文件 ScopePolicy 与 Delete）检查 `required_trust`；任何预检失败都不会提交任何变更（dryRun 同样执行预检）。预检通过后，属性事务先提交并 reconcile，再顺序执行插件操作——同一 manifest 声明 `execution: worker-group:<id>` 与 Plugin 安装时，插件首次加载即路由到 worker；已安装插件上的 install 幂等并刷新到当前 pin，未安装插件上的 uninstall 计为 `unchanged`。Plugin 操作在属性事务之外顺序执行，若在预检之后的加载阶段仍失败（例如运行期装载错误），已提交的属性变更不会回滚，错误会返回给调用方。
- **scope 控制方法**：`kernel.scope_list/get/set/remove`（CLI `clevis scope list|get|set|remove` 的 `scope.*` 旧动词归一化到这些方法）。`scope set` 为 patch 语义：未提供的字段保留旧值；`--execution local` 可降级，`scope remove` 删除属性并触发 reconcile；`scope_set`/`scope_remove` 响应携带 `warnings`（reconcile 过程中非致命错误的说明）。
