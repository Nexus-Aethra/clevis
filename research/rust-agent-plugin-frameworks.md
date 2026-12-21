# Rust Agent 原生插件框架调研报告

调研日期：2026-12-18  
工作区：/home/wpp/nexus/clevis  
状态：只读调查完成，未创建框架代码

## 1. 结论摘要

用户目标是一个 Rust Agent 插件框架：插件以原生动态库形式加载，需要接口注册、依赖声明、简单权限控制、Linux 风格目录树，以及动态热重载。

综合四路调查，结论如下：

1. 原生 cdylib 的稳态调用可以达到原生函数调用数量级。公开实测中，小调用约 34 ns，4 KiB 数据往返约 241 ns，256 KiB 约 21 µs。动态加载本身不在每次调用路径上。
2. 真正的性能瓶颈不是 dlopen，而是序列化、内存分配、数据拷贝、权限检查、callback、跨线程调度和热重载 drain。
3. Rust 的 dyn Trait、String、Vec、Box 不能直接跨 cdylib 边界。必须使用 extern "C"、repr(C)、显式长度字节切片和清晰的 alloc/free 协议。
4. 没有调查项目同时提供生产级 panic 隔离、双实例热切换、drain、失败回滚和可证明卸载。最值得组合借鉴的是 fidius、lla、player-plugins、Rig、Nexo 和 ZeroClaw。
5. 原生 .so 的权限系统只能是宿主 API 的合作式门控，不是安全沙箱。不可信插件应使用 WASM 或子进程加 OS 沙箱。
6. 热重载应区分三种模式：进程重启恢复、可信 native generation 切换、sidecar 进程热替换。生产环境默认推荐第一种；真正无缝热更新推荐 sidecar；进程内 generation 仅适合可信插件或开发模式。
7. Linux 文件树适合做安装包、缓存和离线镜像的组织方式，不应成为插件身份的唯一来源。运行时身份应由插件 ID、接口命名空间、版本/ABI 和权限共同决定。

## 2. 最接近的项目

### 2.1 原生 Rust 插件框架

| 项目 | 与目标的匹配点 | 主要不足 | 参考价值 |
|---|---|---|---|
| fidius | Rust trait 转 cdylib、C ABI、descriptor、interface hash、bincode/raw、arena、签名、package manifest、性能 benchmark | 无运行时插件依赖图；无 generation/回滚；raw 仍拷贝；卸载是 best-effort | 最接近的 ABI 和加载器蓝本 |
| player-plugins | 原生 Rust 插件、不可变指纹目录、API version、权限声明、旧代回调拒绝、新 activation 新实例 | 库驻留到进程退出；无 dlclose 热重载；JSON 数据面 | 热重载世代管理和安装包设计的最佳参考 |
| lla plugin platform | 原生 + WASM 双运行时、min/max Host API、protobuf、free_response、checksums、quarantine | 无 generation、双实例切换、回滚；checksum 不是签名 | API range 和原生/WASM 统一抽象值得借鉴 |
| nautilus-plugin | 严格 C ABI artifact contract、BorrowedStr/Slice/OwnedBytes、build identity、panic 返回 null | 只是契约 crate；无 loader、依赖、签名、热重载；early alpha | 严格 ABI 边界和 manifest 校验参考 |
| libplugin | 极简原生插件框架、manifest 发现、C vtable、生命周期 | 无 ABI version、panic guard、依赖、权限；unload_all 不真正卸载动态库 | 最小可用原型参考 |
| dynamic-plugin | 编译期检查接口与实现签名、运行时 extern "C" 函数 | 无 manifest、依赖、签名、panic guard；兼容模式只检查符号存在 | 了解编译期接口校验思路 |
| crate-plugin-kit | 从 crates.io 安装 cdylib、wrapper 构建、精确版本、安装锁 | 无 ABI 校验、签名、沙箱、热切换 | 插件分发和安装流程参考 |
| stabby / abi_stable | 稳定 Rust 类型、vtable、布局检查 | 不管理插件生命周期；abi_stable 明确不支持卸载并主动泄漏 RawLibrary | 稳定 ABI 类型参考，不适合强制热卸载 |

### 2.2 Agent 插件与扩展框架

| 项目 | 插件形态 | 权限/隔离 | 热重载价值 |
|---|---|---|---|
| Rig | Bevy 插件，编译期组合，/reload 重建并重启同一会话 | 进程内完全信任，tool gate 不是沙箱 | turn 边界 quiesce、构建失败保留旧版、启动失败回滚、session 恢复、副作用不重跑 |
| Swiftide | Rust trait/builder 组合 | 无内置插件权限模型 | 不是动态插件框架，主要参考 Agent tool/hook 抽象 |
| ZeroClaw | WASI Preview 2 component + manifest | 默认拒绝、capability-gated imports、fuel/memory 限额、签名、egress allowlist | 供应链和权限模型强，但 update 不等于运行中热更新 |
| Nexo-rs | 子进程插件，stdio JSON-RPC | 子进程隔离，bubblewrap 可选，默认不是 OS 沙箱 | pending RPC 排空、取消旧 Inner、强制重启；但先杀旧再启动新，无自动回滚 |
| Ralph Engine | 官方插件编译进二进制，manifest 描述 | trust_level 只是元数据 | community loader 仍在 backlog，不能作为动态加载参考 |
| Rustant Plugins | native libloading + WASM + managed | native 权限主要是 warning | native loader 泄漏 Library，不能安全卸载；是反例 |
| MCP Rust SDK / rmcp | 工具、资源、提示词协议 SDK | SDK 不提供沙箱 | 适合作为 Agent 工具互操作协议，不是插件加载器 |

### 2.3 系统软件插件机制

| 系统 | 值得借鉴 | 风险/反例 |
|---|---|---|
| GStreamer | 插件文件、插件对象、feature 三层模型；registry 缓存可重建；外部依赖变化触发重新检查 | 为收集元数据会加载插件；原生插件无崩溃隔离 |
| Redis Modules | 模块名 + API version + 函数指针表；OnUnload 可拒绝卸载 | 原生模块无沙箱；OnLoad 副作用不是事务回滚 |
| PostgreSQL | control/SQL/共享库打包；requires/CASCADE；magic block 检测主版本 | C 扩展无卸载；trusted/superuser 不是代码沙箱 |
| Vault | 显式 plugin_directory + catalog + SHA256；独立进程 RPC；mTLS | 独立进程只提供故障隔离，不是沙箱；同名自定义插件可遮蔽内置插件 |
| Terraform | source address + local name；版本约束；lock/checksum；文件系统镜像树；provider 独立进程 | 进程隔离不是权限沙箱 |
| Zenoh | 插件搜索目录、按名加载、admin space 运行时加载 | __required__ 加载失败会 panic；未见通用依赖/版本求解 |
| Dylibso XTP / Extism | Extension Point IDL、artifact 版本、发布前验证；Extism manifest 限制内存/HTTP/路径/超时 | XTP 偏中心化 registry；WASM 不是原生 .so |
| Plan 9 / FUSE / VFS | mount/bind/namespace 的命名空间思想 | namespace 不等于安全沙箱；复杂度高 |

## 3. 性能结论

### 3.1 公开实测

fidius 在同机 Criterion 下报告的中位数：

| backend | add 小调用 | echo 64 B | echo 4 KiB | echo 256 KiB |
|---|---:|---:|---:|---:|
| native cdylib | ~34 ns | ~36 ns | ~241 ns | ~21 µs |
| WASM JIT | ~24 µs | ~22 µs | ~24 µs | ~119 µs |
| WASM AOT | ~24 µs | ~22 µs | ~33 µs | ~124 µs |
| Unix socket | ~6.4 µs | ~9.8 µs | ~13 µs | ~603 µs |
| HTTP localhost | ~17 µs | ~31 µs | ~17 µs | ~124 µs |
| TCP localhost | ~18 µs | ~22 µs | ~23 µs | ~94 µs |

口径限制：机器仅披露为 Apple/Darwin dev machine；测量窗口较短；socket/HTTP 使用持久连接，无 TLS、无框架、无每次 connect；echo 包含 reverse 工作，不是纯 memcpy。因此应看数量级，不应把绝对值当作目标硬件承诺。

由这些数据可推算：

- 小调用 cdylib 比 UDS/HTTP/WASM 快约 190–700 倍。
- 4 KiB 快约 54–100 倍，对应约 16–17 GB/s。
- 256 KiB 快约 6–29 倍，对应约 12.5 GB/s，已进入内存带宽区间。

Extism/Dylibso 的历史 M2 Mac 实测显示，6.25 MiB 数据单程 consume 约 1.57 GiB/s，echo 约 911 MiB/s，带 host callback 的 reflect 约 285 MiB/s。说明多次往返和拷贝会形成明显的 W 形成本路径。该数据是较早 Extism kernel 实现，不能直接与 2026 年 Wasmtime Component 后端比较。

### 3.2 开销模型

一次插件调用的成本可拆为：

    间接函数调用
  + 权限检查
  + 序列化/反序列化
  + 内存分配
  + 数据拷贝
  + 跨线程/回调/锁
  + 插件实际计算

dlopen、dlsym、符号重定位发生在加载期，不在稳态热路径。需要关注的是插件内部对外部共享库的 PLT 调用首次 lazy binding；可在加载期使用 RTLD_NOW 并 warm-up，把成本前移。

### 3.3 优化优先级

P0：生命周期安全

- generation lease
- drain/quiescence
- 同代 alloc/free
- panic 不得跨越 extern "C"
- 裸指针、长度、对齐、生命周期验证

P1：数据面零拷贝

- 控制面小消息可用固定版本 bincode/protobuf
- 数据面大 payload 使用 raw bytes
- 宿主拥有输入缓冲区，插件借用 ptr + len
- 宿主提供输出缓冲区，插件写入并返回实际长度
- 只有所有权需要逃逸时才使用插件分配 + 同代 free
- 使用 serialize_into 避免中间 Vec

P1：batch/stream

- 小消息批量摊销 dispatch、权限检查和 FFI 调用
- 大流或无限流使用 chunk + 背压
- 避免小消息逐项 channel

P2：dispatch 和权限热路径

- 方法 ID 直接映射 vtable index
- 权限使用不可变 policy snapshot + capability bitmask
- 禁止每次查文件、数据库或字符串 HashMap
- 旧代 callback 直接拒绝

P3：micro-tuning

- arena 先 profile 再用
- 热 metadata cache-line 对齐
- per-thread 计数器避免 false sharing
- 错误路径标记 cold
- 稳定 vtable target 有利分支预测

## 4. ABI 与数据交换建议

### 4.1 三层版本

1. ABI version：内存布局、调用约定、所有权协议，必须精确匹配。
2. Host API min/max：行为接口范围，允许尾部追加能力。
3. Interface hash / capability bits：检测签名漂移，支持可选方法协商。

descriptor 至少包含：

    descriptor_size
    abi_version
    interface_hash
    api_min
    api_max
    capabilities
    entrypoint
    artifact_hash
    state_schema_version

### 4.2 边界数据规则

允许跨边界：

- 固定宽度整数
- repr(C) 结构
- 显式长度字节切片
- 不透明 handle
- 明确的错误码

禁止直接跨边界：

- String
- Vec
- Box
- dyn Trait
- Rust enum
- 胖指针
- 未固定布局结构体
- Rust panic

建议数据面调用形式：

    unsafe extern "C" fn(
        instance: *mut c_void,
        input_ptr: *const u8,
        input_len: u64,
        output_ptr: *mut u8,
        output_cap: u64,
        written_len: *mut u64,
        generation: u64,
        request_id: u64,
    ) -> i32

header 建议 cache-line 对齐；长度使用 u64 避免 4 GiB 上限；裸指针构造 slice 前验证非空、对齐、长度和生命周期。

### 4.3 所有权协议

- 默认：宿主分配输入/输出，插件只借用。
- 所有权逃逸：插件分配，导出同代 free_buffer，宿主不得用自己的 allocator 释放。
- 输出若逃逸到调用之外，必须持有产出它的 generation，或复制到宿主内存。
- session、callback、descriptor、vtable、free_buffer 都必须绑定 generation。

## 5. 依赖、目录树与权限

### 5.1 目录树建议

Linux 风格目录适合作为不可变安装包布局：

    plugins/
      tools/
        vendor/
          plugin-name/
            1.2.0/
              manifest.toml
              lib/
              etc/
              share/
              var/
      models/
      storage/
      channels/
      hooks/

规则：

- 每个发布版本使用不可变目录，路径包含版本和 artifact hash。
- 原子切换 current 或路由表，不要覆盖正在映射的 .so。
- 真正的用户配置、状态、密钥放在宿主专属数据目录，不放在不可变包目录。
- 目录只用于发现和产物寻址，不是插件身份或权限边界。
- 拒绝 path traversal、symlink escape、重复 ID。

### 5.2 依赖解析

manifest 示例：

    [plugin]
    id = "registry.example/vendor/plugin"
    version = "1.2.0"
    abi = 1
    api_min = 1
    api_max = 2

    [provides]
    interfaces = ["agent.tool.v1"]

    [requires]
    permissions = ["fs.read", "net.http"]

    [dependencies]
    "registry.example/core/runtime" = { version = "^1.0", optional = false }

规则：

- required 缺失或版本不兼容则 fail-closed。
- optional 缺失时禁用对应功能，不阻止插件启动。
- 启动时拓扑排序、循环检测、版本冲突解决。
- 依赖更新时计算需要一起 drain/restart 的插件闭包。
- 禁止插件直接互相链接 .so，依赖通过宿主版本化服务注册表解析。
- Cargo lock 只解决构建期依赖，不能替代运行时插件依赖图。

### 5.3 权限模型

有效权限 = manifest request ∩ operator grant ∩ host supported。

原则：

- 默认拒绝。
- 权限由宿主签发，插件不能自我授予。
- 安装许可、插件声明权限、运行时授予权限分离。
- 文件、网络、secret、模型、存储、channel 都通过宿主 API 访问并检查 capability token。
- 原生 in-process 插件无法防崩溃、窃密或无限循环；权限系统是合作式边界。
- 不可信插件使用 WASM 或子进程加 OS 沙箱。

## 6. 动态热重载

### 6.1 三种模式

模式 A：进程重启恢复，默认最安全

- 插件 load-once，进程生命周期内不卸载。
- 更新时构建/验证新版本，等待 turn 空闲，重启 Agent，恢复 session。
- 适合生产环境和第三方原生插件。
- 借鉴 Rig 的 turn-boundary quiesce、启动失败回滚、session 恢复、副作用不重跑。

模式 B：可信 native generation 切换

- 候选版本预加载、验证、construct、健康检查、warm-up。
- 原子发布新 generation，旧 generation 进入 draining。
- 旧代 active count 归零后 destroy，再延迟卸载。
- 卸载失败进入 ResidentRetired，不强制 dlclose。
- 适合完全信任的一方插件或开发模式。

模式 C：sidecar 进程热替换

- 宿主保留 session、registry、权限策略。
- sidecar 承载 native plugin，stdio/IPC 使用稳定协议。
- prepare new → health check → drain old → switch → retire old。
- 适合需要真正无缝热更新且插件不可信或需要崩溃隔离的场景。

### 6.2 推荐状态机

    Discovered
      -> Verified
      -> Preparing(g)
      -> Active(g)
      -> Draining(g)
      -> Retired(g)
      -> Unloaded

失败分支：

    Rejected / Quarantined
    ResidentRetired(g)

切换流程：

1. Discover：只读 manifest、artifact hash、签名、目标三元组和 ABI descriptor，不执行插件代码。
2. Verify：校验签名、checksum、架构、abi_version、API range、interface hash、权限和依赖。
3. Preparing(g+1)：当前 Active(g) 继续服务；用唯一不可变路径加载候选库；构造新实例、导入状态快照、健康检查。失败则销毁候选，旧代无损继续。
4. Commit：原子替换路由指针到 Active(g+1)；新调用只进入 g+1；g 进入 Draining。保留 g 一个观察窗口用于回滚。
5. Draining(g)：停止向 g 分配新调用；插件停止 worker、timer、轮询和后台任务；宿主等待活跃调用、callback、异步 task、子进程、socket、文件句柄归零。超时进入 ResidentRetired。
6. Retired(g)：deactivate、导出最终状态、destroy 实例；丢弃 vtable、symbol、实例指针和旧代回调。
7. Unloaded：在 reaper 线程 drop Library；记录 Unloaded 或 ResidentRetired，不假设 dlclose 成功就等于代码已回收。

### 6.3 generation lease

每次调用许可携带：

    plugin_id
    generation_id
    instance_id
    artifact_hash
    abi_fingerprint
    capability_token

宿主回调必须验证 generation；旧代 callback 直接拒绝。request ID 必须全局单调或带 generation，不能跨代复用。

### 6.4 状态与会话

- 配置和密钥由宿主按稳定 plugin ID 保存，不随 generation 消失。
- 插件状态使用版本化序列化快照，在 g drain 后导出，由 g+1 在 commit 前导入并验证。
- 导入失败不得 commit。
- Agent 会话由宿主持有；插件只接收 session ID 和受限上下文，不把会话对象指针放进 .so。
- 长任务由宿主作业系统持有；重载时自然完成、取消 checkpoint，或把 checkpoint 交给新代恢复。
- 不迁移活着的 Future、线程栈、TLS、文件描述符或原始指针。
- 副作用调用绝不自动重跑；使用 idempotency key + durable tool-call receipt。

## 7. 反例与风险

P0：

- Rust ABI 不稳定：dyn Trait、String、Vec、Box 跨 cdylib。
- 跨分配器释放：宿主释放插件分配的缓冲。
- panic 穿越 extern "C"，可能 UB 或进程 abort。
- 带活跃线程/任务时 dlclose，立即执行悬空代码。
- quiescence 超时后仍强制卸载。
- 把原生权限声明当沙箱。

P1：

- 同一路径重复 dlopen 命中旧映像；发布目录必须版本化且不可变。
- RTLD_GLOBAL、依赖库、RTLD_NODELETE 导致库无法回收。
- TLS 析构线程未退出，尤其 macOS/Rust 场景。
- 重入回调死锁：宿主持锁调用插件，插件回调再次取锁。
- 旧代 callback、timer、异步 completion 在新代激活后仍写入状态。
- vtable 重排但 interface hash 不变。
- 64 位非加密 hash 碰撞；签名和哈希必须使用密码学算法。
- 热重载失败只完成一半：旧库已关闭、新库未加载。
- 驻留旧代累积造成内存泄漏。
- 插件直接互相链接 .so，导致符号 interposition、依赖无法卸载和版本冲突。

明确不推荐照搬：

- Rustant 的 Box<dyn Plugin> 跨 cdylib + Library::forget。
- Rustant 的 capability warning 当作权限执行。
- Ralph 的 trust_level 当作强制权限。
- Nexo 的先杀旧、再启动新、失败不回滚。
- hot-lib-reloader 的无 drain、无回滚开发期重载。
- ZeroClaw 未绑定 manifest 与 component digest 的更新方式。
- 崩溃后自动重跑工具调用。
- 把 MCP tool annotations 当权限。

## 8. 推荐架构

### 8.1 Workspace

    clevis/
      crates/
        clevis/              # 宿主程序、Agent runtime
        clevis-abi/          # repr(C) ABI、descriptor、错误码
        clevis-sdk/          # 插件 SDK
        clevis-macros/       # 入口、vtable、shim 生成
        clevis-loader/       # 发现、验证、依赖、加载
        clevis-registry/     # service registry、generation router
        clevis-policy/       # capability、权限策略
        clevis-hotreload/    # prepare/commit/drain/retire/reaper
        clevis-testkit/      # 插件 fixture、benchmark
      plugins/
        tools/
        models/
        storage/
        channels/
        hooks/

### 8.2 接口种类

第一版建议只保留少量稳定接口：

- ToolProvider
- ModelProvider
- StorageProvider
- ChannelProvider
- HookProvider

Agent loop、session、scheduler、policy 由宿主核心掌握，不插件化。之后再把 model/tool/storage 等替换为 service registry 驱动。

### 8.3 第一版 MVP

1. clevis-abi：descriptor、Buffer、generation、错误码。
2. clevis-sdk + macros：extern "C" 入口、vtable、panic guard、alloc/free。
3. clevis-loader：manifest 发现、签名/hash、ABI 校验、拓扑依赖、加载。
4. clevis-registry：Tool/Model/Storage 注册表，方法 ID dispatch。
5. clevis-policy：capability token、默认拒绝、宿主 API 门控。
6. clevis-hotreload：prepare/commit/drain/retire/ResidentRetired 状态机。
7. 示例插件：echo tool、fs read tool、mock model。
8. Benchmark：static call、cdylib empty、64 B–1 MiB bincode/raw/host-buffer、权限检查、callback、跨线程、热重载 drain/rollback。

## 9. 最终建议

如果只选一个项目作为 ABI 蓝本，选 fidius；如果只选一个作为热重载世代管理参考，选 player-plugins；如果只选一个作为 Agent 重载一致性参考，选 Rig；如果只选一个作为权限和供应链参考，选 ZeroClaw；如果只选一个作为子进程 drain 参考，选 Nexo。

对用户目标，推荐采用“稳态原生 cdylib + 可信插件 + 宿主能力代理 + generation 热切换 + best-effort 卸载”的主线，同时保留 sidecar 进程作为不可信插件的隔离后端。Linux 文件树作为不可变安装包和缓存布局，registry 作为运行时权威。

在性能上，原生方案完全可行；在安全上，必须明确原生权限不是沙箱；在热重载上，必须把 drain、generation、回滚和 ResidentRetired 当作第一等需求，而不是加载新 .so 后的附加功能。

## 10. 主要来源

### Rust 原生插件

- fidius 架构：https://colliery-io.github.io/fidius/explanation/architecture
- fidius ABI：https://colliery-io.github.io/fidius/reference/abi-specification/
- fidius 性能：https://colliery-io.github.io/fidius/explanation/performance/
- fidius wire format：https://colliery-io.github.io/fidius/explanation/wire-format/
- fidius library/reaper：https://github.com/colliery-io/fidius/blob/main/crates/fidius-host/src/library.rs
- libplugin：https://github.com/chinokoyuki/libplugin
- nautilus-plugin：https://docs.rs/nautilus-plugin/latest/nautilus_plugin/
- dynamic-plugin：https://docs.rs/crate/dynamic-plugin/latest
- stabby：https://github.com/ZettaScaleLabs/stabby
- abi_stable：https://github.com/rodrimati1992/abi_stable_crates
- hot-lib-reloader：https://github.com/OleStrohm/hot-lib-reloader-rs
- crate-plugin-kit：https://github.com/imba97/crate-plugin-kit
- lla：https://lla.chaqchase.com/docs/plugins/overview
- player-plugins：https://github.com/NoName-Audio/player-plugins

### Agent 插件

- Rig plugins：https://github.com/0xPlaygrounds/rig/blob/main/crates/rig-harness/PLUGINS.md
- Rig builds/reload：https://github.com/0xPlaygrounds/rig/blob/main/docs/agent/builds.md
- Rig sessions：https://github.com/0xPlaygrounds/rig/blob/main/docs/agent/sessions.md
- Swiftide：https://github.com/bosun-ai/swiftide
- ZeroClaw plugin protocol：https://github.com/zeroclaw-labs/zeroclaw/blob/master/docs/book/src/developing/plugin-protocol.md
- Nexo plugin contract：https://github.com/lordmacu/nexo-rs/blob/main/docs/src/plugins/contract.md
- Nexo supervisor：https://github.com/lordmacu/nexo-rs/blob/main/docs/src/plugins/supervisor.md
- Ralph Engine：https://ralphengine.com/guides/plugin-development
- Rustant Plugins：https://docs.rs/rustant-plugins/latest/rustant_plugins/
- MCP Rust SDK：https://github.com/modelcontextprotocol/rust-sdk

### 系统插件与目录树

- GStreamer Registry：https://gstreamer.freedesktop.org/documentation/gstreamer/gstregistry.html
- GStreamer Plugin：https://gstreamer.freedesktop.org/documentation/gstreamer/gstplugin.html
- Redis Modules：https://redis.io/docs/latest/develop/reference/modules/
- PostgreSQL Extensions：https://www.postgresql.org/docs/current/extend-extensions.html
- PostgreSQL C functions：https://www.postgresql.org/docs/current/xfunc-c.html
- Vault plugin architecture：https://developer.hashicorp.com/vault/docs/v2.x/plugins/plugin-architecture
- Terraform provider requirements：https://developer.hashicorp.com/terraform/language/providers/requirements
- Terraform filesystem mirror：https://developer.hashicorp.com/terraform/cli/config/config-file#filesystem_mirror
- Zenoh plugins：https://zenoh.io/docs/manual/plugins
- XTP schema：https://docs.xtp.dylibso.com/docs/concepts/xtp-schema/
- Extism manifest：https://docs.rs/extism-manifest/latest/extism_manifest/struct.Manifest.html

### FFI 与平台

- Rust Nomicon FFI：https://doc.rust-lang.org/nomicon/ffi.html
- Rust external blocks：https://doc.rust-lang.org/reference/items/external-blocks.html
- Linux dlopen：https://man7.org/linux/man-pages/man3/dlopen.3.html
- libloading：https://docs.rs/libloading/latest/libloading/
- Dylibso/Extism performance：https://dylibso.com/blog/how-does-extism-work
