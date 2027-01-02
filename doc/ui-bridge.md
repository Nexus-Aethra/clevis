# Clevis UI 组合协议与 ui-bridge

Clevis 的 UI 扩展采用“声明式文档 + 中继桥 + 可替换渲染端”的结构：

- **贡献者插件**把界面写成与渲染技术无关的声明式 UI 文档，发布到 `ui-bridge`；
- **`ui-bridge` 插件**（挂载在 `/ui/bridge`）只负责校验、按所有者隔离存储、维护快照版本、把动作转发回所属插件；
- **渲染端**（首版为可选的 Rust GPUI 插件 `ui-renderer`，以 cdylib 形式内嵌在宿主进程中）订阅桥快照，自行决定视觉样式与像素布局，并把用户交互发回桥。

协议不传 HTML/CSS/JavaScript，也不在渲染端执行贡献者提供的代码；因此同一套文档可以同时面向 GPUI、Web、Go 等不同渲染端。

## 1. 角色、命名空间与权限

```text
contributor plugins                    renderer (GPUI / web / Go ...)
   /ui/<plugin_id>                         authenticated control socket
        │  publish / remove                       │  sync / action
        └──────────────► /ui/bridge ◄────────────┘
                            │  ui_action
                            ▼
                    /ui/<owner> (ui_action method)
```

- **桥接口**：`ui-bridge` 提供 `/ui/bridge`，方法 `publish`、`check`、`remove`、`sync`、`action`，payload 为 JSON。
- **贡献者约定**：贡献者挂载在 `/ui/<plugin_id>`，并在该挂载点提供 `/ui/<plugin_id>` 接口（至少包含 `ui_action(bytes) -> bytes`）。它还必须在清单中 import `/ui/bridge`。例如：

  ```text
  plugin ui-demo 0.1.0
  description Demo plugin contributing a declarative surface
  mount /ui/ui-demo
  import /ui/bridge 1 { description UI bridge; rpc publish(bytes) -> bytes; rpc remove(bytes) -> bytes }
  provide /ui/ui-demo 1 { description ...; rpc ping(bytes) -> bytes; rpc ui_action(bytes) -> bytes }
  ```

- **授权**：普通插件仍需显式授权，遵循现有路径段边界权限模型：
  - 每个贡献者需要 `clevis grant <contributor> /ui/bridge`；
  - `ui-bridge` 需要 `clevis grant ui-bridge /ui` 才能调用贡献者回调（`/ui/<owner>`）；
  - 渲染端使用已认证控制 socket 的 `cli` 身份，宿主 bootstrap 已内置 `cli -> /ui/bridge` 授权（不落 SQL `grants`）。
- **为什么是 `/ui/<plugin_id>`**：runtime 要求普通插件的所有 provide 服务落在自身挂载点内；桥的清单 import `/ui` 按段边界覆盖全部贡献者，权限也只需一次授予 `/ui`，同时避免把回调放到任意全局路径。
- **所有者由调用方身份决定，不由文档字段决定**：`clevis-abi` HostApi v7 新增 `caller_id` 回调，SDK 暴露 `HostContext::caller_id()`。runtime 在同步、异步、流式调用入口压入调用方身份（嵌套调用维护栈），因此 `ui-bridge` 能可靠知道每次 `publish/remove` 的真实调用方；UI 文档中不允许出现 `owner` 字段（反序列化会拒绝未知字段）。创建插件期间的调用回退为插件自身 ID。
- **角色隔离**：`ui-bridge` 拒绝渲染端身份（`cli` / `host` / `cli-control`）调用 `publish/remove/check`，拒绝普通插件身份调用 `sync/action`，并拒绝 `ui-bridge` 向自己发布 surface。
- **挂载冲突检测**：同一个 `window + slot + order` 只能由一个 surface 占用；对 `window: "settings"`，挂载身份还包含 `category`（缺省为 `core`），因此不同设置分类可以复用同一 `slot + order`，同分类内仍冲突。`check` 接受 `MountCheckRequest {contribution}`，返回 `{owner,surface_id,ok,conflict?}`；`publish` 与 action callback 更新遇到冲突时返回 `MOUNT_CONFLICT`，不会覆盖已有 surface。同一 owner/surface 的更新会排除自身，不视为冲突。

## 2. 协议 v1（`crates/foundation/clevis-ui`）

协议是纯 JSON，对应 Rust 类型由 `clevis-ui` crate 提供。所有文档/请求/响应都拒绝未知字段，便于尽早发现拼写与越权字段。

### 2.1 Surface 文档

```json
{
  "protocol": 1,
  "surface_id": "demo.panel",
  "title": "UI Demo",
  "window": "main",
  "slot": "right",
  "order": 10,
  "root": {
    "type": "panel",
    "id": "ui-demo.root",
    "title": "UI Demo",
    "tone": "neutral",
    "grow": true,
    "children": [
      {
        "type": "column",
        "id": "ui-demo.body",
        "gap": 2,
        "children": [
          { "type": "text", "id": "ui-demo.hint", "text": "Hello from a plugin", "style": "muted" },
          {
            "type": "row",
            "id": "ui-demo.actions",
            "gap": 2,
            "children": [
              { "type": "button", "id": "ui-demo.increment", "label": "Increment", "action": "increment", "tone": "info" }
            ]
          }
        ]
      }
    ]
  }
}
```

- `protocol`：必须为 `1`；
- `surface_id`：贡献者命名空间内的稳定 ID（同一 `owner + surface_id` 覆盖旧文档）；
- `window`：默认 `main`；GPUI 设置页打开时接收 `settings`，主页接收 `home`（兼容旧 `main`），桥本身转发所有窗口；
- `category`：可选设置分类标识（1..64 字节，字符集同其它标识符），仅在 `window: "settings"` 时参与分类展示；省略时默认归入 `core` 并保持线格式省略（旧 surface 无需改动）；例如 `"window": "settings", "category": "tools"`；单层分类，无自定义显示名/图标/排序元数据；
- `slot`：`top | left | center | right | bottom`（默认 `center`）；
- `order`：同 slot 内的排序权重（升序，随后按 owner、surface_id 稳定排序）；
- `chrome`：可选远端表面归属条样式 `default | plain`（默认 `default`）；`plain` 时渲染端不再绘制该远端表面的 `REMOTE` 归属条；省略时按 `default` 处理并保持线格式不变；
- `root`：节点树。节点 `id` 在单份文档内唯一。

节点类型（`type`）：

| type | 字段 | 说明 |
| --- | --- | --- |
| `panel` | `id, title?, tone?, grow?, children[]` | 无边框容器，以微弱背景层级与留白分组，可带轻量标题与语义 tone；`grow: true` 在纵向布局中撑满剩余空间 |
| `row` / `column` | `id, gap?, children[]` | 弹性横向/纵向布局；`gap` 为 0..=12 的间距单位（渲染端 1 单位 = 4px，默认 0） |
| `grid` | `id, columns?, children[]` | 等宽网格；`columns` 为 1..=4，默认 2；子节点按行优先排列 |
| `text` | `id, text, style?` | `style`: `body`（默认）/`muted`/`strong`/`small`/`mono`/`heading`/`label`；`label` 为小号大写分节标签 |
| `badge` | `id, text, tone?` | 小标签，`tone`: `neutral`/`info`/`success`/`warning`/`danger` |
| `key_value` | `id, label, value, tone?` | 键值行；渲染端通常以上下结构展示 label 与 value |
| `button` | `id, label, action, payload?, tone?, selected?, disabled?, compact?` | 交互按钮，`action` 为稳定的动作名；`compact: true` 使用更紧凑的工具栏/面包屑样式（默认 false） |
| `select` | `id, label, detail?, action, payload?, selected?, disabled?, max_width?` | 下拉/菜单触发器：主标签自动省略，`detail` 为可选次级标签（存在时非空、≤ 80 bytes，如 reasoning effort），渲染端自绘 chevron；`max_width` 为 40..=1024 的最大宽度（默认 280px）；点击派发 `action`；在 `elements` 中以 `button` 类型暴露 |
| `text_input` | `id, label?, placeholder?, value?, action, change_action?, payload?, disabled?, autofocus?, live_change?` | 单行文本输入框：`action`（必需，Enter 提交动作），可选 `change_action`（失焦/切换焦点且文本变化时提交）；`label` ≤ 160 bytes、`placeholder` ≤ 240 bytes（存在时非空）；`value` 为声明/初始文本，单行且 ≤ 8 KiB、禁止控制字符（含换行/tab/NUL）；`payload` 为 ≤ 16 KiB 静态 JSON；`disabled` 默认 false；`autofocus` 默认 false（可选，`true` 时渲染端在该输入出现于当前可见窗口且未聚焦时自动聚焦）；`live_change` 默认 false，为 `true` 时必须同时声明 `change_action`（渲染端每次文本编辑即派发该动作，缺失时校验失败）；可选字段为 `None`/`false` 时序列化省略 |
| `list_item` | `id, title, subtitle?, badge?, badge_tone?, icon?, action, payload?, selected?, disabled?, depth?` | 列表/导航行：标题、可选副标题与尾部 badge；`icon` 为可选语义图标 `folder` / `folder_open`（用于文件夹式树行）；`depth` 为可选 0..=8 嵌套层级提示（用于树形缩进）；点击触发 `action` |
| `graph` | `id, nodes[], edges[]` | 渲染端自动布局的有向依赖图；每个节点含 `id,label,subtitle?,badge?,badge_tone?,action,payload?,selected?,disabled?`，每条边含 `from,to,label?`（`from` 依赖 / 导入 `to`，渲染端以箭头指向 `to`）；不携带像素坐标或颜色，根节点由节点与边组合表达（本地管理图以 Clevis Host 为根） |
| `divider` | `id` | 分隔线 |
| `spacer` | `id, size?, grow?` | 固定间距（1..=12 单位）或 `grow: true` 弹性占位 |
| `image` | `id, src, alt?, fit?, width?, height?, action?, payload?` | 内联 PNG 图片：`src` 必须是 `data:image/png;base64,...` data URI；`fit`: `contain`（默认）/`cover`/`fill`；`width`/`height` 为可选 1..=2048 显示尺寸；`alt` 为可选无障碍标签（提供时非空、≤ 240 bytes）；带 `action` 时可点击并进入 `elements`/`click` |
| `svg` | `id, src, alt?, fit?, width?, height?, action?, payload?` | 内联 SVG 图片：`src` 必须是 `data:image/svg+xml;base64,...` data URI；其余字段与语义同 `image` |
| `overlay` | `id, x?, y?, width, height, anchor?, z?, scale?, opacity?, action?, payload?, animation?, motion?, children[]` | 渲染在 Clevis 主窗口根层的绝对定位悬浮层（不是操作系统级窗口）；`x`/`y` 为相对锚定边的内缩量（可为负）；`width`/`height` 1..=2048；`anchor`: `top_left`/`top_center`/`top_right`/`center_left`/`center`/`center_right`/`bottom_left`/`bottom_center`/`bottom_right`（默认 `top_left`）；`z` 升序叠放；`scale`（0.1..=4.0）与 `opacity`（0..=1）；`animation`（`duration_ms` 默认 240、`easing`: `ease_out`/`linear`/`ease_in`/`ease_in_out`）用于 overlay 首次出现（淡入 + 0.96→1.0 轻微缩放）、消失（淡出 + 收缩，退出期间不可交互）以及位置/尺寸/透明度变化时的 tween；`follow` overlay 无入场动画，`reduce_motion` 或 `duration_ms: 0` 时立即呈现终态；`backdrop` 为可选 modal 遮罩（见 §7）；`motion`（`dx`, `dy`, `scale_delta?`, `duration_ms`, `easing`）提供循环漂浮/缩放；禁止 `overlay` 嵌套 `overlay`；`children` 可承载 `image`/`svg`/`button` 等节点 |
| `scroll` | `id, axis?, grow?, children[]` | 可独立滚动的容器；`axis`: `vertical`（默认）/`horizontal`/`both`；`grow: true` 在纵向布局中撑满剩余空间；用于让中间消息列滚动而底部输入固定 |

样式只使用语义 token（tone/text style），不携带颜色、像素坐标或脚本（`overlay` 的锚定位置/尺寸/缩放/透明度与媒体内联字节除外）。协议 v1 新增向后兼容的 `text_input` 节点：旧文档与旧节点无需改动、线格式保持不变；旧版桥/渲染端因 `deny_unknown_fields` 不识别新 `type`，使用 `text_input` 的文档需先升级桥与渲染端。`UiNode::find_action` 对 `text_input` 返回提交 `action` 与静态 `payload`；需要同时读取 `change_action` 与声明 `value` 时使用 `UiNode::find_text_input`。`image` / `svg` / `overlay` / `scroll` 节点与 `UiContribution.chrome` 字段同属协议 v1 的可选向后兼容扩展：`UI_PROTOCOL_VERSION` 仍为 1，未变更 HostApi 版本、`/ui/bridge` 方法与请求结构，也未新增第三方依赖（base64/PNG/SVG 校验为手写实现）；旧文档线格式与行为不变，旧 surface 无需改动；旧版桥/渲染端因 `deny_unknown_fields` 不识别新 `type`/字段，使用 `image`/`svg`/`overlay`/`scroll`/`chrome` 的文档必须先升级 `ui-bridge` 与 `r-gpui`，不使用新节点的旧文档可继续在旧版本工作。

### 2.2 校验与限制

- 文档请求 payload ≤ `MAX_RENDERER_REQUEST_BYTES`（384 KiB），单文档 ≤ `MAX_CONTRIBUTION_BYTES`（256 KiB，校验贡献文档序列化后的总字节）；
- 节点数 ≤ 1024，嵌套深度 ≤ 24，总文本 ≤ 64 KiB，单个文本/按钮/标题长度受限，控制字符（除 text 中的换行/制表）被拒绝；
- 媒体（`image` / `svg`）限制：只接受内联 data URI（PNG 必须为 `data:image/png;base64,...`，SVG 必须为 `data:image/svg+xml;base64,...`）；拒绝 http/https、file 路径、任意本地路径、相对路径，以及其他 mime、带参数或非 base64 形式；单个媒体解码后 ≤ `MAX_MEDIA_BYTES`（96 KiB），data URI ≤ 该值 4/3 + 64 字节（`MAX_MEDIA_DATA_URI_BYTES`）；base64 采用严格手写校验；
- PNG 校验：签名、分块边界、CRC32、IHDR 必须 13 字节、IDAT 与 IEND 必需、IEND 后不得有尾随数据；宽高 1..=4096（`MAX_MEDIA_DIMENSION`）且像素数 ≤ 16M（`MAX_MEDIA_PIXELS`）；SVG 校验：必须为 UTF-8、以 `<svg` 或 `<?xml` 开头并含 `<svg` 根，拒绝 `<script`、事件属性 `on*=`、`javascript:`/`vbscript:`、`<!DOCTYPE`/`<!ENTITY`、`foreignObject`/`iframe`/`object`/`embed`/`image`、`@import`、`expression(`、外部 `href`（只允许 `#fragment`），`url()` 仅允许 `#fragment`，正文不得出现 `data:`；
- `overlay` 限制：`width`/`height` 1..=2048，`x`/`y` ±10000，`z` ±1000，`scale` 0.1..=4.0，`opacity` 0..=1；`animation.duration_ms` 与 `motion.duration_ms` 1..=10000；`motion.dx`/`dy` ±512、`scale_delta` ±0.5；禁止 `overlay` 嵌套 `overlay`；`image`/`svg`/`overlay` 的可选 `action` 遵循同一动作标识符规则、`payload` 遵循同一静态 JSON 限制；协议不执行贡献者代码；
- `list_item` 限制：`title` ≤ 120 bytes、`subtitle` ≤ 160 bytes、`badge` ≤ 32 bytes、`depth` 必须为 0..=8；`icon` 仅接受 `folder` / `folder_open`；`grid.columns` 必须为 1..=4；`row/column.gap` 必须为 0..=12；`spacer.size` 必须为 1..=12；
- `graph` 限制：`nodes` ≤ 64、`edges` ≤ 128；graph 节点 ID 在整份文档内唯一，`label` 必填且 ≤ 120 bytes，`subtitle` ≤ 160 bytes、`badge` ≤ 32 bytes、`action` 合法；`edges` 的 `from/to` 必须引用已存在节点且禁止自环，`label` ≤ 120 bytes；
- `text_input` 限制：`id` 与 `action` 必需，`action` 与可选 `change_action` 必须是合法动作标识符；`label` ≤ 160 bytes、`placeholder` ≤ 240 bytes（提供时不得为空）；`value` ≤ `MAX_INPUT_VALUE_BYTES`（8 KiB）且必须是单行文本，禁止控制字符（含换行、制表、NUL）；`payload` JSON ≤ 16 KiB；`autofocus` 为可选布尔（默认 false，旧文档省略时保持原行为）；`live_change` 为可选布尔（默认 false），为 `true` 时必须提供合法的 `change_action`，否则校验失败（渲染端在缺少 `change_action` 时会静默不派发，故在协议入口拒绝该组合）；`validate_text_input_value` 公开同一校验供桥与插件复用；
- 按钮、`text_input` 与 `list_item` 的 `payload` JSON ≤ 16 KiB；动作名与 node/surface/owner/window/category 使用受限字符集（字母数字与 `._-`）；`category` 若提供必须为 1..64 字节合法标识符；
- 最多保存 `MAX_SURFACES = 128` 个 surface；重复 `(owner, surface_id)` 为更新；
- 未知 type/字段、重复节点 id 或重复 tab id（tab id 与节点 id 共用整份文档的全局元素 ID 命名空间：跨 `tabs` 容器重名、tab 与节点重名均拒绝）、`text_input.live_change=true` 缺少 `change_action`、`empty_state` 的 `action` 与 `action_label` 不成对（只给其中一个均拒绝）、非法动作名都会导致 `BAD_REQUEST`。

### 2.3 组合与渲染规则

- 桥按 `window, settings category（默认 core）, slot rank, order, owner, surface_id` 规范化排序后返回快照；渲染端可以再次按 slot 分组，但不得改变同 slot 内的确定性顺序；
- 同一窗口中多个贡献者按 slot 组合。GPUI 首版的布局规则：
  - `top` / `bottom`：全宽条带，多个 surface 纵向堆叠；
  - 中间行：`left`（272px 可滚动侧栏）、`center`（自适应主区域）、`right`（340px 可滚动侧栏），三栏之间 12px 间距、窗口外缘 16px padding；
  - 每个 slot 内按 `order` 纵向堆叠；`panel.grow` 在所在列中撑满剩余高度，配合 `spacer.grow` 可把脚注压到底部；
  - **设置中心（`window: "settings"`）**：左侧为 204px 分类侧栏，右侧为当前分类内容区，两者是同一行内的并列 flex 子项；侧栏固定展示并默认选中 `Core`（`core`），其它分类从当前 settings surface（包含渲染端本地 surface 与远端 settings surface）的 `category` 动态发现并按分类 ID 稳定排序，不硬编码任何插件或具体分类。本地内置管理面板归属 `core`，远端 settings surface 缺省也归入 `core`；切换分类只展示该分类的 surface，分类为空时显示空态。侧栏与内容区各自裁剪，内容区 `min-width: 0` + `overflow: hidden`，任意 surface 无法覆盖侧栏；设置内容区内仍按 slot 组合，但远端 surface 按固有高度参与布局（`panel.grow` 只在其自身 surface 容器内生效），不会独占整个分类列或设置壳。分类切换不重播打开动画；
  - **本地内置“启动引导”分类（`launch`）**：渲染端提供 category=`launch`、`window: "settings"`、`surface_id: "clevis.launch"`、slot=`center`、order=`0` 的本地管理 surface；侧栏分类标签由内置字典显示为英文 `Launch Guides` / 简体中文“启动引导”（其他自定义分类 ID 仍按原样展示）。选中该分类后只渲染该本地 surface，Core 本地页面被过滤掉；切回 Core 行为不变。页面通过认证控制 socket 的宿主控制方法 `launch.entries` 获取所有 owner 的 `kind=launch` 入口（含禁用），展示本地化标题/描述、`owner/id`、目标、包名/版本、启用与自动启动状态及空态/错误/最近操作结果；每个入口的行为：
    - summary 行为 `list_item`（id `launch.entry.<slug>.summary`，title 为当前 UI 语言本地化标题，subtitle 含 `owner/id · target · package name version · Enabled/Disabled · Autostart on/off`，action `admin.refresh`）；
    - 四个打包按钮 id `launch.entry.<slug>.package.{portable,deb,rpm,windows}`，action `launch.package`，payload `{"id":"<entry-id>","format":"<format>"}`；本地动作只把请求入队到 UI worker，worker 以 180 秒超时调用宿主控制方法 `launch.package`（由宿主复用 `clevis-package` 构建，不接受 UI 拼接 shell 命令），成功后页面显示格式与完整输出路径，失败显示明确错误（如禁用入口）；UI 线程与宿主不崩溃；
    - 自动启动切换按钮 id `launch.entry.<slug>.autostart.{enable,disable}`，action `launch.autostart.enable` / `launch.autostart.disable`，payload `{"id":"<entry-id>"}`，通过宿主 `autostart.enable/disable` 持久化并刷新状态；
    - 最近结果行 id `launch.feedback`（`list_item`，title `Last package result` / “最近打包结果”，subtitle 为截断后的结果/错误，badge 显示 OK/ERROR/INFO/NOTICE，action `admin.refresh`），完整结果/错误同时渲染为文本行；
    - 入口较多时按 48 项/页分页（保持单 surface 符合协议节点预算且所有入口都可访问）：页头出现 `launch.page.prev` / `launch.page.next`（action 同名，禁用状态随页边界变化）与 `Page X/Y` 文本（`launch.page.label`），对应本地动作更新当前页并在条目减少时自动夹紧页码；
    - 页面所有按钮/列表项都进入 `elements` 并可由稳定 ID `click` 驱动，分类按钮 id 为 `shell.settings.category.launch`。
  - **设置壳层动画**：打开/关闭设置页时由渲染端统一播放 220ms 淡入 + 轻微缩放入场（内容内缩边距恢复到满幅）+ 分类侧栏自左渐入，插件无需实现任何动画；每次打开/关闭转换生成唯一动画 ID，快照刷新、重绘或 `cx.notify()` 不会反复触发；齿轮球位于壳层之外并保持可交互，动画不阻塞关闭/重开或分类切换；动画自动遵守 GPUI `App::reduce_motion`（`AnimationExt::with_animation` 在减少动画时直接呈现终态），减少动画下关闭立即完成；
  - 每个远端 surface 顶端显示归属标记：小圆点 + `REMOTE` + owner、等宽的 `surface_id` 与 `seq` 胶囊；本地管理面板不显示该标记；`chrome: "plain"` 的远端 surface 不绘制该归属条（`default` 或省略时保持显示）；
- `scroll` 提供可独立滚动区域（`vertical`/`horizontal`/`both`），配合 `grow` 可让中间消息列滚动而底部输入固定；`Text` 统一 `min_w(0)` 保证长文本换行；
- `overlay` 由 Clevis 主窗口根层统一渲染（不新开操作系统窗口）：按 `z` 升序叠放、按 `anchor` 定位（`x`/`y` 是相对锚定边的内缩量，可为负）、窗口 `overflow: hidden` 裁剪；overlay 首次出现/消失时按 `animation` 播放淡入淡出 + 0.96↔1.0 轻微缩放（`follow` overlay 无入场动画，`reduce_motion` 时省略），位置/尺寸/透明度变化同样按 `animation` 做 tween（`ease_out`/`linear`/`ease_in`/`ease_in_out`）；消失后的 overlay 作为不可交互 ghost 淡出（遮罩同步淡出、期间点击被拦截），退出期间同 key 重新出现则从当前淡出姿态续接；`motion` 提供循环漂浮/缩放；动画由渲染端推进，只有 surface 更新才改 `seq`，不会每帧重发交互 surface，点击仍按最新 `seq` 生效；overlay 只渲染当前可见 window（settings 打开时不渲染 home overlay），与 home/settings slot 布局、设置齿轮球共存（齿轮球在 overlay 之上仍可点）；
- `image`/`svg`/`overlay`/`scroll` 与 `chrome` 均为通用能力，三栏（left 272px / center 自适应 / right 340px）与 top/bottom 条带规则不变，未做只服务某一插件的硬编码界面；
  - `list_item.depth` 仅作为缩进层级提示（GPUI 每级缩进 18px），不携带像素坐标或路径连接符；`list_item.icon` 只表达语义图标（`folder` / `folder_open`，GPUI 渲染为文件夹与展开/进入控件）；文件夹层级、当前层级、面包屑与节点集合由界面贡献者或渲染端自行决定；
  - `graph` 的布局完全由渲染端决定：GPUI 按依赖关系自上而下分层（根在上、依赖方在上、被依赖的提供方在下），有向边带箭头与导入路径标签；同层相邻节点的循环依赖用带垂直偏移的水平箭头直连（`▸` / `◂`），其他循环依赖节点共处一行并把边绕到该行下方（`▴`）；节点卡片可点击并进入可交互元素快照，文档不传像素坐标或配色；
- 视觉基线（GPUI 首版）：Inter / Inter Display 字体、DejaVu Sans Mono 等宽字体；纯色背景主题：`black`（默认，背景精确 `#000000`）与 `white`（背景精确 `#ffffff`，使用独立亮色调色板）；面板、按钮、badge 与列表项均不加描边，依靠留白、圆角与极弱背景层级区分层次；低饱和蓝紫 accent 与柔和的语义色 tinted 按钮；面板标题为轻量小号文字（无下划线与色条）；badge 为无边框轻胶囊；`list_item` 以状态圆点、标题/副标题和尾部 badge 呈现，选中项用 accent 浅色背景高亮；顶栏为无卡片外框的轻量标题行；
- 渲染端决定具体视觉主题，只要满足协议语义即可替换为 Web/Go 等实现；
- `title` 与 Panel title 仅用于展示；未知 `window` 的 surface 会保留在桥快照中，由对应渲染端决定是否显示。

## 3. 桥 API（`/ui/bridge`）

所有请求/响应结构见 `clevis_ui::api`。payload 均为 JSON 字节。

| 方法 | 请求 | 响应 | 调用方 |
| --- | --- | --- | --- |
| `publish` | `PublishRequest { contribution, instance_token? }` | `PublishResponse { owner, surface_id, seq }` | 贡献者插件 |
| `remove` | `RemoveRequest { surface_id, instance_token? }` | `RemoveResponse { removed, seq }` | 贡献者插件 |
| `sync` | `SyncRequest { bridge_id?, since_seq? }` | `SyncResponse { protocol, bridge_id, seq, changed, surfaces }` | 渲染端 |
| `action` | `ActionRequest { bridge_id, owner, surface_id, seq, node_id, action, value? }` | `ActionResponse { ok, seq, result? }` | 渲染端 |

- `publish`：owner 固定为调用方身份；已存在且文档内容完全相同时不改版本；否则 `seq` 自增并更新。返回的 `seq` 是桥全局版本号，快照中每个 surface 带自己的 `seq`（该 surface 最后一次变更时的桥版本）。可选的 `instance_token` 用于标识发布它的插件实例：热重载时新 generation 用新 token 重发同一文档会替换存储的 token 但不改版本；旧 generation 延迟执行的 `remove` 因 token 不匹配会被忽略，避免误删新 surface。贡献者应始终为每个实例使用唯一 token；若省略 token，多代均以 `None` 发布/删除，将失去 reload 竞态保护。
- `remove`：只删除调用方自己的 `(owner, surface_id)` 且 `instance_token` 匹配的 surface；不存在或 token 不匹配时返回 `removed: false`。
- `sync`：渲染端首次以 `{}` 同步，之后带上次 `bridge_id` 与 `seq` 游标：
  - `bridge_id` 一致且 `since_seq == 当前 seq`：`changed: false`，`surfaces` 为空；
  - 首次、游标落后或 `bridge_id` 变化（桥重载/重启）：`changed: true`，返回完整排序快照。
  订阅语义即“attach + 增量游标轮询”；当前通过宿主控制 socket 的普通请求实现，渲染端以约 150ms 间隔轮询，避免阻塞宿主单线程控制循环。未来可在不改变消息结构的前提下改用长连接推送。
- `action`：桥先校验 `bridge_id`、`owner + surface_id` 存在且 `seq` 未过期，再在已存储文档中查找到对应 `button`、`text_input`、`list_item` 或 `graph` 节点，确认 `action` 与文档声明一致；随后调用：

  ```text
  invoke("/ui/<owner>", "ui_action", json(ActionCallbackRequest))
  ```

  `ActionCallbackRequest { surface_id, seq, node_id, action, payload?, value? }`，
  `payload` 为按钮或文本输入节点上的静态 JSON，`value` 为渲染端附带的动态值（普通按钮可不传，桥仍原样透传）。
  - 对 `text_input`：保持现有 `bridge_id` / `owner` / `surface_id` / `seq` / `NOT_FOUND` 校验顺序与错误码；`action` 必须等于节点声明的提交 `action` 或可选 `change_action`，否则返回 `INVALID_ACTION`；`value` 必须为字符串（缺失或非字符串返回 `BAD_REQUEST`），并通过 `validate_text_input_value` 校验（超过 8 KiB 或包含控制字符返回 `BAD_REQUEST`）；回调中的 `payload` 为节点静态 `payload`（无则省略），`value` 为 `Some(Value::String(输入文本))`。
  - 其他 `button` / `list_item` / `graph` 节点行为不变（`value` 仍按渲染端传入值透传）。
  贡献者返回 `ActionCallbackResponse { result?, updated? }`：
  - `result` 原样返回给渲染端；
  - `updated` 必须是同一 `surface_id` 的合法文档，桥校验后原子替换并递增版本；若贡献者只需返回结果，可省略 `updated`；
  - 回调内不要再次调用 `ui-bridge`（桥 `concurrency 1`，会阻塞）；需要刷新界面时直接返回 `updated`。若在回调外更新，贡献者可随时再次 `publish`。
- 错误码：`BAD_REQUEST`、`LIMIT_EXCEEDED`、`PERMISSION_DENIED`、`MOUNT_CONFLICT`、`STALE_BRIDGE`、`STALE_SURFACE`、`INVALID_ACTION`、`ACTION_UNAVAILABLE`、`BAD_RESPONSE`、`INVALID_RESPONSE`。

## 4. 可选内嵌 GPUI 渲染插件（`ui-renderer` → `/ui/render/r-gpui`）

- 位置、命名空间与打包：`crates/app/clevis-ui-gpui` 提供 GPUI 渲染库（`clevis_ui_gpui`，使用 `gpui`/`gpui_platform` 0.3）；`plugins/ui/render/r-gpui` 将其打包为可选 cdylib 插件 `libclevis_ui_renderer.so`（插件 ID 仍为 `ui-renderer`）。**渲染端服务统一使用 `/ui/render/<renderer-id>` 命名空间**，GPUI 渲染器挂载并提供 `/ui/render/r-gpui`，未来的 Web/Go/其他框架渲染器可并列使用 `/ui/render/r-web` 等路径。宿主二进制本身不链接 GPUI；把 `ui-renderer` 放进 `plugin_dir` 时由宿主加载并打开窗口，不放或禁用该插件时宿主保持无头运行。
- 启动与生命周期：插件 `new()` 在独立线程中初始化 GPUI 应用并打开 1640×920 窗口（为设置分类侧栏留出宽度，同时保持 Core 原有三栏布局与 688px 依赖图视口完整显示）；`plugin reload ui-renderer` 会停止旧窗口并重建，`plugin unload` 会退出 UI 线程与后台 worker，宿主继续运行。无 `DISPLAY`/`WAYLAND_DISPLAY` 时插件不启动窗口，`info` 返回原因，宿主不受影响。
- 控制连接与权限：宿主 `serve` 启动时通过内部环境变量 `CLEVIS_HOST_CONTROL_SOCKET` 告知插件控制 socket 路径；插件内 worker 仍以 `cli` 身份连接已认证控制 socket（token 从 `<socket>.token` 读取），因此管理动作、远端动作与权限模型与独立渲染端一致。bootstrap 已授予 `cli` 访问 `/ui/bridge` 与聚合路径 `/ui/render`（按段边界覆盖 `/ui/render/*` 下所有渲染端服务）。
- 主题：插件配置或环境变量选择纯色主题，默认 `black`（背景精确 `#000000`）；`clevis config set ui-renderer --json '{"theme":"white"}'` 或启动宿主时设置 `CLEVIS_UI_THEME=white` 可切换纯白（`#ffffff`）独立亮色调色板。
- 自截屏、信息与交互接口（`/ui/render/r-gpui`）：
  - `screenshot`：payload `{"out":"/path/file.png"}`，通过 X11 读取当前进程的 GPUI 窗口并写出 PNG，返回 `{ok,path,width,height,bytes}`；当前仅支持 X11（Xvfb 或 XWayland 下窗口运行于 X11 时），原生 Wayland 返回明确错误。
  - `info`：返回 pid、主题、控制 socket、UI 线程是否运行、窗口尺寸（X11 下附带 `x11: true`、`width`、`height`）与当前 `element_count`；未启动时附带 `start_error`。
  - `activate`：payload `{}`，让已有 GPUI 窗口回到前台；宿主 `launch` 调用 `/ui/render/r-gpui info` 前会先激活窗口，桌面图标因此不会只返回状态而不聚焦界面。
  - `elements`：payload `{}`，返回当前可交互元素快照 `{ok,count,elements}`。元素来自当前可见的本地管理面板节点、设置中心分类项（`shell.settings.category.<category>`，action `admin.settings.category`，payload `{"category":"..."}`）以及当前页面接收的远端 surface（设置页为当前分类的 `window: "settings"` surface，主页为 `window: "home/main"` surface），包含 `button`、`text_input`（`kind: "text_input"`）、`list_item`、`graph` 节点（`kind: "graph_node"`）、带 `action` 的 `image`/`svg`（`kind: "image"`/`"svg"`）与带 `action` 的 `overlay`（`kind: "overlay"`）；`overlay` 由窗口根层渲染但子节点仍照常收集进 `elements`：
    - 字段：`id`（稳定元素 ID）、`node_id`、`kind`、`label`（`text_input` 取 `label` 或 `placeholder`，都未提供时为空串）、可选 `subtitle`、`action`、可选 `payload`、`selected`、`disabled`、`origin`（`local` / `remote`）、可选 `owner`/`surface_id`/`seq`、`slot`、`order`、可选 `depth`；`text_input` 额外附带可选 `value`（当前实时文本）、`change_action` 与 `editable`（`!disabled`），旧节点不输出这三个字段以保持兼容；
    - ID 规则：本地元素为 `local:<node_id>`，远端元素为 `remote:<owner>/<surface_id>:<node_id>`，壳层固定控件使用 `shell.settings.orb` 与 `shell.settings.category.<category>`（例如 `local:admin.folder.item._ui`、`local:admin.folder.up`、`local:admin.folder.crumb._ui`、`local:admin.map.host`、`local:admin.map.node.ui-demo`、`local:admin.map.zoom_in`、`local:admin.inspector.action`、`remote:ui-demo/demo.panel:ui-demo.increment`）；
    - 排序：先按 slot（`top/left/center/right/bottom`）的渲染顺序，再按 `order`、`origin`、`id` 稳定排序；`disabled: true` 的元素仍会列出，但点击/输入会被拒绝；
    - 元素快照随快照刷新、bridge 同步、文件夹导航、插件聚焦/详情分页、接口详情、缩放状态、Activity 显隐、本地动作与远端 surface 更新同步刷新；文本输入编辑后 `value` 会及时刷新。
  - `click`：payload `{"id":"<元素 ID>"}`，按当前元素快照解析并复用 UI 自身的动作分发：本地元素走本地管理动作（权限与按钮点击完全一致），远端元素走 `/ui/bridge action`（附带所属 `owner`、`surface_id` 与 `seq`）。成功返回 `{ok,clicked}`；元素不存在/已过期、`disabled` 或 2 秒内未响应返回 `CLICK_FAILED`，请求格式错误返回 `BAD_REQUEST`，UI 未启动或窗口线程已停止返回 `UNAVAILABLE`。对 `text_input` 元素点击会返回明确错误（元素不可点击，请改用 `type_text`），不会误触发提交；旧 `button` / `list_item` / `graph_node` 行为不变；`click` 也可驱动带 `action` 的 `image`/`svg` 与 `overlay` 元素。点击会等待 UI 完成一次重绘并额外留出约 20ms 渲染间隔再返回，便于随后立即调用 `screenshot` 获取更新后的画面；每次调用只点击一个元素，不按截图坐标模拟点击。
  - `type_text`：payload `{"id":"<完整元素 ID>","text":"..."}`（`id` 支持别名 `element`，元素 ID 规则与 `elements` / `click` 相同），与 clevis-banana `/agent/ui` 现有调用约定对齐（`RpcUiAdapter` 解析元素后以完整 renderer id 调用 `{"id":id,"text":text}`）。校验目标后把输入节点的文本替换为 `text`（光标移到末尾、清除 IME marked 文本，并保留后续失焦 `change_action` 检测），刷新快照并返回 `{"ok":true,"typed":<InteractiveElement>}`；不自动触发提交 `action` 或 `change_action`，也不要求节点已聚焦。错误码：`ELEMENT_NOT_FOUND`（未知交互元素）、`ELEMENT_NOT_EDITABLE`（目标不是文本输入节点）、`ELEMENT_DISABLED`、`UNSUPPORTED`（`text` 含换行/回车，单行输入不支持多行）、`BAD_REQUEST`（其他控制字符、超长或空 `id`）、`TIMEOUT`、`UNAVAILABLE`。`scroll` 节点已支持滚动容器；drag / bounds 仍未实现。
  - 接口由宿主插件直接提供，现有 `clevis call` 即可调用，无需额外 IPC 或 CLI 子命令：

    ```bash
    clevis call /ui/render/r-gpui info --socket .clevis-ui/control.sock
    clevis call /ui/render/r-gpui screenshot --socket .clevis-ui/control.sock \
      --payload '{"out":"/tmp/clevis-ui.png"}'
    clevis call /ui/render/r-gpui elements --socket .clevis-ui/control.sock --payload '{}'
    clevis call /ui/render/r-gpui click --socket .clevis-ui/control.sock \
      --payload '{"id":"local:admin.detail.tab.interfaces"}'
    clevis call /ui/render/r-gpui type_text --socket .clevis-ui/control.sock \
      --payload '{"id":"remote:ui-demo/demo.panel:ui-demo.query","text":"hello"}'
    ```

    宿主会把插件响应包装为包含 `payload` 字符串的外层 JSON，自动化脚本需先取外层 `payload` 再解析内层响应。
- 后台 worker 线程（两条线程各自持有独立控制连接与请求计数）：
  - 动作/同步 worker（`clevis-ui-worker`）：处理 `RemoteAction`、粘贴、本地管理动作等命令，并约 80ms 轮询 `/ui/bridge sync`（出错退避到约 900ms），仅在快照变化时通知界面重绘；控制面轮询不会阻塞点击派发与 surface 同步；
  - admin 轮询线程（`clevis-ui-admin-poller`）：约 1.2s 轮询控制面 `snapshot.current` 与 `audit.list`，约 900ms 轮询 kernel 状态（`vkernel.list`、`kernel.services`、`kernel.plugins`、`kernel.repo_catalog`、`data_dir.show`、`vkernel.plugins`）；`RefreshAdmin` / `SelectKernelView` / `AdminAction` / `PackageLaunch` 通过共享刷新信号通知其立即轮询；
  - 所有控制面操作异步执行，UI 线程不阻塞在 socket RPC 上。
- 界面组合：
  - **本地内置管理面板**（renderer 作为可信本地身份）：通过同一套 `UiNode` 模型渲染 `clevis.status`（top，`order` 0）、`clevis.plugins`（left，`order` 0）、`clevis.map`（center，`order` 0，未打开详情时）、`clevis.detail`（center，`order` 0，打开详情时）、`clevis.inspector`（right，`order` 0，聚焦或选中插件时）与 `clevis.audit`（right，`order` 100）。顶栏精简为 `Clevis` / `CONTROL PLANE`、连接状态、`Refresh`（Activity 隐藏时追加 `Show activity`；仅 UI bridge 出错时显示 `UI bridge unavailable`）；backend 与插件计数固定在左栏底部。
  - 窗口装饰：Linux 使用 GPUI client-side decorations，避免系统服务端标题栏的灰色边框；应用自绘 28px 无文字拖拽标题栏，提供窗口拖动、最小化与关闭。平台不支持客户端装饰时 GPUI 会回退到服务端装饰。
- 页面壳层：主画布默认保持空白，只在左下角显示悬浮齿轮球；设置页是带左侧分类边栏（Core 默认选中）和右侧内容区的设置中心，顶栏、Library、依赖图、Inspector、Activity 与详情属于 `Core` 分类，点击齿轮球挂载/关闭设置中心，关闭时播放统一壳层动画并清空聚焦/详情状态。主页的五个 bridge slot 保留给后续 agent/服务/页面：贡献者使用 `window: "home"`（兼容旧 `main`）挂载主页，使用 `window: "settings"` 挂载设置页；设置页打开时只接收 `settings` 并按 `category` 归入分类（省略时默认 `core`），主页打开时只接收 `home/main`。分类侧栏和动画由设置壳统一提供，远端 settings surface 只提供当前分类内容。
- 左栏 `LIBRARY` 根据插件 `path` 构建文件夹层级并**只显示当前层级的直接子文件夹与插件**；根层显示 `system` / `ui` 等顶层文件夹。文件夹行只显示文件夹图标、名称与子树插件计数（不使用展开三角），点击通过 `admin.folder.open`（payload `{"path":"/ui"}`）进入下一级。进入文件夹后顶部显示紧凑面包屑（`Up` / `root` / 各段路径，段间用 `›` 分隔，当前层级选中；`Up`、`root` 与各级按钮均触发 `admin.folder.open`），支持长路径逐级上下切换；当前文件夹在快照更新后不存在时自动回退到最近存在的祖先目录。插件叶节点点击触发 `admin.focus`：不直接打开详情页，而是定位、居中放大（125%）并高亮该插件节点，同时把右栏切换为 Inspector 简介。
  - 中栏为初始有向依赖图与插件多级页面：未打开详情时渲染 `clevis.map`，由快照中的插件及清单 import/provide 关系实时生成带根节点的 `UiNode::Graph`。顶部 `Clevis Host` 根节点（`admin.map.host`，badge `root`，点击触发 `admin.refresh`）沿有向边可达所有插件；插件节点（`admin.map.node.<id>`，点击触发 `admin.inspect`）显示插件名、路径与状态；边从依赖方指向被依赖的提供方（同层相邻节点的循环依赖用带偏移的水平箭头直连，其他循环边在该行下方绕行），标签为声明导入路径。图头部提供缩放控件 `−` / 百分比 badge / `+` / `Reset`（`admin.map.zoom_out` / `admin.map.zoom_in` / `admin.map.zoom_reset`，动作 `admin.graph.zoom_out|zoom_in|zoom_reset`，范围 75%–200%，默认 100%；Reset 同时退出聚焦并恢复默认视图）；图视口 688×400，支持滚轮/捏合缩放（围绕视口中心）与左键拖拽平移；拖拽指针离开图视口但仍处于窗口内时继续平移，拖拽超过 3px 不会误触发节点点击；聚焦插件时该节点及相连边、路径标签高亮加粗，无关节点与边变暗，图例说明聚焦对象。点击图节点触发 `admin.inspect`：保留当前缩放/平移，只聚焦高亮并在右栏显示 Inspector 简介。图随插件加载、禁用、重载、授权与路径变化后的快照动态重建。
  - 右栏 `clevis.inspector`（order 0）是动态简介栏：对当前聚焦或选中的插件显示 `INSPECTOR` 标题、版本、插件名、状态、描述、Path、Generation 与动作按钮。未打开详情时按钮为 `Open details`（`admin.open_detail`），点击后中栏切换为 `clevis.detail` 完整详情页；详情打开时按钮变为 `Back to graph`（`admin.deselect`）。完整详情页顶部保留 `Back to map`（`admin.deselect`），展示版本、状态、`trust_class`、generation、retired 数量、描述与 Reload / Rollback / Disable（或 Enable）/ Unload（危险动作先进入确认层）；五个页签 `Overview` / `Services` / `Access` / `Interfaces` / `History` 通过 `admin.page`（payload `{"page":"overview|services|access|interfaces|history"}`）切换，默认 `Overview`。`Interfaces` 页先列出 provide/import 列表，点击条目（`admin.interface.open`，payload `{"path":"..."}`）进入二级接口详情页展示版本、optional 标记、描述与方法签名，通过 `admin.interface.back` 返回列表；切换插件或页签会重置到默认页面并清空接口详情。
  - 右栏本地 Activity 展示最近审计事件，通过 `admin.activity.toggle` 支持隐藏/恢复；隐藏时移除 `clevis.audit` surface，顶栏出现 `Show activity`。**远端 surface** 来自 `ui-bridge` 快照，按 slot 与本地管理面板组合；同一 slot 内按 `order`、`owner`、`surface_id` 排序。right slot 中 `ui-demo`（`order` 10）排在本地 Activity（`order` 100）之前；top slot 中远端 `order` 0 的 surface 与本地顶栏同级，按 owner 排序。远端按钮只能把 `action` 发回桥到所属插件，不能触发宿主控制面操作（避免任意插件借 UI 提权）。
  - 本地管理动作直接调用控制面方法（`plugin.reload` 等）；远端动作走 `/ui/bridge action`。
  - 可交互性说明：UI 中所有 `button`、`text_input`、`list_item` 与 `graph` 节点都是可发现的交互元素（`text_input` kind 为 `text_input`，graph 节点 kind 为 `graph_node`），既可由 GPUI 渲染为真实点击/输入区域，也由 `/ui/render/r-gpui elements` / `click` / `type_text` 暴露稳定 ID 给后续 Agent 调用；`text_input` 不可通过 `click` 触发提交，需用 `type_text` 注入文本或由真实鼠标点击聚焦后键盘输入；动作名与 payload 是界面文档的一部分，不依赖像素坐标。
  - 文本输入渲染与交互（GPUI）：渲染 `text_input` 的 `label`/`placeholder`/当前值/`disabled`/focus ring/caret/IME marked 文本；点击输入框聚焦，根元素使用 `track_focus` + `on_key_down`，并集成 gpui 0.3 的 `EntityInputHandler` / `ElementInputHandler`（`Window::handle_input` + canvas 覆盖层），支持可打印字符、Backspace/Delete、Left/Right/Home/End、Enter 提交、Escape 失焦与 IME 预编辑/提交（CJK）；默认粘贴经 `replace_text_in_range` 进入同一编辑路径；单行过滤控制字符并按 8 KiB 截断。Enter 提交 `action` 并携带 `Value::String(当前文本)`（远端经桥携带 `owner`/`surface_id`/`seq`/`node_id`/`action`/`payload`/`value`），IME marked 文本期间忽略 Enter；切换输入或 Escape 失焦时若文本与上次提交不同且节点声明了 `change_action`，发送 `change_action` 与当前值；`autofocus: true` 的可见输入在未聚焦时由渲染端自动聚焦（切换时先提交旧输入 `change_action`）。点击普通按钮不强制输入框失焦，但会在分发按钮动作前先提交当前聚焦输入未提交的 `change_action`（两者按顺序经桥回调；若 `change_action` 返回 `updated: null` 则 surface `seq` 不变，随后按钮动作仍按同一 `seq` 生效）。声明值同步：文档声明的 `value` 变化时重置本地文本与光标，节点消失或 `disabled` 时清除焦点并清理旧状态；surface 更新会刷新聚焦输入的 `seq`/`action`/`payload`。设置中心 204px 边栏、220ms 动画与 `reduce_motion` 行为保持不变。
  - 媒体与悬浮层渲染（GPUI）：`image`/`svg` 使用 GPUI 真实解码渲染（`Image::from_bytes` + `img`），按 payload 哈希缓存（上限 64 项），支持 `object_fit`、可选宽高、`alt` 无障碍标签与解码失败 fallback 占位；带 `action` 时可点击并进入 `elements`/`click`。`overlay` 由窗口根层统一渲染，按 `z` 升序叠放、按 `anchor` 定位并由窗口裁剪，位置/尺寸/透明度变化按 `animation` tween（`ease_out`/`linear`/`ease_in`/`ease_in_out`），`motion` 循环漂浮/缩放，动画由渲染端推进且不改变 surface `seq`；仅渲染当前可见 window（settings 打开时不渲染 home overlay），与 slot 布局和设置齿轮球共存（齿轮球位于 overlay 之上仍可点击）。
- 演示插件 `plugins/ui/ui-demo` 挂载在 `/ui/ui-demo`，向 right slot 发布一个可交互的 `demo.panel`：显示 Clicks、Bridge 状态，按钮 Increment/Reset 通过 `ui_action` 返回更新后的文档；单行文本输入 `ui-demo.query`（`label` 为 `Message`、`placeholder` 为 `Type and press Enter`、`action` 为 `query.submit`、`change_action` 为 `query.change`、`payload` 为 `{"source":"ui-demo"}`、`value` 为 `None`）与结果行 `ui-demo.input_result`（`label` 为 `Last input`，提交后显示 `submit: <text>`、变更后显示 `change: <text>`、初始为 `(none)`）。此外提供仅测试用 fixture：设置环境变量 `CLEVIS_UI_DEMO_FIXTURE=media`（或 `1`）时额外发布 4 个 `window: "home"`、`chrome: "plain"` 的 surface（`demo.codex.left`/`demo.codex.center`/`demo.codex.right`/`demo.pet`），演示三栏 + 可滚动消息 + 内嵌 PNG/SVG + 右下悬浮桌宠；不设该环境变量时行为与旧版完全一致（仍只发布 `demo.panel`）。

### 4.1 多渲染端命名空间、动态载入与 Bridge 规则

- **命名空间约定**：`/ui/bridge` 是唯一的组合桥服务（由 `ui-bridge` 插件提供）；渲染端插件统一挂载并提供 `/ui/render/<renderer-id>`（GPUI 为 `/ui/render/r-gpui`，未来可并列 `/ui/render/r-web`、`/ui/render/r-go` 等）；表面贡献者继续使用 `/ui/<plugin_id>` 挂载点与 `ui_action` 回调。渲染端插件只提供渲染/交互服务，不向桥 `publish` surface。
- **角色与多渲染端规则**：`ui-bridge` 的 `publish` / `remove` 只接受非渲染端身份，owner 由 `HostApi.caller_id` 决定；`sync` / `action` 只接受渲染端身份（当前为 `cli` / `host` / `cli-control`，内嵌渲染插件通过已认证控制 socket 以 `cli` 身份连接）。桥固定 `concurrency 1`，不保存渲染端注册表；任意多个渲染端可以各自持有 `bridge_id` + `seq` 游标并独立 `sync` 同一份规范化快照、独立提交 `action`，互不干扰。
- **动态 UI 载入**：一方面，宿主按 `plugin_dir` 动态加载/重载/卸载可选渲染插件（`plugin reload ui-renderer`、`plugin unload ui-renderer`），窗口与后台 worker 随插件生命周期创建/销毁；桥内存中的 surface 不随渲染端卸载而删除，重新加载的渲染端以 `sync {}` 首次全量同步恢复。另一方面，贡献者运行中可随时 `publish` / `remove`，桥递增 `seq`；渲染端约 80ms 轮询 `sync(bridge_id, seq)`，仅在快照变化时替换本地 surface。`ui-bridge` reload/重启后 `bridge_id` 变化，下一次同步自动全量重建。
- **当前边界**：桥尚未实现显式渲染端注册/能力协商与按渲染框架过滤 surface 的规则；`/ui/render/*` 目前是服务命名空间约定，所有渲染端消费同一份全量快照并自行按 `window` / `slot` 组合。未来若第三方（Process/Wasm）渲染器插件不以 `cli` 控制客户端身份接入，需要扩展渲染端身份/授权与注册规则。

### 4.2 语言与字体回退（i18n）

- **UI chrome 本地化**：`clevis-ui-gpui::i18n` 是渲染端唯一的本地化入口。语言优先级为 `CLEVIS_UI_LANG`（`en`、`en-*`、`zh`、`zh-*` 或 `auto`）> `LC_ALL` / `LC_MESSAGES` / `LANG` 的 `zh*` 判定 > 英文默认。简体中文下翻译顶栏、设置中心标题与 `Core`（`核心`）/空分类提示、启动引导分类名 `Launch Guides`（“启动引导”）与页面空态/按钮/反馈标签（`Package portable`→“生成便携包”、`Package DEB`→“生成 DEB”、`Package RPM`→“生成 RPM”、`Package Windows`→“生成 Windows 安装包”、`Enable autostart`→“启用自动启动”、`Disable autostart`→“停用自动启动”、`Enabled/Disabled`→“已启用/已禁用”、`Autostart on/off`→“自动启动：开/关”、`Previous/Next`→“上一页/下一页”、`Page X/Y`→“第 X/Y 页”等）、文件夹导航、依赖图标题/图例、Inspector、详情页签与固定标签、按钮、Activity 与动态计数/模板（如 `3 个插件`、`还有 12 个插件`、`提供 · 2 个方法`、确认提示等）；自定义分类 ID 属于贡献者数据，按原样展示。
- **稳定契约**：本地化只改变展示文本，不改变节点 `id`、`action`、payload、surface/node 结构与 `/ui/render/r-gpui elements|click` 的 ID 规则；因此已有自动化与 Agent 交互不随语言切换失效。文档中的截图使用 `CLEVIS_UI_LANG=en` 采集，保持英文界面说明一致。
- **数据与 chrome 分离**：插件清单的 `description`、接口描述、插件 ID、路径、审计 detail 以及远端 contributor surface 的文本属于插件/数据内容，按原样展示、不做隐式机器翻译；只有精确命中的 UI chrome 标签与模板会被本地化。registry v2 为桌面入口提供显式 `localized` 标题/描述，安装包据此生成 `.desktop` 的 `Name[locale]` / `Comment[locale]` 与 Windows 本地化快捷方式；详见 `doc/desktop-packaging.md`。
- **CJK 字体回退**：GPUI 的 Linux 默认 fallback 栈不包含 CJK 字体。渲染端在 `render.rs` 通过扩展 trait `FontStackExt` 为所有 `UI_FONT` / `DISPLAY_FONT` / `MONO_FONT` 文本设置 `Font.fallbacks`：`Noto Sans CJK SC`、`Noto Sans CJK TC`、`Noto Sans CJK JP`、`Noto Sans SC`、`WenQuanYi Zen Hei`、`Droid Sans Fallback`、`DejaVu Sans`、`Arial Unicode MS`。这样界面翻译文本与中文插件描述都能正常渲染，不出现缺字方框，也不会覆盖拉丁主字体与字重继承。
- **验收**：Xvfb 下分别以 `CLEVIS_UI_LANG=en` 运行英文断言测试、以 `CLEVIS_UI_LANG=zh` 检查元素标签（`打开详情` / `刷新` / `重置` / `核心`）与截图（`doc/assets/ui-gpui-zh.png`），确认中文 glyph 正常且布局不溢出；设置中心另行以真实 GPUI 验证 Core 边栏、旧 grow surface 共存、动态分类切换、逐帧打开/关闭动画以及 `CLEVIS_UI_REDUCE_MOTION=1` 下立即切换（截图 `doc/assets/ui-gpui-settings-*.png`）。

![GPUI 渲染端（内嵌 ui-renderer 插件，纯黑主题）初始页面：精简顶栏，左栏根文件夹 system/ui（文件夹图标无三角），中栏为以 Clevis Host 为根的有向 DEPENDENCY GRAPH 与 100% 缩放工具栏，节点路径显示 /ui/render/r-gpui，右侧为远端 ui-demo surface 与本地 Activity](assets/ui-gpui.png)

![GPUI 渲染端（内嵌 ui-renderer 插件，纯黑主题）：进入 ui 文件夹后的下一级视图，紧凑面包屑 Up / root › ui，列表显示 render 子文件夹与 ui-bridge、ui-demo](assets/ui-gpui-folder.png)

![GPUI 渲染端（内嵌 ui-renderer 插件，纯黑主题）：点击插件 ui-demo 后图放大到 125% 并聚焦高亮节点与关系线（/ui、/ui/bridge），右栏动态出现 INSPECTOR 简介与 Open details 按钮](assets/ui-gpui-focus.png)

![GPUI 渲染端（内嵌 ui-renderer 插件，纯黑主题）：点击 Inspector 的 Open details 后中栏进入完整插件详情页，Inspector 按钮变为 Back to graph](assets/ui-gpui-detail.png)

![GPUI 渲染端（内嵌 ui-renderer 插件，纯黑主题）：plugin-b 发布到 top slot、ui-demo 发布到 right slot，与有向依赖图和根文件夹列表同屏组合](assets/ui-gpui-composed.png)

![GPUI 渲染端（内嵌 ui-renderer 插件，纯黑主题）：插件详情 Interfaces 分页，展示 provide 与 import 接口及方法数量](assets/ui-gpui-interfaces.png)

![GPUI 渲染端（内嵌 ui-renderer 插件，纯黑主题）：接口详情二级页面，展示接口版本、描述、方法签名与 Back to interfaces 返回按钮](assets/ui-gpui-interface-detail.png)

![GPUI 渲染端（内嵌 ui-renderer 插件，纯黑主题）：在插件详情隐藏本地 Activity 后顶栏出现 Show activity，右栏保留远端 ui-demo surface](assets/ui-gpui-activity-hidden.png)

![GPUI 渲染端设置中心（英文/纯黑主题）：左侧分类边栏由 settings surface 动态生成并默认选中 Core，右侧为 Core 内容区（Library、DEPENDENCY GRAPH、远端 ui-demo 与 Activity）](assets/ui-gpui-settings-core.png)

![GPUI 渲染端设置中心：无 category、slot=center、根 Panel grow:true 的旧版 settings surface 仍默认归入 Core，在内容区中栏与本地管理面板同屏共存，不遮挡左侧分类边栏](assets/ui-gpui-settings-banana.png)

![GPUI 渲染端设置中心动态分类：tools 分类由表面 category 字段发现并出现在边栏；选中后同一分类的 left/center 两个 settings surface 在内容区并存](assets/ui-gpui-settings-tools.png)

![GPUI 渲染端设置中心“启动引导”（Launch Guides）本地分类：列出所有 registry launch 入口的本地化标题、owner/id、目标、包名/版本、启用与自动启动状态，并提供 Enable autostart 与 Package portable/DEB/RPM/Windows 按钮（真实 GPUI 运行截图）](assets/ui-gpui-settings-launch.png)

![GPUI 渲染端设置中心“启动引导”空态（真实 GPUI 运行截图）](assets/ui-gpui-settings-launch-empty.png)

![GPUI 渲染端设置中心打开动画中点（220ms 淡入 + 轻微内缩恢复 + 侧栏渐入），真实 GPUI 运行逐帧截取](assets/ui-gpui-settings-open-mid.png)

![GPUI 渲染端设置中心关闭动画中点（220ms 淡出），真实 GPUI 运行逐帧截取](assets/ui-gpui-settings-close-mid.png)

![GPUI 渲染端（内嵌 ui-renderer 插件，纯白主题）：纯色 #ffffff 背景与独立亮色调色板，根文件夹列表与带缩放工具栏的有向依赖图](assets/ui-gpui-white.png)

![GPUI 渲染端（中文界面，CLEVIS_UI_LANG=zh / zh 系统 locale）：顶栏、文件夹导航、依赖图、Inspector、Activity 与动态计数均本地化为简体中文，CJK 字体通过 fallback 栈正常渲染](assets/ui-gpui-zh.png)

## 5. 运行与验证

```bash
# 首次构建（需要 Rust 1.100.1；Linux 链接 GPUI 需要 libxkbcommon-x11 开发库）
cargo build --release --workspace

# 自动化端到端：发布、角色隔离、动作回调（含 text_input 提交/变更/错误校验）、多贡献者组合、清理、卸载
./scripts/verify-ui.sh

# 启动宿主（加载可选 ui-renderer 插件）+ 授权 + reload ui-demo + 打开内嵌 GPUI 窗口
./scripts/demo-ui.sh

# 减少动画模式（打开/关闭设置中心直接呈现终态）
CLEVIS_UI_REDUCE_MOTION=1 ./scripts/demo-ui.sh

# 真实 GPUI 端到端（X11/Xvfb）：渲染、鼠标聚焦、键盘/退格/CJK 输入、Enter 提交、
# Escape 失焦 change_action、r-gpui type_text 与错误码、设置关闭/重开状态清理
xvfb-run -a -s "-screen 0 2000x1200x24" ./scripts/e2e-ui-input.sh

# 真实 GPUI 启动引导页端到端（X11/Xvfb）：分类发现、空态、入口元数据、
# UI 生成便携包、错误反馈、自动启动开关与 Core 页面回归
xvfb-run -a -s "-screen 0 2000x1200x24" ./scripts/e2e-ui-launch.sh

# 真实 GPUI 媒体 fixture 端到端（X11/Xvfb）：三栏 + 可滚动消息 + 内嵌 PNG/SVG +
# 右下桌宠 overlay 与真实 X11 鼠标点击
xvfb-run -a -s "-screen 0 2000x1200x24" ./scripts/e2e-ui-media.sh
```

`verify-ui.sh` 的 `ui 6b` 阶段覆盖 `ui-demo.query` 的 `text_input` 声明字段、`query.submit`/`query.change` 回调更新 surface、缺失/非字符串/对象 value、未声明 action 与过期 `seq` 的错误码，以及失败请求不改变桥与 surface 的 `seq`；`e2e-ui-input.sh` 在真实 GPUI 窗口中验证输入节点渲染与焦点样式、键盘输入/退格/CJK、Enter 提交回调、Escape 失焦 change_action、`type_text` 成功/错误码（`ELEMENT_NOT_FOUND`/`ELEMENT_NOT_EDITABLE`/`UNSUPPORTED`/`BAD_REQUEST`）、`click` 拒绝 text_input 以及设置关闭重开后的输入状态清理，截图与宿主日志保存在 `artifacts/ui-input/`；`e2e-ui-launch.sh` 在真实 GPUI 窗口中验证启动引导分类按钮与空态、注册入口元数据显示（owner/id、目标、包名/版本、启用与自动启动状态）、UI 点击生成便携包（宿主 `launch.package` 写盘、审计 `registry.package` ok、页面反馈包含格式与完整路径）、禁用入口打包失败错误反馈且 UI/宿主保持存活、UI 切换自动启动并持久化/删除记录、切回 Core 后原页面元素仍在，截图与宿主日志保存在 `artifacts/ui-launch/`；`e2e-ui-media.sh` 在 `CLEVIS_UI_DEMO_FIXTURE=media` 下断言：`elements` 覆盖三栏（left `list_item` / center `text_input` / right `image`+`svg` / `overlay`）、`type_text` 注入、点击图片更新 `last_media`、点击 overlay 递增计数、截图 `codex.png`/`pet-a.png`/`pet-b.png` 的像素断言（PNG 四象限色、SVG 紫/青渐变、洋红桌宠 bbox 位于右下且两帧中心位移 > 1px），并用真实 X11 鼠标点击 overlay，截图与宿主日志保存在 `artifacts/ui-media/`；`clevis-ui`、`ui-bridge`、`ui-demo` 与 `clevis-ui-gpui` 的单元测试覆盖节点校验、桥动作校验、元素快照、输入交互与启动引导页面构造/本地化辅助逻辑。

手工控制面调用示例（宿主已配置 grant）：

```bash
clevis call /ui/bridge sync --as cli --socket .clevis-ui/control.sock --payload '{}'
clevis call /ui/bridge action --as cli --socket .clevis-ui/control.sock --payload \
  '{"bridge_id":"<id>","owner":"ui-demo","surface_id":"demo.panel","seq":1,"node_id":"ui-demo.increment","action":"increment"}'
clevis plugin unload ui-demo --force --socket .clevis-ui/control.sock
# 内嵌渲染插件自截屏（仅 X11/Xvfb 可用）
clevis call /ui/render/r-gpui screenshot --socket .clevis-ui/control.sock --payload '{"out":"/tmp/clevis-ui.png"}'
# 列出可交互元素并按稳定 ID 点击
clevis call /ui/render/r-gpui elements --socket .clevis-ui/control.sock --payload '{}'
clevis call /ui/render/r-gpui click --socket .clevis-ui/control.sock \
  --payload '{"id":"local:admin.detail.tab.interfaces"}'
# 对声明的 text_input 注入单行文本（完整 renderer 元素 ID）
clevis call /ui/render/r-gpui type_text --socket .clevis-ui/control.sock \
  --payload '{"id":"remote:ui-demo/demo.panel:ui-demo.query","text":"hello"}'
```

## 6. 生命周期与已知边界

- `ui-bridge` 的 surface 表仅存在于 bridge 插件内存中：桥 reload/重启后贡献者需要重新 `publish`（`ui-demo` 在 `new()` 中尝试发布；授权后 reload 即可生效）；
- 当前没有自动的“插件卸载时通知桥”钩子：贡献者应在 `deactivate()` 中携带自己的 `instance_token` `remove` surface（`ui-demo` 已实现，`verify-ui.sh` 覆盖普通卸载与 reload 竞态）；未实现的贡献者可能在卸载后留下旧 surface，需重新发布或由算子清理；
- `ui-bridge` 固定 `concurrency 1` 以保证跨实例状态一致；不支持回调内重入 `ui-bridge`；
- 协议 v1 的 `category` 是可选向后兼容字段：旧贡献者不发送该字段时默认归入 `core` 且线格式保持不变；旧版桥/渲染端因 `deny_unknown_fields` 不识别已声明 `category` 的文档，要先升级桥与渲染端；当前只支持单层分类 ID，没有自定义分类显示名/图标/排序元数据（顺序固定为 `core` 优先、其余按 ID 排序）；
- 设置壳层动画遵守 GPUI `App::reduce_motion`；GPUI 0.3 平台层尚未自动读取桌面系统减少动画偏好，内置渲染端额外支持 `CLEVIS_UI_REDUCE_MOTION=1`（或 `true`/`yes`/`on`）设置该标记；
- 协议 v1 的 `text_input` 仅支持单行文本（不支持多行/textarea）；`elements` 与 `type_text` 不暴露或接受像素坐标/bounds（本次不实现 bounds）；`type_text` 只替换文本、不自动触发提交 `action` 或 `change_action`；`click` 不支持点击 `text_input`（返回明确错误，需改用 `type_text`，或由真实鼠标点击聚焦后用键盘输入）；`scroll` 已支持（`scroll` 节点提供 `vertical`/`horizontal`/`both` 可独立滚动区域），drag/bounds 仍未实现；协议仍无自定义颜色、任意像素布局或隔离沙箱；`overlay` 仅渲染在当前可见 Clevis 主窗口根层内并受窗口裁剪，不跨窗口、不做操作系统级悬浮窗，且禁止 `overlay` 嵌套 `overlay`；`image`/`svg` 媒体仅接受内联 data URI（单媒体解码后 ≤ 96 KiB，无远程/本地文件加载）；overlay 的 tween/motion 动画由渲染端本地推进，不修改 surface 版本、不会每帧重发交互 surface，点击仍按最新 `seq` 生效；渲染端对每个远端 surface 的归属标记（可被 `chrome: "plain"` 隐藏）与尺寸/滚动限制；`text_input.autofocus` 与按钮点击前提交聚焦输入 `change_action` 为可选向后兼容扩展（默认行为不变）；`list_item.depth` 只表达层级提示，`list_item.icon` 只表达 `folder` / `folder_open` 语义（GPUI 文件夹行只画文件夹图标，不画展开三角），文件夹层级构建、当前层级、面包屑与聚焦缩放属于渲染端/贡献者行为；`graph` 节点与边只表达有向语义拓扑，根节点选择、布局、箭头/绕线、缩放平移与配色由渲染端/贡献者决定；
- 兼容性边界：`image`/`svg`/`overlay`/`scroll` 节点与 `chrome` 字段均为协议 v1 的可选向后兼容扩展，`UI_PROTOCOL_VERSION` 仍为 1，未变更 HostApi 版本与 `/ui/bridge` 方法/请求结构，也未新增第三方依赖（base64/PNG/SVG 校验为手写实现）；旧文档线格式与行为不变、旧 surface 无需改动；旧版桥/渲染端因 `deny_unknown_fields` 不识别新 `type`/字段，使用这些新能力的文档必须先升级 `ui-bridge` 与 `r-gpui`，不使用新节点的旧文档可继续在旧版本工作；
- 渲染端路径命名空间 `/ui/render/*` 目前作为约定与 bootstrap 授权边界存在，桥尚不维护渲染端注册/能力表；多个渲染端可共享桥快照，但显式身份/注册需要后续扩展（见 4.1）；
- 交互接口面向后续 Agent：`elements` 给出稳定 ID、动作名、payload、选中/禁用状态与来源（包含 `button`、`text_input`、`list_item` 与 `graph_node`；`text_input` 另含当前 `value`、`change_action` 与 `editable`），`click` 通过 ID 触发同一套受权限约束的动作分发，`type_text` 按完整元素 ID 注入单行文本；ID 过期、元素被禁用或界面已变化时会拒绝点击/输入，调用方应重新 `elements` 后再操作；单次 `click` / `type_text` 只作用于一个元素且不保证动作的异步业务完成（例如远端桥回调需随后再 `sync` 或等下一帧；启动引导页打包动作在 worker 线程中异步完成，需等待 `launch.feedback` 出现/更新后再判断结果）；
- 启动引导页是渲染端本地设置 surface（不是远端插件 surface），其按钮动作通过认证控制 socket 直接调用宿主控制方法 `launch.entries` / `launch.package` / `autostart.*`，不经过 `/ui/bridge` 的远程回调，也不允许任意插件借此触发宿主特权操作；打包请求在宿主单线程控制循环内同步执行（UI worker 超时 180 秒），长时间打包会短暂延迟其他控制请求但 UI 渲染线程不会阻塞；
- `ui-renderer`（挂载 `/ui/render/r-gpui`）当前作为 NativeBackend 插件与宿主内嵌同进程运行，属于可信本地组件；后续可迁移到插件隔离环境（Process/Wasm）而不改变 `/ui/render/r-gpui` 接口、交互元素 ID 规则与 `clevis call` 调用方式；原生 Wayland 窗口暂不支持自截屏；
- NativeBackend 仍将插件视为可信原生代码；UI 文档边界的安全意义在于阻止远程页面脚本注入、跨插件伪造动作和借 UI 触发宿主特权操作，而不是替代插件隔离（Process/Wasm 仍属于 Stage 3）。

## 7. Overlay drag/follow, Panel styles and General appearance (backward-compatible additions)

- `panel` 新增可选字段：`padding`（0..=64，默认 16）、`max_width`（1..=2048）、`align`（`start`/`center`/`end`）与 `elevated`（边框/阴影层级），旧文档省略时保持原样。
- `text_input` 新增可选 `escape_action`：按 Esc 时先提交 `change_action`，再以当前文本作为 value 分发 `escape_action`，然后失焦；桥接层允许该动作通过声明校验，旧文档保持原行为。
- `overlay` 新增可选 `follow`（同 surface 内另一 overlay 的节点 id，禁止自引用）与 `dismiss_action`：`follow` overlay 由渲染端依据目标 overlay 当前有效位置自动放在其旁（右侧优先，空间不足时翻转并夹紧窗口）；`dismiss_action` 在点击 overlay 外部时派发（桥接层允许 overlaid 节点的 `dismiss_action` 通过动作声明校验）。可拖动 overlay（`follow: null`）支持真实指针拖动：4 px 阈值区分点击与拖动，位置夹紧窗口并避开左下 84x84 设置齿轮 keep-out；拖动结束的点击动作被抑制；有效位置保存在当前窗口会话的渲染端内存中，重启后回到默认位置（外观配置除外）。
- `overlay` 新增可选 `backdrop`（`{"opacity": 0.35, "dismiss_on_click": true}`，两字段均可省略）：带 `backdrop` 的 overlay 视为 modal，渲染端在其下方铺一层铺满整个窗口的半透明遮罩（语义深色遮罩色：Dark 用纯黑、Light 用极深灰；alpha = opacity × 当前 overlay 姿态透明度，随入场/退场一起淡入淡出，范围 0.0..=1.0），遮罩完全遮挡下层交互（hover/光标/滚轮/鼠标移动与 Windows 原生标题栏控件都被拦截）；遮罩始终拦截其上的点击且不冒泡到根/下层，仅在该 overlay 有 `dismiss_action` 且 `dismiss_on_click` 为 true（默认）时派发该动作；`follow` 与 `backdrop` 互斥（校验拒绝）。带 `backdrop` 但无 `dismiss_action`（或 `dismiss_on_click: false`）的 modal 只能靠 overlay 自身的控件关闭。带 `backdrop` 的 overlay 豁免左下 84x84 设置齿轮 keep-out（齿轮仍绘制在遮罩之上、保持可点）。旧版桥/渲染端因 `deny_unknown_fields` 不认识 `backdrop`，使用该字段的文档需先升级桥与渲染端。
- 打开设置页时渲染端不再渲染任何 home overlay，且设置页只挂载当前分类的 settings surfaces；当前分类的 settings surface 自身的 `overlay`（含带 `backdrop` 的 modal）会照常收集并渲染在设置壳层之上（`overlay::collect_overlays(&entries)` + `dismiss_targets`），齿轮 orb 仍绘制在 overlay 层之上；关闭设置后恢复 home 与 overlay 位置/展开状态。
- 新增本地设置分类 `general`（General / 通用）：提供主题模式（Dark/Light/System，System 通过 GPUI `window.appearance` 跟随桌面）与强调色（Blue/Violet/Emerald/Amber/Rose），即时应用到外壳、设置页与所有 UI surface/overlay，并经控制面 `config.set(plugin_id: ui-renderer, reload: false)` 持久化到 `ui-renderer` 配置（`theme_mode`/`accent`/`theme`）；宿主重启后由插件启动配置恢复。`r-gpui info` 返回 `theme`/`theme_mode`/`accent`。
- 修复插件调用响应缓冲重试导致副作用重复执行：SDK `HostContext::invoke` 初始缓冲 512 KiB，宿主 `call_buffer` 初始缓冲 1 MiB，避免携带内联媒体的 UI 动作响应触发重复调用。
## 8. Design tokens and component nodes (backward-compatible additions)

- 新增 `clevis-ui::tokens`：语义设计刻度统一定义一次，组件不得硬编码尺寸。间距 `4/8/12/16/24/32`、圆角 `6/10/14/18`、字阶 `11/12/13/14/16/20`、三级 elevation（`LOW/MEDIUM/HIGH`）、动效时长 `120/180/280/900ms`、边框 `1px` 与 focus ring `2px`。调色板相关角色留在渲染端主题上（base/accent 感知），组件只消费角色名。
- 渲染端新增语义色层（`semantics.rs`）：`canvas`、`surface_1/2/3`、`border_subtle/strong`、`accent_hover/pressed/ghost`、`focus_ring`、`success/warning/danger/info`。默认主题为深色（Black + Blue），浅色与跟随系统仍在 General 分类切换；强调色同时作用于选中态、发送键、focus ring 与 badge。
- 协议 v1 新增向后兼容节点（`UI_PROTOCOL_VERSION` 仍为 1，不改变既有节点语义）：
  - `icon`：内置自绘矢量图标集（send/plus/paperclip/gear/folder/folder_open/chat/chevron_right/chevron_down/check/close/terminal/file/search/more/sparkle/clock/alert/info），可选 `size`（8..=96）、`tone` 与 `action`；不使用外链或脚本。
  - `icon_button`：纯图标按钮（`shape: rounded|circle`），用于工具栏、composer 附件与圆形发送键。
  - `avatar`：内联 PNG 或 initials 圆形头像，可带 presence 状态点；两者都缺省时校验失败。
  - `section_header`：小号大写分区标题，可带前置图标与右侧计数。
  - `list_row`：前置图标 + 标题/副标题 + 右侧副文本 + hover/selected/disabled 状态，用于侧栏项目与会话行。
  - `toolbar`：紧凑横向动作条。
  - `tabs`：分段页签条，每个页签自带 `id/label/icon/action/payload/selected/badge`，点击派发各自动作；页签 `id` 与节点 `id` 同属整份文档的全局唯一元素 ID 命名空间（跨 `tabs` 容器、与节点 id 重名均校验失败），渲染端直接以 tab id 生成交互元素 ID。
  - `card`：带 `title/subtitle/tone/padding/elevation/max_width/align/selected/action` 的浮层卡片，elevation 映射到 GPUI `shadow_sm/md/lg`。
  - `code_block`：等宽只读代码块，支持 `language` 头与 `max_lines` 截断。
  - `tool_call_card`：工具名、参数摘要、`pending|running|success|error` 状态、耗时（毫秒）与可选详情，用于富消息流中的工具调用。
  - `empty_state`：空态/错误态占位（图标、标题、描述、可选动作按钮）；动作按钮的 `action_label` 与 `action` 必须成对提供（只给标签或只给动作均校验失败）：渲染端仅在二者齐备时绘制按钮，而元素快照在存在 `action` 时即收集该动作，成对校验可避免按钮不渲染却收集到幽灵动作元素。
  - `spinner`：渲染端自绘的不确定进度指示（强调色），使用 GPUI 循环动画真实旋转并尊重 `reduce_motion`（开启时静态渲染）。
  - `select`：下拉/菜单选择触发器，省略号主标签 + 可选 `detail` 次级标签 + 渲染端 chevron，点击派发 `action`。
  - `composer`：圆角 composer 壳层（`model` pill + `hint` 快捷键提示），子节点承载 `text_input` 与工具栏，固定在中栏底部。
- `elements` 快照同步暴露新节点：`icon`（带 action 时）、`icon_button`、`avatar`、`section_header`、`list_row`、`card`、`tool_call_card`、`empty_state`、`select`（kind 为 `button`，label 含 `detail`）与 `tab`；`click` 按稳定 ID 派发同一套受权限约束的动作，`type_text` 仍只作用于 `text_input`。
- 兼容性：新节点是协议 v1 的可选扩展，旧文档线格式与行为不变。旧版 `ui-bridge`/`r-gpui` 因 `deny_unknown_fields` 不识别新 `type`，使用这些节点的文档必须先升级桥与渲染端；不使用新节点的旧文档可继续在旧版本工作。

## 附：自定义组件模板（L1）

授权插件可以在 `UiContribution.components` 中声明参数化的自定义组件模板（无需改动 `ui-render` 的积木枚举），由 `ui-bridge` 校验权限并展开成标准 `UiNode` 树后下发。详见 [ui-custom-components.md](./ui-custom-components.md)。
