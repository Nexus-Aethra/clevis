# Clevis 代码分层

crates 按依赖方向分为三层，避免一维平铺：

```text
crates/
  foundation/          # 稳定契约与接口定义，不依赖运行时
    clevis-abi/        # C ABI、错误码、HostApi/PluginApi
    clevis-rpc/        # RPC 帧、权限表、ControlSnapshot 等共享协议类型
    clevis-manifest/   # .clevis DSL 解析与校验
    clevis-codegen/    # Rust 绑定生成
  runtime/             # 运行时实现与插件 SDK
    clevis-core/       # lib.rs（公共类型）、runtime.rs（generation/路由/热重载）、loader.rs（dlopen/FFI/宿主回调）
    clevis-plugin-sdk/ # 插件导出宏、HostContext
  app/                 # 可执行程序与命令层
    clevis-host/       # main.rs、config.rs、adapter.rs、apply.rs、system/、commands/
    clevis-cli/        # CLI 命令与 TUI
plugins/
  cli-control/
  plugin-a/
  plugin-b/
  system/nexusdb/      # SQL + KV 存储插件，内部按 store/{kv,records,control,schema}.rs 拆分
```

依赖方向只能从下往上：`foundation -> runtime -> app`，插件依赖 `foundation` 与 `runtime`，宿主不依赖具体存储实现。新增大文件应优先拆成职责单一的子模块，而不是继续堆叠到单文件。
