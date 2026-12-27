# Clevis 受控网关 `/common/clevis-gateway`

- 状态：已实现
- 日期：2026-12-23
- 关联：`doc/common-storage.md`、`doc/rpc-v1.md`、`doc/code-layout.md`、`scripts/verify-gateway.sh`

## 1. 定位与边界

`/common/clevis-gateway` 是宿主受管的受信任 provider：目录 `plugins/common/clevis-gateway`（crate `clevis-common-gateway`，产物 `libclevis_common_gateway.so`，插件 id `clevis-gateway`，mount/provide `/common/clevis-gateway` v1），manifest 不声明任何 `import`，只提供三个一元方法：

- `discover`：`rpc discover(bytes) -> bytes`
- `describe`：`rpc describe(bytes) -> bytes`
- `invoke`：`rpc invoke(bytes) -> bytes`

三个方法的请求/响应负载都是 UTF-8 JSON；`discover`/`describe` 只暴露活动路由的接口元数据与 `input_schema`，`invoke` 把 JSON 参数按 manifest 类型编码为 bincode、交给宿主网关回调转发，再把目标返回的 bincode 解码回 JSON。它与现有 agent tools 的 `ClevisGateway` 契约字段兼容（`services`、`service`、`output` 等）。

网关只做接口发现与受控的一元调用转发：它**不规划模型调用，不绕过 Runtime 或控制面**。目标路由解析、真实调用方授权、`/system/**` 系统边界、调用方身份传播与审计均由宿主强制实施；网关自身是 `trust_class=system` 插件（`plugins/common` 自动作为系统信任来源发现），并且只能在真实调用的上下文中通过 HostApi v11 网关回调（`interfaces_list` / `gateway_invoke` / `gateway_audit`，自 v9 前缀引入）访问宿主能力。

## 2. 接口契约

### 2.1 方法请求/响应

| 方法 | 请求（JSON） | 响应（JSON） |
| --- | --- | --- |
| `discover` | `{ "query"?: string }` | `{ "services": [ServiceDescriptor] }` |
| `describe` | `{ "service": string, "method"?: string }` | `{ "service": ServiceDescriptor }` |
| `invoke` | `{ "service": string, "method": string, "payload"?: JSON Value, "timeout_ms"?: u64, "version"?: u32 }` | `{ "output": JSON Value }` |

请求结构均拒绝未知字段；请求负载为空（`payload` 为空字节）时按 `{}` 解析。

- `discover.query` 可选；提供时先去首尾空白，必须非空且最多 256 个字符（否则 `BAD_REQUEST`）。过滤大小写不敏感，匹配服务 `path`、`provider`、`description`，以及方法的 `name`、`kind`、`input`、`output` 和拼装描述 `input: ...; output: ...`。
- `describe.service` 支持有效（effective）路径或 logical 别名；路径经规范化后匹配，响应中的 `service.path` 回显规范化后的请求路径。`method` 可选，仅保留指定方法；过滤不到返回 `METHOD_NOT_FOUND`，服务不存在返回 `NOT_FOUND`。
- `invoke` 的可选扩展字段：
  - `payload` 缺省或为 `null` 时按 `{}` 处理；
  - `timeout_ms` 缺省为 `30000`，显式值必须在 `1..=300000` 之间，`0` 或超过上限返回 `BAD_REQUEST`；
  - `version` 可选；提供时必须等于目标接口的 `version`，否则返回 `VERSION_MISMATCH`。

### 2.2 服务与方法描述字段

`ServiceDescriptor`：

| 字段 | 说明 |
| --- | --- |
| `path` | 服务有效路径（`discover` 为 active effective route 路径；`describe` 回显请求的规范化路径） |
| `version` | 接口版本号 |
| `description` | manifest `provide` 块描述（为空时省略） |
| `provider` | 提供方插件 id |
| `methods` | `MethodDescriptor` 数组 |

`MethodDescriptor`：

| 字段 | 说明 |
| --- | --- |
| `name` | 方法名 |
| `kind` | 方法类型（如 `rpc`、`rpc_async`、`stream`、`subscribe`、`mmap`） |
| `description` | 固定为 `input: <input_type>; output: <output_type>` |
| `input_schema` | 由输入类型表达式与 manifest `struct` 定义生成的 JSON Schema；未知类型或超深递归返回 `{}` |

`discover` 返回的列表按 `path`、其次按 `provider` 升序排序。`describe` 只返回接口元数据与 `input_schema`，**不返回 state、config 或任何 payload 值**；`discover` 也只列出当前处于 `accepting` 状态的 active effective route 元数据，且调用方必须先获得网关授权。

## 3. 权限模型

调用链有两层身份与授权检查：

1. **进入网关**：真实调用方必须对 `/common/clevis-gateway` 拥有显式 grant 或 scope 继承 grant（`runtime.allows`），否则返回 `PERMISSION_DENIED`；若真实调用方是插件身份，其 manifest `import` 还必须覆盖 `/common/clevis-gateway`（按段边界匹配），缺失或未覆盖返回 `POLICY_DENIED`。
2. **HostApi v11 网关回调再次校验**：宿主在执行 `interfaces_list` / `gateway_invoke` / `gateway_audit` 时再次确认 `ctx.caller_id == "clevis-gateway"` 且该插件是 system identity；当前 invocation 的真实调用方必须存在且不是 `clevis-gateway` 自身；并重新校验真实调用方对 `/common/clevis-gateway` 的 grant 与 manifest `import`。上下文不满足时回调直接返回 `STATUS_PERMISSION_DENIED`。
3. **调用目标**：宿主 `runtime.gateway_invoke_authorized` 用 `runtime.allows(real_caller, target)` 检查真实调用方的显式与继承 grants，其中包含 `/system/**` 系统边界——普通插件即使权限表被误写 grant 也不能调用系统服务。网关禁止调用自身（`PERMISSION_DENIED`）。
4. **目标执行身份**：目标服务看到的 `caller_id` / `caller_mount` 是**真实调用方**而非 `clevis-gateway`；目标调用在真实调用方身份作用域内执行，嵌套调用身份继续按栈传播。
5. **import 约束**：调用方不需要在 manifest 中声明目标接口的 `import`（受控动态代理允许跨接口转发），只受“调用方 manifest import 覆盖 `/common/clevis-gateway` + 真实调用方对目标服务拥有 grant”约束；网关本身不声明 `import`，目标检查完全由宿主回调强制执行。

目标侧失败语义：目标不存在或接口元数据缺失返回 `NOT_FOUND`；方法不存在返回 `METHOD_NOT_FOUND`；目标方法不是一元 `rpc` 返回 `UNSUPPORTED`；接口版本不匹配返回 `VERSION_MISMATCH`；参数非法返回 `INVALID_ARGUMENTS`；超限返回 `PAYLOAD_TOO_LARGE` / `BAD_REQUEST`；调用超时返回 `TIMEOUT`；目标返回的 RPC 错误码原样透传（例如 `CANCELLED`）。

## 4. 错误码与限制

稳定大写错误码：

| 错误码 | 触发场景 |
| --- | --- |
| `BAD_REQUEST` | 请求 JSON 非法/含未知字段；service/method/query 为空或超长；路径非法；`timeout_ms` 越界（显式 `0` 或 `> 300000`） |
| `INVALID_ARGUMENTS` | `payload` 不符合方法输入 `TypeExpr`（缺字段、未知字段、类型/范围错误等） |
| `PAYLOAD_TOO_LARGE` | 请求 payload 序列化后或编码后的 bincode 超过 1 MiB（1,048,576 字节） |
| `NOT_FOUND` | 目标服务未路由、不在接口目录中，或 `describe` 的服务不存在 |
| `METHOD_NOT_FOUND` | 目标方法不存在（`invoke` 或 `describe` 的 method 过滤） |
| `UNSUPPORTED` | 目标方法 kind 不是 `rpc`（`rpc_async`/`stream`/`subscribe`/`mmap`） |
| `VERSION_MISMATCH` | 请求 `version` 与目标接口版本不一致 |
| `PERMISSION_DENIED` | 调用方缺少网关 grant、缺少目标 grant、越权访问 `/system/**`、调用自身，或 HostApi 调用上下文非法 |
| `POLICY_DENIED` | 插件调用方 manifest `import` 未覆盖 `/common/clevis-gateway` |
| `TIMEOUT` | 目标调用超过 `timeout_ms` |
| `CANCELLED` | 目标返回 `CANCELLED`（属于目标 RPC 错误码透传） |
| `INVALID_RESPONSE` | 目标输出无法按方法输出类型解码（未知类型、尾随字节、非有限浮点等） |

其他目标 RPC 错误码按目标返回的 `code`/`message` 原样透传；宿主内部异常（线程创建失败、worker 断开、编码失败等）使用 `HOST_ERROR` / `ENCODE`。

限制常量：

- payload 上限 1 MiB（1,048,576 字节），JSON 序列化与 bincode 编码后各检查一次；
- 超时默认 30,000 ms，最大 300,000 ms，有效范围 `1..=300000`；
- 输出反序列化时 collection（`list`/长度前缀）长度上限 100,000，防止恶意长度造成超大分配或空结构循环；
- schema 递归深度上限 32，超过深度返回 `{}`，并可截断递归 struct 定义；
- service 最长 512 字符，method 最长 256 字符，query 最长 256 字符。

## 5. JSON ↔ bincode 与 schema

编码/解码严格按 manifest 与生成的 `InterfaceTypeDef` 类型定义，与 bincode 1.3 的 `encode_typed` / `decode_typed` 字节布局兼容（结构体按字段声明顺序、无字段名；整数小端；长度与 `option` tag 使用 bincode 约定）。

| `TypeExpr` | JSON → bincode 编码 | bincode → JSON 解码 |
| --- | --- | --- |
| `bytes` | 见下文字节输入规则；前缀为 u64 LE 长度 | 前缀字节先尝试 JSON，再尝试 UTF-8 字符串，最后输出 `{"bytes_hex":"..."}` |
| `string` | JSON 字符串的 UTF-8 字节 + u64 长度 | UTF-8 字符串（非法 UTF-8 报错） |
| `bool` | `false`/`true` → `0`/`1` | `0`/`1` → `false`/`true`，其他值报错 |
| `i8/i16/i32/i64` | 有符号整数范围校验 + 小端定宽 | 小端定宽符号扩展 |
| `u8/u16/u32/u64` | 无符号整数范围校验 + 小端定宽 | 小端定宽 |
| `f32/f64` | 有限浮点数 + IEEE 754 小端 | 小端 IEEE 754，非有限值报错 |
| `list<T>` | u64 长度 + 依次编码元素 | u64 长度（≤100000）+ 依次解码 |
| `option<T>` | `null` → tag `0`；否则 tag `1` + 编码值 | tag `0` → `null`；`1` → 解码值；其他 tag 报错 |
| `Named` struct | 按 `struct` 字段声明顺序编码，未知字段拒绝；缺失 `option` 字段编码 `None`；缺失 required 报错 | 按声明顺序解码为对象（`option` 缺失即 `null`） |

`bytes` 输入规则：JSON 字符串按 UTF-8 原始字节写入；全部元素为 `0..=255` 整数的 JSON 数组按原始字节写入；其他 JSON 值按紧凑 JSON 字节写入，因此缺省 `{}` 得到字节 `"{}"`。`bytes` 输出先尝试解析为 JSON（例如原始 UTF-8 `"5"` 会解为数字 `5`），失败后尝试 UTF-8 字符串，再失败输出小写十六进制 `{"bytes_hex":"..."}`。

结构体与错误细节：

- 字段严格按声明顺序编码/解码；输入对象含未知字段报 `payload.<field>: unknown field`；缺少 required 字段报 `payload.<field>: missing required field`（`option` 字段缺失编码为 `None`）；
- 嵌套路径如 `payload.tags[1]: expected string`、`payload.count: integer out of range`；错误信息**不包含输入值**，避免敏感 payload 泄露；
- 输入 `null` 字段用于 `option<T>` 编码为 `None`；输出尾随字节、截断、非法 tag 等返回 `INVALID_RESPONSE`。

`input_schema` 生成规则：`string`→`{"type":"string"}`，`bool`→`{"type":"boolean"}`，整数→`{"type":"integer"}`，浮点→`{"type":"number"}`，`list<T>`→`{"type":"array","items":<T schema>}`，`option<T>`→`{"anyOf":[<T schema>,{"type":"null"}]}`，`bytes`→带说明的 `{"description": "..."}`；`Named` struct 内联展开为 `{"type":"object","properties":{...},"required":[...],"additionalProperties":false}`，其中 `option` 字段不进入 `required`。类型未定义或解析失败时返回 `{}`。

## 6. 审计

网关调用的审计事件由宿主 `gateway_audit` 回调写入：

- **强制 actor**：宿主用当前真实调用方作为 `actor`，插件无法伪造调用方身份；
- **action**：只接受 `gateway.discover`、`gateway.describe`、`gateway.invoke`；
- **outcome**：`ok` / `denied`（`PERMISSION_DENIED`、`POLICY_DENIED`）/ `error`（其他失败）；
- **target**：`discover` 为 `*`；`describe` 为 `service` 或 `service::method`；`invoke` 为 `<service>::<method>`（服务与方法均为空时回退 `invoke`，解析失败时同样记录可用标识）；
- **detail**：只包含 `mount=`、`count=`、`bytes=`、`code=` 等元数据，例如 `mount=/demo/gateway-client bytes=42`、`mount=/demo/gateway-client code=TIMEOUT`；宿主对 target/detail 过滤控制字符并截断到 512 个字符（空 target 记为 `-`）。**不写入 payload、query 原文或大 payload 内容**。

事件以 `APPEND` 方式追加到 `/system/nexusdb/control` 的 `append_audit`（SQL `audit` 表），可用如下命令查询：

```bash
clevis audit --action gateway.invoke
clevis audit --action gateway.discover
clevis audit --action gateway.describe
```

审计写入失败时宿主打印错误日志；插件忽略审计回调结果，因此**审计失败不会改变已执行调用的结果**。大 payload 调用即使成功也不会把内容写入审计（只记录响应字节数等元数据）。

## 7. HostApi 版本与兼容性（当前仅 v11）

> 当前宿主只实现 HostApi **v11**（`ABI_VERSION` 仍为 6，SDK/manifest/模板统一 `api_min=api_max=11`），不提供 v9/v10 兼容或降级。v11 是多实例/v-kernel 与 plugin-bridge/worker 两条分支合并后的统一布局，网关三回调位于网关前缀尾部，其后再追加 `vkernel_id` → `kernel_data_call` → `kernel_service_call` → `bridge_call`；网关三回调的偏移与语义见 `doc/rpc-v1.md`。任何 `api_min < 11` 的旧描述符都在协商阶段被 `AbiMismatch` 拒绝，必须用 v11 SDK 重新编译。

- `ABI_VERSION` 保持 `6`；当前 `HOST_API_VERSION = 11`；
- `HostApi` 在网关前缀之后 append-only 追加三个函数指针：`interfaces_list`、`gateway_invoke`、`gateway_audit`，不改变既有回调偏移；
- `clevis-rpc` 新增 `InterfaceCatalogEntry`、`InterfaceMethodSpec`、`InterfaceTypeDef`、`InterfaceTypeField`、`GatewayInvokeRequest`、`GatewayAuditRequest` 与 `GATEWAY_PLUGIN_ID` / `GATEWAY_SERVICE_PATH` / `GATEWAY_INTERFACE_VERSION` 常量，并提供 `interface_catalog(manifest, mount_override)` 按 `effective_services` 生成接口目录（含 effective/logical 路径、provider、描述、方法与类型定义）；
- `ReloadRequest` 末尾新增 `#[serde(default)] interfaces: Vec<InterfaceCatalogEntry>`：旧控制面 JSON 缺少该字段时缺省为空，reload 沿用旧 generation 的接口目录；插件 `PluginSpec` 新增 `interfaces`，宿主在 reload/remount 时重新生成并按 logical→effective 映射更新接口目录；
- SDK 在 `clevis-plugin-sdk/src/gateway.rs` 提供 `HostContext::interfaces_list()`、`gateway_invoke(service, method, payload, timeout_ms, version)`、`gateway_audit(action, target, outcome, detail)`。

## 8. 发现、打包与脚本

- `plugins/common/**` 由宿主发现流程自动识别为受信任系统来源（`trust_class=system`），网关无需外部签名即可装载；`plugins/example/gateway-client` 是普通插件（`trust_class=ordinary`），在 e2e 中作为网关调用方及 `/demo/gateway-client` 的 `echo` / `typed_echo` / `slow` / `cancelled` 目标，manifest 以 `import /common/clevis-gateway 1 optional` 声明依赖；
- 两个插件的 manifest/interface hash 与 RPC 常量已通过 `clevis rpc generate` 写入 `src/generated/rpc/mod.rs`；
- `scripts/demo.sh` 的 `clevis rpc generate` / `clevis rpc check` 列表已加入 `plugins/common/clevis-gateway` 与 `plugins/example/gateway-client`；
- `scripts/verify-storage.sh`、`scripts/verify-registry.sh`、`scripts/verify-package.sh`、`scripts/verify-extended.sh` 的 staging 目录都加入并链接 `plugins/common/clevis-gateway`，保证系统共享服务集合一致；
- 新增 `scripts/verify-gateway.sh` 作为网关端到端验收脚本。

## 9. 端到端验收

`./scripts/verify-gateway.sh` 覆盖：

1. 信任分类与路由：`clevis-gateway` 为 `trust_class=system`、路径 `/common/clevis-gateway`；`gateway-client` 为 `ordinary`、路径 `/demo/gateway-client`；
2. 无 grant 调用网关被拒绝（`PERMISSION_DENIED`）；
3. `discover` 返回活动接口元数据与 `input_schema`，不泄漏 `payload_value`，列表结构仅含约定字段；`query` 大小写不敏感过滤（如 `TYPED_ECHO`）；
4. `describe` 按服务/方法过滤，服务不存在 `NOT_FOUND`、方法不存在 `METHOD_NOT_FOUND`；
5. 仅 grant 但 manifest 未 import 网关的插件调用返回 `POLICY_DENIED`（不能靠 grant 绕过 import 策略）；
6. 未授权目标（`/common/registry list`）与系统服务（`/system/cli/status status`）经网关调用均被拒绝（`PERMISSION_DENIED`）；
7. 已授权目标的 typed（含 `option` 缺省/`null`）与原始 `echo` 调用成功；经 `/common/registry register` 注册条目后读取验证目标观察到的真实调用方 `owner=gateway-client`、`owner_mount=/demo/gateway-client`；
8. 非法参数（缺 `count`、类型错误）返回 `INVALID_ARGUMENTS` 且错误含 `payload.count` 路径、不泄露输入中的敏感标记；
9. 错误路径：`NOT_FOUND`、`METHOD_NOT_FOUND`、`VERSION_MISMATCH`、`TIMEOUT`（`timeout_ms=50` 调用 `slow`）、`CANCELLED`；
10. 大 payload 调用成功但审计输出不含 marker/大字符串等内容；
11. scope 继承 grant：`scope set /demo --default-grant /demo/gateway-client` 后撤销直接 grant，调用仍成功；
12. 审计：`gateway.discover` / `gateway.describe` / `gateway.invoke` 事件可经 `clevis audit --action ...` 查询，检查 actor、target、outcome（`ok`/`denied`/`error`）、`detail` 仅含 `mount=`/`bytes=`/`code=` 等且长度 ≤512，且不含 payload/secret 字段。

## 10. 限制与后续

- 网关只支持一元 `rpc` 方法；`rpc_async`、`stream`、`subscribe`、`mmap` 方法返回 `UNSUPPORTED`（异步/流式转发需后续 HostApi 与契约扩展）；
- 超时后宿主无法抢占目标插件的同步执行线程，目标线程会继续运行直至完成，副作用可能在返回 `TIMEOUT` 之后才完成；
- 网关自身不做确认或审批；高危调用确认由上层工具（例如 Agent 工具的 `confirmed` 参数等）负责；
- `version` 校验仅针对 `invoke` 的可选扩展字段，不提供该字段时保持香蕉（banana）现有调用契约不变；本轮不修改 banana 插件；
- 普通插件仍不能访问 `/system/**`，网关不会放宽任何授权或系统边界；
- `discover` 只列出 active effective route 的接口元数据，且需要网关 grant；不返回任何 payload、state 或 config 值。