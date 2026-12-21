# Clevis 代码分层

crates 按依赖方向分为三层，避免一维平铺：

```text
crates/
  foundation/             # 稳定契约、协议与纯工具，不依赖运行时
    clevis-abi/           # C ABI v6、PluginDescriptor、HostApi/PluginApi、错误码
    clevis-rpc/           # RPC 帧、控制信封、控制面请求/响应、快照与权限类型
    clevis-manifest/      # .clevis DSL 解析、结构校验、effective 路由计算、interface hash
    clevis-codegen/       # IDL IR JSON、Rust/C/TypeScript/Python/Go 生成器与 SDK 校验
    clevis-trust/         # SHA-256、Ed25519 密钥/签名、permissive/strict 信任策略
  runtime/                # 运行时实现、插件 SDK 与构建后端
    clevis-core/          # lib.rs（公共类型/错误）、runtime.rs（generation/路由/热重载/async/stream/事件/共享内存）
                          # loader.rs（dlopen/descriptor 校验/实例池）、host_api.rs（v6 宿主回调）
                          # events.rs、regions.rs、tasks.rs、backend.rs（能力 token 与后端矩阵）
    clevis-plugin-sdk/    # Plugin trait、HostContext、export_plugin! 宏
    clevis-build/         # BuildBackend trait、Cargo/npm/Git/Local 后端、provenance、不可变发布
  app/                    # 可执行程序与命令层
    clevis-host/          # main.rs、config.rs、adapter.rs、apply.rs、control/(history,install).rs
                          # system.rs + system/(discovery,snapshot).rs
                          # commands/(serve,demo,state_demo).rs
    clevis-cli/           # main.rs（CLI 控制面命令）与 tui/（model.rs、app.rs、ui.rs、ui/overlay.rs）
plugins/
  cli-control/            # 控制面兼容插件
  plugin-a/               # demo 业务插件
  plugin-b/               # demo 依赖插件
  system/nexusdb/         # SQL + KV 存储插件，store/{control,kv,records,schema,audit,applied,tests}.rs
```

依赖方向只能从下往上：`foundation -> runtime -> app`。系统存储插件的 SQL 实现只链接在该插件 crate 内，宿主通过 `clevis_core::StateStore` 抽象与控制面 RPC 访问，不直接链接 NexusDB。

主要文件职责：

- `clevis-core/src/runtime.rs`：generation 池、挂载/逻辑双路由、provider priority、聚合子树授权与 scope 继承权限合并、系统调用方守卫、热重载/回滚/卸载、状态迁移、async task、stream、事件总线与共享 region。
- `clevis-core/src/loader.rs`：校验 descriptor 全字段（size、ABI、API 范围、id/version、interface hash、state schema、artifact hash、capabilities）、创建多实例与关闭库。
- `clevis-host/src/commands/serve.rs`：Unix socket 控制服务、启动 token（0600）、peer UID 校验、ControlEnvelope 鉴权与审计。
- `clevis-host/src/control.rs` + `control/`：snapshot/lifecycle/config/audit/call/migrate/trust/backend/grant/scope/`plugin.admit` 等控制方法、聚合授权校验、快照历史与 restore、安装/更新。
- `clevis-host/src/apply.rs`：声明式资源调和、多命名空间、dry-run、prune、Delete 与 applied_resources 持久化。
- `clevis-cli/src/main.rs` 与 `tui/`：操作型 CLI 与可交互 TUI；TUI 浮层保持既有深色分层视觉风格。
