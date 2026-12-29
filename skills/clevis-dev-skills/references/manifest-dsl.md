# `plugin.clevis` 与 `bundle.clevis` 声明语法参考

> 基线：2026-12-29 `main`（含生命周期同步交接与标准 initial 自动钩子）；源码：`crates/foundation/clevis-manifest/src/{parse.rs,syntax.rs,validate.rs,bundle.rs,lib.rs,manifest.rs,path.rs}`。
> 清单是**行式 DSL**（不是 YAML/TOML）。文件名固定 `plugin.clevis` / `bundle.clevis`。

## 目录
1. 词法与注释
2. `plugin.clevis` 顶层语句总表
3. 类型系统
4. `struct` 与方法签名
5. `import` / `provide` 规则与 interface hash
6. `initial` / `close` 生命周期接口
7. `state` / `priority` / `concurrency` / `backend` / `build` / `artifact` / `layer`
8. `bundle.clevis`
9. 完整合法示例
10. 常见非法示例与报错

## 1. 词法与注释

- 每行一条顶层语句，或一个 block 头 `{ ... }`（`struct`/`import`/`provide`/`initial`/`close`/`plugins`）。
- `#` 到行尾为注释（解析前直接剥离；**引号内的 `#` 也会被当注释**）。
- 空行、行首/行尾空白忽略。
- `description` 文本：裸文本、`"..."` 或 `'...'` 均可；成对引号必须包住 trim 后的整段；无转义解析（不要依赖 `\"`、`\n`）；内容不能为空、不能含控制字符。
- `description` 允许出现在：顶层、`import { }`、`provide { }`（含 `initial`/`close` 块）；`struct` 块内**不允许**。
- 除 `initial`/`close` 必须在 `plugin` 之后外，顶层语句顺序无硬性要求；但单值字段不要重复写：`mount`、`state` 重复会显式报 duplicate 错误；`priority`、`concurrency`、`backend`、`build`、`artifact` 重复时静默以后值覆盖（实测 `priority 1` 后 `priority 2` 得到 2），统一建议只写一次。

## 2. `plugin.clevis` 顶层语句总表

| 语句 | 语法 | 必填/默认 | 约束 |
|---|---|---|---|
| `plugin` | `plugin <id> <version>` | 必填 | id 非空，仅 ASCII 字母/数字/`.`/`_`/`-`；version 为非空字符串 |
| `description` | `description <text>` | **必填** | 顶层插件描述，非空、无控制字符 |
| `layer` | `layer <name>` | 可选，默认 `v-kernel` | `v-kernel` / `kernel-public` / `kernel-internal` |
| `requires` | `requires kernel <service-id> <api-version>` | 可选 | 仅 `layer v-kernel` 允许；api-version 为 u32 ≥1；同一 service id 不可重复 |
| `mount` | `mount <path>` | 普通插件必须有 | 规范化绝对路径；禁止 `/initial`、`/close` 子树 |
| `state` | `state <u32>` | 可选，默认 `1` | 状态 schema 版本，必须 ≥1 |
| `priority` | `priority <u32>` | 可选，默认 `0` | 同路径多 provider 时高者胜 |
| `concurrency` | `concurrency <u32>` | 可选，默认 `1` | `1..=256` |
| `backend` | `backend <name>` | 可选，默认 `native` | `native` / `process` / `wasm` |
| `build` | `build <backend>` | 可选 | `cargo` / `npm` / `git` / `local`（构建元数据） |
| `artifact` | `artifact <relative-path>` | 可选 | 相对路径，不得以 `/` 开头、不得含 `..` |
| `struct` | `struct <Name> { name: Type ... }` | 可选，可多个 | 见 §4 |
| `import` | `import <path> <u32-version> [optional] { ... }` | 可选，可多个 | 见 §5 |
| `provide` | `provide <path> <u32-version> { ... }` | 可选，可多个 | 见 §5 |
| `initial` | `initial { ... }` | 可选 | 必须在 `plugin` 之后；生成 `/common/initial/<id>`；标准方法 `rpc initial(bytes) -> bytes` 自动调用 |
| `close` | `close { ... }` | 可选 | 必须在 `plugin` 之后；生成 `/common/close/<id>`；必须恰好 `rpc close(bytes) -> bytes` |
| `direct provide` | `direct provide <path> <u32-version> abi <u32> trust trusted-native symbol <ident>` | 可选（实验性） | direct C ABI v1 原型声明；必须配对普通 `provide`；要求 `layer v-kernel` + `backend native`；不能与 `initial`/`close` 同用；需匹配 mount 且禁止普通插件使用 `/system`/`/common` |
| `direct import` | `direct import <path> <u32-version> abi <u32> trust trusted-native required\|optional` | 可选（实验性） | 必须配对普通 `import` 且 required 与 optional 一致；ABI 必须为 1；未接入 Runtime，仅 `DirectRegistry` 原型使用 |

说明：
- 接口 version（`import`/`provide` 路径后的数字）是 **u32 且 ≥1**；插件 version（`plugin` 行）是字符串。
- `mount` 命名空间规则（普通插件不能挂 `/system/**`、`/common/**`，业务 provide 必须在 mount 下）由运行时/apply 校验强制实施，manifest parser 只做基本检查（见 `mount-routing-permissions.md`）。
- `backend process|wasm` 当前宿主只真正执行 `native`（其余为 Stage 3 能力占位）。

## 3. 类型系统

`TypeExpr::parse` 支持：

| 类型 | 说明 |
|---|---|
| `bytes` | 二进制字节串 |
| `string` | UTF-8 字符串 |
| `bool` | 布尔 |
| `i8` `i16` `i32` `i64` | 有符号整数 |
| `u8` `u16` `u32` `u64` | 无符号整数 |
| `f32` `f64` | 浮点 |
| `<StructName>` | 必须在本清单中定义 |
| `list<T>` | 列表，可嵌套（如 `list<string>`、`list<option<Demo>>`） |
| `option<T>` | 可空值 |

不存在：`stream<T>`（`stream` 是方法 kind 不是类型）、`unit`/`()`、`map<K,V>`、`tuple`、`enum`、`union`、`any`。`list`/`option` 是保留类型名，不能用作 struct 名。

## 4. `struct` 与方法签名

```clevis
struct EchoRequest {
  message: string
  count: u32
  tags: list<string>
  maybe: option<EchoRequest>
}
```
（循环引用会被拒绝，上例只是语法演示；实际不可自引用。）

规则：
- struct 名为 identifier（ASCII 字母/下划线开头，后接字母数字下划线）；不能是内置类型名或 `list`/`option`；全局唯一。
- 字段语法 `name: Type`，行尾可选逗号；同一 struct 内字段名唯一。
- 字段类型必须是合法 TypeExpr，引用的 struct 必须存在；struct 引用图禁止环。
- struct 块内不允许 `description` 或其他语句。

方法 kind 固定 5 种：`rpc`、`rpc_async`、`stream`、`subscribe`、`mmap`。

| kind | 写法 | 说明 |
|---|---|---|
| `rpc` | `rpc name(InType) -> OutType` | 同步一元 |
| `rpc_async` | `rpc_async name(InType) -> OutType` | 异步 task（签名形式同 `rpc`，不要写 `async rpc`） |
| `stream` | `stream name(InType) -> OutType` 或 `-> stream OutType` | `stream ` 前缀会被剥掉，output 仍是 OutType；不要写裸 `-> stream` |
| `subscribe` | `subscribe name(EventType)` | **没有 `->`**；parser 内部 input=`bytes`、output=EventType |
| `mmap` | `mmap name(InType) -> OutType` | 普通 `input -> output` 形式，kind=`mmap` |

- 方法名必须是 identifier，同一 `provide` 块内唯一（import 内也不可重复）。
- 无返回值也要写具体输出类型（通常 `bytes`）。
- `import` 块里的方法可以使用两种写法：
  1. 完整签名（推荐，可生成类型化调用）：`rpc ping(EchoRequest) -> EchoResponse`；
  2. **裸方法名**（仅 import 允许）：每行一个/空格分隔多个名字，每个等价生成 `rpc <name>(bytes) -> bytes`。`provide` **不允许**裸名。

## 5. `import` / `provide` 规则与 interface hash

```clevis
import /demo/b 1 optional {
  description Optional dependency on plugin-b
  rpc ping(bytes) -> bytes
}

provide /demo/a 1 {
  description Demo business service A exposed by plugin-a
  rpc ping(bytes) -> bytes
}
```

- `import <path> <u32-version> [optional] { ... }`：`optional` 在版本号之后、`{` 之前；同一 path 不能重复 import；`description` 必填且仅一次。
- `provide <path> <u32-version> { ... }`：同一清单内 path 不可重复；`description` 必填；普通插件的 provide 路径必须位于 `mount` 下（`initial`/`close` 生成路径例外）。
- **optional 语义**：非 optional import 找不到 provider 或版本不匹配时插件进入 `pending`，不被激活；optional 缺失只记录 `optional_missing`，不阻塞加载。依赖解析中，如果 import 是命名空间（如 `/ui`）且没有精确 path provider，会按前缀 union 匹配子树下的 providers。
- **运行期 import 校验是路径级**：插件只能调用自己 provide 的服务，或位于某个 import 路径段边界子树内的服务；否则 `POLICY_DENIED`（第一层 grant 通过后才会走到这里）。不校验方法名或签名。
- **interface hash**（FNV-1a 64，`Manifest::interface_hash()`）覆盖：plugin id；所有 struct（名、字段名、字段类型）；每个 provide（path、version、方法名/kind/input/output）；每个 import（path、version、optional、方法名/kind/input/output）。
  **不覆盖**：插件 version、插件顶层 description、provide/import 块的 `description`（改描述不会改变 `INTERFACE_HASH`）、mount、state schema、priority、concurrency、backend/build/artifact、layer/requires。
  loader 会把 descriptor 的 `interface_hash` 与清单计算值比对，不一致报 `ABI_MISMATCH`。

## 6. `initial` / `close` 生命周期接口与状态交接

```clevis
initial {
  description Initialize plugin resources and restore persisted state
  rpc bootstrap(bytes) -> bytes      # 自定义：仅外部调用
  rpc initial(bytes) -> bytes        # 标准：宿主自动调用
}

close {
  description Release plugin resources and persist in-memory state
  rpc close(bytes) -> bytes
}
```

- 自动生成：`initial` → `/common/initial/<plugin_id>`（version 1）；`close` → `/common/close/<plugin_id>`（version 1）。**不要手写**对应 `provide /common/...`（会冲突/被校验拒绝）。
- `initial`：至少一个方法；自定义方法名不限定（如 `bootstrap`），只由外部/控制面调用。**标准自动恢复钩子**：方法名必须为 `initial` 且签名严格为 `rpc initial(bytes) -> bytes`（kind 必须是 `rpc`，输入输出都必须是 `bytes`）；签名不符报 `standard initial hook requires rpc initial(bytes) -> bytes`。宿主在 `load_plugin`、reload 候选提交前、以及 reload 失败回滚恢复旧 generation 时自动调用它，payload 为 JSON `{plugin_id,reason,version,previous_version,timeout_ms}`，`reason` 为 `load`/`reload`/`rollback`，等待上限 `drain_timeout_ms`。
- 自动 `initial` 与普通插件调用使用同一套权限模型；若通过 `import` 调用 `/common/storage` 等依赖，加载/启动时需已有对应 grant，否则可能加载失败。典型模式：内存中间变量在 `close` 写入 `/common/storage`，新 generation 的自动 `initial` 读回恢复。
- 自动 `initial` 在候选路由提交前执行并会占用该 generation 的本地实例池（`concurrency` 个实例逐个调用）；回调中不要通过 RPC 调回自身 provide 路由（可能 `NOT_FOUND` 或等待实例死锁），需要初始化内部状态时直接调用内部函数或访问依赖服务。
- `close`：必须**恰好一个**方法且精确为 `rpc close(bytes) -> bytes`，否则报 `close interface requires exactly rpc close(bytes) -> bytes`。
- 运行时顺序：
  - 重载 `reload_plugin` 为**同步交接**：先阻断旧 generation 新租约并等待活跃调用排空，再同步调用旧 generation 的 `close`（payload `{plugin_id,reason:"reload",timeout_ms}`），随后迁移状态、调用候选 `initial({reason:"reload",previous_version:旧版本})`，全部成功才切换路由 commit。
  - 失败语义：drain 超时或 close 返回错误 → 取消更新并恢复旧代为 accepting；close 超时 → 旧代标记 `resident_retired`（不再接受新调用）；候选加载/校验/迁移/initial 失败 → 关闭候选，若旧代已 close 则恢复旧代（远端先恢复 worker 槽）并调用旧代 `initial(rollback)`，成功则旧代恢复 accepting，恢复失败则旧代 `resident_retired` 并返回 `rollback failed`（fail-closed）。交接期间 hook 通过 RPC 调用自身路由会立即返回 `POLICY` 错误而不是等待超时。
  - 远端 worker generation：worker 每个插件只有一个槽位，重载时先 `close` 旧远端 generation，再加载候选覆盖槽位；候选失败恢复旧 worker 槽并调用旧代 `initial(rollback)`。
  - `unload_plugin` 在排空后同步发送 `close`（reason `unload`）；`unload --force` 跳过。
  - `rollback_plugin` 同样先阻断新租约、排空并同步执行当前 generation `close`（reason `rollback`），再恢复旧 generation（远端恢复 worker 槽并自动调用旧代 `initial(rollback)`）；失败恢复当前 generation，成功后旧代由 reaper 在 `retire_delay_ms` 后回收。
  - `close`/`initial` 均有界等待 `drain_timeout_ms`；`close` 超时保留 `resident_retired`，不强行 `dlclose`。

## 7. 各标量字段要点

- `state N`：插件状态 schema 版本（≥1，默认 1）。清单不定义状态字段布局；用于 reload 时判断是否需要 `migrate_state` 迁移（schema 降级被拒）。
- `priority`：多 provider 同服务路径时高值胜出；同 priority 冲突。不能用来绕过 mount 重叠冲突。
- `concurrency`：generation 实例池大小 1..=256，同一 generation 内可并行处理多个调用。
- `backend`：`native|process|wasm`；当前只有 native 可执行。
- `build`/`artifact`：构建后端提示与产物相对路径元数据；发现阶段实际按"目录内恰好一个 `.so`"找库。
- `layer`：默认 `v-kernel`；`kernel-public` 需 system trust + effective API 11 + `CAP_KERNEL_SERVICE`；`kernel-internal` 需 system trust。`requires kernel <service> <version>` 仅 `v-kernel` 层可写。

## 8. `bundle.clevis`

多插件仓库/插件包在根目录放 `bundle.clevis`，显式列出成员插件目录（只是索引，成员仍需各自 `plugin.clevis`）：

```clevis
# Multi-plugin repository bundle manifest
bundle clevis-banana 0.1.0
description Banana agent plugin bundle
plugins {
  plugins/agent/tools
  plugins/agent/context
}
```

- 语法：`bundle <id> <version>`（第一行）；**必填 `description`**（缺失报 `bundle description is required`）；必填 `plugins { ... }`，每行一个**相对 bundle 根目录的目录路径**（无行内逗号，不是 YAML）。支持 `#` 注释、空行、引号描述。
- 校验（`resolve_bundle`）：列出的目录存在且含 `plugin.clevis`；禁止绝对路径、`..`、反斜杠、空白、符号链接逃逸（canonicalize 后必须在 bundle 根内）；不能重复列出同一目录；跨插件重复 plugin id、重复 declared mount、重复 provide logical path（含生命周期路径）全部拒绝。错误带 `bundle.clevis` 路径与成员路径。
- bundle **不检查**：mount 前缀重叠（运行时再拒）、mount override 后重复、priority 冲突、import 能否解析。
- 发现规则：扫描时遇 `bundle.clevis` → 展开成员并按清单顺序加载，**停止向下递归**该目录；未列入 `plugins {}` 的目录不会被加载。含 `plugin.clevis` 的目录同样停止向下递归。点开头目录跳过。
- `clevis rpc generate <bundle-dir>` / `check <bundle-dir>` 对 bundle 内每个插件依次生成/检查。

## 9. 完整合法示例

```clevis
plugin demo 0.1.0
description Demo plugin for skill examples
mount /demo
state 1
priority 0
concurrency 1
backend native

struct EchoRequest {
  message: string
  count: u32
  tags: list<string>
}

struct EchoResponse {
  message: string
  doubled: u32
}

import /demo/upstream 1 optional {
  description Optional upstream service
  rpc ping(EchoRequest) -> EchoResponse
  stream watch(bytes) -> bytes
}

provide /demo/echo 1 {
  description Echo service
  rpc ping(EchoRequest) -> EchoResponse
  rpc_async slow(bytes) -> bytes
  stream chunks(EchoRequest) -> bytes
  subscribe events(EchoResponse)
  mmap buffer(u64) -> bytes
}

initial {
  description Initialize demo resources and restore state
  rpc bootstrap(bytes) -> bytes
  rpc initial(bytes) -> bytes
}

close {
  description Release demo resources
  rpc close(bytes) -> bytes
}
```

真实参考：`plugins/example/plugin-a/plugin.clevis`、`plugin-b`、`storage-demo`（`/common/storage` import + `initial`/`close`）、`plugins/common/storage/plugin.clevis`、`plugins/sys/plugin-bridge/plugin.clevis`、`plugins/ui/ui-bridge/plugin.clevis`。

## 10. 常见非法示例与报错

| 错误写法 | 报错 / 原因 |
|---|---|
| 缺顶层 `description` | `plugin description is required` |
| `provide` / `import` 块缺 `description` | 校验拒绝（描述必填） |
| `close { description ... rpc shutdown(bytes) -> bytes }` | `close interface requires exactly rpc close(bytes) -> bytes` |
| `initial { description ... rpc initial(string) -> bytes }`（或 `rpc_async initial(bytes) -> bytes`） | `standard initial hook requires rpc initial(bytes) -> bytes` |
| `rpc ping(bytes) -> stream bytes` | `stream` 是方法 kind 不是类型；应写 `stream ping(bytes) -> bytes` |
| `-> unit` / `map<string, bytes>` / `tuple<...>` | 类型不存在 |
| 普通插件 `mount /common/evil` 或 `provide /system/demo` | manifest 可能通过，运行时/apply 拒绝：outside mount / protected path |
| 两个插件 `mount /demo` 与 `/demo/sub` | 运行时/apply：`mount ... overlaps ...` |
| 两插件同路径同 priority | provider conflict；改 priority（但 mount 重叠仍需改 mount） |
| 插件有 grant 但 manifest 无对应 `import` | 运行期 `POLICY_DENIED`（不是 `PERMISSION_DENIED`） |
| bundle 里 `../outside`、重复目录/id/mount/provide | bundle 校验拒绝并指明文件与成员路径 |
| 手写 `provide /common/initial/demo 1 {...}` | 与生成的生命周期路径冲突或校验失败；用 `initial { }` 块 |
| 任意位置重复 `plugin` 声明 | `duplicate plugin declaration` |

验证清单的最快离线方式：`clevis rpc generate <dir>`（或 `clevis idl export <dir>`）；报错与 host 加载一致且不需要启动宿主。