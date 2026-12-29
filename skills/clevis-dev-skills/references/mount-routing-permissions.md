# 挂载路径、命名空间、权限与声明式 Apply

> 基线：2026-12-29 `main`。源码：`crates/foundation/clevis-manifest/src/{path.rs,manifest.rs,bundle.rs}`、`crates/foundation/clevis-rpc/src/lib.rs`、`crates/runtime/clevis-core/src/runtime/{routing.rs,permissions.rs,invoke.rs}`、`crates/app/clevis-host/src/{system/discovery.rs,system/startup.rs,apply/*.rs,config.rs,control/*.rs}`。

## 目录
1. 路径规范化与段边界
2. logical path vs effective path（mount 映射算法）
3. 路由表与解析顺序
4. 冲突规则与受保护命名空间
5. 目录布局、发现与 trust
6. 权限模型：调用一个服务的完整条件
7. 声明式 YAML apply
8. 配置与启动默认值
9. 共享服务与网关对插件作者的约定

## 1. 路径规范化与段边界

`normalize_path`（`clevis-manifest/src/path.rs`）：
- 必须以 `/` 开头，否则非法。
- 按 `/` 分段：空段（重复斜杠、尾斜杠）忽略；`.` 段忽略；`..` 段直接拒绝；任何段包含 `..` 子串也拒绝；含空白或 NUL 的段拒绝。
- 根 `/` 规范化为 `/`；`/demo//echo/` → `/demo/echo`；`/demo/./echo` → `/demo/echo`；`/demo/../x`、`/demo/a..b`、`demo/echo` 均非法。

段边界 `is_path_within(parent, child)`：
- `/demo` 覆盖 `/demo/echo`（子树）；**不覆盖** `/demo2`；`/` 覆盖所有绝对路径。
- grant 匹配与 import 覆盖都使用这套段边界语义（另支持 grant 结尾 `/**` 写法，规范化后等价子树根）。

## 2. logical path vs effective path（mount 映射算法）

- **logical path**：`plugin.clevis` 中 `provide` 写的路径。它是插件代码/生成常量、`import` 声明、manifest 授权、IDL/目录中的稳定逻辑名。
- **effective path**：运行时真正注册到路由表、供外部请求使用的路径。
- **declared mount**：清单的 `mount`；**effective mount**：实际生效的 mount（host 记录的 `plugins.mount` / `apply` 的 `spec.mount` override，省略时等于 declared mount）。

映射（`Manifest::effective_services(mount_override)`）：
1. 取 effective mount；
2. 对每个 provide logical path：若在 declared mount 之下，取 mount 之后的 suffix 拼到 effective mount 下；否则 effective 保持原路径（普通插件随后会被"service 必须在 mount 下"的运行时校验拒绝）；
3. 产出 `EffectiveService { logical_path, effective_path, ... }`。

示例：

| declared mount | provide logical | override mount | effective path |
|---|---|---|---|
| `/demo` | `/demo/echo` | 无 | `/demo/echo` |
| `/demo` | `/demo/echo` | `/team/alpha/a` | `/team/alpha/a/echo` |
| `/demo` | `/demo/echo/sub` | `/mnt/d` | `/mnt/d/echo/sub` |

生命周期路径（`/common/initial/<id>`、`/common/close/<id>`）不在 mount 下，保持原路径并作为普通插件的例外允许注册。

**重要**：mount override 只改 effective 路径，不改 logical path；插件代码与 `import` 仍用 logical 路径（`request.service` 在路由后会被改写成 logical）。remount 由 `apply`/reload 立即重建路由并持久化，旧 generation draining 期间保留旧路由。

## 3. 路由表与解析顺序

Runtime 同时维护 `routes`（key=effective path）与 `logical_routes`（key=logical path）。一元调用解析（`runtime/invoke.rs`）：

1. 请求协议版本检查（RPC v1），失败 `UNSUPPORTED_VERSION`。
2. `PermissionStore.allows(caller, service)` → 失败 `PERMISSION_DENIED`。
3. 若 caller 是插件：`authorize_interface`（own provide 或 manifest import 覆盖）→ 失败 `POLICY_DENIED`。非插件身份（`host`/`cli`/`cli-control` 等）跳过此层。
4. 先精确查 effective route；找不到再精确查 logical route；无路由 `NOT_FOUND`；generation 非 accepting/已退役则 `GENERATION_RETIRED`/`NOT_FOUND`。
5. 命中后把 `request.service` 改写为该 route 的 logical path，交给插件实例。stream 入口同样做 `allows` + `authorize_interface`。

要点：
- 路由是**完整路径精确匹配**，没有 `/demo` → `/demo/*` 前缀分发。`/demo` 与 `/demo/echo` 是不同 key。
- effective 优先是为了 remount 后新路径优先，同时兼容直接按 logical 路径调用。
- 多 provider 按 `priority` 选高者（同 provider 同路径 reload 替换允许）。

## 4. 冲突规则与受保护命名空间

**mount 重叠**（`validate_spec_against_plugins`）：两个非空 mount 若互为段边界前缀（如 `/demo` 与 `/demo/sub`）→ 拒绝（`mount ... overlaps ...`）；`/demo` 与 `/demo2` 不冲突。与 priority 无关。

**provider 冲突**：同一服务路径被不同插件提供：priority 不同时高 priority 胜出；priority 相同 → provider conflict。冲突检查同时作用于 effective 与 logical 路由。

**受保护路径**：
- `/system/**`：固定系统根。普通插件不能 mount/provide；只有 `trust_class=system` 插件或宿主内置可提供。普通插件即使有（错误写入的）grant，`PermissionStore.allows` 仍拒绝（caller 必须是 `host`/`cli` 或 system 插件）。
- `/common/**`：共享系统服务命名空间（`/common/storage`、`/common/registry`、`/common/clevis-gateway`、`/common/plugins-repo`、`/common/cicd`）。普通插件不能 mount/provide `/common/**`；例外是自己 id 的 `/common/initial/<id>`、`/common/close/<id>`。普通插件通过 `import` + grant 调用这些服务。`plugins/common/**` 目录下的插件是系统来源。
- `/initial/**`、`/close/**`：遗留保留根，普通插件不可注册。
- `/ui`：**不是** manifest/runtime 保留根；只是 UI 约定。`ui-bridge` 用可选 `import /ui 1` 聚合 `/ui/<plugin-id>` 回调。
- apply 的 `validate_mount` 拒绝 `/system`、`/common`、`/initial`、`/close` 前缀。

## 5. 目录布局、发现与 trust

`plugin_dir` 下递归发现（`system/discovery.rs`）：
1. 目录含 `bundle.clevis` → 解析 bundle，把成员目录作为 source，**停止继续递归**；
2. 否则含 `plugin.clevis` → 作为单插件 source，**停止继续递归**；
3. 否则递归子目录（点开头的目录跳过）。

发现的每个 source：
- 必须有 `plugin.clevis`；插件目录内必须**恰好 1 个 `.so`**：先找根目录 `*.so`，没有再找 `lib/*.so`；0 个或多个 → 报错（host 启动发现阶段 fatal：`expected exactly one .so in <dir>, found N`）。
- 计算库 SHA-256 作为 `artifact_hash`。
- **trust_class**：
  - 位于 `<plugin_dir>/sys/**` → `system`；
  - 位于 `<plugin_dir>/common/**` → `system`（并要求清单 mount 在 `/common` 下；`plugins/common/storage-data` 这类 kernel-public 构件通常由内核/打包流程特殊加载，不应当作普通 common 目录扫描）；
  - 其他目录 → `ordinary`。
- 布局可以是分类目录（`plugins/example/plugin-a/`、`plugins/sys/nexusdb/`）或扁平（`<plugin_dir>/plugin-a/`）；`.so` 可以是符号链接。

**系统插件**：`trust_class=system` 的来源包括受管目录 `sys/**`、`common/**`，以及通过 `clevis plugin admit <id> --mount /system/<path>` 签名验证后提升的插件。`/system` 无法由普通 grant/apply 改动。

Kernel 宿主（唯一 `clevis-host serve`）按 `--plugin-dir` 构建 catalog；默认实例需要 kernel-public 服务 `nexusdb` / `storage-data`（由 `sys/nexusdb`、`common/storage-data` 提供）；`plugin-bridge` 存在时按 v-kernel 自动注入私有 bridge socket。旧 HostSystem 的 `sys/cli-control` 控制面与强制发现逻辑已删除。

## 6. 权限模型：调用一个服务的完整条件

### 6.1 两层闸门

**第一层：PermissionStore（grant / scope 继承）→ `PERMISSION_DENIED`**

- 直接 grants：SQL `grants(plugin_id, service)`；运行时 `ArcSwap` 保存。
- 匹配：grant 路径规范化（拒绝 `/` 根与中间通配；允许结尾 `/**` 归一为子树根）；按段边界覆盖子树（`/team/alpha` 覆盖 `/team/alpha/a`，不覆盖 `/team/alpha2`）。
- 继承 grants：由 `scope_policies` 计算——scope 是聚合节点路径，其 `default_grants` 授予所有挂载在该子树内且 trust 匹配的插件。有效权限 = 显式 + 继承 + 内部 bootstrap。
- `/system/**` 额外身份限制（见 §4）。
- 管理：`clevis grant <caller> <path>` / `revoke`（`revoke` 只删直接 grant，响应给 `effective`）；`clevis scope list|get|set|remove`。
  - `scope set <path> --default-grant <p>... [--trust ordinary|system]`：`--trust` 是**信任类别**不是 `trust_policy`；普通作用域必须 `ordinary`，`/system` 作用域必须 `system`；scope 必须匹配 `/system` 或某个现存插件 mount；system scope 不能把 `/system/cli/grant|revoke` 放进默认 grant。
  - 内部 bootstrap 默认授权（不是普通插件的权限）：`cli` 拥有 `/system/cli/{grant,revoke,reload,status,snapshot}`、`/ui/bridge`、`/ui/render`、`/common/initial`、`/common/registry`、`/common/storage`、`/system/plugin-bridge/control`；`host` 拥有 `/common/registry`、`/common/storage`、`/system/plugin-bridge/control`、`/system/nexusdb/{host,control,record,kv,admin}`；`storage` 拥有 `/system/nexusdb/record`；`registry` 拥有 `/common/storage`；`cli-control` 同 `cli` 拥有五个 `/system/cli/*` 精确服务。`/common/plugins-repo`、`/common/cicd` 等内核插件需要显式给 `cli`/`cicd`/`plugins-repo` 等 caller 授权（manifest import 不自动授予）；系统插件自身 import 的 `/common/storage` 等也需显式 grant 或 scope 继承。
  - 控制面校验：非 `host`/`cli`/system 身份不能执行 grant；普通插件目标不能授予 `/system/**`；普通插件 grant 给 `/common/**` 允许但仍受第二层约束。

**第二层：manifest fail-closed（仅插件 caller）→ `POLICY_DENIED`**

`authorize_interface`：
1. 非插件身份（`host`/`cli` 等）跳过；
2. 目标是 caller 自己 provide 的服务 → 允许；
3. 否则必须存在一个 manifest `import` 路径按段边界覆盖目标 logical path；
4. 否则 `POLICY_DENIED`。

这是**路径级**授权，不校验方法名/签名/版本匹配（版本兼容由依赖解析/代码生成/构建负责）。

**第三层：路由**（§3）→ `NOT_FOUND`。

### 6.2 调用条件清单

外部/Agent 身份（如 `cli`，通过 `clevis call --as cli`）调用 `service` 成功需要：
1. RPC 版本匹配；
2. caller 对 `service` 有显式或 scope 继承 grant（`/system/**` 要求 caller 为 host/cli/system 插件）；
3. `service` 有 effective 或 logical 路由且 provider 已激活（非 pending/disabled/draining）；
4. 方法存在且 kind 匹配调用方式。

插件 A 调用插件 B 的 `service` 额外需要：A 的 `plugin.clevis` 里有覆盖该 logical 路径的 `import`（以及 A 被 grant 该路径；scope 继承可提供 grant）。调用自己的 provide 不需要 import。

### 6.3 受控网关 `/common/clevis-gateway`

- 系统插件 `clevis-gateway`，提供 `/common/clevis-gateway` v1，方法 `discover(bytes)->bytes`、`describe(bytes)->bytes`、`invoke(bytes)->bytes`，请求/响应均为 UTF-8 JSON。
- 权限：真实调用方需对 `/common/clevis-gateway` 有 grant；若调用方是插件，还需 manifest `import` 覆盖 `/common/clevis-gateway`（`POLICY_DENIED`）。转发目标时宿主按**真实调用方**再次检查 `allows`（含 `/system/**` 边界）并禁止调用自身；目标看到的 `caller_id`/`caller_mount` 是真实调用方。网关不绕过权限。
- 请求格式：
  - `discover`: `{"query"?: string}` → `{"services":[ServiceDescriptor]}`
  - `describe`: `{"service": string, "method"?: string}` → `{"service": ServiceDescriptor}`
  - `invoke`: `{"service": string, "method": string, "payload"?: JSON, "timeout_ms"?: u64, "version"?: u32}` → `{"output": JSON}`
- 只支持一元 `rpc`（`rpc_async`/`stream`/`subscribe`/`mmap` 返回 `UNSUPPORTED`）；payload/编码后 bincode 上限 1 MiB；`timeout_ms` 默认 30000、范围 1..=300000；JSON ↔ bincode 按清单 `TypeExpr` 转换（`bytes` 字符串按 UTF-8 原始字节、整数数组按原始字节、其他按紧凑 JSON；输出先尝试 JSON 再 UTF-8 再 `{"bytes_hex":"..."}`）。错误码：`BAD_REQUEST`、`INVALID_ARGUMENTS`、`PAYLOAD_TOO_LARGE`、`NOT_FOUND`、`METHOD_NOT_FOUND`、`UNSUPPORTED`、`VERSION_MISMATCH`、`PERMISSION_DENIED`、`POLICY_DENIED`、`TIMEOUT`、`INVALID_RESPONSE`。完整契约见 `doc/clevis-gateway.md`。

## 7. 声明式 YAML apply

入口：`clevis apply -f FILE [--dry-run] [--prune] [--namespace NS] --socket S` → 控制面 `/system/host/apply`。

- `apiVersion` 必须是 **`clevis/v1`**（否则 `APPLY_ERROR: unsupported apiVersion: ... (expected clevis/v1)`）。
- `kind` 仅支持 **`Plugin`、`Grant`、`Delete`**。
- 多文档用 `---`；`metadata.name` 必填；`metadata.namespace` 可选（默认 `default`，`--namespace` 可指定/参与）。
- `--dry-run`：完整解析/规划/校验，返回动作列表但不执行（`snapshotSeq:0`）。
- `--prune`：只在本次涉及的 namespace 内，删除旧 applied 记录里本次未出现、且未被其他 namespace 占用的资源（实测 `action:"pruned"`）。
- 每次成功 apply 推进 `snapshotSeq` 并写审计。

### Plugin

```yaml
apiVersion: clevis/v1
kind: Plugin
metadata:
  name: plugin-a          # 必须等于 manifest 的 plugin id
  namespace: team-alpha
spec:
  manifest: plugins/demo/plugin.clevis   # 路径（相对 plugin_dir 解析），不是内联 DSL
  library: plugins/demo/libdemo.so       # 可选；省略则在 manifest 目录找唯一 .so
  mount: /team/alpha/a                   # 可选 mount override
  priority: 10                           # 可选；默认取 manifest
  concurrency: 4                         # 可选；默认取 manifest
  enabled: true                          # 可选，默认 true
  autoLoad: true                         # 可选，默认 true
```

- 新插件必填 `spec.manifest`；省略字段保留现有记录值（更新场景可只写 `spec.mount`）。
- 不支持管理 system 插件/保留 id（`host`、`cli`、`cli-control`、`nexusdb`）。
- desired-state 校验：mount 重叠、service 越出 mount、同 priority provider 冲突、required import 缺失/版本不匹配/冲突都会报 `APPLY_ERROR`。
- 示例错误：`APPLY_ERROR: mount conflict between plugin-b (/team/alpha/a) and plugin-a (/team/alpha/a)`；`APPLY_ERROR: plugin storage-demo: service /common/initial/storage-demo is outside mount /demo/storage-demo`。

### Grant

```yaml
apiVersion: clevis/v1
kind: Grant
metadata:
  name: plugin-a           # 被授权插件 id；没有 spec.plugin 字段
spec:
  services:                # 该插件的完整直接 grant 列表：整组替换，不是 merge
    - /demo/b
    - /common/storage/**
```

- `services: []` 表示清空该插件的直接 grant（实测 action `deleted`）。
- 禁止授予普通插件 `/system/**`（错误：`system services cannot be granted to plugins`）；`/common/**` 可授予但仍需插件 manifest `import`。

### Delete

```yaml
apiVersion: clevis/v1
kind: Delete
metadata:
  name: plugin-a
spec:
  targetKind: Plugin      # Plugin | Grant
```

删除 Plugin 会卸载 runtime 插件并移除其记录与 grant；删除 Grant 清空直接 grant。system/保留资源禁止删除。

## 8. 配置与启动默认值

### host conf（`clevis-host serve --config FILE`，`config.rs`）

行式 `key value`，`#` 注释，值可加引号；支持 `${VAR}` / `$VAR` 展开；相对路径相对**配置文件所在目录**（无配置时 Unix `base_dir="."`，Windows `base_dir=%LOCALAPPDATA%\Clevis`）。配置发现顺序：`--config` > `CLEVIS_CONFIG` > 平台默认文件（Windows `%APPDATA%\Clevis\clevis.conf`，若存在；Unix 当前目录 `clevis.conf`，若存在）> 默认值；优先级：命令行 flag > 配置文件 > 环境变量 > 默认。

| key | 默认 | 环境变量 |
|---|---|---|
| `plugin_dir` | `<base>/plugins` | `CLEVIS_PLUGIN_DIR` |
| `data_dir` | Unix `<base>/.clevis-data`；Windows `<base>/data` | `CLEVIS_DATA_DIR` |
| `autostart_dir` | Unix `<data_dir>/autostart`；Windows `%APPDATA%\Clevis\autostart` | `CLEVIS_AUTOSTART_DIR` |
| `control_socket` | Unix `<base>/.clevis-control.sock`；Windows `<base>/run/control.sock` | `CLEVIS_CONTROL_SOCKET` |
| `bridge_socket` | `<data_dir>/plugin-bridge.sock` | `CLEVIS_BRIDGE_SOCKET` |
| `db_shards` | `1` | `CLEVIS_DB_SHARDS` |
| `trust_policy` | `permissive`（`permissive`/`strict`） | `CLEVIS_TRUST_POLICY` |
| `trusted_keys` | 无（公钥文件路径） | `CLEVIS_TRUSTED_KEYS` |
| `retire_delay_ms` | `10000` | `CLEVIS_RETIRE_DELAY_MS` |
| `drain_timeout_ms` | `5000` | `CLEVIS_DRAIN_TIMEOUT_MS` |
| `default_concurrency` | `1` | `CLEVIS_DEFAULT_CONCURRENCY` |

配置发现顺序：`--config FILE` > `CLEVIS_CONFIG` > 平台默认文件（Windows `%APPDATA%\Clevis\clevis.conf`，若存在；Unix 当前目录 `clevis.conf`，若存在）> 默认值；显式 `--config`/`CLEVIS_CONFIG` 指向不存在文件直接 fatal。未知键会报错。

### profile conf（`clevis init` / `data-dir` / `repo` / `vkernel`）

配置根默认 `$HOME/.clevis`（`CLEVIS_HOME` 或 `--config-root DIR`；与 `--config FILE` 互斥）。仅 9 个键：`data_dir`（必须绝对路径且在 config-root 之外）、`control_socket`、`default_kernel_services`、`default_public_plugins`、`trust_policy`、`trusted_keys`、`retire_delay_ms`、`drain_timeout_ms`、`db_shards`。`clevis init --data-dir DIR` 写出最小 `clevis.conf`（0600，目录 0700）；profile 默认 socket = `<data_dir>/run/clevis-host.sock`。

## 9. 共享服务与网关对插件作者的约定

- `/common/storage` v1（`plugins/common/storage`，system）：`put(StoragePutRequest)->bool`、`get(...)->StorageGetResponse`、`delete(...)->bool`、`list(...)->StorageListResponse`。请求的 `path` 必须位于调用方自己 mount 内（storage 通过 `caller_id + caller_mount` 校验；`host`/`cli` 内部身份可管理任意规范化路径）；path 确定性映射到内部 namespace（`path_` 前缀，非字母数字`._-` 字符编码 `_XX`）。普通插件要使用：manifest `import /common/storage 1 { ... }` + 被 grant（如 `/common/storage/**` 或 scope 继承）。示例见 `plugins/example/storage-demo`。
- `/common/registry` **v2**（`register`/`remove`/`list`/`resolve`）：普通插件 import 时版本必须写 `2`；owner 命名空间写隔离；持久化经 `/common/storage`。
- `/common/clevis-gateway` v1：见 §6.3。
- `/system/nexusdb/*`：系统存储后端（`host`/`control`/`record`/`kv`/`admin`），普通插件不可调用；持久化状态用 `HostContext::state_*` 或 `/common/storage`。
- `/common/plugins-repo`：仓库库存/可移植包导出导入；`/common/cicd`：CI/CD 制品选择与构筑；详见 `repository-cicd-packaging.md`。
- `/system/plugin-bridge/control`：worker 进程组控制面，见 `worker-vkernel.md`（无独立 `clevis-worker` 二进制；由 plugin-bridge 内嵌运行时启动）。
- `/ui/*`：`ui-bridge` 通过可选 `import /ui 1` 聚合各插件在 `/ui/<plugin-id>` 的回调；`/ui` 非强制保留根，详见 `doc/ui-bridge.md`。