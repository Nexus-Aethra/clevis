# Clevis RPC 与控制协议

当前协议：ABI v6、`HOST_API_VERSION = 11`（最低兼容 `HOST_API_MIN_SUPPORTED = 9`，旧 `1..=9` 描述符协商为 effective 9）、`RPC_VERSION = 1`、`CONTROL_PROTOCOL_VERSION = 1`。宿主与插件之间只传递序列化字节和不透明句柄，不跨动态库边界传递 Rust 类型。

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
- 顶层 `initial { ... }` / `close { ... }` 声明生命周期接口：`initial` 生成 `/common/initial/<plugin_id>`（至少一个自定义方法，由外部调用触发插件初始化逻辑）；`close` 生成 `/common/close/<plugin_id>` 且必须恰好声明 `rpc close(bytes) -> bytes`。两者块内同样要求 `description`。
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

- 编解码使用 bincode 1.3；`version` 必须匹配 `RPC_VERSION`，否则返回 `PROTOCOL_ERROR`。
- 结构化方法通过 `encode_typed / decode_typed` 使用 bincode 类型化负载；兼容旧 `bytes` 方法。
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

`PluginApi` 提供 create/destroy/invoke/health/status/deactivate/stream/migrate_state；`HostApi` v9 提供宿主路由、async task、stream、reload/status、state、grant/revoke/permissions、plugin_mounts、事件总线、共享内存等回调。v7 新增 `caller_id`：返回当前同步/异步/流式调用的调用方身份（嵌套调用按栈恢复；插件构造期间回退为自身 ID），SDK 通过 `HostContext::caller_id()` 暴露。v8 新增 `caller_mount`：返回当前调用方作为挂载插件的生效 mount 路径，内部身份（`host`/`cli`/`cli-control`）返回 `NOT_FOUND`，SDK 通过 `HostContext::caller_mount() -> Result<Option<String>, RpcError>` 暴露；`/common/storage` 用 `caller_id + caller_mount` 校验请求 path 是否位于调用方 mount 内。v9 在 `HostApi` 末尾 append-only 追加 `interfaces_list`、`gateway_invoke`、`gateway_audit` 三个回调，只服务于宿主控制的受信任 provider `/common/clevis-gateway`（契约、权限与审计详见 `doc/clevis-gateway.md`）：`interfaces_list` 返回 bincode `Vec<InterfaceCatalogEntry>`；`gateway_invoke` 接收 bincode `GatewayInvokeRequest`、按真实调用方授权转发并返回 bincode `RpcResponse`；`gateway_audit` 接收 bincode `GatewayAuditRequest`，由宿主强制 actor 后写入审计。由于 `HostApi` 末尾追加了函数指针，`HOST_API_VERSION` 升为 9（`ABI_VERSION` 保持 6），旧 `api_max = 8` 的插件会被 loader 明确拒绝，需用新 SDK 重新编译。

v10 曾由两条并行分支分别在 v9 前缀之后追加尾部回调，合并时两组字段同时保留并统一升到 **v11**（`ABI_VERSION` 仍为 6，append-only，字段顺序固定）：

1. 多实例 / v-kernel 分支追加 `vkernel_id`（返回当前绑定逻辑 v-kernel id，内核作用域无活跃 v-kernel 时 `NOT_FOUND`）、`kernel_data_call`（bincode `KernelDataRequest`/`KernelDataResponse` 数据面）、`kernel_service_call`（调用 pinned kernel-public 服务方法）；
2. plugin-bridge / worker 进程插件分支追加 `bridge_call`（仅宿主控制的 `/system/plugin-bridge` 系统插件可调用，代 worker 进程内插件回放 HostApi 操作，载荷为 `clevis-bridge-protocol` 的 `BridgeHostCall`）。

因此 v11 的尾部顺序为 `vkernel_id` → `kernel_data_call` → `kernel_service_call` → `bridge_call`，`HostApi` 大小等于 `bridge_call` 偏移加一个函数指针大小。协商规则不变：`effective = min(api_max, HOST_API_VERSION)`，兼容区间为 `9..=11`；旧 SDK 的 `1..=9` 描述符仍协商为 effective 9 并可作为 v-kernel 插件加载，v10 时代的 `10..=10` 描述符协商为 effective 10，新 SDK 描述符为 `11..=11`。`layer kernel-public` 插件在 loader 中要求 effective API 等于当前 `HOST_API_VERSION`（v11）且带 `CAP_KERNEL_SERVICE`；`clevis-repo` 的 kernel-public 清单默认 `api_min=api_max=11`。clevis-worker 进程内的 `HostApi` 同样为 v11 布局，但三个 v-kernel 回调返回 `STATUS_NOT_SUPPORTED`，`bridge_call` 返回 `STATUS_PERMISSION_DENIED`。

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
- **受控网关**：受信任 provider `/common/clevis-gateway`（`plugins/common/clevis-gateway`，v1）提供 `discover` / `describe` / `invoke` 三个一元 `rpc(bytes) -> bytes` JSON 方法。真实调用方必须对 `/common/clevis-gateway` 有显式或 scope 继承 grant，且插件身份的 manifest `import` 必须覆盖该路径（缺失返回 `POLICY_DENIED`）；HostApi v9 回调会再次校验网关 system identity、当前真实调用方及其 grant/import。`invoke` 目标用 `runtime.allows` 检查真实调用方（显式+继承，并保留 `/system/**` 系统边界：普通插件即使有误写 grant 也不可调用系统服务），网关不得调用自身；目标以真实调用方的 `caller_id`/`caller_mount` 执行，不要求调用方声明目标接口 `import`。网关审计以 `gateway.discover` / `gateway.describe` / `gateway.invoke` 动作记入 SQL 审计，详见 `doc/clevis-gateway.md`。
- **系统边界**：`/system` 是固定受信根；普通插件不能挂载到 `/system/**` 或 `/common/**`、不能获得覆盖 `/system` 的授权；运行时在 `allows` 中再次检查 `/system/**` 调用方是否为内部身份或系统插件，即使权限表被错误写入也不会放行。系统 scope 的默认模板禁止覆盖 `/system/cli/grant` 与 `/system/cli/revoke` 等控制面写操作。
- **生命周期接口与优雅关闭**：运行时在 generation 退役前（活跃调用排空后）向插件发送 `/common/close/<plugin_id>::close`，负载为 JSON `{plugin_id,reason,timeout_ms}`，在独立线程中最多等待 `drain_timeout_ms`；超时标记 `resident_retired` 而不强行 `dlclose`，`unload --force` 跳过该步骤。调用矩阵、path 编码与 storage 见 `doc/common-storage.md`。
- **在线管理**：`clevis grant/revoke`、`clevis scope list|get|set|remove`、`clevis plugin admit` 均经认证控制 socket 执行；插件没有准入或 remount 的 HostApi 回调。`revoke` 只移除该路径的直接授权，响应返回祖先继承后的 `effective` 结果。
- **运行时**：`ArcSwap<PermissionStore>` 分别保存显式授权与 scope 继承授权，`invoke`、`invoke_async`、流与事件入口共用同一套路径匹配和系统守卫；策略或挂载变化后由宿主原子重算继承权限。
- **内部身份与引导授权**：bootstrap 授权只在内存中存在，除 `storage` 的系统授权外不写入 SQL `grants`；`host` 拥有 `/system/nexusdb/*`，`cli/cli-control` 拥有 `/system/cli/*`，`cli` 拥有 `/ui/bridge`、`/ui/render`、`/common/initial`（可外部调用任意 `/common/initial/<plugin_id>`）与 `/common/registry`，`host` 拥有 `/common/registry`，`storage` 拥有 `/system/nexusdb/record`，`registry` 拥有 `/common/storage`。普通插件使用 `/common/storage` 仍需显式授权或 scope 默认授权。
- **快照**：`ControlSnapshot` 包含插件的 `trust_class`、三类授权与 `scope_policies`；快照恢复只回退普通插件及其显式授权，不回退系统插件/信任，也不改写 scope 策略。

## 7. 异步、流、事件与共享内存

- `invoke_async` 返回 task id，`task_await/task_status/task_cancel` 管理任务；超时返回 `TIMEOUT`，取消返回 `CANCELLED`。
- `invoke_stream` 建立流，`stream_next` 分块读取至结束，`stream_cancel` 释放租约。
- 事件总线按 topic 模式（段匹配）授权：`event_publish / event_subscribe / event_poll / event_unsubscribe`，每订阅有界队列，at-most-once，peek 后 pop 避免 buffer 重试丢事件。
- 共享 region 由宿主以匿名 `mmap(MAP_SHARED|MAP_ANONYMOUS)` 创建，`shm_create / shm_map / shm_unmap` 绑定 generation 生命周期；跨进程 fd passing 留待后续。
