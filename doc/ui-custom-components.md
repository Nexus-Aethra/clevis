# L1 自定义积木（参数化模板组件）

## 1. 定位与原则

默认情况下，插件通过 `ui-bridge` 发布的界面只能使用协议枚举 `UiNode` 里预定义的积木（`Panel`、`Row`、`Button` 等）。想增加一种新的“积木”组合并跨多个实例复用，传统做法是改 `clevis-ui` 枚举再改 `ui-render` 的渲染分支。

**L1 自定义积木**让插件用声明式 JSON 自己定义**带参数的组件模板**（可类比 React 的“函数组件 + props”的数据版）：

- 插件在自己的 `UiContribution.components` 中声明若干 `UiComponentDef`，并在 `root`（或组件内部）通过 `component` / `each` / `if` 模板节点实例化；
- **不改协议枚举、不改 `ui-render`**：`ui-bridge` 在校验权限后调用共享展开器 `clevis_ui::expand_contribution`，把模板展开为纯内置 `UiNode` 树，再交给桥存储、同步给渲染器；
- **不执行插件代码**：模板展开是纯函数式数据变换，不传 JS/HTML/动态库代码，也不会让插件代码进入渲染进程；
- **渲染与自动化免费兼容**：展开结果必须通过原有 `validate_contribution`（节点数、深度、id 唯一性、文本和 payload 上限），主题、多语言、`elements` / `click` / `type_text` / `screenshot` 交互元素表全部照常工作；
- **组件生命周期跟随 surface**：`components` 定义随 `publish` 原子提交、随展开清空，不在渲染端留下独立的全局组件注册表或崩溃残留。

## 2. 权限与授权方式

自定义模板受运行时权限路径控制：

```text
/ui/custom-components
```

管理员针对某个 v-kernel 内的插件显式授予（或撤销）该权限：

```bash
# 授权（持久化到数据目录权限存储 grants，宿主重启后仍有效）
clevis vkernel grant <vkernel-id> <plugin-id> /ui/custom-components

# 收回
clevis vkernel revoke <vkernel-id> <plugin-id> /ui/custom-components
```

执行链路：

1. 贡献插件通过 `/ui/bridge` 的 `publish`（或 `check`）提交含模板的 `UiContribution`；
2. `ui-bridge` 使用运行时认证的调用方插件 id（`caller`，即 surface owner），通过 SDK 接口 `HostContext::plugin_permission_allowed(Some(caller), "/ui/custom-components")` 向宿主运行时查询 `caller` 是否拥有该权限。该接口复用现有 `kernel_data_call` HostApi 的尾部追加 `KernelDataOp::CheckPermission` 变体（不修改 HostApi 布局与版本号，也不向插件暴露整张权限表）：宿主侧规则为“自我查询或 control-read 调用者不限目标；挂载插件只能查询落在自身服务挂载子树内的权限路径”。桥的挂载点是 `/ui/bridge`，因此它只能查询 `/ui/bridge/**` 子树内权限，正好覆盖 `/ui/custom-components`。最终用运行时 `Runtime::allows`（与真实 RPC 授权完全同源，含继承权限）判定。注意 `/ui/custom-components` 是 `/ui/bridge` 的**子路径授权**，按权限段边界规则不会反向授予对 `/ui/bridge` 本身的调用权限；
3. 未授权返回 `PERMISSION_DENIED`（提示对应授权命令），不会存储或下发模板；已授权则调用 `expand_contribution` 展开并做完整 `validate_contribution` 校验后存储展开结果；
4. 插件的 `ui_action` 回调如果通过 `updated` 返回新的模板 `UiContribution`，同样检查该 owner 的权限并展开（此时权限已被撤销会返回 `PERMISSION_DENIED`，旧快照不被替换）；
5. 渲染端收到的 `UiContribution` 一定是已展开、无 `components` 的标准 `UiNode` 树。未展开模板若直接进入 `validate_contribution` 也会被显式拒绝。

> 撤权语义与 Clevis 其它 RPC 权限一致：作用于**后续**的发布/回调更新。插件若想撤权后立即隐藏已发布的模板界面，可在重发收到 `PERMISSION_DENIED` 时主动调用桥 `remove`（`ui-demo` 示例即如此处理）。

## 3. 协议结构

### 3.1 组件定义 `UiComponentDef` 与 `UiContribution.components`

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `name` | string | 组件名，ASCII 字母/数字/`.`/`_`/`-`，≤64 字节；同一 surface 内唯一 |
| `description` | string（可选） | ≤160 字节，不含 NUL |
| `props` | object（默认 `{}`） | **默认值表，同时定义允许的 prop 键集合**。键名必须是合法标识符（≤64 字节） |
| `root` | `UiNode` | 组件模板主体（可以是任意内置节点或模板节点树） |

`UiContribution` 新增可选字段：

```json
"components": [ /* UiComponentDef... */ ]
```

不含模板且不带 `components` 的存量 surface 序列化结果与旧版本完全一致（`components` 为空数组时 `skip_serializing_if` 不输出）。

### 3.2 三种模板原语节点（`UiNode`）

`UiNode` 的 `type` 新增三个模板专用取值（只允许在展开前的模板树中出现）：

- **`component`**：实例化组件
  - `id`：实例标识（参与子树节点 id 前缀）；
  - `component`：引用的组件 `name`（必须在同 contribution 的 `components` 中定义）；
  - `props`（可选）：JSON 对象，覆盖默认 `props`；**只能传组件已声明的键**，传未知键直接报错。
- **`each`**：列表循环
  - `id`：循环块标识；
  - `items`：指向 JSON 数组的点分路径字符串（如 `"props.items"`、`"feat.children"`）；路径不存在或非数组时报错；
  - `var`（可选）：循环元素变量名，默认 `"item"`；
  - `children`：每次迭代渲染的子节点模板数组。
- **`if`**：条件渲染
  - `id`：条件块标识；
  - `cond`：点分路径字符串；
  - `equals`（可选）：若提供，则当路径值（缺失视为 `null`）**按 JSON 值相等**等于 `equals` 时渲染；不提供时按真值判断（`true`、非零数字、非空字符串、非空数组/对象、非 `null`）；
  - `children`：满足条件时渲染的子节点模板数组。不满足的分支不会展开，因此分支内文本即使包含仅目标作用域才有的占位符也不会报错。

## 4. 插值规则与作用域

字符串中的 `${path}` 会从当前**词法作用域栈**查找值（内层帧优先于外层帧）：

- 点分路径支持对象字段和数组数字下标（如 `"items.0.name"`），总长 ≤256 字节，最多 16 段；
- 进入组件实例时压入一个含 `"props"` 的新作用域帧（合并默认值与实例覆盖值）；进入 `each` 迭代时压入 `{ "<var>": element, "$index": index }` 帧；
- 嵌套组件在 `each` 内实例化时，子组件模板既能访问自己的 `${props.*}`，也能访问外层循环的 `${item.*}`（但 `$index` 取最近一层循环的下标）；
- **普通字符串字段**（`Text.text`、`Button.label`、`Badge.text`、`Panel.title`、`ListItem.title` 等以及 `tabs` 标签）中：`${path}` 替换为显示字符串（字符串原样、数字/布尔转字符串、`null` 与未命中替换为空串），可在同一字符串中嵌入多段（如 `"${props.title} (#${$index})"`）；
- **类型保留位置**（`payload` 内部的所有字段，以及组件实例 `props` 内部）：当字符串**整体恰好是** `"${path}"` 时，直接绑定**原始 JSON 值**——数字仍是数字、数组仍是数组、对象仍是对象（如 `"payload": {"item": "${item}"}`）；非整串的普通文本插值则仍生成字符串。

### 节点 id 命名空间

展开时每个内置节点的 `id` 按祖先模板/容器 id 逐层拼接（如 `row.first.card.title`、`servers.list.loop.0.btn`）：

- 同一组件定义被实例化多次时展开 id 不会互相冲突；
- 循环每次迭代自动带下标段，兄弟模板 id 重复会在 `validate_contribution` 的唯一性校验中被拦截；
- 非法 id 字符替换为 `_`，首字符非字母数字自动补 `n` 前缀，总长超过 120 时截断并附加确定性 FNV-1a 哈希后缀（≤128 字节）。

插件点击回调收到的 `node_id` 就是展开后的节点 id，`action` 和 `payload` 就是展开后的值——**插件自己的 `ui_action` 处理逻辑与手写普通 `UiNode` 完全一致**。

## 5. 完整示例

下面是一个发布到设置页 `components` 分类的精简示例（对应 `ui-demo` 内置的 `demo.l1` 示例组件）：

```json
{
  "protocol": 1,
  "surface_id": "demo.l1",
  "title": "L1 自定义积木",
  "window": "settings",
  "category": "components",
  "slot": "center",
  "order": 5,
  "root": {
    "type": "component",
    "id": "main_counter",
    "component": "CounterCard",
    "props": { "title": "主计数器", "value": 2, "hint": "点按钮会触发 l1.increment" }
  },
  "components": [
    {
      "name": "CounterCard",
      "props": { "title": "默认标题", "value": 0, "hint": null },
      "root": {
        "type": "panel",
        "id": "card",
        "title": "积木卡片 · ${props.title}",
        "children": [
          {
            "type": "badge",
            "id": "value",
            "text": "${props.value}",
            "tone": "info"
          },
          {
            "type": "if",
            "id": "if_hint",
            "cond": "props.hint",
            "children": [
              { "type": "text", "id": "hint", "text": "${props.hint}", "style": "small" }
            ]
          },
          {
            "type": "button",
            "id": "inc",
            "label": "+1 (当前 ${props.value} 次)",
            "action": "l1.increment",
            "payload": { "delta": 1, "card": "${props.title}" },
            "tone": "info"
          }
        ]
      }
    }
  ]
}
```

插件在 Rust 里也可以用 `clevis_ui` 类型直接构造 `UiComponentDef` 与 `UiNode`，发布前可用 `expand_contribution(&c)` 自检展开结果。`ui-demo` 中的 `plugins/ui/ui-demo/src/l1_template.rs` 是一个完整可交互参考实现：未授权时它静默保留普通演示页；`clevis vkernel grant` 后调用 `/ui/ui-demo` 的 `republish` 即会发布 `demo.l1` 模板页（出现在设置的 `组件模板` 分类下），按钮点击经 `ui_action` 回传并返回更新后的模板；`revoke` 后再次 `republish` 会自动撤回该模板页。

## 6. 安全护栏与预算

模板展开全程有显式预算，防止递归模板或超大数组耗尽内存/阻塞进程：

| 限制项 | 上限（常量见 `crates/foundation/clevis-ui/src/template.rs`） |
| --- | --- |
| 单 surface 组件定义数 `MAX_COMPONENT_DEFS` | 32 |
| 默认 / 实例 / 合并后 props JSON 体积 `MAX_COMPONENT_PROPS_BYTES` | 16 KiB |
| 展开前模板 AST 总节点数（定义 + 根）`MAX_COMPONENT_TEMPLATE_NODES` | 512 |
| 模板 AST / 展开递归深度 `MAX_TEMPLATE_AST_DEPTH` | 32 |
| 组件实例相互嵌套实例化的最大递归深度 `MAX_COMPONENT_RECURSION` | 16（自递归/互递归模板直接报错） |
| 单个 `each` 循环最大数组长度 `MAX_EACH_ITEMS` | 200（超限报错，不静默截断） |
| 展开过程中累计生成内置节点预算 `MAX_EXPANDED_INTERMEDIATE_NODES` | 2048（嵌套爆炸循环在生成约 2048 节点后立即中止） |
| 单个插值后字符串长度 `MAX_NODE_TEXT_BYTES` | 8192 字节 |
| 原始模板 contribution 体积上限 | `MAX_CONTRIBUTION_BYTES`（256 KiB） |
| 最终展开产物的标准协议校验 | `validate_contribution`（≤1024 节点、≤24 深度、≤256 KiB、节点 id 唯一等全部标准规则） |

## 7. 边界与后续演进

- **L1 是纯声明式、无本地组件 state reducer 的模板**：适合卡片、列表、表单布局、徽标组、参数化区块等绝大多数业务界面。组件的本地瞬时状态（如纯前端下拉开关）仍可通过动作回调更新（`ui-bridge` 进程内展开开销很小），或在未来 L2 沙箱脚本组件（QuickJS/WASM 纯函数 `(props, state) -> 节点树`）中支持毫秒级本地交互；
- 基础内置积木的样式/布局属性（如 `Button` 的 `icon`、显式 `flex`/`width` 等）属于独立的“原语属性补齐”项，可按需逐个增量加入协议，不影响 L1 模板机制本身。
