<div align="center">
  <img src="doc/assets/readme-banner.svg" alt="CLEVIS — Native Plugin Kernel" width="100%" />
</div>

<p align="center">
  <a href="README.md">English</a> · <b>简体中文</b>
</p>

<p align="center">
  <b>CLEVIS</b> 是一个面向 Agent 系统的 Rust 原生插件内核：稳定 C ABI、路径化结构化 RPC、无中断代际热重载、SQL + KV 控制面、声明式 apply 与工业级 TUI。
</p>

<div align="center">
  <img src="doc/assets/readme-tagboard.svg" alt="Clevis capability register — 49 technical tags" width="100%" />
</div>
---

## 01 // 系统定位

Clevis 不是业务插件集合，也不是脚本运行时，而是一套**可加载原生动态库的微内核**。它把插件生命周期、路径化接口、代际路由、权限边界、持久化控制面和可观测性拆成稳定层，让 Agent 的能力以独立 `.so` 的形式装卸、升级与回滚。

> **DESIGN PRINCIPLE //** 核心只负责插件装卸、更新、调用控制与接口路由；其余能力都以 `/system` 或业务插件形式接入。

| 维度 | 实现 |
| --- | --- |
| 原生边界 | `repr(C)` 固定宽度 ABI，ABI v6 + 静态 `PluginDescriptor`；Rust 动态库 `cdylib` |
| 调用模型 | 一元 RPC，以及异步 task handle、响应流、事件总线与共享 mmap region；bincode 帧 |
| 接口定义 | 简洁行式 DSL `.clevis`：`struct`、`state`、`import`、`provide`、`rpc / rpc_async / stream / subscribe / mmap`、`priority`、`concurrency`、`backend` |
| 代码生成 | `clevis rpc generate` 与 `clevis sdk generate` 生成 Rust / C / C++ / TypeScript / Python / Go SDK 与稳定 IR JSON |
| 热更新 | 不可变 `RegistrySnapshot`（`ArcSwap`）+ generation 实例池 + services 集合变化 + drain/retire/reaper |
| 控制面 | SQL 表保存 `plugins / paths / grants / records / snapshots / audit / applied_resources / meta` |
| 持久化 | 独立系统插件 `/system/nexusdb`，SQL schema v3 与 KV 混合存储 |
| 控制面（Kernel） | 唯一 `clevis-host serve` Kernel 宿主；Kernel/v-kernel 控制（`kernel.*`、`vkernel.*`）、token 保护控制 socket 与 plugin-process worker 隔离；旧 HostSystem 控制/apply API 已删除 |
| 可观测性 | `clevis` CLI、`clevis tui` 操作面、快照查询/回放/恢复、审计日志与代际历史 |

---

## 02 // 能力矩阵

| 内核能力 | 状态 | 说明 |
| --- | --- | --- |
| NativeBackend | ✅ | `dlopen` + `RTLD_LOCAL \| RTLD_NOW`；静态 descriptor + ABI 校验；多实例 generation 池 |
| ABI v6 | ✅ | 静态 `PluginDescriptor`（id/version/interface hash/state schema/capabilities）；`HostApi` v11 支持调用方身份 `caller_id`、调用方生效挂载 `caller_mount` 与网关回调 `interfaces_list` / `gateway_invoke` / `gateway_audit` |
| 路径化路由 | ✅ | 挂载后的 effective 路由 + logical 接口路由；段边界挂载校验；按 priority 选择 provider；聚合节点子树授权 |
| 结构化 IDL | ✅ | `struct` + `rpc/rpc_async/stream/subscribe/mmap`；稳定 IR JSON 导出 |
| 类型化 RPC | ✅ | bincode `encode_typed / decode_typed`；协议版本校验并兼容旧 `bytes` 方法 |
| 热重载 | ✅ | 支持 services 集合变化、挂载 remount、配置热更新；重载阻断新租约、排空、执行旧代 `close`、候选自动 `initial` 后再切换路由；失败候选恢复旧代状态（恢复失败 fail-closed 为 `resident_retired`） |
| 回滚 | ✅ | 同步 rollback：阻断新租约、排空并 `close` 当前 generation，恢复旧 generation（含远端 worker 槽与其 `initial` 状态恢复），再退役旧当前代；快照恢复同样可切回路由 |
| 安全退役 | ✅ | 活跃调用归零前不卸载；排空/dlclose 未完成显式 `resident_retired` |
| v-kernel 生命周期 | ✅ | Kernel 全局插件目录 + 每实例 pin 安装；`vkernel install/uninstall/config get\|set/start/stop` 与 grant/revoke；实例重启加载更新后的 pin |
| 内核级全局插件仓库 | ✅ | 所有 v-kernel 共享一个内核级插件目录与 `LibraryCache`；`clevis plugin load <package-dir>` 发布包，`clevis plugin catalog` 列出可选插件，`clevis vkernel install/uninstall` 将插件 pin 到实例（运行中实例失败重启回滚） |
| 插件仓库管理器 | ✅ | `/common/plugins-repo` 维护库存与启用意图、file 远程源，以及可移植单体/批量 ZIP 导出与导入；校验 SHA-256/interface、归档白名单、事务式替换/回滚与字节一致包的幂等静默导入 |
| CI/CD 制品构筑 | ✅ | `/common/cicd` 解析 profile/plan，按 `kinds`（`plugin_bundle`/`installer`）与批量 `artifacts` 构筑；支持插件 bundle ZIP、portable 安装包、Linux DEB/RPM 与 Windows NSIS EXE，并记录版本与各制品插件集合 |
| 插件进程隔离 | ✅ | `/system/plugin-bridge` 按路径策略把插件 generation 路由到 worker 组；插件内嵌 worker 运行时并以通用 `plugin-process` 模式重启宿主可执行文件（无独立 `clevis-worker` 二进制）；远端 generation 调用经 bridge 转发并走宿主路由与授权 |
| 共享服务与存储抽象 | ✅ | 受保护 `/common/**` 共享命名空间与宿主受管 `plugins/common`；`/common/storage` 以请求 path 无碰撞映射 DB namespace，调用方无感 DB/table，storage 凭 bootstrap 调用 `/system/nexusdb/record` |
| 共享注册表 | ✅ | `/common/registry` 按 owner 命名空间隔离写入，普通插件只能改自己条目，`host/cli/cli-control` 可代管；支持 launch intent 稳定 id resolve、冲突检测与 `/common/storage` 持久化；registry v2 schema 保持不变，自动启动登记使用独立版本化存储 |
| Kernel 桌面入口 | ✅ | 安装包包含 `clevis-host`（Kernel 宿主）、`clevis-desktop`（GPUI 入口）、CLI 与插件；不再有 headless/旧 HostSystem 模式或宿主启动自动拉起；`clevis-desktop --compact` 通过向已运行 Kernel 的默认 v-kernel 写入 `ui-renderer.window_mode=compact` 切换 900×640 小窗 |
| 受控网关 | ✅ | `/common/clevis-gateway` v1 受信任 provider 提供 `discover/describe/invoke`（JSON↔bincode/schema）；真实调用方 grant + manifest import + `/system/**` 系统边界校验，目标以真实调用方身份执行；`gateway.*` 审计、HostApi v11 |
| 生命周期接口 | ✅ | 顶层 `initial { ... }` 生成 `/common/initial/<plugin_id>`；标准 `rpc initial(bytes) -> bytes` 在加载/重载（及失败回滚恢复）后自动调用，用于恢复 `close` 持久化的内存状态；`close { ... }` 生成 `/common/close/<plugin_id>`（卸载/重载/回滚前优雅关闭） |
| 权限存储 | ✅ | SQL `grants` 显式授权 + `scope_policies` 默认继承；有效权限 = 直接 + 继承；Runtime 使用 `ArcSwap` 显式/继承存储 |
| 权限边界 | ✅ | 显式 `trust_class`；普通插件不可挂载或获得 `/system/**`；系统准入要求签名校验（宿主受管 `system/**` 目录除外）；运行时守卫拒绝越权系统调用 |
| 聚合节点作用域 | ✅ | `/team/alpha` 级授权覆盖整个子树（段边界）；scope policy 默认授权由挂载其下的插件继承；remount/remove 立即重算有效权限 |
| 系统准入 | ✅ | `plugin.admit` 校验签名/hash 后提升为 `trust_class=system`；制品被篡改后重启 fail-closed，并写审计 |
| 控制 socket 认证 | ✅ | Unix socket + token 文件 0600、peer UID 校验、认证 `ControlEnvelope`；审计表记录操作 |
| 插件状态 | ✅ | `host.state_get/set/delete` → 宿主适配器 → KV `state\0...`；reload 时按 state schema 迁移 |
| 系统持久化 | ✅ | `/system/nexusdb` 默认挂载，SQL schema v3 迁移、`trust_class`、`scope_policies`、audit/applied 表、按 seq 读取快照 |
| 声明式 apply | ✅ | 多 namespace YAML、dry-run、prune、`Delete`、真实挂载路由、授权替换、信任校验 |
| 配置管理 | ✅ | `clevis.conf` 环境变量引用 + 热重载；插件 config get/set 热应用；`retire_delay_ms`/`drain_timeout_ms`/默认并发 |
| 信任与供应链 | ✅ | SHA-256 artifact/interface hash、Ed25519 detached 签名、permissive/strict 信任策略、不可变安装目录 |
| 异步 / 流式 RPC | ✅ | 宿主 `TaskHandle`、响应流、事件 bus（publish/subscribe/poll）、共享 mmap region；SDK 回调 |
| BuildBackend | ✅ | Cargo / npm / Git / Local 后端、provenance `artifact.json`、`clevis build`、install/update 包管理 |
| 多语言 SDK | ✅ | Rust / C / C++ / TypeScript / Python / Go 生成器，client/server/both/types/docs 模式与 `sdk check` |
| 插件后端 | ◐ | capability token 签发与策略已实现；Native 可执行；Process/Wasm token 已定义，隔离运行时属 Stage 3 |
| TUI | ✅ | 聚焦两层路径预览、k9s 风格深色配色、500ms 刷新；命令面板、操作、审计/历史/配置浮层 |
| UI 组合 | ✅ | `/ui/bridge` 中继按所有者隔离的声明式 surface 与动作回调；settings surface 支持可选 `category`（缺省 `core`，旧 surface 兼容）；可选内嵌插件 `ui-renderer` 挂载在 `/ui/render/r-gpui`（GPUI 渲染库，位于 `/ui/render/*` 渲染端命名空间）提供设置中心（左侧 Core 默认选中的动态分类边栏 + 右侧内容区、多 settings surface 按分类共存、统一 220ms 打开/关闭壳层动画并遵守 GPUI reduce_motion/`CLEVIS_UI_REDUCE_MOTION`），并在同一窗口组合适配深层路径的逐级文件夹导航与紧凑面包屑（进入下级、Up/root 返回上级）、带 `Clevis Host` 根节点和箭头边的初始有向依赖图（支持缩放/拖拽与聚焦高亮关系线）、右栏动态 Inspector 简介（Open details 后中栏进入完整多级详情并可返回依赖图）、可隐藏 Activity 与远端插件 UI，并通过 `/ui/render/r-gpui` 提供自截屏、面向 Agent 的 `elements`（含 graph_node、text_input 与分类项）可交互元素列表、稳定 ID `click` 点击分发与 `type_text` 单行文本注入；协议 v1 支持向后兼容的 `text_input`（Enter 提交、可选失焦 `change_action`、IME/CJK 输入）；协议 v1 另新增向后兼容的可选 `image`/`svg` 节点（仅内联 PNG/SVG base64 data URI）、窗口根层 `overlay`（anchor/z/tween/motion，受窗口裁剪，不新开 OS 窗口）、`scroll` 滚动容器与 `UiContribution.chrome`（`plain` 隐藏远端 REMOTE 归属条）；仅测试用的 `CLEVIS_UI_DEMO_FIXTURE=media` fixture 发布三栏 home surface、内嵌 PNG/SVG 与右下桌宠 overlay，由 `scripts/e2e-ui-media.sh` 验收；UI chrome 支持 `CLEVIS_UI_LANG`/系统 locale 的英文与简体中文本地化，并配置 CJK 字体 fallback 栈 |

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
    clevis-manifest/                 .clevis DSL 解析、校验、挂载/接口 hash
    clevis-codegen/                  IDL IR + Rust/C/C++/TypeScript/Python/Go 生成器
    clevis-trust/                    SHA-256 哈希、Ed25519 签名、信任策略
    clevis-ui/                       声明式 UI 文档协议、校验与排序
  runtime/                           运行时层
    clevis-core/                     lib.rs · runtime.rs · loader.rs · host_api.rs · events.rs · regions.rs · tasks.rs · backend.rs
    clevis-plugin-sdk/               导出宏、HostContext、descriptor/stream/event/shm 辅助
    clevis-build/                    BuildBackend trait + Cargo/npm/Git/Local 后端
  app/                               应用层
    clevis-host/                     Kernel 控制宿主（`serve`）与通用 `plugin-process` 入口
    clevis-desktop/                  跨平台桌面引导程序（拉起 Kernel 并打开默认 v-kernel 的 GPUI 窗口；`--compact` 小窗）
    clevis-packager/                 独立发布打包器（DEB/RPM/NSIS 安装包）
    clevis-cli/                      CLI 命令与可操作 TUI
    clevis-ui-gpui/                  GPUI 渲染库（由 v-kernel 插件 ui-renderer 内嵌）
plugins/
  example/
    plugin-a/                        /demo/a（v1 / v2 feature 核心演示插件）
    plugin-b/                        /demo/b（依赖演示插件）
    storage-demo/                    /demo/storage-demo（经 /common/storage 持久化 + initial/close 生命周期示例）
    gateway-client/                  /demo/gateway-client（网关 e2e 普通调用方与 typed/echo/slow/cancelled 目标）
  sys/
    cli-control/                     /system/cli/* 控制面兼容插件
    nexusdb/                         /system/nexusdb（SQL + KV 混合存储）
    plugin-bridge/                   /system/plugin-bridge（worker 组、路径策略与内嵌 plugin-process 运行时）
  common/
    storage/                         /common/storage（path 映射的共享存储抽象，调用 /system/nexusdb/record）
    storage-data/                    kernel-public 存储门面
    registry/                        /common/registry（owner 命名空间隔离的共享注册表）
    plugins-repo/                    /common/plugins-repo（库存、启用意图与可移植插件包导出/导入）
    cicd/                            /common/cicd（制品选择、插件 bundle 与原生安装包构筑）
    clevis-gateway/                  /common/clevis-gateway（受控接口发现与真实调用方授权转发网关）
  ui/
    ui-bridge/                       /ui/bridge（UI 组合中继）
    ui-demo/                         /ui/ui-demo（UI 贡献者示例）
    render/
      r-gpui/                        /ui/render/r-gpui（可选内嵌 GPUI 渲染插件与自截屏接口）
~~~

依赖方向严格向下：`foundation → runtime → app`。插件依赖 `foundation` 与 `runtime`，不反向依赖宿主二进制；`plugin-bridge` 是系统插件例外，同时内嵌 `clevis-worker` 运行时库并通过重新执行 `clevis-host plugin-process` 启动 worker，不存在独立 `clevis-worker` 二进制。

### 03.2 核心数据流

~~~text
Operator (clevis-desktop / CLI / TUI)
        │  控制 IPC（Linux Unix socket；Windows 回环 TCP + token）
        ▼
clevis-host serve ── Kernel（profile · metadata · catalog · stores · kernel-public 服务）
        │
        ├─ default v-kernel ── ui-bridge · ui-renderer · ui-demo · plugin-bridge
        └─ 隔离的 v-kernel 运行时（独立插件、授权、bridge socket 与 worker）
             │
             ▼
Plugin .so / .dll ── /ui/bridge · /ui/render/r-gpui · /ui/ui-demo · /system/plugin-bridge · /system/nexusdb · /system/storage-data
~~~

---

## 04 // 协议与插件开发

### 04.1 `.clevis` 插件清单

~~~clevis
plugin plugin-a 0.1.0
description 演示原生插件，提供 RPC、状态与流式能力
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
  description plugin-b 提供的 ping 依赖接口
  ping
}

provide /demo/a 1 {
  description plugin-a 对外提供的演示业务接口 A
  rpc ping(bytes) -> bytes
  rpc call_b(bytes) -> bytes
  rpc remember(RememberRequest) -> RememberResponse
  rpc recall(RememberRequest) -> RememberResponse
}
~~~

插件与每个 `import` / `provide` 接口都必须提供 `description`，该字段会进入控制快照、稳定 IDL IR JSON 与 SDK 文档输出，供 Agent 发现与工具选择使用。代码生成会把插件描述与每个接口描述写进产物（`PLUGIN_DESCRIPTION`、接口内 `DESCRIPTION`、`INTERFACES` 元数据），构建阶段还会把它们记录到 `artifact.json`，接入方无需再解析清单即可读到能力描述。插件只能调用自己在 `import` 中声明的接口（以及自己 provide 的接口），其余调用直接以 `POLICY_DENIED` 拒绝，不会被路由。清单扩展支持 `priority N`、`concurrency N`、`layer v-kernel|kernel-public|kernel-internal`、`requires kernel <service> <version>`、`backend native|process|wasm`、`build cargo|npm|git|local`、`artifact PATH`、可选依赖（`import /path 1 optional { ... }`）、`initial`/`close` 生命周期块，以及 `rpc`、`rpc_async`、`stream`、`subscribe`、`mmap` 方法类型。标准生命周期方法 `rpc initial(bytes) -> bytes` 由宿主自动调用，其他 `initial` 方法仍仅供外部调用。

多插件仓库可在根目录提供 `bundle.clevis` 显式索引，同时每个列出的插件目录仍保留自己的 `plugin.clevis`：

~~~clevis
bundle clevis-banana 0.1.0
description Banana agent plugin bundle
plugins {
  plugins/agent/context
  plugins/agent/tools
}
~~~

加载器发现 `bundle.clevis`（位于插件根目录或子目录）时按清单顺序加载列出的插件，并停止递归扫描该 bundle 目录；缺失目录/清单、重复列出目录、重复插件 ID、插件间重复 mount/服务路径以及路径逃逸都会报错，错误信息包含 bundle 文件与相关插件路径。没有 `bundle.clevis` 的旧目录继续走原有递归发现；`clevis rpc generate|check <bundle-dir>` 会处理清单中的全部插件。

### 04.2 生成绑定与 SDK

~~~bash
clevis rpc generate plugins/example/plugin-a
clevis rpc check    plugins/example/plugin-a
clevis idl export   plugins/example/plugin-a --out plugin-a.idl.json
clevis sdk generate plugins/example/plugin-a --lang rust --mode both --out sdk/rust
clevis sdk check    plugins/example/plugin-a --lang rust --mode both --out sdk/rust
~~~

生成的 Rust 代码包含：

- `pub const STATE_SCHEMA`、`INTERFACE_HASH`、`PLUGIN_ID`、`PLUGIN_VERSION`；
- `types` 模块：带 `Serialize / Deserialize` 的结构体；
- `imports::<service>::Client`：同步、async task 与 stream 客户端；
- `provides::<service>`：路径、方法与 kind 常量；
- `clevis sdk generate` 还可生成 C、C++、TypeScript、Python、Go SDK 文件与 `sdk.json`（包含文件 hash、interface hash 和 generator 版本）。

### 04.3 插件侧入口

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
        // 路径匹配 + 类型化解码 + 业务逻辑
        let _ = &self.host;
        Err(RpcError::new("NOT_FOUND", "unknown method"))
    }
}

export_plugin!(PluginA, "plugin-a", "0.1.0");
~~~

### 04.4 ABI v6 HostApi

| 回调 | 作用 |
| --- | --- |
| `invoke` | 插件调用其他路径服务，走宿主权限与路由 |
| `invoke_async / task_await / task_status / task_cancel` | 绑定 generation lease 的异步 RPC task handle |
| `invoke_stream / stream_next / stream_cancel` | 流式 RPC 分块读取 |
| `reload` | 控制插件请求加载新 generation |
| `status` | 获取当前/retired generation、task 与 stream 状态 |
| `state_get / state_set / state_delete` | 按插件 id 隔离的持久状态 |
| `grant / revoke` | 在线更新权限表 |
| `permissions` | 读取当前权限快照 |
| `plugin_mounts` | 读取 apply 设置的挂载覆盖，用于生成控制快照 |
| `event_publish / event_subscribe / event_poll / event_unsubscribe` | 带 topic 权限匹配的宿主事件 bus |
| `shm_create / shm_map / shm_unmap` | 绑定 generation 生命周期的宿主 mmap 共享 region |
| `caller_id / caller_mount` | HostApi v7/v8 调用方身份与生效挂载路径 |
| `interfaces_list / gateway_invoke / gateway_audit` | HostApi v11 受控网关回调（自 v9 前缀引入）：活动接口目录、经真实调用方授权的一元转发、强制 actor 审计 |

协议版本校验拒绝与 `RPC_VERSION` 不匹配的请求；`RpcRequest`、控制信封和 descriptor 字段均带显式版本。`export_plugin!(Plugin, "id", "version")` 同时导出 `clevis_plugin_entry` 与静态 descriptor，加载前会校验 ABI、API 范围、id/version、interface hash、state schema 与 artifact digest。当前唯一支持的标准是 HostApi **v11**（`ABI_VERSION` 仍为 6，descriptor 为 `api_min=api_max=11`）：网关回调之后尾部依次为 `vkernel_id`、`kernel_data_call`、`kernel_service_call`（多实例/v-kernel）与 `bridge_call`（plugin-bridge/worker）。不存在 v9/v10 兼容或 effective 降级：所有旧范围（`1..=9`、`9..=11`、`10..=11`、`10..=10` 等）都会被 loader 与内嵌 worker 运行时以 `AbiMismatch` 拒绝，需用 v11 SDK 重新编译（详见 `doc/rpc-v1.md`）。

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

- 旧请求在旧 generation 上完成；新请求在交接期间等待，之后进入新 generation；
- 重载为同步交接：阻断新租约 → 排空在途调用 → 旧代 `close` → 状态迁移 → 候选自动 `initial` → 切换路由；drain 超时或 close 报错恢复旧代可服务，close 超时标记 `resident_retired`，候选失败恢复旧代（含 worker 槽与旧代 `initial`），恢复失败则 fail-closed 标记 `resident_retired`；交接期间 hook 自调用立即返回显式 `POLICY` 错误；
- 远端 worker generation 在候选覆盖 worker 槽前先执行旧代 `close`；候选失败时恢复旧 worker 槽并以 `initial`（`reason=rollback`）恢复状态；
- 候选加载、descriptor 校验、健康检查与可选状态迁移在 commit 前完成；
- 允许 services 集合变化；路由按 provider 冲突与 priority 规则原子重建；
- 候选失败不会污染当前路由，保留当前 generation；
- 回滚窗口内可切回旧 generation，也可通过快照恢复；
- 每个 generation 可配置多个实例（`concurrency N`），让独立调用并行执行；
- 在线 `unload/disable` 立即移除路由，完成排空或返回 `resident_retired`，并持久化 `enabled=false`；
- reaper 线程仅持有 Weak runtime，回滚窗口不会阻止 DB 句柄释放。

---

## 06 // 系统存储插件：NexusDB

`/system/nexusdb` 是默认挂载的系统插件（crate `clevis-system-nexusdb`，依赖 NexusDB 固定 rev `2263b60`）。宿主不直接链接 NexusDB，核心只依赖 `StateStore` 抽象，由宿主 `PluginStateStore` 适配器把 `host.state_*` 转发到 `/system/nexusdb/host`。

### 06.1 服务职责

| 服务 | 后端 | 权限 |
| --- | --- | --- |
| `/system/nexusdb/host` | KV `kv` | 仅内部 `host`（get/set/delete/list prefix） |
| `/system/nexusdb/control` | SQL 表 | 仅内部 `host`（插件/路径/授权/scope 策略、按 seq 快照、audit、applied） |
| `/system/nexusdb/record` | SQL `records` | `host` 与 bootstrap 授权的 `storage` |
| `/system/nexusdb/kv` | KV `kv` | 仅内部 `host` |
| `/system/nexusdb/admin` | SQL + KV | 仅内部 `host`（`flush`、`stats`、`schema`） |

普通插件不能获得 `/system/**` 授权，也不调用存储插件的内部服务；它们只通过 `host.state_get/set/delete` 访问自己命名空间的持久状态。

### 06.2 SQL 表

~~~sql
schema v3（meta.schema_version=3；v1→v2→v3 通过重建 plugins 表兼容嵌入式 SQL，不使用 ALTER TABLE）
plugins    (plugin_id PK, version, mount, manifest_path, library_path,
            enabled, auto_load, artifact_hash, state_schema, priority,
            concurrency, declared_mount, trust_class, updated_at)
paths      (path PK, plugin_id, kind, version)
grants     (plugin_id, service, UNIQUE(plugin_id, service))  -- 显式授权，按路径子树匹配
scope_policies (scope PK, required_trust, default_grants TEXT / JSON, updated_at)
records    (namespace, record_key, format_version, schema_version,
            payload BLOB, updated_at, UNIQUE(namespace, record_key))
snapshots  (seq PK, timestamp_ms, reason, payload TEXT / JSON，保留 64 条)
audit      (seq PK, timestamp_ms, actor, action, target, outcome, detail)
applied_resources (namespace, kind, name, spec_hash, UNIQUE(namespace, kind, name))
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

- 内部身份 `host` 获得全部 `/system/nexusdb/*`；`cli`、`cli-control` 获得 `/system/cli/*`；`cli` 另获 `/ui/bridge`、`/ui/render` 与 `/common/initial`；`storage` 获 `/system/nexusdb/record`；bootstrap 权限只存在内存中，除 `storage` 系统授权外不写入 SQL `grants`；
- 显式授权以 SQL `grants` 表为权威：`(plugin_id, service)`；授权按段边界覆盖节点自身与后代（`/team/alpha` 匹配 `/team/alpha/a`，不匹配 `/team/alpha2`）；
- 聚合节点 `scope_policies` 定义 `default_grants`，由挂载在该作用域下的插件继承；有效授权 = 显式授权 + 祖先策略默认值；scope 写入使用显式 SQL 事务保证崩溃后持久；
- `clevis scope list|get|set|remove` 管理聚合策略；`/system` 预置 `required_trust=system` 且默认授权为空（最小权限）；默认模板禁止覆盖 `/system/cli/grant`、`/system/cli/revoke`；
- `trust_class`（`ordinary`/`system`）显式持久化于 `plugins`，绝不由声明或挂载路径推断；`<plugin_dir>/system/**` 是宿主受管系统来源，其他插件必须经签名校验后准入；
- `clevis plugin admit <id> --mount /system/<path>` 是已认证管理员操作：重新校验 manifest/hash/签名，以 `system=true` 重载，持久化 `trust_class` 并写快照/审计；插件没有准入或 remount 的宿主回调；
- 普通插件不能挂载到 `/system`、不能获得 `/system/**` 授权；即使权限表被错误写入，运行时也会拒绝普通身份调用 `/system/**`；拒绝 `/` 授权和通配符；
- 受控网关 `/common/clevis-gateway`（`plugins/common/clevis-gateway`，v1）提供 `discover/describe/invoke`：真实调用方需对网关有显式或 scope 继承 grant，且插件 manifest `import` 必须覆盖该路径；`invoke` 目标按真实调用方 `runtime.allows` 校验（含 `/system/**` 系统边界，普通插件即使误写 grant 也不能调用系统服务），目标以真实调用方的 `caller_id`/`caller_mount` 执行，网关不能调用自身；`gateway.discover/describe/invoke` 审计由宿主强制 actor 写入，详见 `doc/clevis-gateway.md`；
- 在线 `clevis grant / revoke` 规范化路径、立即更新 Runtime 显式授权（`ArcSwap`），返回考虑祖先继承后的 `effective`，并持久化显式授权（系统显式授权只对系统调用方保留）；
- 快照输出包含 `trust_class`、直接 `grants`、`inherited_grants`、`effective_grants` 与 `scope_policies`；快照恢复不会回退系统插件/信任，重启时被篡改的系统制品直接拒绝。TUI 通过认证控制 socket 读取可见有效授权。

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
- 挂载变化立即重建真实运行时路由（effective 路径 = mount + 后缀；logical 接口路径仍可供 import 解析）；
- `--dry-run` 校验并输出计划，不修改 runtime 或 DB；
- `--prune` 删除同 namespace 中本次文档缺失的已 apply 资源；
- `kind: Delete` + `spec.targetKind: Plugin|Grant` 执行显式删除；
- 多 namespace（`metadata.namespace` 或 `--namespace`）在 `applied_resources` 中独立追踪；
- `Plugin` 支持 `priority`、`concurrency`；同优先级 provider 冲突和挂载重叠会被拒绝；
- 每次 apply 追加 `apply` 快照与审计事件。

---

## 08 // CLI 与 TUI

### 08.1 命令矩阵

| 命令 | 作用 |
| --- | --- |
| `clevis rpc generate <plugin-dir|bundle-dir>` | 从 `.clevis` 生成 Rust 类型与客户端（bundle 根目录处理全部插件） |
| `clevis rpc check <plugin-dir|bundle-dir>` | 校验生成绑定是否最新（bundle 根目录处理全部插件） |
| `clevis grant <id> <path> --socket PATH` | 在线授予节点/子树访问权（段边界）并写入 SQL |
| `clevis revoke <id> <path> --socket PATH` | 撤销直接授权并返回剩余有效权限 |
| `clevis scope list|get|set|remove` | 管理聚合节点 scope policy 与继承默认授权 |
| `clevis plugin admit <id> --mount /system/<path>` | 校验签名/hash，提升为 `trust_class=system`，重映射路由并审计 |
| `clevis plugin load <package-dir>` / `plugin catalog` | 发布插件包到 kernel 全局目录 / 列出可选插件 |
| `clevis vkernel install\|uninstall <id> <plugin>` | 向 v-kernel 实例 pin/unpin 插件 |
| `clevis plugin rollback|unload|disable|enable <id>` | 在线生命周期操作并写审计 |
| `clevis plugin status --socket PATH` | 输出 generation/task/stream 状态 |
| `clevis snapshot [list|show|diff|replay|restore]` | 查询、对比、演练或恢复控制面快照 |
| `clevis audit [--limit N] [--plugin-id ID] [--action NAME]` | 查询 SQL 审计事件 |
| `clevis config get|set|reload` | 读写插件配置（热应用）与宿主配置热加载 |
| `clevis build <source> [--backend cargo|npm|git|local]` | 构建带 provenance 的不可变制品包 |
| `clevis install|update <package-dir>` | 安装/更新不可变插件包并热重载 |
| `clevis trust keygen|sign|verify` | Ed25519 密钥生成、动态库签名、信任校验 |
| `clevis idl export`、`clevis sdk list|generate|check|pack` | 稳定 IR JSON 与多语言 SDK 生成 |
| `clevis migrate status` | 查看 SQL schema 版本与插件 state schema |
| `clevis backend list|info|capabilities` | 查看构建后端与插件后端/capability token 矩阵 |
| `clevis call <service> <method>` | 通过认证宿主控制面发起路由 RPC |
| `clevis registry list|show|register|package|desktop` | 管理本地化 launch 入口并构建 DEB/RPM/Windows/portable 安装包（含自动启动登记脚本） |
| `clevis-desktop [--compact]` | 初始化 Kernel 宿主与 default v-kernel 并打开 GPUI 桌面/小窗 |
| `clevis-packager --workspace DIR --config FILE --profile core --artifacts ...` | 独立安装包构建器（DEB/RPM/NSIS） |
| `clevis tui attach --socket PATH` | 打开可操作控制台 |
| `clevis-host serve [--config-root DIR] [--plugin-dir DIR] ...` | 唯一跨平台 Kernel 宿主，自动创建/启动 default v-kernel |
| `clevis-host bench` | 运行同步/并行/async/stream/event/共享内存检查 |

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

TUI 设计要点：Tokyo-night 风格深色分层配色、无树形连接符、选中行深蓝底 + 左侧蓝标记、围绕焦点显示两层路径预览、500ms 自动刷新。当前已可操作：`:` 打开命令面板，`R` 重载、`B` 回滚、`U` 卸载、`D` 禁用、`E` 启用、`a` 审计、`H` generation 历史、`c` 配置查看、`?` 帮助；聚合节点详情展示 trust 域、scope policy 与覆盖该子树的授权；`grant/revoke <caller> [path]` 默认作用于选中节点，`scope [path] [grants...]` 更新聚合默认授权，`admit <id> /system/<path>` 进入确认层。危险操作会弹出确认层。

---

## 09 // 快速开始与验证

### 09.1 环境

- Linux（NativeBackend 使用 Unix `dlopen` / Unix control socket）；
- Rust toolchain `1.100.1`（workspace edition 2021）；GPUI 0.3 需要该版本；
- Linux 链接 GPUI 需要 `libxkbcommon-x11` 开发库；
- NexusDB 通过 Git 固定 rev `2263b60` 构建。

### 09.2 构建与演示

~~~bash
# 构建整个 workspace（含 cli、host、插件）
cargo build --release --workspace

# 一键验收：stage 1 双插件 RPC；stage 2 热重载 / rollback / retire；
# stage 3 默认挂载 nexusdb、SQL+KV 持久化、在线 grant/revoke、apply、重启恢复
./scripts/demo.sh
./scripts/verify-extended.sh
./scripts/verify-permissions.sh
./scripts/verify-storage.sh    # /common/storage、path 映射与同步 close/initial 内存状态交接验收
./scripts/verify-vkernel.sh    # 内核级全局插件仓库、vkernel 创建/启停与实例隔离验收
./scripts/verify-plugin-bridge.sh # plugin-bridge worker 策略与远端 generation 路由验收
./scripts/verify-vkernel-bridge.sh # vkernel + plugin-bridge plugin-process worker 隔离验收
./scripts/verify-registry.sh   # /common/registry 命名空间隔离、高权限代管与持久化验收
./scripts/verify-package.sh    # launch、DEB/RPM/NSIS/portable 打包、自动启动登记/清理与重启触发验收
./scripts/verify-autostart.sh  # 自动启动持久化、host 重启触发、禁用/失败隔离与移除验收
./scripts/verify-gateway.sh    # /common/clevis-gateway 受控网关、权限边界、JSON↔bincode/schema 与审计验收
./scripts/verify-ui.sh     # UI bridge 协议、回调与组合验收
./scripts/demo-ui.sh       # 启动宿主 + 授权 + GPUI 渲染窗口
# 真实 GPUI 启动引导页 e2e（Xvfb/X11）:
xvfb-run -a -s "-screen 0 2000x1200x24" ./scripts/e2e-ui-launch.sh
~~~

演示脚本使用 Kernel 插件目录与 profile `clevis.conf`（仅 9 键）；旧 HostSystem 的 11 键 host conf 已删除。`verify-extended.sh` 额外覆盖严格签名、socket 认证与权限、挂载真实路由、配置热加载、快照恢复、prune/Delete/多 namespace apply、构建/安装/重启、插件状态 schema 1→2 迁移、审计、基准测试以及 npm/git 构建后端与 C/C++/Go/Python SDK 检查。`verify-permissions.sh` 覆盖聚合节点子树授权、scope 策略继承、系统准入签名、普通插件系统边界拒绝、重启持久化与制品篡改 fail-closed。`verify-registry.sh` 覆盖 `/common/registry` 的 owner 命名空间写入隔离、高权限代管、launch id 冲突与解析及重启持久化。`verify-storage.sh` 覆盖 `/common` 受保护共享命名空间、storage 的 system 信任与 DB 授权、按 path 映射存储及调用方隔离、外部调用 `initial` 接口、reload 时同步 `close`/`initial` 内存状态交接以及卸载前 `close` 优雅关闭落盘；`verify-p4.sh` 覆盖内核仓库、vkernel pin/升级/回滚与 kernel-public 服务；`verify-p5.sh` 覆盖 GPUI 多窗口与 Kernel/Data 设置 UI；`verify-vkernel-bridge.sh` 覆盖 plugin-process worker 隔离。`verify-gateway.sh` 覆盖 `/common/clevis-gateway` 的信任分类、无 grant/无 import 拒绝、`discover/describe` 与 `input_schema`/query 过滤、未授权目标与系统边界拒绝、typed/optional/bytes 调用、真实调用方与 mount 传播、非法参数不泄密、`NOT_FOUND/METHOD_NOT_FOUND/VERSION_MISMATCH/TIMEOUT/CANCELLED`、大 payload 审计脱敏、scope 继承 grant 与 `gateway.*` 审计查询。`verify-ui.sh` 覆盖 `ui-bridge` 贡献者所有权、角色隔离、动作回调（含 `text_input` 提交/变更/错误校验）、多贡献者组合、校验与卸载清理；`scripts/e2e-ui-input.sh`（Xvfb/X11）在真实 GPUI 窗口中覆盖文本输入渲染、键盘/退格/CJK、Enter 提交与 `type_text`；`scripts/e2e-ui-launch.sh`（Xvfb/X11）验证启动引导分类、空态、入口元数据、UI 生成便携包（宿主 `launch.package`/输出路径/错误反馈）、自动启动开关与 Core 回归；`verify-autostart.sh` 覆盖自动启动控制面与持久化、host 启动/重启触发、禁用与失败隔离、移除后停止触发；`verify-package.sh` 断言 DEB/RPM/NSIS/portable 自动启动内容并验证 portable 安装/卸载登记及重启后宿主触发；协议、打包与渲染规则见 `doc/desktop-packaging.md` 和 `doc/ui-bridge.md`：

~~~bash
clevis-host serve --plugin-dir .clevis/plugins --default-plugins ui-bridge,ui-renderer
~~~

### 09.3 手工验证清单

| 检查项 | 命令 / 期望 |
| --- | --- |
| 单元测试 | `cargo test --workspace` 全部通过 |
| 依赖边界 | `cargo tree -p clevis-host \| grep nexusdb` 为空 |
| 生成绑定 | `clevis rpc check` 覆盖全部插件通过（含 `initial`/`close` 生命周期常量与 storage 插件） |
| 默认系统挂载 | 启动后服务包含 `/system/nexusdb/*`；加载 `plugins/common/storage` 后包含 `/common/storage` |
| 共享存储与生命周期 | `./scripts/verify-storage.sh` 通过：path→namespace 映射透明、跨 path 访问被拒绝、`/common/initial/storage-demo` 可外部调用、reload/disable 时同步 close/initial 交接保留内存状态并落盘 |
| 插件仓库与 CI/CD | `clevis plugin load`/`catalog` 与 `clevis vkernel install` 管理内核级全局仓库；`/common/plugins-repo` 导出/导入可移植单体/批量 ZIP（SHA-256/事务校验）；`/common/cicd` 按选择清单构筑 `plugin_bundle`/`installer`（portable、DEB、RPM、Windows NSIS） |
| 共享注册表 | `./scripts/verify-registry.sh` 通过：普通插件只能写自己的 owner 命名空间，`cli`/`host` 可代管；launch id 冲突与 resolve 正确；条目重启持久化；registry v2 旧条目与 v1 迁移保持兼容 |
| 启动引导与自动启动 | `./scripts/verify-autostart.sh` 通过：控制面/持久化、每个 host 周期触发一次、重启再次触发、禁用跳过、失败/缺失目标不阻塞后续入口、移除后停止；`xvfb-run ... ./scripts/e2e-ui-launch.sh` 通过真实 GPUI 设置中心分类与 UI 打包 e2e；`./scripts/verify-package.sh` 通过安装包内自动启动内容/登记/卸载与 host 重启触发验收 |
| 自动启动存储兼容 | registry v2 结构与旧条目不变；自动启动记录为 `autostart_dir` 下的版本化 JSON 文件（`--autostart-dir` > 配置 `autostart_dir` > `CLEVIS_AUTOSTART_DIR` > `<data_dir>/autostart`），损坏/未知版本记录被跳过并记录日志/审计，不破坏 registry 状态 |
| 受控网关 | `./scripts/verify-gateway.sh` 本轮已运行通过：`/common/clevis-gateway` 信任分类、grant/import 与系统边界拒绝、`discover/describe`（含 `input_schema`）、typed/optional/bytes 调用、真实调用方与 mount 传播、错误路径、大 payload 审计脱敏与 scope 继承 grant 均符合预期 |
| 配置与环境变量 | 字面量 / `$VAR` / `${VAR}` 均可解析；缺失变量启动报错 |
| Shard 锁 | 同一数据目录改 shard 数报 `shard count mismatch` |
| 权限边界 | 普通插件申请 `/system/nexusdb/*` 或 `/system/agent-b` 被拒绝；即使权限表被写坏运行时也拒绝系统调用 |
| 聚合授权 | `grant plugin-b /team/alpha` 覆盖后代；`/team/alpha2` 不匹配；revoke 后拒绝 |
| Scope 策略 | `scope set /team/alpha --default-grants /team/alpha/a` 出现在 `inherited_grants` 并生效，移除后拒绝；`/system` 默认授权一次配置供全部系统插件继承 |
| 系统准入 | 未签名 `plugin admit` 被拒绝；签名准入设置 `trust_class=system`、路由 `/system/**` 且重启保持；被篡改库 fail-closed |
| Apply | 改挂载为 `/team/alpha/a` 后 `clevis snapshot` 立即显示，重启保持 |
| 热重载 | 旧 in-flight 调用在 v1 完成，新调用走 v2，失败候选不影响当前 generation |
| 控制认证 | socket 与 token 文件权限 0600；错误 token 返回 `AUTH_FAILED`；校验 peer UID |
| 信任 | 严格策略下 `clevis trust verify plugin-a` 通过；未签名包被拒绝 |
| 快照恢复 | `clevis snapshot restore <seq>` 恢复目标路由/配置；`replay` 只输出计划 |
| 状态迁移 | 插件 state schema 1→2 reload 通过 `migrate_state` 保留数据 |
| 安装 | `clevis build` + `plugin install` 写入不可变包；重启从 `.clevis-packages` 加载 |
| 基准 | `clevis-host bench` 通过并行实例池、async/stream/event/shm 检查 |
| UI 桥与渲染端 | `./scripts/verify-ui.sh` 通过；可选内嵌插件 `ui-renderer`（挂载 `/ui/render/r-gpui`）提供 Core 默认分类的设置中心边栏/内容区、按 `category` 分组的多 surface 布局与统一打开/关闭壳层动画，其中内置本地“启动引导”分类（`shell.settings.category.launch`）列出所有 launch 入口并以稳定 ID 暴露打包/自动启动按钮，`./scripts/e2e-ui-launch.sh` 在真实 GPUI 窗口验证；同一窗口组合逐级文件夹导航、可缩放/聚焦的带根节点有向依赖图、动态 Inspector 与详情页以及 `ui-demo` surface，并通过 `clevis call /ui/render/r-gpui screenshot|elements|click|type_text` 支持自截屏、Agent 交互与 `text_input` 单行文本注入（Enter 提交与可选失焦 `change_action`）；`xvfb-run -a -s "-screen 0 2000x1200x24" ./scripts/e2e-ui-media.sh` 在 `CLEVIS_UI_DEMO_FIXTURE=media` 下断言：elements 含三栏（left `list_item` / center `text_input` / right `image`+`svg` / `overlay`）、`type_text`、点击图片更新 `last_media`、点击 overlay 递增计数、截图 `codex.png`/`pet-a.png`/`pet-b.png` 的像素断言（PNG 四象限色、SVG 紫/青渐变、洋红桌宠 bbox 位于右下且两帧中心位移 > 1px），并用真实 X11 鼠标点击 overlay；`CLEVIS_UI_LANG=zh` 或 zh_CN locale 下 chrome（含启动引导）为简体中文且元素 ID/动作不变，CJK 字体 fallback 正常渲染 |

---

## 10 // 仓库导航

| 路径 | 内容 |
| --- | --- |
| [crates/foundation](crates/foundation) | `clevis-abi`、`clevis-rpc`、`clevis-manifest`、`clevis-codegen`、`clevis-trust`、`clevis-ui` |
| [crates/runtime](crates/runtime) | `clevis-core`、`clevis-plugin-sdk`、`clevis-build` |
| [crates/app](crates/app) | `clevis-host`、`clevis-cli`（含 TUI）、`clevis-ui-gpui`（GPUI 渲染库）、`clevis-worker`（内嵌 worker 运行时库） |
| [plugins/sys/nexusdb](plugins/sys/nexusdb) | SQL + KV 系统存储插件 |
| [plugins/sys/cli-control](plugins/sys/cli-control) | `/system/cli/*` 控制面插件 |
| [plugins/sys/plugin-bridge](plugins/sys/plugin-bridge) | `/system/plugin-bridge` worker 组、路径策略与内嵌 plugin-process 运行时 |
| [plugins/example/plugin-a](plugins/example/plugin-a)、[plugins/example/plugin-b](plugins/example/plugin-b)、[plugins/example/storage-demo](plugins/example/storage-demo)、[plugins/example/gateway-client](plugins/example/gateway-client) | 演示与测试插件（含网关 e2e 普通调用方与 echo 目标） |
| [plugins/common/storage](plugins/common/storage) | `/common/storage` 共享存储抽象（path 映射、bootstrap 调用 NexusDB record） |
| [plugins/common/plugins-repo](plugins/common/plugins-repo) | `/common/plugins-repo` 仓库库存、启用意图与可移植插件包/bundle 导出导入 |
| [plugins/common/cicd](plugins/common/cicd) | `/common/cicd` 制品选择与构筑插件（插件 bundle、portable/DEB/RPM/NSIS 安装包） |
| [plugins/common/registry](plugins/common/registry) | `/common/registry` 共享注册表（owner 命名空间、launch intent resolve、storage 持久化） |
| [plugins/common/clevis-gateway](plugins/common/clevis-gateway) | `/common/clevis-gateway` 受控网关（discover/describe/invoke、真实调用方 grant/import/系统边界、审计、JSON↔bincode/schema） |
| [plugins/ui/ui-bridge](plugins/ui/ui-bridge)、[plugins/ui/ui-demo](plugins/ui/ui-demo)、[plugins/ui/render/r-gpui](plugins/ui/render/r-gpui) | UI 组合中继、示例贡献者与可选内嵌渲染插件 |
| [scripts/demo.sh](scripts/demo.sh)、[scripts/verify-extended.sh](scripts/verify-extended.sh)、[scripts/verify-permissions.sh](scripts/verify-permissions.sh)、[scripts/verify-storage.sh](scripts/verify-storage.sh)、[scripts/verify-p4.sh](scripts/verify-p4.sh)、[scripts/verify-p5.sh](scripts/verify-p5.sh)、[scripts/verify-plugin-bridge.sh](scripts/verify-plugin-bridge.sh)、[scripts/verify-vkernel.sh](scripts/verify-vkernel.sh)、[scripts/verify-vkernel-bridge.sh](scripts/verify-vkernel-bridge.sh)、[scripts/verify-registry.sh](scripts/verify-registry.sh)、[scripts/verify-package.sh](scripts/verify-package.sh)、[scripts/verify-autostart.sh](scripts/verify-autostart.sh)、[scripts/verify-gateway.sh](scripts/verify-gateway.sh)、[scripts/verify-ui.sh](scripts/verify-ui.sh)、[scripts/e2e-ui-input.sh](scripts/e2e-ui-input.sh)、[scripts/e2e-ui-launch.sh](scripts/e2e-ui-launch.sh)、[scripts/e2e-ui-media.sh](scripts/e2e-ui-media.sh)、[scripts/demo-ui.sh](scripts/demo-ui.sh) | 核心、扩展、权限、共享存储、注册表/打包/自动启动、受控网关与 UI 端到端验收/演示 |
| [doc/clevis-design.md](doc/clevis-design.md) | 总体设计文档 |
| [doc/common-storage.md](doc/common-storage.md) | `/common` 共享命名空间、storage path 映射与 `initial`/`close` 生命周期交接契约 |
| [doc/cicd.md](doc/cicd.md) | `/common/cicd` 配置、profile、制品类型与安装包布局 |
| [doc/direct-abi-prototype.md](doc/direct-abi-prototype.md) | 实验性同进程 direct C ABI v1 原型：清单声明、`DirectRegistry` 校验/生命周期与 Linux C++ fixture 结果 |
| [doc/plugins-repo.md](doc/plugins-repo.md) | `/common/plugins-repo` 可移植插件包/bundle 导出导入格式、策略与事务规则 |
| [doc/clevis-gateway.md](doc/clevis-gateway.md) | `/common/clevis-gateway` 受控网关契约、权限模型、JSON↔bincode/schema、审计与限制 |
| [doc/rpc-v1.md](doc/rpc-v1.md) | RPC 协议、编码与权限说明 |
| [doc/storage-plugin.md](doc/storage-plugin.md) | NexusDB 系统插件、SQL/KV、配置、apply |
| [doc/code-layout.md](doc/code-layout.md) | 代码分层与模块拆分 |
| [doc/tui-design.md](doc/tui-design.md) | TUI 信息架构与视觉规范 |
| [doc/ui-bridge.md](doc/ui-bridge.md) | 声明式 UI 协议、`/ui/bridge` 契约、可选内嵌 GPUI 渲染插件与安全规则 |
| [experiments/native-unload](experiments/native-unload) | 原生动态库卸载实验与结果 |
| [research/rust-agent-plugin-frameworks.md](research/rust-agent-plugin-frameworks.md) | Rust Agent 插件框架与 FFI 调研 |

---

## 11 // 当前边界与路线

**已落地**

- ABI v6 + descriptor/interface hash/state schema 校验 + 原生 cdylib 插件装载；
- 挂载路由 + logical 接口路由、聚合节点子树授权、scope 策略继承、显式 `trust_class`、签名系统准入与运行时系统路径守卫；结构化 IDL IR 与 Rust/C/C++/TypeScript/Python/Go SDK 生成；
- generation 热重载（含 services 集合变化）、rollback、drain/retire/reaper、ResidentRetired、在线 unload/disable/enable；
- 实例池并发、async TaskHandle、stream、事件 bus、共享 mmap region 与协议版本校验；
- NexusDB 系统插件 + SQL v3 迁移（`trust_class`、`scope_policies`）/KV 持久化/shard 标记锁/审计/applied/快照历史；
- 制品签名（Ed25519 + SHA-256）、permissive/strict 信任策略、不可变安装包目录、Cargo/npm/Git/Local BuildBackend；
- SQL 控制面 + 0600 token 认证 Unix socket、审计、快照 list/show/diff/replay/restore、scope 策略管理、系统准入、配置热加载与插件配置编辑；
- `/common/clevis-gateway` 受控网关（discover/describe/invoke、真实调用方 grant/import/系统边界、真实身份传播、`gateway.*` 审计、JSON↔bincode/schema）与 HostApi v11；
- YAML apply 支持 dry-run、prune、Delete、多 namespace 与真实挂载/路由约束；
- 可操作 TUI：命令面板、确认层、generation 历史/审计/配置浮层；
- 插件 state schema 迁移钩子；Native/Process/Wasm capability token 签发与策略。

**边界**

- NativeBackend 将插件视为可信原生代码，不做逐操作沙箱；
- ProcessBackend / WasmBackend 隔离执行属于 Stage 3；当前已实现 capability token 签发/策略和后端可用性报告，本宿主构建会拒绝非 native 后端；
- SharedRegion 当前是宿主进程内零拷贝 mmap；跨进程 fd 传递与零拷贝数据面协议留待后续；
- NexusDB 已有数据目录不支持直接修改 shard 数；SQL v1→v2→v3 迁移通过重建 plugins 表完成；快照恢复回退普通插件/普通授权，但不会回退系统信任或 scope 策略；
- 普通插件永远不能获取 `/system/**` 授权或任意 SQL 访问；`/system` 是唯一固定受信根（不因路径名叫 `/sys` 自动提权）；系统默认模板排除控制面写操作路径（`/system/cli/grant|revoke`）；
- 状态迁移要求插件实现 `migrate_state`；拒绝 schema 降级。

**下一步**

- 在现有 capability token/backend 契约后接入 Stage 3 ProcessBackend 与 WasmBackend 隔离运行时；
- 跨进程 SharedRegion fd 传递与零拷贝 RPC 数据面；
- 按新 shard 数重建数据目录的离线迁移工具；
- 更完整的多 provider alias/standby 控制与按方法粒度的 schema 兼容校验。

---

<div align="center">
  <img src="doc/assets/readme-banner.svg" alt="CLEVIS" width="100%" />
  <p><sub>CLEVIS // NATIVE PLUGIN KERNEL // RUST // ABI v6 · <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a></sub></p>
</div>
