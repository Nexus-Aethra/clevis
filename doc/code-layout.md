# Clevis 代码分层

crates 按依赖方向分为三层，避免一维平铺：

```text
crates/
  foundation/             # 稳定契约、协议与纯工具，不依赖运行时
    clevis-abi/           # C ABI v6、PluginDescriptor、HostApi/PluginApi、错误码
    clevis-rpc/           # RPC 帧、控制信封、控制面请求/响应、快照与权限类型、InterfaceCatalogEntry/Gateway* 类型与 interface_catalog
    clevis-manifest/      # .clevis DSL（plugin.clevis / bundle.clevis）解析、结构校验、bundle 解析校验、effective 路由计算、interface hash
    clevis-codegen/       # IDL IR JSON、Rust/C/C++/TypeScript/Python/Go 生成器与 SDK 校验
    clevis-trust/         # SHA-256、Ed25519 密钥/签名、permissive/strict 信任策略
    clevis-ui/            # 声明式 UI 协议 v1：文档/节点类型（含 settings surface 可选 category、list_item.depth/icon、graph 依赖图、向后兼容的 text_input 单行文本输入与 find_text_input/validate_text_input_value、image/svg/overlay/scroll 节点与 chrome 字段）、校验、快照排序、桥 API 消息；tokens.rs（语义设计 token：间距 4/8/12/16/24/32、圆角 6/10/14/18、字阶 11/12/13/14/16/20、三级 elevation、动效时长与边框/焦点宽度）、成套组件节点（icon 内置矢量图标集、icon_button、avatar、section_header、list_row、toolbar、tabs、card、code_block、tool_call_card、empty_state、spinner、composer）；media.rs（严格 base64、PNG 签名/分块/CRC32/IHDR/IDAT/IEND 校验、SVG 安全筛查、仅内联 data URI 编解码）
  runtime/                # 运行时实现、插件 SDK 与构建后端
    clevis-core/          # lib.rs（公共类型/错误）、runtime.rs（generation/路由/热重载/async/stream/事件/共享内存）
                          # loader.rs（dlopen/descriptor 校验/实例池）、host_api/（HostApi v11 回调，含 caller_id/caller_mount 与 gateway 回调）
                          # runtime/gateway.rs（受控网关目标授权与超时调用）、host_api/gateway.rs（interfaces_list/gateway_invoke/gateway_audit）
                          # events.rs、regions.rs、tasks.rs、backend.rs（能力 token 与后端矩阵）
    clevis-plugin-sdk/    # Plugin trait、HostContext、export_plugin! 宏
    clevis-build/         # BuildBackend trait、Cargo/npm/Git/Local 后端、provenance、不可变发布
  app/                    # 可执行程序与命令层
    clevis-host/          # main.rs、config.rs、adapter.rs、apply.rs、control/(history,install).rs
                          # system.rs + system/(discovery,snapshot).rs
                          # commands/(serve,demo,state_demo).rs
    clevis-cli/           # main.rs（CLI 控制面命令）与 tui/（model.rs、app.rs、ui.rs、ui/overlay.rs）
    clevis-ui-gpui/       # GPUI 渲染库（供可选 ui-renderer 插件内嵌）：control.rs（控制面客户端）、worker.rs（后台轮询）
                          # admin.rs（本地管理 UI 文档：逐级文件夹导航与紧凑面包屑/带根节点有向依赖图/动态 Inspector/多级详情页/Activity 显隐）、render.rs（UI 节点渲染、text_input 的 label/placeholder/值/焦点/caret/IME marked 展示、图缩放拖拽与聚焦高亮、CJK 字体 fallback 栈、image/svg 的 GPUI 真实解码渲染与 payload 哈希 64 项缓存/失败 fallback 占位、scroll 容器与长文本换行、三栏兼容）、components.rs（设计系统组件的 GPUI 真实绘制：内置矢量图标、图标按钮、头像/状态点、分区标题、列表行、工具栏、Tabs、Card、CodeBlock、ToolCallCard、EmptyState、Spinner、Composer 圆角壳层）、semantics.rs（语义色角色：canvas/surface-1/2/3、border-subtle/strong、accent hover/pressed/ghost、focus ring、success/warning/danger/info）、input.rs（text_input 编辑状态/光标/IME marked、单行控制字符过滤与 8 KiB 截断、EntityInputHandler/ElementInputHandler 键盘/粘贴/IME 集成）、i18n.rs（UI chrome 本地化：按 CLEVIS_UI_LANG/系统 locale 选中英文/简体中文并转换动态标签）
                          # graph.rs（有向依赖图自上而下分层布局、箭头、相邻同层直连与循环绕线）、overlay.rs（overlay 锚点几何、easing/tween、循环 motion 与 collect_overlays 收集排序）、app.rs（组合与事件、文本输入聚焦/Enter 提交/失焦 change_action 与声明值同步、overlay 根层渲染与动画推进）、model.rs（设置中心状态机/分类发现与动画转换 generation）、interaction.rs（可交互元素快照与点击队列、text_input 元素 value/change_action/editable 字段与 type_text 文本注入命令）、screenshot.rs（X11 自截屏）
                          # 设置中心壳层：左侧 Core 默认选中的动态分类边栏 + 右侧当前分类内容区，支持多 settings surface 按 category 分组、统一 220ms 打开/关闭动画并遵守 GPUI reduce_motion（CLEVIS_UI_REDUCE_MOTION）
plugins/
  example/                # 演示与测试夹具（/demo/* 命名空间）
    plugin-a/             # /demo/a 业务插件
    plugin-b/             # /demo/b 依赖插件
    storage-demo/         # /demo/storage-demo 使用 /common/storage + initial/close 生命周期示例
    gateway-client/       # /demo/gateway-client 网关 e2e 普通调用方与 typed/echo/slow/cancelled 目标
  sys/                    # 系统插件（/system/* 命名空间，plugin_dir/sys 为可信系统源目录）
    cli-control/          # /system/cli/* 控制面兼容插件
    nexusdb/              # /system/nexusdb SQL + KV 存储插件，store/{control,kv,records,schema,audit,applied,tests}.rs
  common/                 # 共享服务（/common/* 命名空间，plugin_dir/common 同样为可信系统源目录）
    storage/              # /common/storage 路径映射存储抽象，bootstrap 授权调用 /system/nexusdb/record
    registry/             # /common/registry 命名空间隔离注册表（owner 写入隔离、launch intent resolve、经 storage 持久化）
    clevis-gateway/       # /common/clevis-gateway 受控网关（discover/describe/invoke、真实调用方权限与审计、JSON↔bincode/schema）
  ui/                     # UI 插件（/ui/* 命名空间）
    ui-bridge/            # /ui/bridge UI 组合中继：发布、订阅游标、动作回调（含 text_input 的 action/change_action 与字符串 value 校验）、所有权/角色校验
    ui-demo/              # /ui/ui-demo UI 贡献者示例与 ui_action 回调（含 ui-demo.query 文本输入提交/变更与结果展示）；设置 CLEVIS_UI_DEMO_FIXTURE=media（或 1）时额外发布三栏 home surface（demo.codex.left/center/right，chrome plain）与右下桌宠 overlay（demo.pet）测试 fixture，演示内嵌 PNG/SVG 与可滚动消息
    render/
      r-gpui/             # /ui/render/r-gpui（/ui/render/* 命名空间）可选内嵌 GPUI 渲染插件（screenshot/info/elements/click/type_text/open_window 服务；open_window 复用常驻 GPUI 事件循环按 window_mode 重新开窗，不重启线程）
```

依赖方向只能从下往上：`foundation -> runtime -> app`。系统存储插件的 SQL 实现只链接在该插件 crate 内，宿主通过 `clevis_core::StateStore` 抽象与控制面 RPC 访问，不直接链接 NexusDB。

主要文件职责：

- `clevis-core/src/runtime.rs`：generation 池、挂载/逻辑双路由、provider priority、聚合子树授权与 scope 继承权限合并、系统调用方守卫、热重载/回滚/卸载、状态迁移、async task、stream、事件总线与共享 region。
- `clevis-core/src/loader.rs`：校验 descriptor 全字段（size、ABI、API 范围、id/version、interface hash、state schema、artifact hash、capabilities）、创建多实例与关闭库。
- `clevis-host/src/commands/serve.rs`：Unix socket 控制服务、启动 token（0600）、peer UID 校验、ControlEnvelope 鉴权与审计。
- `clevis-host/src/control.rs` + `control/`：snapshot/lifecycle/config/audit/call/migrate/trust/backend/grant/scope/`plugin.admit` 等控制方法、聚合授权校验、快照历史与 restore、安装/更新。
- `clevis-host/src/apply.rs`：声明式资源调和、多命名空间、dry-run、prune、Delete 与 applied_resources 持久化。
- `clevis-cli/src/main.rs` 与 `tui/`：操作型 CLI 与可交互 TUI；TUI 浮层保持既有深色分层视觉风格。
- `plugins/ui/ui-bridge` 与 `clevis-ui`：UI 组合协议与中继（协议 v1 新增向后兼容的 `text_input` 单行文本输入节点，支持提交 `action`、可选失焦 `change_action` 与静态 payload，桥校验声明动作与字符串 value；settings surface 支持可选 `category`，缺省归入 `core`，settings 挂载冲突按分类隔离；另含向后兼容的 `image`/`svg` 内联 data URI 媒体节点、`overlay` 窗口根层悬浮层、`scroll` 滚动容器与 `UiContribution.chrome`，`media.rs` 负责严格 base64、PNG 分块/CRC32/IHDR/IDAT/IEND 校验、SVG 安全筛查与内联 data URI 限制，单媒体解码 ≤ 96 KiB、文档序列化总字节 ≤ 256 KiB）；`clevis-ui-gpui` 提供渲染库（设置中心默认 Core 分类边栏与内容区、统一打开/关闭壳层动画、`admin.rs` 按插件路径逐级进入/返回的文件夹导航与面包屑、由快照 imports/provides 实时生成且以 Clevis Host 为根的有向依赖图、点击插件后展示的 Overview/Services/Access/Interfaces/History 多级页签与接口详情，`render.rs` 渲染 text_input 并集成 `EntityInputHandler`/`ElementInputHandler` 支持键盘、粘贴与 CJK IME，并真实解码渲染 `image`/`svg`（按 payload 哈希缓存上限 64 项、支持 object_fit/可选宽高/alt 与失败 fallback 占位）、实现 `scroll` 容器与三栏兼容，`overlay.rs` 负责 anchor 几何、easing/tween、motion 与 `collect_overlays` 收集排序并由窗口根层渲染裁剪，`graph.rs` 自上而下分层布局、箭头与循环依赖绕线，`interaction.rs` 收集排序可交互元素（含 graph_node、text_input、带 action 的 image/svg/overlay 与分类项）并处理稳定 ID 点击与 type_text 文本注入），由可选插件 `plugins/ui/render/r-gpui` 内嵌到宿主，消费同一协议渲染本地管理面板与远端插件 surface，并通过 `/ui/render/r-gpui` 暴露自截屏（screenshot）、信息（info）、可交互元素（elements）、点击（click）与文本输入（type_text）接口。
- `clevis-core/src/host_api/caller.rs`：HostApi v7/v8 `caller_id` 调用方身份作用域（同步/异步/流式与嵌套调用栈）与 `caller_mount` 调用方生效挂载路径。
- `clevis-core/src/runtime/retire.rs`：卸载/重载/回滚退役流程；活跃调用排空后在独立线程向 `/common/close/<plugin_id>::close` 发送优雅关闭信号并受 `drain_timeout_ms` 限制，超时保留 `resident_retired`；`lifecycle.rs` 负责 reload 的同步 close→initial 交接门与候选失败回滚。
- `plugins/common/storage` 与 `doc/common-storage.md`：`/common` 共享命名空间、path→namespace 无碰撞映射、`initial`/`close` 生命周期接口与 storage-demo 示例。
- `clevis-core/src/runtime/gateway.rs` 与 `host_api/gateway.rs`：受控网关 `/common/clevis-gateway` 的宿主侧实现——真实调用方 grant 与 manifest import 校验、目标 `runtime.allows`（含 `/system/**` 系统边界）、禁止调用自身、独立线程超时调用与真实 caller 身份作用域；HostApi v11 的 `interfaces_list` / `gateway_invoke` / `gateway_audit` 回调及强制 actor 审计。
- `plugins/common/clevis-gateway` 与 `plugins/example/gateway-client`：受控网关插件（`discover`/`describe`/`invoke`、JSON↔bincode/schema、审计）与普通 e2e 调用方/echo 目标，契约见 `doc/clevis-gateway.md`。
