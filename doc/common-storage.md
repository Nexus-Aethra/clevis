# /common 共享服务、storage 抽象与生命周期接口

- 状态：已实现
- 日期：2026-12-22
- 关联：`doc/rpc-v1.md`、`doc/storage-plugin.md`、`doc/ui-bridge.md`、`doc/clevis-gateway.md`

## 1. /common 路径组

`/common/**` 是与 `/system/**` 并列的受保护共享服务命名空间，用来承接“所有插件都可以用”的公共能力：

- `plugins/common/<name>` 目录与 `plugins/sys/<name>` 一样属于宿主受管来源（`host_system_source`），其中的插件以 `trust_class=system` 装载，不需要额外签名；
- 普通插件不能挂载或提供 `/common/**` 服务，也不能把普通插件 apply 到 `/common/**`；
- 普通插件只有在 manifest 中声明 `import /common/...` 且获得授权（`clevis grant <plugin> /common/storage`，或 scope 默认授权）后才能调用；
- 受信任插件（例如 `storage`）仍通过显式 bootstrap 授权访问 `/system/nexusdb/record`，调用方不直接接触 DB 与表名。

`plugins/common/storage`（crate `clevis-common-storage`，产物 `libclevis_common_storage.so`）挂载并提供 `/common/storage`；`plugins/example/storage-demo` 演示普通插件如何通过它持久化数据。

`plugins/common/clevis-gateway`（crate `clevis-common-gateway`，产物 `libclevis_common_gateway.so`）挂载并提供 `/common/clevis-gateway` v1，作为受信任系统插件提供 `discover / describe / invoke` 三个一元 `rpc(bytes) -> bytes` JSON 方法（受控接口发现与真实调用方 grant/import/系统边界校验的一元转发，附带 `gateway.*` 审计与 JSON↔bincode/schema 转换）。它同样属于 `plugins/common/**` 宿主受管系统来源，普通插件需显式/scope 继承 grant 且在 manifest 中 `import /common/clevis-gateway` 后才能调用。契约、权限模型与验收见 `doc/clevis-gateway.md`。

## 2. /common/storage

manifest 声明了结构化类型化接口（bincode）：

| 方法 | 请求 | 响应 |
| --- | --- | --- |
| `put` | `StoragePutRequest { path, key, payload: bytes }` | `bool` |
| `get` | `StorageGetRequest { path, key }` | `StorageGetResponse { found, payload }` |
| `delete` | `StorageDeleteRequest { path, key }` | `bool` |
| `list` | `StorageListRequest { path, prefix }` | `StorageListResponse { keys }` |

### 2.1 权限与调用方隔离

- storage 的 bootstrap 授权为 `storage -> /system/nexusdb/record`，其 manifest 导入并调用 NexusDB 的 `put/get/delete/list`；
- storage 在执行时通过 `HostContext::caller_id()` 与 `HostContext::caller_mount()`（HostApi v8 新增）识别调用方；
- 对普通挂载插件，请求的 `path` 必须位于调用方当前生效 mount 内（含 mount 本身或其子路径），否则返回 `PERMISSION_DENIED`；
- 内部身份 `host` / `cli` / `cli-control` 可传入任意规范化路径（用于管理与验收）。

### 2.2 path → table（namespace）映射

请求中的 `path` 经规范化后，按字节做无碰撞编码映射为 NexusDB `records` 表的 `namespace`：

1. 前缀 `path_`；
2. ASCII 字母、数字、`.`、`-` 原样保留；
3. 其余字节（包括 `/` 与 `_`）编码为 `_XX`（小写十六进制）。

例如 `/demo/storage-demo` → `path__2fdemo_2fstorage-demo`。因此 `/demo/a_b` 与 `/demo/a_5fb` 也不会碰撞。调用方只写自己的 path/key/payload，不需要知道数据库名、表名或 namespace；storage 负责后续 NexusDB 记录读写（`schema_version=1`）。

## 3. initial 生命周期接口

manifest 顶层可声明插件自定义的初始化接口块（必须在 `plugin` 声明之后）：

```clevis
initial {
  description Plugin-defined initialization interface called externally
  rpc bootstrap(bytes) -> bytes
  rpc seed(bytes) -> bytes
}
```

- 解析为虚拟服务 `/common/initial/<plugin_id>`，所有方法由插件自行设计并在 `Plugin::invoke` 中按 `provides::common_initial_<plugin_id_sanitized>` 常量处理；
- 至少声明一个方法；仅允许插件提供自己的 ID 路径（例如 `/common/initial/<自身 id>`），其他 `/common/initial/**` 与顶层 `/initial/**` 保留；
- bootstrap 授权 `cli -> /common/initial`，外部可通过 `clevis call /common/initial/storage-demo bootstrap --payload ...` 触发插件定义的自定义初始化方法；`storage-demo` 的初始化逻辑会把传入负载通过 `/common/storage` 持久化到自己的表，之后可用 `load` 读回；
- **标准自动恢复钩子**：方法名必须严格为 `rpc initial(bytes) -> bytes`（签名不符会在 manifest 校验阶段拒绝）。宿主在插件成功加载（`load_plugin`）、热重载候选提交前（`reload_plugin`）自动向该 generation 的每个实例发送 `initial`，负载为 JSON `{"plugin_id","reason","version","previous_version","timeout_ms"}`：`reason` 为 `load` / `reload` / `rollback`，`reload` 时 `previous_version` 为旧版本号，`load` 时为 `null`；等待上限为 `drain_timeout_ms`，失败或超时会中止本次加载/重载并关闭候选 generation；
- 自动 `initial` 与普通插件调用使用同一套权限模型，通过 `import` 调用 `/common/storage` 等依赖前需已具备授权；`cli`/`host` 负责触发钩子；其他自定义 `initial` 方法不会自动调用，仍仅供外部调用；
- 自动 `initial` 在候选路由提交之前执行，并会占用该 generation 的本地实例池（`concurrency` 个实例逐个调用）；回调中不要通过 RPC 调回自身 provide 路由（可能 `NOT_FOUND` 或等待实例死锁），需要初始化内部状态时直接调用内部函数或访问依赖服务（如 `/common/storage`）；
- 典型状态交接模式：插件把内存中间状态放在实例内，声明标准 `close` 与 `initial`；`close` 在更新前把需要保留的状态写入 `/common/storage` 等持久存储，随后新 generation 的自动 `initial` 读回并恢复。无需手动调用 `/common/initial/<id> initial`。

## 4. close 生命周期接口

`clevis rpc generate` 支持顶层 `close` 块，生成 `/common/close/<plugin_id>` 虚拟服务：

```clevis
close {
  description Graceful shutdown hook called before unload or retirement
  rpc close(bytes) -> bytes
}
```

- 必须恰好声明一个 `rpc close(bytes) -> bytes` 方法；
- 生成的 `provides::common_close_<plugin_id_sanitized>` 模块包含 `PATH` 与 `CLOSE` 常量；
- 宿主在 generation 退役或热更新交接前，向该 generation 实例池中的每个实例发送 `close` 调用，负载为 JSON：`{"plugin_id","reason","timeout_ms"}`，`reason` 为 `unload` / `reload` / `rollback`；
- **重载同步交接**：`reload_plugin` 先阻断旧 generation 的新租约、等待活跃调用排空并同步执行旧插件的 `close`，再迁移状态、执行新 generation 的自动 `initial`，全部成功后才切换路由并提交。交接期间解析到该旧 generation 的新调用会等待交接完成；若旧插件在 `close`/回滚 `initial` 中通过 RPC 调用自身路由，会立即得到 `POLICY` 错误而不是等到超时；
- **失败语义矩阵**：
  - drain 超时：取消交接并恢复旧 generation 为 `accepting`（不调用 `close`，旧代继续服务）；
  - `close` 返回错误：中止更新，旧 generation 清除 `close_notified` 并恢复 `accepting`（旧代继续服务）；
  - `close` 超时：旧 generation 标记 `resident_retired`（不再接受新调用，不强行 `dlclose`），返回超时错误；
  - 候选加载/校验/迁移/`initial` 失败：关闭候选；若旧代已执行过 `close`，先恢复旧代（远端先恢复 worker 槽）并调用旧代 `initial(reason="rollback")`，成功则旧代恢复 `accepting`；若旧 worker 槽或旧代 `initial` 恢复失败，旧代标记 `resident_retired`，返回包含 `rollback failed` 的错误（fail-closed）；
- **远端 worker generation**：worker 每个插件只有一个槽位，重载候选会覆盖旧槽，因此旧远端 generation 的 `close` 会在加载候选覆盖 worker 槽位之前执行；候选失败时恢复旧 worker 槽并调用旧 generation 的标准 `initial`（`reason=rollback`），恢复失败按上面的失败矩阵标记 `resident_retired`；
- **卸载**：`unload_plugin` 在排空活跃调用后同步发送 `close`；`unload --force` 跳过 close 信号；没有 `close` 块的插件保持原行为；
- **回滚**：`rollback_plugin` 同样先阻断当前 generation 新租约并排空活跃调用，同步执行当前 generation 的 `close`（reason `rollback`）持久化现场，再恢复旧 generation（本地已 close 的旧代或远端 generation 会恢复 worker 槽并调用其标准 `initial(reason=rollback)` 恢复状态）；成功后当前 generation 放入 retired 列表由 reaper 在 `retire_delay_ms` 后回收。失败语义：当前代 drain 超时保持 `accepting`；当前代 close 报错恢复 `accepting`；当前代 close 超时标记 `resident_retired`；旧代恢复/initial 失败时恢复当前代（仅当远端 worker 槽确实被 previous 覆盖/current close 已执行时才重载或 initial，避免无谓重置仍在运行的远端状态），当前代恢复失败则标记 `resident_retired` 并返回 `rollback failed` 错误；rollback 期间会 pin 住 previous，防止此前 reload 的 reaper 在交接窗口提前卸载它；
- 调用在独立 `clevis-close-<id>` 线程中执行，最多等待 `drain_timeout_ms`；超时后不会强行 `dlclose`，而是标记 `resident_retired`，避免插件内部线程仍在运行时卸载动态库；成功执行后本地实例返回实例池，以支持失败回滚继续提供旧 generation。

`storage-demo` 的 close 处理器把关闭原因写入 `/common/storage`（key `closed`），因此可在 reload/卸载后验证优雅关闭确实执行并落盘。

## 5. /common/registry

`plugins/common/registry`（crate `clevis-common-registry`，产物 `libclevis_common_registry.so`）挂载并提供 `/common/registry`，用于保存插件声明/注册的 launch intent 与元数据条目：

| 方法 | 说明 |
| --- | --- |
| `register` | 注册或更新条目；`owner` 为空时自动绑定调用方，高权限身份（`host`/`cli`/`cli-control`）可显式指定目标 owner |
| `remove` | 删除自己的条目；高权限身份可跨 owner 删除 |
| `list` | 按 owner / kind / id 前缀列出公开条目 |
| `resolve` | 按稳定 id 解析 launch 条目，返回 `{found, entry}` |

- **命名空间隔离**：普通插件只能写 `owner = caller_id` 的命名空间；跨 owner 写入/删除返回 `PERMISSION_DENIED`。条目中的 `owner_mount` 自动记录调用方当前 effective mount（通过 `HostContext::caller_mount()`，例如 `storage-demo` 注册时记录 `/demo/storage-demo`）。
- **稳定 id**：`kind=launch` 的条目 id 在所有 owner 间全局唯一，冲突返回 `CONFLICT`，便于桌面启动器用稳定 id 解析；其他 kind 仍按 owner 命名空间隔离。
- **持久化**：registry 通过 manifest 导入 `/common/storage`，bootstrap 授权 `registry -> /common/storage`；v2 以 `entry-v2/<owner>/<id>` 为 key 存入路径 `/common/registry` 对应的表，宿主重启后条目保留。
- **宿主引导授权**：bootstrap 额外授予 `cli` / `host` 访问 `/common/registry` 与 `/common/storage`（用于桌面/CLI 读取、迁移和高权限运维）；普通插件调用前仍需显式 grant 或 scope 默认授权。
- `scripts/verify-registry.sh` 覆盖 owner 隔离、高权限代管、launch id 冲突与解析、跨 owner 删除拒绝以及重启持久化。
- **registry v2 与迁移**：接口版本为 2、插件状态 schema 为 2；entry 新增显式 `localized` 标题/描述、`icon_png`、`package` 元数据与可选 `socket`。v1 记录仍保存在 `entry/<owner>/<id>`，首次读取时迁移到 `entry-v2/<owner>/<id>` 并补齐默认包元数据，旧 key 随后删除。自动启动状态不修改 registry v2 schema/存储 key，因此已有 v1/v2 条目（含迁移后的记录）保持完全兼容，读取/列表/解析/打包行为不变。
- **自动启动注册表（独立持久化存储）**：宿主维护 `<autostart_dir>/<entry-id>.json`（schema version 1，`AutostartRecord { version, entry_id, owner, title, package, package_version, source, registered_at_ms }`）。`autostart_dir` 优先级为 `--autostart-dir` > `clevis.conf` 的 `autostart_dir` > `CLEVIS_AUTOSTART_DIR` > `<data_dir>/autostart`，运行期不可变；目录 0700/文件 0600，临时文件 + rename 原子写。损坏、版本不支持或文件名与 `entry_id` 不一致的记录在列表/启动时被跳过并记录日志，不会变成 `CORRUPT` 或阻塞其他入口。宿主控制方法提供 `autostart.list`、`autostart.enable`、`autostart.disable` 与 `launch.entries`（合并 registry launch 入口和自动启动状态）、`launch.package`（复用 `clevis-package` 构建安装包）；CLI 对应 `clevis autostart list|enable|disable`，安装包的安装/卸载脚本登记/清理同一记录格式。host `serve` 每次启动在 runtime 就绪后、控制 socket 绑定前按与 `clevis launch` 相同的受控 `cli` 身份链路执行一次自动启动周期（禁用跳过、失败/缺失记录审计但不阻塞后续），详见 `doc/desktop-packaging.md`。
- **桌面打包**：`clevis registry package` 从 registry 读取入口并构建 DEB、RPM、Windows NSIS 或 portable 包（包内嵌入 `autostart.json`，安装/卸载脚本登记/清理自动启动）；设置中心“启动引导”分类页通过宿主控制方法 `launch.entries`/`launch.package`/`autostart.*` 列出入口并从 UI 生成安装包；`clevis launch` 通过宿主控制方法解析并调用入口。格式、目录选择、自动启动机制、Windows 边界与语言方案见 `doc/desktop-packaging.md`。

## 6. 验收

`./scripts/verify-storage.sh` 覆盖：

- `./scripts/verify-registry.sh` 验证 `/common/registry` 的 owner 命名空间写入隔离、高权限代管、launch id 冲突与解析、跨 owner 删除拒绝和重启持久化（registry v2 结构与 v1 迁移保持兼容）；
- `./scripts/verify-package.sh` 验证安装包内自动启动登记的生成、portable 安装登记/卸载清理及 host 重启触发；`./scripts/verify-autostart.sh` 验证 `clevis autostart` 控制面、host 每次启动自动触发、重启再次触发、禁用/失败不阻塞后续入口以及移除后停止触发；

1. snapshot 中 storage 为 `trust_class=system`、路径 `/common/storage`；storage-demo 为 `ordinary` 且服务含 `/demo/storage-demo`、`/common/initial/storage-demo`、`/common/close/storage-demo`；
2. storage-demo 通过 storage 完成 `store/load`；直接按同一 path 调用 `/common/storage get` 读到同一份数据，证明 path 映射透明；
3. 挂载插件传其他路径被拒绝（路径隔离）；
4. `/common/initial/storage-demo bootstrap` 由外部调用并持久化；
5. `plugin reload` 与 `plugin disable` 期间 close 钩子写入持久记录（reason 分别为 `reload` / `unload`）；
6. 宿主行为单测覆盖 handoff 门会阻塞新租约直到交接完成；标准 `initial` 签名校验与自动调用契约见 `doc/rpc-v1.md` 与本节。
