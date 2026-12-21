# Clevis TUI 设计

- 日期：2026-12-18
- 定位：CLI 的人类交互前端，不进入 clevis-host server
- 激活方式：clevis tui attach --socket PATH（首版实现）
- 规划方式：clevis run --tui（后续启动宿主子进程时实现）

## 首版实现状态（2026-12-18）

- TUI 位于 `clevis-cli`，依赖 ratatui/crossterm；`clevis-host` 保持 headless。
- 数据通过 `/system/cli/snapshot` RPC 获取，由 `cli-control` 组合 RuntimeStatus、插件清单和 PermissionStore。
- 插件节点路径优先取 `.clevis` 的 `mount` 声明；旧清单没有 `mount` 时回退到 service path 的最长公共前缀。单接口插件直接挂方法；多接口插件先挂接口节点，再挂方法。
- tree/list 共享稳定节点键、选择、搜索和详情模型；Tab 切换模式。
- tree 使用焦点预览视图：围绕光标显示当前同级层，并在焦点节点下展开两层后代（子层与孙层）；叶节点回退显示父级同级层 + 当前同级层。面包屑显示当前路径，底部显示层级摘要。
- 视觉采用 k9s 式资源工作台：深色分层背景、细实线分隔、NODE/GEN/STATE/ACTIVE 表格和两空格缩进；选中行为深蓝底 + 左侧蓝色标记，不使用高饱和反色条；不绘制树形连接符、圆角或虚线面板。
- 节点颜色：目录蓝、插件青、接口紫、方法绿；状态色区分 accepting、draining、retired 等；详情面板分区标题带细横线。
- TUI 启动时会移除 `NO_COLOR` 并强制颜色输出；普通 CLI 命令和 server 不受影响。
- Enter 打开完整详情/授权面板；`/` 搜索；`r` 手动刷新；自动刷新间隔 500ms。
- 首版为只读控制台，reload、rollback、revoke 等危险操作尚未接入。

## 1. 核心模型

TUI 以路径为主导航键。每个插件对应一个挂载路径节点，接口和方法挂在插件节点下。

数据来自：

- MountTable：路径组和挂载授权。
- RegistrySnapshot：接口路径到 provider generation 的路由。
- PermissionStore：插件声明的权限和实际授权。
- Runtime event buffer：reload、drain、retire、permission 等事件。

tree 和 list 是同一份快照的两种投影，共享选择、详情和操作模型。

## 2. 路径树示例

    /
    ├── system/
    │   └── cli-control/          ◆ cli-control [g1 accepting]
    │       ├── grant/            ◇ /system/cli/grant
    │       │   └── grant
    │       ├── reload/           ◇ /system/cli/reload
    │       │   └── reload
    │       ├── status/           ◇ /system/cli/status
    │       │   └── status
    │       └── snapshot/         ◇ /system/cli/snapshot
    │           └── snapshot
    └── demo/
        ├── a/                    ◆ plugin-a [g4 accepting]
        │   ├── ping
        │   ├── call_b
        │   └── slow_ping
        └── b/                    ◆ plugin-b [g2 accepting]
            ├── ping
            └── call_a

节点类型：

- 目录节点：/、/system、/demo。
- 插件节点：/system/cli-control、/demo/a。
- 接口节点：插件提供的 RPC 接口。
- 方法节点：具体 RPC 方法。

## 3. Tree 模式

Tree 模式用于浏览路径层级和插件归属。左侧不渲染完整树，而是围绕光标显示当前层与相邻层预览：焦点节点存在子节点时，显示同级层并在其下展开两层后代（子层、孙层）；焦点为叶节点时，显示父级同级层和当前同级层。被省略的祖先通过标题中的面包屑保留。层级只通过两空格缩进表达，不绘制连接线。搜索时改为扁平匹配列表。

显示信息：

- 路径。
- 节点类型。
- 当前 generation。
- 状态：accepting、draining、retired、unloaded、resident_retired。
- active_calls。
- 权限锁定图标。
- reload/retire 事件标记。

操作：

- ↑↓：在当前聚焦视图的可见节点间移动。
- ←：进入父节点所在层。
- →：进入第一个子节点所在层。
- Enter：打开详情面板。
- Tab：切换 tree/list。
- /：搜索路径。
- r：手动刷新快照。
- R/p/g：reload、rollback、generation 历史为后续规划。
- q：退出。

## 4. List 模式

List 模式用于快速扫描和过滤大量插件/接口。

列：

    PATH    TYPE    GENERATION    STATE    ACTIVE    PERMISSIONS

示例：

    /demo/a  plugin  4             accepting 0         fs.read
    /demo/b  plugin  2             accepting 0         net.http

List 模式支持：

- 按路径前缀过滤。
- 按插件 ID 搜索。
- 按状态过滤。
- 按权限过滤。
- 按 active_calls 排序。
- 快速定位到当前 reload 的插件。

## 5. 详情面板

### 插件详情

- plugin id。
- 挂载路径。
- artifact 路径和 hash。
- 当前 generation。
- 历史 generation。
- 提供的接口和方法。
- imports 接口依赖。
- 声明的权限。
- 实际授权。
- active calls。
- 最近事件。

### 方法详情

- 完整路径。
- 方法名。
- 输入类型。
- 输出类型。
- 调用原语：sync、async、stream、subscribe、mmap。
- provider generation。
- 所需权限。
- 最近调用次数和延迟。
- 最近错误。

### 权限详情

权限分为三层展示：

    requested  -> 插件声明
    granted    -> 运营者授权
    effective   -> 当前 backend 实际执行

NativeBackend 明确标注：完全信任，无逐操作限制。
ProcessBackend/WasmBackend 展示 backend 强制的能力。

## 6. 状态保持

- 路径是稳定选择键，generation 变化不丢失焦点层级。
- reload 后自动刷新 snapshot。
- 如果选中路径消失，跳到父节点并显示提示。
- tree 焦点路径和层级摘要在当前会话内保持。
- list 过滤条件在模式切换时保持。

## 7. 操作确认

危险操作必须二次确认：

- reload。
- rollback。
- revoke permission。
- force retire。
- stop host。

TUI 不直接修改核心状态，所有操作通过 CLI RPC 发送给 cli-control 插件。

## 8. 刷新策略

- 状态 snapshot 每 500ms 拉取一次。
- 事件增量读取。
- 日志使用固定容量 ring buffer。
- 界面刷新不阻塞 server RPC。
- 长时间无变化时降低刷新频率。

## 9. 启动与退出

    clevis run --tui

流程：

1. CLI 启动 clevis-host 子进程。
2. 等待 control socket 就绪。
3. 初始化 ratatui/crossterm。
4. 加载 MountTable、RegistrySnapshot 和权限。
5. 进入事件循环。
6. 退出时恢复终端。

退出时可选：

- 只断开 TUI，server 继续运行。
- 停止 server 子进程。

## 10. 后续扩展

- clevis tui attach：附着到已有 server。
- 远程 socket/SSH 连接。
- RPC 调用追踪。
- 插件日志流。
- 配置编辑。
- 多主机切换。
