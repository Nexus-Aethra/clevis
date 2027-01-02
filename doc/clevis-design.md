# Clevis 设计文档

- 文档版本：0.2
- 状态：设计基线；Stage 1/2 与扩展控制面已实现（见第 17、20 节及 `doc/stage-2-results.md`），Stage 3 隔离运行时待接入
- 日期：2026-12-21（初版 2026-12-18）
- 关联调研：../research/rust-agent-plugin-frameworks.md

## 1. 目标与非目标

### 1.1 目标

Clevis 是一个面向 Agent 的 Rust 插件框架，核心能力包括：

1. 原生 cdylib 插件加载与调用。
2. 稳定 C ABI，不依赖 Rust 内部 ABI。
3. 路径化服务命名空间与 RPC 接口定义。
4. 插件通过 import 声明接口依赖，而不直接依赖具体插件实现。
5. 构建机制插件化，支持从 Cargo、npm、Git、本地路径获取源码并构建插件。
6. 同步 RPC、异步 RPC、流式调用、事件订阅和共享内存映射。
7. 基于 RegistrySnapshot 和 generation 的无中断热路由。
8. 基于 drain、retire、reaper 的安全退役与 best-effort 内存卸载。
9. Linux 风格的不可变插件包目录结构。
10. 基于挂载和信任级别的授权模型；原生信任插件不做逐操作限制。
11. 隔离能力后置，通过 ProcessBackend、WasmBackend 等插件接入。

### 1.2 非目标

Clevis 第一版不包含：

- 内置沙箱或容器运行时。
- 任意 Rust 类型跨动态库边界。
- 原生动态库的强制、可证明卸载。
- 完整分布式服务网格。
- 插件市场、账号、计费。
- 自动执行不可信 npm lifecycle scripts。
- 在核心层实现具体 Agent 业务逻辑。

### 1.3 核心约束

- 原生插件被挂载后即视为可信代码，可以开线程、访问文件、网络等；框架不做逐操作权限拦截。
- 需要限制插件行为时，必须选择 ProcessBackend 或 WasmBackend，由 backend 强制执行能力和隔离。
- 不可信代码必须运行在后续接入的 ProcessBackend 或 WasmBackend 中。
- 热重载必须保证旧请求可完成、新请求可路由、副作用不自动重跑。
- 卸载失败必须显式暴露为 ResidentRetired，而不是假装成功。

## 2. 设计原则

1. 微内核：核心只管理 ABI、registry、router、generation、生命周期、挂载/信任策略和构建协议。
2. 稳定边界：所有跨动态库数据使用 repr(C)、固定宽度整数、显式长度字节切片和不透明 handle。
3. 接口优先：插件依赖路径化接口，不依赖具体插件 crate 或 .so。
4. 快照路由：运行时读取不可变 RegistrySnapshot，更新时原子替换快照。
5. 代际隔离：每次调用、会话、订阅和共享内存映射都绑定 generation lease。
6. 宿主持有数据：会话、配置、durable state、共享内存 region 由宿主持有。
7. 安全退役：先停止新请求，再 drain，最后 destroy 和 best-effort unload。
8. 构建后端插件化：Cargo、npm 等只是 BuildBackend 实现。
9. 隔离后端插件化：Native、Process、Wasm 只是 PluginBackend 实现。
10. 默认不挂载：插件必须显式获得挂载和信任；NativeBackend 不做逐操作检查，限制由 backend 执行。

## 3. 总体架构

    Clevis Host
    ├── Kernel
    │   ├── ABI / Descriptor
    │   ├── Registry
    │   ├── RPC Router
    │   ├── Generation Manager
    │   ├── Lifecycle / Reaper
    │   ├── Policy / Trust / Backend Capability
    │   └── Build Protocol
    ├── Build Backends
    │   ├── CargoBackend
    │   ├── NpmBackend
    │   ├── GitBackend
    │   └── LocalBackend
    ├── Plugin Backends
    │   ├── NativeBackend
    │   ├── ProcessBackend
    │   └── WasmBackend
    ├── System Control Plugins
    │   └── CLI Control
    ├── Runtime Plugins
    │   ├── Tools
    │   ├── Models
    │   ├── Storage
    │   ├── Channels
    │   └── Hooks
    └── Agent Runtime
        ├── Session
        ├── Turn
        ├── Tool Loop
        └── Event Bus

核心关系：

- BuildBackend 只负责把源码变成 artifact。
- Loader 只负责验证和加载 artifact。
- Registry 把接口路径解析到 provider generation。
- Router 负责无中断调用路由。
- Lifecycle 负责 prepare、commit、drain、retire、unload。
- PluginBackend 负责具体运行和回收方式。

## 4. Workspace 结构

实际代码按 `foundation -> runtime -> app` 三层组织（详见 `doc/code-layout.md`）：

    clevis/
      Cargo.toml
      crates/
        foundation/
          clevis-abi/          # C ABI v6、PluginDescriptor、HostApi/PluginApi、错误码
          clevis-rpc/          # RPC 帧、ControlEnvelope、控制请求/响应、快照与权限
          clevis-manifest/     # .clevis DSL、校验、effective 路由、interface hash
          clevis-codegen/      # IDL IR JSON、Rust/C/C++/TypeScript/Python/Go 生成器
          clevis-trust/        # SHA-256、Ed25519、信任策略
        runtime/
          clevis-core/         # runtime/loader/host_api/events/regions/tasks/backend
          clevis-plugin-sdk/   # Plugin trait、HostContext、export_plugin!
          clevis-build/        # BuildBackend 与 Cargo/npm/Git/Local 实现
        app/
          clevis-host/         # config/adapter/apply/control/system/commands
          clevis-cli/          # CLI 控制面与 TUI
      plugins/
        common/storage/        # /common/storage 共享存储抽象（path→namespace 映射）
        example/               # plugin-a、plugin-b、storage-demo
        sys/                   # cli-control、nexusdb（SQL + KV 系统存储）
      doc/
      scripts/                 # demo.sh、verify-extended.sh
      research/

## 5. 插件包结构

每个发布版本使用不可变目录，不覆盖正在映射的文件。

    plugins/
      storage/
        acme/
          kv/
            0.2.1/
              manifest.toml
              api/
                storage.cld
              lib/
                libclevis_storage.so
              etc/
                default.toml
              share/
                schema.json
              var/
                README.md

规则：

- 目录路径不是插件身份。
- manifest 中的 plugin.id 是稳定身份。
- artifact hash 参与路径和校验。
- 更新时创建新目录，原子切换 current 或 registry 路由。
- 用户配置、状态、密钥不得写入不可变包目录。
- 拒绝 path traversal、symlink escape、重复 ID。

## 6. Manifest

    [plugin]
    id = "registry.example/acme/storage-kv"
    version = "0.2.1"
    abi = 6
    api_min = 11
    api_max = 11
    state_schema = 1

    [build]
    backend = "cargo"
    manifest = "Cargo.toml"
    artifact = "libclevis_storage.so"

    [mounts]
    "/system" = { mode = "system" }
    "/storage" = { mode = "request", create = true }

    [provides]
    "/storage/set" = "1.x"
    "/storage/get" = "1.x"

    [imports]
    "/core/log" = { version = "1.x", optional = false }
    "/storage/set" = { version = "1.x", optional = false }

    [permissions]
    "shm.map" = true
    "fs.read" = ["/workspace/**"]

    [metadata]
    description = "Key-value storage plugin"

说明：

- mounts 声明插件请求的挂载点或挂载组。
- provides 显式声明插件实现的接口路径；拥有挂载子树时可以动态创建接口。
- imports 声明插件使用的接口路径。
- imports 是接口依赖，不是具体插件依赖。
- 如果必须绑定具体实现，可增加 dependencies 段，但默认不推荐。
- permissions 是行为声明，用于安装策略和 backend 选择；NativeBackend 不做逐运行检查。

### 6.1 挂载与路径组

系统内置和系统级插件默认挂载在 /system。普通插件默认不拥有任何路径，需要在 manifest 中申请，或由宿主配置显式分配。

挂载类型：

- system：系统挂载点，默认 /system，仅受信任系统插件可用。
- owned：插件拥有该路径子树，可以自由创建该路径下的接口、方法和订阅主题。
- alias：把外部接口路径映射到本地逻辑路径。
- readonly：只允许调用，不允许注册或发布。

示例：宿主把一个插件分配到 /books 组：

    [grants."registry.example/acme/books-plugin"]
    "/books" = { mode = "owned", create = true }

该插件随后可以自由创建：

    /books/list
    /books/get
    /books/search
    /books/watch
    /books/arbitrary/new-method

路径匹配必须按段边界进行：/books 匹配 /books 和 /books/**，但不匹配 /bookshelf。

原生插件的挂载授权同时是信任授权：

- 挂载授权决定插件能不能创建接口。
- 一旦插件被挂载为 NativeBackend 可信插件，它可以执行任意原生操作，包括开线程、访问文件、网络、环境变量等。
- 框架不尝试在 NativeBackend 中逐操作拦截；manifest 中的 fs.read、net.http 等声明仅用于安装策略、界面展示和后续 backend 选择。
- 如果运营者要求限制插件行为，不应使用 NativeBackend，而应分配到 ProcessBackend 或 WasmBackend，由 backend 强制执行能力。
- invoke:/books/** 等路径授权仅用于逻辑路由和命名空间管理，不是 OS 安全边界。

挂载点冲突默认拒绝。父子路径覆盖必须显式配置，禁止静默遮蔽。挂载授权绑定稳定 plugin id，热重载时新 generation 必须重新通过挂载校验。

### 6.2 挂载注册流程

    Plugin Request
      -> Verify Identity / Signature
      -> Evaluate Trust Policy
      -> Issue MountGrant
      -> Prepare Generation
      -> Plugin Describe
      -> Register Interfaces
      -> Validate Paths / Conflicts
      -> Publish RegistrySnapshot
      -> Active

规则：

- 系统插件默认获得 /system，但仍需通过身份和 ABI 校验。
- 普通插件没有默认挂载点，必须显式申请并获得授权。
- owned 挂载组允许插件调用 host.register_interface 动态注册任意子树接口。
- 动态注册仍受路径边界、schema、版本和冲突校验约束。
- 挂载授权跨 generation 保留，接口注册不跨 generation 保留。
- 新 generation 必须重新注册自己的接口。
- 旧 generation 退役时，其接口路由随 snapshot 替换移除。
- 插件失去挂载授权时，路由原子移除，已有调用进入 drain。

## 7. IDL 与路径化 RPC

### 7.1 路径命名空间

接口路径采用类似 VFS 的逻辑命名空间：

    /core/log
    /core/config
    /agent/tool/execute
    /model/provider
    /storage/set
    /storage/get
    /storage/watch
    /channel/send

路径是逻辑服务地址，不是文件系统路径。registry 是权威，磁盘目录只用于发现 artifact。

### 7.2 import 语法

完整语法：

    import log /core/log
    import set /storage/set

语法糖：

    import set /storage/set

等价于导入 /storage/set 接口，本地别名为 set。

### 7.3 接口定义示例

    namespace /storage

    import log /core/log

    struct SetRequest {
        key: string
        value: bytes
    }

    struct SetResponse {
        ok: bool
        version: u64
    }

    struct WatchRequest {
        prefix: string
    }

    struct ChangeEvent {
        key: string
        value: bytes
        sequence: u64
    }

    interface set {
        rpc set(SetRequest) -> SetResponse
        rpc set_async(SetRequest) -> TaskHandle

        stream watch(WatchRequest) -> stream ChangeEvent
        subscribe changes(ChangeEvent)

        mmap buffer(BufferRequest) -> SharedBuffer
    }

### 7.4 调用原语

| 原语 | 语义 | 生命周期 |
|---|---|---|
| rpc | 同步一元调用 | 调用期间持有 generation lease |
| rpc_async | 异步一元调用 | 返回 TaskHandle，完成前持有 lease |
| stream | 双向流 | stream 期间持有 lease，支持取消和背压 |
| subscribe | 事件订阅 | 订阅期间持有 subscriber lease |
| mmap | 共享内存映射 | 显式 map/unmap，mapping 持有 region lease |

### 7.5 控制面与数据面

控制面：

- 方法 ID
- 小结构参数
- 错误码
- TaskHandle
- StreamHandle
- SubscriptionHandle
- SharedBuffer handle

控制面可使用固定版本和配置的 bincode、protobuf 或 Cap'n Proto。第一版建议固定 bincode 配置，避免动态协商。

数据面：

- 大 bytes
- 图片、音频、模型上下文
- Arrow、Parquet 等二进制数据
- 共享内存 region

数据面默认 raw bytes，不走 JSON 或通用序列化。

### 7.6 Codegen 架构

IDL 是接口事实来源。codegen 采用两层结构：

    IDL
      -> Parser
      -> Language-neutral IR
      -> Generator Plugin
      -> SDK Files

核心负责 IDL 解析、语义校验和稳定 IR。每种语言由独立 generator 插件实现，核心不内置具体语言模板。

IR 至少包含：

- interface path 和版本
- schema hash
- 类型定义
- 方法 ID 和调用原语
- 同步、异步、stream、subscribe、mmap 标记
- 错误码和 handle 类型
- 注释、废弃标记和元数据

generator 插件可以生成：

- 客户端 SDK
- 服务端 SDK
- 类型定义
- C ABI descriptor 和 vtable
- 宿主导入代码
- 测试 mock
- 文档和 schema

插件作者只依赖生成的 interface crate/package，不直接依赖具体 provider。

### 7.7 虚拟接口

虚拟接口是只根据 RPC/IDL 文档生成的代码契约，不依赖具体 provider 插件。开发者可以在不知道实际插件实现的情况下先开发调用方或插件。

生成内容通常包括：

- 请求和响应类型
- 同步 client
- 异步 client
- stream handle
- subscription handle
- shared buffer handle
- 接口路径、版本和 schema 快照
- 可选的服务端 trait 和测试 mock

开发者把生成的接口文件和自己的代码一起编译。编译期只依赖接口契约，运行期才由 registry 把路径解析到具体 provider。

示例流程：

1. 宿主或接口仓库发布 /books 的 IDL 文档。
2. 开发者生成 books_virtual 接口代码。
3. 开发者编写自己的插件，只 import /books。
4. 构建时接口代码和插件代码一起编译。
5. 运行时 /books 的 provider 可以是任意兼容插件。

虚拟接口不授予挂载或信任。生成代码可以调用 IDL 中定义的任意操作；实际能否运行取决于插件被分配的 backend 和挂载授权。NativeBackend 可信插件不做逐操作检查；ProcessBackend 和 WasmBackend 按各自策略检查。若调用方获得 invoke:/books/**，则 /books 下所有已注册方法都允许逻辑调用。

虚拟接口也不是挂载点。它只是接口契约和代码生成产物，不授予接口创建权。

### 7.8 虚拟接口生成与版本管理

虚拟接口文档至少包含：

- interface path
- interface major/minor version
- schema hash
- 方法列表与调用原语
- 请求和响应类型
- stream、subscribe、mmap 契约

生成来源可以是：

- 本地 .cld 文件
- 接口仓库中的版本文档
- 已安装插件的 api/ 目录
- registry 发布的接口快照

生成代码应嵌入 interface_version 和 schema_hash。构建时 interfaces 与插件代码一起编译，加载时宿主再次校验 hash，防止文档和实现漂移。

版本规则：

- 主版本变化：不兼容，客户端和 provider 必须一起升级。
- 次版本增加可选方法：旧客户端不受影响。
- owned 路径组可以动态增加方法，但客户端只有更新 IDL 后才能调用新方法。
- 虚拟接口代码可以 vendored 到插件源码中，也可以由构建流程临时生成。

### 7.9 多语言 SDK 生成

#### Generator 插件契约

    interface /codegen/generator {
        rpc describe() -> GeneratorInfo
        rpc generate(CodegenRequest) -> GeneratedFileSet
    }

CodegenRequest 包含：

- 稳定 IR
- 目标语言
- client/server/both/types/docs 模式
- 包名和输出路径
- transport 类型
- 是否生成 async/stream/subscribe/mmap
- schema hash 和接口版本

GeneratedFileSet 包含：

- 文件路径
- 文件内容或字节
- 文件 hash
- generator id/version
- 目标语言版本
- 依赖清单

#### 第一版语言目标

建议优先支持：

- Rust：原生插件、宿主 client、服务端 trait
- C/C++：C ABI client、头文件、服务端 shim
- TypeScript/JavaScript：Node 与浏览器友好的 client 类型
- Python：同步/异步 client、类型 stub
- Go：typed client、stream 和 context 支持

Java、Kotlin、C# 等可以通过后续 generator 插件加入，不需要修改核心。

#### 生成模式

- client：只生成调用方 SDK。
- server：生成 provider trait、注册 helper 和 ABI shim。
- both：同时生成 client 和 server。
- types：只生成类型和 schema。
- docs：生成 Markdown、HTML 或 JSON Schema。

#### Transport 绑定

SDK 与 transport 解耦：

- in-process：直接通过宿主 facade 调用。
- ipc：连接 ProcessBackend 或本地控制协议。
- remote：后续可绑定 WebSocket、gRPC 或自定义传输。

第一版以 in-process 为主，但生成代码应通过 Transport trait/interface 隔离，后续可以替换。

#### 语言能力差异

不同语言对高级原语的支持不同：

- Rust/C：可完整支持 sync、async、stream、subscribe、mmap。
- TypeScript/Python：支持 sync/async、stream、subscribe；mmap 默认提供 buffer handle 和 copy fallback。
- Go：支持 sync/async、stream、context cancel；mmap 通过 cgo 或 syscall 扩展。

generator 必须在 describe 中声明支持的能力，不支持的特性应在生成时明确报错或降级，不能静默改变语义。

#### SDK 包与版本

每个 SDK 包包含：

- 生成代码
- sdk.json
- interface_version
- schema_hash
- generator_version
- transport 声明
- 依赖锁文件

SDK 可以发布到 crates.io、npm、PyPI 等生态，也可以作为源码 vendored。BuildBackend 可以在构建插件前自动生成并编译 SDK。

#### 确定性和校验

- 相同 IR、generator 版本和选项必须生成相同文件。
- 输出文件带 hash，便于复现和审计。
- clevis sdk check 校验 SDK 与 IDL 是否一致。
- CI 可针对 mock server 编译并运行生成代码。
- schema hash 不匹配时拒绝加载或构建。

## 8. ABI 设计

### 8.1 三层版本

1. ABI version：内存布局、调用约定、所有权协议，必须精确匹配。
2. Host API min/max：行为接口范围，允许尾部追加能力。
3. Interface hash / capability bits：检测签名漂移，支持可选方法协商。

### 8.2 Descriptor

    descriptor_size: u32
    abi_version: u32
    interface_hash: u64
    api_min: u32
    api_max: u32
    capabilities: u64
    plugin_id_ptr: *const u8
    plugin_id_len: usize
    version_ptr: *const u8
    version_len: usize
    artifact_hash: [u8; 32]
    state_schema_version: u32
    reserved: u32

descriptor 为静态、进程生命周期数据，由导出的 `clevis_plugin_descriptor()` 返回；加载器校验 size、ABI、API 范围、id/version、interface hash、state schema、artifact hash 与能力位。入口符号为 `clevis_plugin_entry()`，返回 `PluginApi` vtable。

### 8.3 VTable

    create(host_api, config_ptr, config_len) -> instance_handle
    destroy(instance_handle)
    invoke(instance_handle, request_header, input_ptr, input_len,
           output_ptr, output_cap, output_len) -> status
    invoke_async(instance_handle, request_header, input_ptr, input_len,
                 callback, callback_ctx) -> status
    stream(...)
    subscribe(...)
    map_shared(...)
    unmap_shared(...)
    deactivate(instance_handle)

可选方法使用 Option 函数指针，通过 capability bits 协商。宿主保证 `host_api` 表在插件实例从 `create` 到 `destroy` 的整个生命周期内地址有效（loader 与 worker 都把表 Box 在实例结构里）；插件侧同样应复制该表而不是保存宿主栈上的指针，C++ SDK 的 `HostContext` 按值持有 `HostApi`。

### 8.4 Buffer 规则

- 宿主拥有输入 buffer，插件只借用。
- 宿主提供输出 buffer，插件写入并返回实际长度。
- 所有权逃逸时由插件分配，并导出同代 free_buffer。
- 宿主不得用自己的 allocator 释放插件指针。
- 输出若逃逸到调用之外，必须持有 generation，或复制到宿主内存。

### 8.5 Panic 与错误

- 所有 extern "C" 导出必须捕获 panic。
- panic 不得跨越 FFI 边界。
- 错误使用稳定错误码，不直接传 Rust Error。
- 错误详情可作为字节缓冲返回。

## 9. 构建后端

### 9.1 BuildBackend 接口

    interface /build/backend {
        rpc ecosystem() -> string
        rpc fetch(SourceSpec) -> SourcePackage
        rpc resolve(SourcePackage) -> BuildPlan
        rpc build(BuildPlan) -> Artifact
    }

### 9.2 后端实现

- CargoBackend：读取 Cargo.toml、Cargo.lock，执行 cargo build，收集 cdylib。
- NpmBackend：读取 package.json、package-lock/pnpm-lock，安装依赖，执行 build，收集 artifact。
- GitBackend：克隆固定 commit/tag，校验 hash，调用对应 ecosystem backend。
- LocalBackend：读取本地源码目录，调用对应 ecosystem backend。

### 9.3 Bootstrap

核心必须解决第一个 BuildBackend 的来源：

- 方案 A：内置最小 CargoBackend，仅支持引导和基础构建。
- 方案 B：提供极小 bootstrap loader，只加载预编译、受信任的 backend 插件。

推荐方案 A。完整 CargoBackend、NpmBackend 后续作为普通插件安装。

### 9.4 Artifact 契约

    artifact/
      manifest.toml
      api/
        plugin.cld
      lib/
        libplugin.so
      artifact.json

artifact.json 至少包含：

- source hash
- lockfile hash
- toolchain version
- build command
- artifact hash
- target triple
- backend id/version

### 9.5 构建管线

    SourceSpec
      -> Fetch
      -> Verify Source
      -> Resolve Lock
      -> Prepare Isolated Build Dir
      -> Build
      -> Collect Artifact
      -> Validate Descriptor
      -> Hash / Sign
      -> Publish Immutable Artifact

构建失败不得影响当前 generation。

### 9.6 构建安全

- 可信来源 allowlist。
- 强制 lockfile。
- 默认禁止 npm lifecycle scripts。
- 构建环境变量清洗。
- 固定工具链版本。
- 记录完整构建 provenance。
- 后续可通过 ProcessBackend 或容器 backend 隔离构建过程。

## 10. Registry 与依赖解析

### 10.1 注册表内容

    MountPath -> MountGrant
    InterfacePath -> Vec<Provider>

    MountGrant:
        plugin_id
        mode
        create_allowed
        generation
        policy_snapshot

    Provider:
        plugin_id
        version
        generation
        priority
        capabilities
        health

RegistrySnapshot 同时包含 MountTable 和 RouteTable。接口注册时必须验证插件是否拥有对应路径或父级挂载子树。

### 10.2 解析规则

1. import 路径必须能解析到至少一个 provider。
2. required import 无法解析时，插件进入 PendingDependency，不激活。
3. optional import 无法解析时，禁用对应功能。
4. 多个 provider 默认冲突，必须显式配置 priority 或 alias。
5. 拓扑排序并检测循环依赖。
6. 版本约束使用 SemVer range。
7. 接口主版本不兼容时，拒绝加载依赖者。
8. 插件只能在自己拥有的挂载子树内创建接口。
9. /system 默认只允许系统插件注册。
10. /books 等 owned 挂载组允许插件动态创建任意 /books/** 接口。
11. 挂载路径冲突或父子覆盖未显式授权时，注册失败。

### 10.3 依赖更新

- ABI 兼容：依赖者继续运行，通过宿主 facade 调用新代 provider。
- ABI 不兼容：计算反向依赖闭包，整组 drain/restart。
- optional 依赖消失：依赖者进入降级状态。

### 10.4 服务 facade

插件不持有 provider 的裸指针。它通过宿主 API 调用：

    host.invoke(interface_path, method_id, input, output)

宿主在当前 RegistrySnapshot 中解析 provider 并获取 lease。性能敏感场景可缓存短期 route，但必须绑定 generation。

### 10.5 动态接口注册

owned 挂载组允许插件在运行时注册接口：

    host.register_interface(
        path,
        interface_version,
        schema_hash,
        descriptor,
        vtable,
    )

宿主处理流程：

1. 检查路径是否位于插件的 MountGrant 内。
2. 校验路径段边界，拒绝 /bookshelf 冒充 /books。
3. 校验 schema、版本、ABI 和 descriptor。
4. 检查重复注册和 provider 冲突。
5. 构建候选 RegistrySnapshot。
6. 原子发布新 snapshot。
7. 返回注册结果。

重复注册规则：

- 同 plugin、同 path、同 version、同 hash：幂等成功。
- 同 plugin、同 path、同 version、不同 hash：拒绝。
- 不同 plugin 竞争同 path：默认拒绝，必须显式配置 priority 或 alias。
- 旧 generation 的路由随 snapshot 替换移除，不留下幽灵接口。

## 11. 热重载与无中断路由

### 11.1 RegistrySnapshot

    RegistrySnapshot {
        version: u64
        routes: Map<InterfacePath, Arc<Generation>>
    }

router 持有一个不可变快照，更新时原子替换。

### 11.2 Generation

    Generation {
        id: u64
        plugin_id: string
        artifact_hash: [u8; 32]
        image: Arc<PluginImage>
        instance: InstanceHandle
        state: Atomic<GenerationState>
        active_calls: AtomicUsize
        active_callbacks: AtomicUsize
        task_scope: TaskScope
        vtable: PluginVTable
    }

### 11.3 Acquire Lease

    loop:
        snapshot = router.current()
        gen = snapshot.resolve(interface_path)
        if gen.state != Accepting:
            retry
        gen.active_calls += 1
        if gen.state != Accepting:
            gen.active_calls -= 1
            retry
        return Lease(snapshot, gen)

该检查避免请求在旧代进入 draining 后仍获取新 lease。

### 11.4 更新流程

    Prepare(g+1)
      -> Load Candidate
      -> Verify ABI / Signature / Dependencies
      -> Construct
      -> Health Check
      -> Warm-up
      -> Commit Snapshot
      -> New Calls -> g+1
      -> Old Calls -> g
      -> g Draining
      -> g Retired
      -> g UnloadRequested
      -> Unloaded or ResidentRetired

### 11.5 回滚窗口

commit 后不立即销毁旧代：

1. 新代进入观察窗口。
2. 旧代保持可恢复状态。
3. 新代健康检查失败则原子切回旧代。
4. 观察窗口结束后才 drain/destroy 旧代。

### 11.6 Turn 固定

Agent turn 开始时获取 RegistrySnapshot lease。turn 内所有工具调用使用同一代插件。更新只影响下一个 turn。

### 11.7 长任务

长任务持有 generation lease，直到完成或 checkpoint。更新不强制中断正在执行的副作用调用。

### 11.8 热重载完整时序

    BuildBackend
      -> Produce Artifact(g+1)

    Loader
      -> Verify Signature / Hash / ABI
      -> Validate MountGrant
      -> Load Candidate(g+1)
      -> Construct
      -> Register Interfaces(g+1)
      -> Health Check
      -> Warm-up

    Router
      -> Build Candidate Snapshot
      -> Atomic Commit
      -> New Calls -> g+1

    Old Generation(g)
      -> Stop New Leases
      -> Drain Calls / Callbacks / Tasks
      -> Export State
      -> Deactivate
      -> Destroy

    Reaper
      -> Drop Library
      -> Unloaded or ResidentRetired

关键点：

- MountGrant 在 prepare 阶段重新验证。
- 接口注册属于 candidate snapshot，不直接污染当前 snapshot。
- commit 前 candidate 失败，旧 generation 完全不受影响。
- commit 后保留旧 generation 作为回滚窗口。
- 旧代接口路由随 commit 原子替换，不出现路径悬空。

## 12. 内存生命周期与卸载

### 12.1 状态机

    Discovered
      -> Verified
      -> Preparing(g)
      -> Active(g)
      -> Draining(g)
      -> Retired(g)
      -> UnloadRequested(g)
      -> Unloaded(g)

失败分支：

    Rejected
    Quarantined
    ResidentRetired(g)

### 12.2 Drain 检查清单

- active calls 归零。
- plugin -> host callback 归零。
- async task 归零。
- stream 归零。
- subscription 归零或转移。
- shared memory mapping 归零。
- 插件线程退出。
- 插件输出 buffer 全部释放。
- 插件文件、socket、timer 归零。

NativeBackend 可信插件可以自行创建线程和文件句柄，框架无法可靠发现所有资源。插件必须配合 deactivate 合约；不配合则进入 ResidentRetired。ProcessBackend 可以直接终止进程并确定回收资源。

### 12.3 Retire

- 调用 deactivate。
- 导出最终 state snapshot。
- 调用 destroy。
- 丢弃 vtable、symbol、instance pointer。
- 拒绝旧代 callback。

### 12.4 Reaper

- 由专用 reaper 线程执行 dlclose。
- 只有 snapshot、retired registry 和所有 lease 都释放后才允许卸载。
- dlclose 失败、超时或平台限制进入 ResidentRetired。
- 不强制重试，不假设 dlclose 成功等于代码页回收。

### 12.5 内存预算

- 统计 resident image 数量、RSS、private dirty pages。
- 超过预算时触发 Agent 进程重启或拒绝本次 reload。
- 长期运行必须监控 retired memory。

### 12.6 确定回收

原生 in-process 无法保证确定回收。需要确定回收时，由 ProcessBackend 杀掉插件进程。WasmBackend 通过销毁实例回收线性内存。

### 12.7 卸载实验与推荐加载配置

实验位于 experiments/native-unload，详细结果见 RESULTS.md。在 Ubuntu/glibc 上得到以下结论：

- 普通无分配场景 100 次加载/卸载后代码段从 maps 消失，RSS 仅增加约 28 KiB。
- 1 MiB Vec 分配后释放 100 次，不调用 malloc_trim 时 RSS 增加约 1080 KiB；调用后降到约 72 KiB。
- 50 次 1 MiB Vec 或 mmap 泄漏均增加约 50 MiB RSS，代码段虽已卸载，但泄漏内存保留。
- 线程创建并 join 后，插件路径仍可能驻留，说明 TLS/runtime 状态会阻止卸载。
- RTLD_NODELETE 明确阻止代码段卸载。

推荐 NativeBackend 默认配置：

    dlopen flags: RTLD_LOCAL | RTLD_NOW
    avoid: RTLD_GLOBAL, RTLD_NODELETE, RTLD_DEEPBIND
    build: cdylib, static Rust std, LTO, strip, gc-sections
    exports: entry/free only
    unload: deactivate -> drain -> destroy -> dlclose -> malloc_trim
    fallback: ResidentRetired

默认数据面使用宿主 buffer；大对象使用框架 PluginArena；后台任务使用宿主 task scope。开发者不直接调用 dlclose 或 malloc_trim。

## 13. 异步、流、订阅与共享内存

### 13.1 异步 RPC

- 插件不得跨 FFI 返回 Future。
- 宿主创建 TaskHandle。
- 插件通过 callback 或 poll 完成。
- 支持 timeout 和 cancel。
- 副作用任务不自动重试。

### 13.2 Stream

Chunk 格式：

    stream_id: u64
    sequence: u64
    flags: u32
    generation: u64
    ptr: *mut u8
    len: u64

宿主持有队列，负责背压、取消和顺序保证。

### 13.3 Subscribe

- 宿主 event bus 管理 topic、sequence、retention 和 subscriber。
- 订阅关系由宿主持有，不随 provider generation 消失。
- provider 更新时选择 replay、补发或重新订阅。
- 建议至少一次投递，消费者使用幂等键。

### 13.4 共享内存

- SharedRegion 由宿主持有。
- 插件通过 region handle 申请 map/unmap。
- region 包含 region_id、fd/ptr、size、owner generation、lease count。
- 同步协议由接口定义，如 seqlock、SPSC ring、MPSC ring。
- 不跨共享内存传递 Rust 引用、Vec 或 allocator 状态。

## 14. 信任与授权模型

### 14.1 原生插件：挂载即信任

默认插件模型是 NativeBackend：通过 dlopen 将插件代码直接加载进宿主进程。插件与宿主共享地址空间、OS 权限、线程、文件描述符和网络能力，本质上是宿主程序的一部分。框架不对原生插件做逐操作限制。

ProcessBackend 和 WasmBackend 只是后续可选 backend，不是默认插件语义。

插件被挂载后可以：

- 创建线程和异步任务
- 访问文件和目录
- 访问网络
- 读取环境变量
- 使用共享内存
- 执行其他原生操作

因此，挂载授权不仅是命名空间授权，也是信任授权。运营者只应把完全信任的代码挂载为 NativeBackend。

### 14.2 命名空间授权

路径组授权用于接口注册和逻辑路由：

- mount:/system：允许创建 /system 子树接口，仅系统插件可用。
- mount:/books：允许创建 /books 子树接口。
- invoke:/books/**：允许调用 /books 子树下的任意方法。
- publish:/books/**：允许向 /books 子树发布事件。
- subscribe:/books/**：允许订阅 /books 子树事件。
- shm:/books/**：允许创建或映射 /books 子树关联的共享内存。

路径范围按段边界匹配，不支持模糊前缀。授权绑定 plugin id、generation 和 policy snapshot。

宿主一次授予 /books 组后，插件可以自由新增 /books 接口和方法，不需要逐个接口审批。该授权不限制插件开线程、访问文件等原生行为。

### 14.3 Manifest 权限声明

manifest 中仍可声明：

    fs.read
    fs.write
    net.http
    env.read
    shm.map
    event.publish
    event.subscribe

这些声明的用途是：

- 安装前展示插件行为。
- 运营者决定是否挂载。
- 选择 NativeBackend、ProcessBackend 或 WasmBackend。
- 为 sandbox backend 提供能力配置。

在 NativeBackend 中，这些声明不是运行时强制检查。原生插件可以直接使用 std 或系统调用。

### 14.4 Backend 执行

- NativeBackend：完全信任，无逐操作权限检查。
- ProcessBackend：由 backend 配置 OS 级文件、网络、进程等策略。
- WasmBackend：由 backend 执行 capability 模型。

核心只负责挂载、路由和生命周期，不负责实现沙箱。

### 14.5 热重载与卸载影响

由于原生插件可以自由创建线程和资源，框架无法保证安全卸载所有原生插件。NativeBackend 必须依赖插件配合 deactivate；不配合时进入 ResidentRetired。只有 ProcessBackend 或 WasmBackend 能提供确定的资源回收。

## 15. PluginBackend 模型

核心定义统一 backend 接口：

    load(artifact) -> PluginInstance
    invoke(instance, request) -> Response
    quiesce(instance)
    destroy(instance)
    unload(instance) -> UnloadResult

实现：

- NativeBackend：dlopen/dlsym，完全信任，无逐操作限制，best-effort dlclose。
- ProcessBackend：启动子进程，IPC，由 backend 配置 OS 策略，杀进程确定回收。
- WasmBackend：实例化 component，执行 capability 模型，销毁实例回收内存。

核心不感知沙箱实现，只管理 generation、route 和 lifecycle。

### 15.1 重资源插件策略

数据库内核、大模型推理、GPU 计算等插件属于重资源插件。它们通常拥有线程池、TLS、文件句柄、WAL、模型权重、GPU context 和大容量缓存，不能按轻量插件自动热卸载。

#### 默认策略

- 代码 load-once，不做频繁代码热重载。
- 热更新优先替换实例、模型或连接池，而不是卸载 .so。
- 必须显式实现 quiesce、checkpoint、release_resources。
- 无法确认资源释放时进入 ResidentRetired。
- 第三方内核或不可信实现优先使用 ProcessBackend。

#### 数据库内核插件

退役流程：

    stop accepting new transactions
      -> drain active transactions
      -> checkpoint / flush WAL
      -> close connections
      -> release file locks
      -> destroy instance
      -> best-effort unload

规则：

- 连接 handle 绑定 generation。
- 旧代连接在新代激活后拒绝新事务。
- checkpoint 失败不得 commit 新代。
- 代码更新优先采用宿主重启或 ProcessBackend。
- 数据库缓存、WAL、共享内存由插件显式释放，宿主不能推断回收。

#### 大模型推理插件

推荐把“模型实例生命周期”与“代码 generation”分开：

    load model -> warm up -> Active model
      -> route new requests
      -> drain old requests
      -> unload old model / GPU context
      -> retain or unload code image

规则：

- 模型权重由宿主持有或通过 SharedRegion 管理。
- 推理请求持有 generation lease 直到完成。
- 新模型 warm-up 成功后才能切换路由。
- 旧模型在 active request 归零后卸载。
- 不自动重试已开始的推理副作用。
- GPU context、CUDA stream、thread pool 必须由插件显式释放。
- 代码更新优先宿主重启或 ProcessBackend，避免 GPU 驱动状态残留。

#### ResourceReport

重资源插件应返回：

    ResourceReport {
        threads,
        open_files,
        mapped_bytes,
        gpu_bytes,
        cache_bytes,
        tasks,
        handles,
        releasable,
    }

宿主根据报告决定 drain 超时、 ResidentRetired、内存预算和是否建议 ProcessBackend。

#### 开发者体验

SDK 提供 ResourceScope、TaskScope、SharedRegion 和 checkpoint helper。普通开发者不需要直接管理 dlclose、GPU context 或线程回收，只需要实现激活、排空和资源释放合约。

### 15.2 多 Backend 权衡与统一适配

框架不应为 Native、Process、Wasm 分别设计三套插件模型，而应提供统一 RPC 契约和生命周期状态机，由不同 backend 适配。

#### 核心原则

- 一份 IDL 定义接口语义。
- 一份 manifest 声明运行方式和生命周期策略。
- 核心统一负责 mount、registry、router、generation、drain 和 retire。
- backend 只负责 load、invoke、quiesce、destroy、unload。
- Agent 代码只依赖接口路径，不依赖具体 backend。

#### 性能与回收矩阵

| Backend | 调用开销 | 崩溃隔离 | 确定回收 | 适用场景 |
|---|---|---|---|---|
| NativeBackend | 最低，纳秒级 | 无 | 否，best-effort | 完全信任、高频、轻量或重资源但 load-once |
| ProcessBackend | 本地 IPC，微秒级 | 有 | 是，杀进程 | 第三方内核、不可信、重资源、要求确定回收 |
| WasmBackend | 通常数十微秒级 | 有 | 是，销毁实例 | 不可信、跨语言、能力沙箱、可移植插件 |

Agent 场景中模型调用、网络和文件操作通常是毫秒到秒级，ProcessBackend 的微秒级 IPC 往往可以忽略。只有高频本地循环才必须追求 NativeBackend。

#### Manifest 运行策略

    [runtime]
    backend = "native"       # native / process / wasm
    transport = "in-process" # in-process / stdio / socket / wasm
    lifecycle = "heavy"      # stateless / stateful / heavy
    reload = "instance"      # code / instance / restart
    unload = "best-effort"   # best-effort / process-kill / instance-drop

    [performance]
    zero_copy = true
    max_call_latency_us = 1000

runtime 是插件建议，宿主最终根据信任策略、资源报告和平台能力选择或拒绝 backend。

#### 统一状态机

无论 backend 如何，核心都使用：

    Preparing -> Active -> Draining -> Retired -> Unloaded

无法安全卸载时统一进入 ResidentRetired。ProcessBackend 通过杀进程把 Unloaded 变成确定结果；NativeBackend 保持 best-effort。

#### 适配插件

现有数据库、推理库可以通过 adapter 插件接入：

- native-sqlite-adapter：直接链接 SQLite，暴露 /storage/sql。
- process-sqlite-adapter：子进程运行 SQLite，通过 RPC 暴露同一接口。
- native-llama-adapter：进程内加载 llama.cpp，暴露 /model/local。
- process-llama-adapter：独立推理进程，暴露同一 /model/local。

adapter 可以同时发布 native 和 process artifact。宿主按策略选择，Agent 代码不需要变化。

#### RPC 声明文件的位置

IDL 只描述语义，不绑定 backend：

- interface path
- 方法名和方法 ID
- 请求响应类型
- sync/async/stream/subscribe/mmap
- 错误码和 handle

backend 细节放在 manifest 和 adapter 中。codegen 根据同一 IR 生成：

- Native C ABI 和 Rust SDK
- Process IPC 消息和 SDK
- Wasm component/WIT 绑定
- C++、TypeScript、Python、Go 等客户端

这样不需要维护多套 RPC 声明文件，只需要为同一接口生成不同的 transport binding。

#### 推荐默认策略

- 可信轻量插件：NativeBackend + code reload。
- 可信重资源插件：NativeBackend load-once + instance reload，或 ProcessBackend。
- 第三方数据库内核：ProcessBackend 优先。
- 大模型推理：NativeBackend + 模型实例切换；代码更新用 restart/ProcessBackend。
- 不可信插件：ProcessBackend 或 WasmBackend。
- 要求内存确定回收：ProcessBackend。

#### 开发者体验

开发者只写一份业务实现和 IDL。SDK 根据 target backend 生成对应绑定。普通插件不需要关心 IPC、序列化、dlclose 或进程管理；只有 adapter 作者需要处理 backend 细节。

## 16. CLI

### 16.1 定位

clevis-cli 是通用 RPC 命令行客户端，不直接实现插件管理逻辑。真正与 CLI 对接的是 /system/cli-control 系统插件。

调用关系：

    clevis binary
      -> RPC client
      -> /system/cli-control plugin
      -> core loader / registry / router / lifecycle

CLI Control Plugin 负责：

- 项目初始化与插件脚手架
- 调用 BuildBackend 构建插件
- 安装、列出、启用、禁用和卸载插件
- 管理挂载与路径组
- 生成和校验虚拟接口代码
- 执行热重载和状态查询
- 开发期 watch、rebuild、reload
- benchmark 和诊断

clevis-cli 只负责参数解析、RPC 请求、输出格式和退出码，不依赖 loader、registry、router 或生命周期实现。

### 16.2 命令树

    clevis
      init
      run
      dev
      doctor
      plugin
        new
        build
        install
        list
        info
        enable
        disable
        uninstall
        reload
        status
      mount
        list
        grant
        revoke
      idl
        new
        check
        generate
        diff
      sdk
        list
        generate
        check
        pack
      backend
        list
        info
      bench

### 16.3 离线模式

离线命令也通过 CLI Control Plugin 执行。若没有常驻宿主，clevis 可以启动一个只加载系统 CLI Control Plugin 和所需系统插件的临时 tool host，命令结束后退出。

    clevis init
    clevis plugin new my-plugin
    clevis idl new /books
    clevis sdk list
    clevis sdk generate /books --lang rust --mode both --out sdk/rust
    clevis sdk generate /books --lang typescript --mode client --out sdk/typescript
    clevis sdk generate /books --lang python --mode both --out sdk/python
    clevis sdk check /books --lang rust
    clevis sdk pack /books --lang rust --out books-sdk
    clevis plugin build ./my-plugin
    clevis plugin install ./my-plugin
    clevis plugin list
    clevis mount grant my-plugin /books
    clevis doctor

artifact 目录、manifest、IDL 和本地配置仍由 CLI Control Plugin 及其调用的 BuildBackend、IDL、SDK 系统插件操作。

### 16.4 在线控制模式

在线模式通过 CLI Control Plugin 暴露的本地控制 socket 连接运行中的宿主：

    clevis run --config clevis.toml
    clevis plugin reload my-plugin
    clevis plugin reload --all
    clevis plugin status
    clevis mount list
    clevis doctor --online

默认使用 Unix domain socket 或平台等价的本机 IPC。socket 由 CLI Control Plugin 创建和管理。clevis-cli 不默认暴露网络端口。控制接口应校验文件权限或本地 token，防止同机其他用户操作宿主。

### 16.5 BuildBackend 集成

clevis-cli 把 build 请求发送给 CLI Control Plugin，由 CLI Control Plugin 调用 BuildBackend。CLI 二进制本身不硬编码 Cargo 或 npm。流程是：

1. 读取插件 manifest 的 build.backend。
2. 加载对应 BuildBackend 插件。
3. 调用 fetch、resolve、build。
4. 收集 artifact。
5. 校验 descriptor、hash 和签名。
6. 发布到不可变 artifact 目录。

支持 --backend 覆盖，但最终仍走统一 BuildBackend 协议。

### 16.6 开发模式

clevis dev 用于插件开发：

1. 监听源码和 IDL 变化。
2. 调用 BuildBackend 增量构建。
3. 验证 artifact。
4. 准备新 generation。
5. 健康检查后 commit。
6. 输出路由、drain 和卸载状态。

开发模式可以配置更短的观察窗口，但生产热重载仍使用完整 prepare/commit/drain 流程。

### 16.7 脚本与输出

- 默认输出人类可读文本。
- --json 输出稳定 JSON，包含 command、status、data、error。
- --yes 跳过非危险确认。
- --config 指定配置文件。
- 危险操作如 uninstall、revoke mount 默认要求确认。
- exit code 稳定区分成功、参数错误、权限错误、构建失败、ABI 不兼容和运行时错误。

### 16.8 配置示例

    [host]
    name = "clevis"

    [paths]
    plugins = "./plugins"
    artifacts = "./artifacts"
    state = "./state"

    [control]
    socket = "./run/clevis.sock"

    [trust]
    mode = "strict"

    [mounts."registry.example/acme/books-plugin"]
    "/books" = { mode = "owned", create = true }

### 16.9 实现建议

- clevis-cli 只依赖 clap、RPC client SDK、serde 和输出格式化库。
- CLI Control Plugin 依赖 clevis-build、clevis-loader、clevis-registry、clevis-idl、clevis-policy 等核心库。
- CLI Control Plugin 默认挂载 /system/cli-control。
- 控制接口使用 IDL 定义，CLI 客户端由 SDK generator 生成。
- 常驻宿主和临时 tool host 加载同一个 CLI Control Plugin。
- CLI 二进制不包含插件管理、构建、热重载或权限策略实现。

## 17. 状态、配置与会话迁移

- 配置和密钥由宿主按稳定 plugin id 保存。
- 每代使用不可变 config snapshot。
- durable state 由宿主按 plugin namespace + state schema 管理。
- 插件状态使用版本化序列化快照。
- 旧代 drain 后导出 state，新代 commit 前导入并验证。
- 导入失败不得 commit。
- Agent session 由宿主持有，插件只接收 session id 和受限上下文。
- 不迁移活着的 Future、线程栈、TLS、文件描述符或裸指针。

### 17.1 当前实现：NexusDB 系统插件

持久化由挂载在 `/system/nexusdb` 的原生系统插件提供，宿主不直接链接 NexusDB：

- SQL schema v3 表保存结构化控制面数据：`plugins`（含 artifact_hash/state_schema/priority/concurrency/declared_mount/`trust_class`）、`paths`、`grants`、`scope_policies`、`records`、`snapshots`、`audit`、`applied_resources`、`meta`；v1→v2→v3 通过重建 `plugins` 回填完成，v2→v3 不从旧 mount 推断系统信任；
- KV 表 `kv` 保存不透明数据：`state\0{plugin_id}\0{key}`、`config\0{plugin_id}`、`kv/{namespace}/{key}`，`host.list` 支持前缀列举供状态迁移；
- 宿主通过 `PluginStateStore` 适配器把 `StateStore` 转发到 `/system/nexusdb/host`；
- 插件注册表、路径、权限和运行时快照以 DB 为权威，启动时默认挂载 `nexusdb` 并恢复；
- 插件目录由 `clevis.conf` 配置，支持字面量路径或 `$VAR` / `${VAR}` 环境变量；
- 权限支持在线 `grant/revoke`（ABI v6 宿主回调），Runtime 使用 `ArcSwap<PermissionStore>` 原子保存显式与继承授权；授权按段边界覆盖节点子树，聚合节点 `scope_policies` 提供默认授权继承；
- `trust_class` 显式持久化（ordinary/system），`<plugin_dir>/system/**` 为宿主受管系统来源，其他插件必须经 `plugin.admit` 校验签名/hash 后准入；系统插件默认模板由 `/system` scope 配置，且禁止覆盖控制面写路径；
- `/system/**` 服务与挂载不可授予/开放给普通插件，运行时对所有 RPC 入口二次校验调用方是否为系统身份；普通插件状态只通过 `host.state_*` 访问；
- 支持 `clevis apply -f resources.yaml`（多 namespace、dry-run、prune、Delete、挂载路由、授权替换、信任校验）并写入快照；
- 控制面支持认证 socket（token 0600 + peer UID + 协议校验）、在线 reload/rollback/unload/disable/enable/install/update/admit、scope list/get/set/remove、快照 list/get/diff/restore、审计查询、配置 get/set/reload、信任校验、backend 列表与 migrate 状态；
- 配置文件仅作 bootstrap 定位，DB 控制面为权威；插件配置只持久化显式变更；`db_shards` 首次初始化后写入 `.clevis-shards` 标记并拒绝不一致配置；热重载只允许可变项；
- 普通插件升级时按 `state_schema` 调用 `migrate_state`，失败恢复旧状态并拒绝 commit。

详细布局见 `doc/storage-plugin.md`。

## 18. 可观测性

至少记录：

- plugin id、version、artifact hash、generation
- 加载、校验、构造、激活、drain、retire、unload 事件
- 权限变更
- RPC 调用、耗时、错误、超时
- stream/subscribe 积压
- shared region 大小、映射数、lease
- resident retired image 数量和内存
- reload 请求、commit、rollback

审计事件应包含时间、actor、reason 和结果。

## 19. 安全与供应链

- dlopen 之前验证签名和 hash。
- manifest 与二进制必须绑定 digest。
- 使用密码学 hash，不使用非加密 interface hash 作为安全边界。
- 构建过程记录 source hash、lock hash、toolchain、command、env。
- 默认禁止任意 npm lifecycle scripts。
- 构建目录隔离，环境变量清洗。
- 安装使用原子 no-replace 发布。
- 保留 previous generation 用于回滚。
- 不可信源码构建后续接入 ProcessBackend 或容器 backend。

## 20. 分阶段实施

### 阶段 1：内核 MVP

第一阶段只完成三个核心能力：插件装卸、调用控制与接口路由、更新与热重载。CLI、BuildBackend、IDL、SDK 生成、复杂挂载和 Agent 运行时都放到后续 /system 插件阶段。

#### 1. 插件装卸

交付物：

- clevis-abi：PluginDescriptor、PluginVTable、Buffer、GenerationId、ErrorCode。
- clevis-loader：NativeBackend 加载、创建、销毁、best-effort 卸载。
- clevis-plugin-sdk：导出宏、panic guard、create/destroy shim。
- clevis-system-echo：最小系统插件。
- LoadReport 和 UnloadReport。

开发步骤：

1. 定义稳定 C ABI，只允许 repr(C)、固定宽度整数、ptr+len 和 opaque handle。
2. 使用 libloading 以 RTLD_LOCAL | RTLD_NOW 加载 cdylib。
3. 校验入口符号、descriptor、ABI version 和 interface hash。
4. 创建实例并持有 Library 和 vtable。
5. 提供 deactivate、destroy 和 drop Library 的退役流程。
6. dlclose 失败或无法确认时返回 ResidentRetired。
7. 增加加载失败、重复加载、ABI 不兼容、panic、空实例等测试。

验收标准：

- echo 插件可以加载、初始化、销毁和卸载。
- 普通场景下插件路径从 /proc/self/maps 消失。
- 活跃调用未归零时拒绝卸载。
- panic 不跨越 FFI 边界。
- 不传递 Rust String、Vec、Box 或 dyn Trait。

#### 2. 调用控制与接口路由

交付物：

- clevis-registry：InterfacePath、Provider、RegistrySnapshot。
- clevis-router：acquire、Lease、invoke、route not found、generation retired。
- 同步一元 RPC。
- /system/echo 路由注册。
- 并发调用和 lease 测试。

开发步骤：

1. 定义接口路径和 Generation 结构。
2. RegistrySnapshot 保存路径到 Arc<Generation> 的映射。
3. Router 使用原子快照读取，不在插件调用期间持全局锁。
4. acquire 时检查 generation 状态并增加 active call。
5. 调用结束释放 lease，减少 active call。
6. 输入和输出使用宿主 buffer。
7. 插件返回稳定错误码，宿主转换为 Result。
8. 增加并发调用、路由不存在、旧代拒绝新调用等测试。

验收标准：

- Agent 可以通过 /system/echo 路由调用插件。
- 并发调用不会阻塞 registry 更新。
- draining 后不再产生新 lease。
- 调用期间 generation 不会被提前卸载。
- 热路径没有字符串查找、文件读取或权限策略解析。

#### 3. 更新与热重载

交付物：

- clevis-hotreload：prepare、commit、drain、retire、reaper。
- 候选 generation 加载。
- RegistrySnapshot 原子切换。
- 旧代 drain 和延迟卸载。
- 回滚窗口。
- v1/v2 echo 热更新测试。

开发步骤：

1. 新 generation 必须从新的不可变路径加载。
2. prepare 阶段完成 ABI、签名、hash、接口和健康检查。
3. 构造 candidate RegistrySnapshot，不污染当前 snapshot。
4. 健康检查通过后原子 commit。
5. 新调用进入新 generation，旧 generation 进入 draining。
6. 等待旧 active call、callback、task 归零。
7. 旧代 deactivate、destroy，并由 reaper 延迟卸载。
8. 保留旧代一个观察窗口，失败时切回旧代。
9. 增加候选加载失败、健康检查失败、in-flight 调用、回滚和 ResidentRetired 测试。

验收标准：

- 新调用走 v2，旧调用在 v1 上自然完成。
- 候选加载失败时当前服务不受影响。
- commit 后旧代不再接收新 lease。
- 旧代 active call 归零前不会卸载。
- 回滚窗口内可以切回旧代。
- 不自动重跑已开始的副作用调用。

#### 第一阶段明确不做

- CLI 和 BuildBackend。
- IDL parser、codegen 和多语言 SDK。
- async、stream、subscribe、mmap。
- Agent session、turn、event bus。
- ProcessBackend、WasmBackend。
- 复杂挂载组和权限策略。
- 自动文件监听热重载。

第一阶段完成标志是：一个宿主进程可以加载 echo 插件、通过路由调用、安全卸载，并在此基础上升级到 echo v2，且旧调用不中断。

### 阶段 2：RPC 扩展（已实现，详见 `doc/stage-2-results.md`）

- IDL parser、稳定 IR（`clevis-manifest`、`clevis-codegen/src/ir.rs`）与 generator
- Rust / C / C++ / TypeScript / Python / Go generator 与 `sdk generate/check/list/pack`
- interface hash / state schema 与 SDK 校验
- CLI idl、sdk、build、install/update、backend、apply 命令
- async TaskHandle、stream、subscribe（事件 bus）
- Cargo / npm / Git / Local BuildBackend 与 provenance
- Process/Wasm capability token 签发与策略矩阵（隔离执行留待阶段 3）
- 挂载路由、依赖校验、priority、并发实例池、控制面认证/审计、快照回放与恢复

### 阶段 3：数据与隔离（部分实现）

- 已实现：宿主进程内匿名 mmap SharedRegion（零拷贝）、事件总线、任务/流生命周期与生成级租约
- 待实现：跨进程 fd passing 与零拷贝数据面、ProcessBackend 隔离执行、WasmBackend 隔离执行、构建隔离、隔离后端下的完整 benchmark/压力测试

## 21. 关键风险

1. 原生 Rust ABI 不稳定。
2. 跨分配器释放。
3. panic 跨越 extern "C"。
4. 活跃线程或 TLS 导致无法卸载。
5. 旧代 callback 在新代激活后继续写入。
6. 同一路径 dlopen 命中旧映像。
7. RTLD_GLOBAL、RTLD_NODELETE、依赖库阻止回收。
8. 重入 callback 死锁。
9. 订阅和 shared region 跨 generation 的生命周期错误。
10. 构建供应链执行不可信代码。
11. 热重载内存持续增长。
12. 依赖路径多个 provider 的冲突和遮蔽。
13. 副作用调用在崩溃或重载后被自动重跑。

## 22. 待确认问题

1. IDL 控制面序列化使用固定 bincode、protobuf 还是 Cap'n Proto。
2. 第一版是否只支持 Rust codegen，还是同时支持 C/TypeScript。
3. 是否允许一个接口路径存在多个 provider，以及优先级规则。
4. 父子挂载路径的覆盖规则和冲突提示方式。
5. 虚拟接口文档的发布、缓存和 schema hash 分发策略。
6. Subscribe 的默认投递语义使用 at-most-once 还是 at-least-once。
7. SharedRegion 第一版只支持进程内，还是同时支持跨进程 fd passing。
8. ResidentRetired 内存预算和进程重启策略。
9. 热重载观察窗口时长和健康检查指标。
10. CLI 在线控制 socket 的默认路径、认证方式和权限模型。
11. 第一版 SDK 语言集合，以及各语言对 stream/subscribe/mmap 的降级策略。

## 23. 端到端示例

1. 系统插件 agent-loop 默认挂载 /system，注册 /system/agent-loop。
2. 外部插件 books-plugin 在 manifest 中申请 /books。
3. 宿主根据签名和信任策略授予 /books owned mount。
4. CargoBackend 从源码构建 books-plugin artifact。
5. Loader 验证 ABI、hash、签名和 MountGrant。
6. books-plugin 注册 /books/list、/books/get、/books/watch。
7. 开发者根据 /books IDL 生成虚拟接口代码，并和自己的工具插件一起编译。
8. Agent 调用 /books/list，router 在当前 snapshot 中解析 provider 并获取 lease。
9. books-plugin 更新时，新 generation 重新注册 /books 接口。
10. router 原子切换 snapshot，新调用进入新 generation，旧调用 drain。
11. 旧 generation 退役并 best-effort 卸载；失败则 ResidentRetired。
12. 如果 books-plugin 尝试注册 /bookshelf，宿主按路径段边界拒绝。

## 24. 参考

详细项目对比、性能数据和来源见：

- ../research/rust-agent-plugin-frameworks.md
- https://colliery-io.github.io/fidius/
- https://github.com/NoName-Audio/player-plugins
- https://github.com/0xPlaygrounds/rig
- https://github.com/lordmacu/nexo-rs
- https://github.com/zeroclaw-labs/zeroclaw
- https://man7.org/linux/man-pages/man3/dlopen.3.html
