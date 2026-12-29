# Clevis TUI 设计

- 日期：2026-12-21（初版 2026-12-18，本轮扩展为可操作控制台）
- 定位：CLI 的人类交互前端，不进入 `clevis-host` server
- 启动方式：`clevis tui attach --socket PATH`
- 规划方式：`clevis tui` / `clevis run --tui` 后续启动宿主子进程时补齐

## 当前实现状态

- TUI 位于 `clevis-cli`，依赖 ratatui/crossterm；`clevis-host` 只提供 Kernel 控制服务。
- 数据通过认证控制 socket 的 `/system/host/control` 方法 `snapshot.current` 获取；兼容旧 `/system/cli/snapshot`。自动读取 `<socket>.token`，也可用 `--token`/`--token-file`/`CLEVIS_CONTROL_TOKEN`。
- 插件节点路径优先取快照中的 effective `mount`；旧清单没有挂载信息时回退到 service path 最长公共前缀。单接口插件直接挂方法；多接口插件先挂接口节点再挂方法。
- tree/list 共享稳定节点键、选择、搜索和详情模型；Tab 切换模式。
- tree 使用焦点预览视图：围绕光标显示当前同级层，并在焦点节点下展开两层后代（子层与孙层）；焦点为叶节点时回退显示父级同级层与当前同级层。面包屑显示当前路径，底部显示层级摘要。
- 视觉采用 k9s 风格资源工作台：深色分层背景、细实线分隔、NODE/GEN/STATE/ACTIVE 表格和两空格缩进；选中行为深蓝底 + 左侧蓝标记，不使用高饱和反色条；不绘制树形连接符、圆角或虚线面板。
- 节点颜色：目录蓝、插件青、接口紫、方法绿；状态色区分 accepting、draining、retired、resident_retired、unloaded；详情分区标题带细横线。
- 启动时移除 `NO_COLOR` 并强制颜色输出；普通 CLI 与 server 不受影响。自动刷新 500ms，`r` 手动刷新。
- 可操作：`:` 打开命令面板，支持 reload/rollback/unload/disable/enable/grant/revoke/scope/admit/config/audit/history/apply/restore；危险操作进入确认层，`y/Enter` 执行、`n/Esc/q` 取消。
- 聚合节点（Directory）详情展示 trust 域、scope policy（`required_trust`、`default_grants`）与覆盖该子树的有效授权（`caller → grant`）；`grant/revoke` 省略路径时作用于选中节点，支持在聚合节点直接授权；插件详情区分 direct / inherited / effective 授权。
- 浮层（Overlay）：帮助、审计列表、generation 历史、插件配置查看、命令确认；`?` 帮助，`a` 审计，`H` 历史，`c` 配置。
- 保持原键盘导航、搜索（`/`）、详情（Enter/`p`）与滚动（j/k/PageUp/PageDown）行为。

## 1. 核心模型

TUI 以路径为主导航键。每个插件对应一个挂载路径节点，接口和方法挂在插件节点下。

数据来自：

- `ControlSnapshot`：挂载后的路径、插件元数据、generation、权限与运行时状态；
- RegistrySnapshot：effective 路由到 provider generation 的映射；
- PermissionStore：声明/实际授权与内部 bootstrap 权限快照；
- Runtime 事件与审计记录：reload、drain、retire、权限变更等。

tree 和 list 是同一份快照的两种投影，共享选择、详情和操作模型。

## 2. 路径树示例

```text
/
  system/
    cli-control/          ◆ cli-control [g1 accepting]
      grant/              ◇ /system/cli/grant
        grant
      reload/             ◇ /system/cli/reload
        reload
      status/             ◇ /system/cli/status
        status
      snapshot/           ◇ /system/cli/snapshot
        snapshot
  team/
    alpha/
      a/                  ◆ plugin-a [g4 accepting]
        ping
        call_b
        slow_ping
  demo/
    b/                    ◆ plugin-b [g2 accepting]
      ping
      call_a
```

节点类型：目录、插件、接口、方法。实际显示的挂载路径由 apply/mount 决定，可位于任意非 `/system` 挂载点。

## 3. 按键与命令

导航：

- `↑↓` / `j k`：在当前聚焦视图的可见节点间移动；
- `←` / `h`：进入父节点所在层；`→` / `l`：进入第一个子节点所在层；
- `Home/End` 或 `g/G`：跳到首/尾；
- `Tab`：切换 tree/list；
- `/`：搜索路径（tree 搜索时改为扁平匹配列表，从 tree 模式直接按 `/`）；
- `Enter` / `p`：打开详情；`Esc`：返回/关闭；
- `r`：手动刷新；`q`：退出。

快捷操作：

- `:`：命令面板（底部输入）：`reload [id|--all]`、`rollback [id]`、`unload [id]`、`disable [id]`、`enable [id]`、`grant <caller> [path]`、`revoke <caller> [path]`、`scope [path] [default-grant ...]`、`admit <id> /system/<path>`、`config [id]`、`audit [limit]`、`history`、`apply <yaml-file>`、`restore <seq>`、`help`、`quit`；
- `R`：reload 选中插件；`B`：rollback；`U`：unload；`D`：disable；`E`：enable；
- `a`：审计浮层（默认 100 条）；`H`：选中插件 generation 历史；`c`：查看选中插件配置；`?`：帮助浮层。

危险操作（rollback、unload、disable、restore、admit、命令面板触发的同类动作）统一进入确认层，`y/Y/Enter` 确认，`n/N/Esc/q` 取消。

## 4. List 模式

列为 `PATH / TYPE / GENERATION / STATE / ACTIVE / PERMISSIONS`，支持搜索过滤、按路径前缀或插件名匹配、按 active_calls 与状态观察；过滤和焦点在模式切换时保持。

## 5. 详情面板

### 聚合节点详情

路径、子节点数、trust 域（system/ordinary）、scope policy（`required_trust`、`default_grants`）以及覆盖该节点子树的调用方授权（来自快照中的 `effective_grants`，按段边界判断）。

### 插件详情

plugin id、effective 挂载路径、`trust_class`、artifact 路径与 hash、当前 generation、历史 generation、提供的接口与方法、imports 依赖、显式 `grants`、继承 `inherited_grants`、`effective_grants`、active calls、任务/流数量、最近事件与状态迁移信息。

### 方法详情

完整路径、方法名、输入/输出类型、调用原语（sync、rpc_async、stream、subscribe、mmap）、provider generation、所需权限、最近错误。

### 权限详情

```text
requested  -> 插件声明
granted    -> 运营者直接授权（grants）
inherited  -> 聚合 scope policy 默认继承（inherited_grants）
effective  -> 直接 + 继承合并（effective_grants）
```

NativeBackend 标注为可信原生执行；Process/Wasm 展示 capability 策略与“隔离运行时未接入”的边界。

## 6. 状态保持与刷新

- 路径是稳定选择键，generation 变化不丢失焦点层级；reload 后自动刷新快照；选中路径消失时回退并提示。
- tree 焦点路径、层级摘要与 list 过滤在当前会话内保持。
- snapshot 每 500ms 拉取；命令执行后立即刷新；界面渲染不阻塞控制 RPC。
- 操作均通过认证控制 socket 发往宿主（`/system/host/control` 或 `/system/host/apply`），TUI 不直接修改核心状态。

## 7. 启动与退出

```bash
clevis tui attach --socket PATH [--token-file PATH]
```

1. 解析 socket/token；2. 初始化 ratatui/crossterm；3. 拉取快照；4. 进入事件循环；5. 退出恢复终端。

## 8. 后续扩展

- 由 CLI 启动/托管宿主子进程（`clevis run --tui`）；
- 远程 socket/SSH、多主机切换；
- RPC 调用追踪、日志流与事件实时增量；
- 在 TUI 内直接编辑插件配置并提交（当前为查看 + CLI `config set`）；
- 更细粒度的任务/stream/region 监控视图。
