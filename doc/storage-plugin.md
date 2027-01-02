# NexusDB 系统存储插件（/system/nexusdb）

- 状态：已实现（SQL schema v3）
- 日期：2026-12-21
- 关联：`doc/clevis-design.md`、`doc/rpc-v1.md`

## 1. 定位

NexusDB 以原生系统插件形式打包为 `plugins/sys/nexusdb`（crate `clevis-system-nexusdb`，产物 `libclevis_system_nexusdb.so`），挂载在 `/system/nexusdb`。

宿主 `clevis-host` 不直接依赖 NexusDB；只有存储插件的 `.so` 链接 NexusDB。核心通过 `clevis_core::StateStore` 抽象访问持久状态，由宿主侧 `PluginStateStore` 适配器通过 RPC 转发到存储插件。

宿主启动时最先加载 `<plugin_dir>/sys/nexusdb`，再按依赖拓扑加载其他插件。

## 2. 服务

| 服务路径 | 后端 | 权限 | 说明 |
| --- | --- | --- | --- |
| `/system/nexusdb/host` | KV `kv` | 仅内部身份 `host` | `get/set/delete/list`，保存 `state\0...`、`config\0...` 并支持前缀列举 |
| `/system/nexusdb/control` | SQL 表 | 仅内部身份 `host` | 插件注册表（含 `trust_class`）、路径、权限、scope policies、快照（按 seq 读取/列举）、审计、applied resources |
| `/system/nexusdb/record` | SQL 表 `records` | `host` 与 bootstrap 授权的 `storage` | 带 `schema_version` 的结构化记录 `put/get/delete/list`（`/common/storage` 通过 path→namespace 映射使用） |
| `/system/nexusdb/kv` | KV `kv` | 仅内部身份 `host` | 通用原始 KV `get/set/delete/list` |
| `/system/nexusdb/admin` | SQL + KV | 仅内部身份 `host` | `flush`、`stats`、`schema` 状态查询 |

普通插件没有任何 `/system/**` 服务授权，也不能通过 `grant` 或 apply 获得：宿主回调与 apply 会拒绝向非内部身份授予系统路径服务。普通插件的持久化可直接通过 `host.state_get/set/delete`（经 `PluginStateStore` 转发到 `/system/nexusdb/host`），或经 `/common/storage` 的 path 映射接口间接使用 `/system/nexusdb/record`，详见 `doc/common-storage.md`。

`nexusdb` 是受保护系统插件，宿主拒绝在线 reload/卸载它，避免新旧 generation 同时打开同一个数据目录。

## 3. SQL + KV 混合布局

数据库名为 `clevis`。SQL 负责结构化控制面/记录，KV 负责不透明状态、配置与原始 KV。

### 3.1 SQL 表（schema v3）

- `plugins`：`plugin_id PK, version, mount, manifest_path, library_path, enabled, auto_load, artifact_hash, state_schema, priority, concurrency, declared_mount, trust_class, updated_at`
- `paths`：`path PK, plugin_id, kind(mount/service/mount+service), version`
- `grants`：`plugin_id, service, UNIQUE(plugin_id, service)`；`service` 为规范化路径（节点或子树前缀，`/**` 落库前归一为子树根）
- `scope_policies`：`scope PK, required_trust, default_grants TEXT(JSON array), updated_at`；预置 `/system`（`required_trust=system`、空默认授权）
- `records`：`namespace, record_key, format_version, schema_version, payload BLOB, updated_at, UNIQUE(namespace, record_key)`
- `snapshots`：`seq PK, timestamp_ms, reason, payload TEXT(JSON)`，保留最近 64 条，支持按 seq 读取
- `audit`：`seq PK, timestamp_ms, actor, action, target, outcome, detail`，记录控制面与鉴权操作
- `applied_resources`：`namespace, kind, name, spec_hash, UNIQUE(namespace, kind, name)`，记录 apply 管理的资源归属
- `meta`：`meta_key PK, meta_value`，保存 `schema_version` 等元数据

表在插件初始化时用 `CREATE TABLE IF NOT EXISTS` 幂等创建。嵌入式 SQL 执行器不支持 `ALTER TABLE`，迁移分两步：v1→v2 重建 `plugins`（新增 artifact_hash/state_schema/priority/concurrency/declared_mount）并创建 `audit`、`applied_resources`；v2→v3 再次重建 `plugins` 新增 `trust_class`（**迁移旧数据一律写 `ordinary`，绝不由旧 mount 推断系统信任**）并创建 `scope_policies`、预置 `/system`。`replace_paths`、`replace_all_paths`、`replace_grants`、`put_scope_policy`、`delete_scope_policy` 等写操作均在显式 SQL 事务中提交，保证宿主异常终止后 WAL 可重放。

### 3.2 KV 表（不透明数据）

KV 使用 table `kv`：

| 物理 key | 写入方 | Value |
| --- | --- | --- |
| `state\0{plugin_id}\0{key}` | `/system/nexusdb/host` | 插件私有状态字节（按插件前缀列出供状态迁移） |
| `config\0{plugin_id}` | `/system/nexusdb/host` | 插件配置快照字节 |
| `kv/{namespace}/{key}` | `/system/nexusdb/kv` | 任意二进制 value |

`namespace` 只允许 `[A-Za-z0-9._-]+`。旧版 `record/` KV 前缀不再使用，结构化记录改存 SQL `records` 表。

### 3.3 快照语义

每次启动、reload、rollback、unload/enable/disable、grant/revoke、apply、config 变更、install/update、snapshot restore 后追加一行 `ControlSnapshot` JSON（包含生效挂载、plugin 元数据、权限与状态 schema）并写审计。快照保留最近 64 条；`snapshot list/get/diff/replay/restore` 可读取历史、生成差异、dry-run 回放或恢复（需仍存在对应插件包与 manifest）。

## 4. 配置与插件目录

宿主配置文件默认为当前目录 `clevis.conf`，可通过 `--config PATH` 或环境变量 `CLEVIS_CONFIG` 指定。格式为简洁行式 DSL：

```conf
plugin_dir ./plugins
data_dir ./.clevis-data
control_socket ./.clevis-control.sock
db_shards 1
trust_policy permissive
trusted_keys ./trusted.pub
retire_delay_ms 5000
drain_timeout_ms 5000
default_concurrency 1
```

规则：

- 配置项优先级：CLI 参数 > 配置文件 > 环境变量兜底 > 默认值；
- 配置值支持字面量、`$VAR`、`${VAR}`；变量未设置或为空时启动报错；相对字面量路径相对于配置文件所在目录，CLI/环境变量相对路径相对于当前工作目录；
- 默认值：`plugin_dir=./plugins`、`data_dir=./.clevis-data`、`control_socket=./.clevis-control.sock`、`db_shards=1`、`trust_policy=permissive`、`retire_delay_ms=5000`、`drain_timeout_ms=5000`、`default_concurrency=1`；
- `db_shards` 必须为 `1..=available_parallelism()`；已有数据目录首次成功打开后写入 `.clevis-shards` 标记，后续配置不一致直接失败，禁止原地修改 shard 数；
- 配置热重载（`config.reload`）只应用可变项（信任策略、密钥路径、延迟、默认并发），拒绝修改 `plugin_dir`、`data_dir`、`control_socket`、`db_shards`；
- `clevis.conf` 只做 bootstrap 定位，不覆盖 DB 控制面；普通插件 config 首次或显式提供时写入 DB，后续启动继承；`nexusdb` 与 `cli-control` 的派生配置不持久化；
- `trust_policy` 为 `permissive`（允许未签名但拒绝坏签名）或 `strict`（普通插件必须有受信有效签名）；`trusted_keys` 指向可信公钥列表文件。

插件目录布局：

```text
<plugin_dir>/
  sys/nexusdb/
    plugin.clevis
    libclevis_system_nexusdb.so
  sys/cli-control/
    plugin.clevis
    libclevis_cli_control.so
  common/storage/
    plugin.clevis
    libclevis_common_storage.so
  <group>/<plugin-dir>/
    plugin.clevis
    <one .so>
  .clevis-packages/<plugin-id>/<version>-<hash12>/
    plugin.clevis
    <library>.so
    <library>.so.sig
  <bundle-dir>/
    bundle.clevis
    plugins/<group>/<plugin-dir>/
      plugin.clevis
      <one .so>
```

多插件仓库可在包根目录提供 `bundle.clevis` 作为显式索引（`bundle <id> <version>`、`description`、`plugins { ... }` 相对路径列表），每个插件目录仍保留自己的 `plugin.clevis`。发现阶段遇到顶层或子目录中的 `bundle.clevis` 时按清单顺序加载列出的插件，并不再递归扫描该 bundle 目录；路径相对 bundle 根目录解析，缺失清单、重复目录/插件 ID/mount/服务路径及路径逃逸（含符号链接逃逸）都会报错，错误信息带上 bundle 与插件路径。没有 `bundle.clevis` 的旧目录继续走原有递归发现。发现阶段跳过隐藏目录与 `.clevis-packages`，隐藏包仓库由 DB `plugins` 记录优先驱动；每个包目录恰好一个 `.so`，发现时计算 artifact SHA-256 并记录。`<plugin_dir>/sys/**` 与 `<plugin_dir>/common/**` 下的插件候选 `trust_class=system`，其余为 `ordinary`；现有 DB 的 `system` 记录只有在 artifact hash 未变且签名仍有效时才保留，否则 fail-closed。普通插件 manifest 声明 `/system` 挂载直接拒绝。`nexusdb` 始终最先加载，`cli-control` 位于受管系统目录并优先于普通插件；依赖按 import 拓扑排序，循环依赖按确定顺序打破，required import 缺失或版本不兼容时记录 pending/失败状态。

## 5. 启动流程

1. 解析配置，得到目录、socket、分片与信任策略；构造 TrustStore（可选加载可信公钥）；
2. 创建 Runtime，注入内存 bootstrap 权限：`host -> /system/nexusdb/*`，`cli/cli-control -> /system/cli/*`，`cli -> /ui/bridge`、`/ui/render`、`/common/initial`，`storage -> /system/nexusdb/record`；
3. 从 `<plugin_dir>/sys/nexusdb` 加载系统存储插件，传入 `{"data_dir": ..., "shards": N}`；
4. 运行 SQL schema 迁移，从 SQL `plugins` 恢复 DB 管理的记录（含 `.clevis-packages` 安装结果）；再扫描 `plugin_dir` 同步有差异的插件元数据；
5. 读取 SQL `scope_policies`（缺失时种子 `/system`）与 SQL `grants`，与 bootstrap 权限合并后原子替换 Runtime 显式权限；
6. 按 `record.trust_class` 校验 artifact hash 与签名（受管 `sys/**` 与 `common/**` 可免签名；其余系统插件必须已验证签名）；按依赖拓扑加载启用插件（`cli-control` 优先，已被预加载的 `nexusdb` 计入可用 provider）；
   - 启动/重载后按插件挂载点计算祖先 scope 的 `default_grants`，写入 Runtime 继承权限并用于 `effective_grants`；
7. 传入旧 `state_schema`，在新代上执行 `migrate_state`（仅当新插件声明更高 schema 且存在状态键时）；
8. 追加 `startup` 快照与审计；
9. `serve` 绑定 Unix control socket（0600）、生成 token 文件（0600）并开始监听。

## 6. 权限、认证与在线控制

- 权限模型：显式授权（`grants`）+ 聚合节点策略（`scope_policies`）+ 内部 bootstrap；有效权限 = 直接 + 继承，按段边界匹配；
- 内部身份 `host`、`cli`、`cli-control` 的 bootstrap 权限只在内存中存在，不写入 DB；系统插件显式授权可持久化（如 `storage -> /system/nexusdb/record`），普通插件的 `/system/**` 授权始终拒绝并在启动/同步时过滤；`/common/**` 为受保护共享命名空间，普通插件不可挂载或 provide，但可被授予调用；
- `trust_class` 显式分类：`system` 插件不能由 apply/install/update 管理；`plugin.admit` 校验签名与 hash 后将其挂入 `/system/<path>`，写入 DB/快照/审计；篡改库文件后重启报错 fail-closed；
- 运行时 `allows` 对 `/system/**` 二次校验调用方身份：内部身份或系统插件；普通插件即使权限表被错误写入也拒绝；
- 卸载/重载/回滚交接前，运行时向插件 `/common/close/<plugin_id>::close` 发送关闭信号，独立线程内最多等待 `drain_timeout_ms`；热重载会在旧 generation `close` 成功后自动调用候选的标准 `/common/initial/<plugin_id>::initial` 恢复内存状态，再切换路由；失败中止/回滚（drain 超时或 close 报错恢复旧代可服务，close 超时或旧代恢复失败则 `resident_retired` fail-closed，不强行 `dlclose`）；`rollback_plugin` 也同步 close 当前代并恢复旧代状态；`unload --force` 跳过 close；`initial`/`close` 声明规则见 `doc/common-storage.md`；
- 聚合节点 `scope_policies`：默认授权由挂载其下的插件自动继承；`scope set/remove` 实时重算；系统默认模板禁止覆盖 `/system/cli/grant|revoke`；
- 控制 socket 每次启动生成随机 32 字节 token 写入 `<socket>.token`（0600）、socket 自身 0600、新建父目录 0700；请求必须经过 `ControlEnvelope` 协议版本、peer UID（`SO_PEERCRED`）与常量时间 token 校验，失败返回 `AUTH_FAILED` 并写审计；
- CLI 支持 `--token`、`--token-file`、`CLEVIS_CONTROL_TOKEN` 或自动读取 `<socket>.token`；
- 控制方法由宿主 `/system/host/control` 处理：`snapshot.current`、`status`、`plugin.reload/rollback/unload/disable/enable/install/update/admit`、`scope.list/get/set/remove`、`snapshot.list/get/diff/restore`、`config.get/set/reload`、`audit.list`、`call`、`launch`、`launch.entries`、`launch.package`、`autostart.list/enable/disable`、`migrate.status`、`trust.verify`、`grant/revoke`、`backend.list`，以及 `/system/host/apply`；
- 宿主内核控制存储（`<data_dir>/stores/kernel-control`）的审计表按 `seq` 大端 key 存储：`audit.list` 沿 key 逆序只解码到满足 `limit`（及可选 `plugin_id`/`action` 过滤）为止，不扫描整表；审计表保留最近 20,000 条（软上限，最坏多 255 条），启动时及运行中每 256 次追加批量裁剪最旧记录，启动裁剪后会执行一次 store checkpoint 压缩 WAL；
- `plugin.unload` 强制停止时若活跃调用未在 drain 超时内归零，NativeBackend 不会悬空 destroy，而是标记 `resident_retired` 并报告原因；`disable` 同时停用/设为未启用，`enable` 设为启用并加载；
- `plugin.install/update` 从构建产物目录校验 descriptor 与签名后复制到不可变 `.clevis-packages/<id>/<version>-<hash12>/`，随后加载/重载并写 DB、快照与审计；旧版本目录保留供回滚或快照恢复。

## 7. 声明式 apply（YAML）

`clevis apply -f resources.yaml` 经 `/system/host/apply` 提交，支持原始 YAML 文档或 JSON 信封：

```json
{"yaml": "...", "namespace": "team-a", "prune": false, "dryRun": false}
```

资源示例：

```yaml
apiVersion: clevis/v1
kind: Plugin
metadata:
  name: plugin-a
  namespace: team-a
spec:
  version: "0.1.0"
  mount: /team/alpha/a
  manifest: plugin-a/plugin.clevis
  library: plugin-a/libclevis_plugin_a.so
  enabled: true
  autoLoad: true
  priority: 10
  concurrency: 4
---
apiVersion: clevis/v1
kind: Grant
metadata:
  name: plugin-a
spec:
  services: [/demo/b]
---
apiVersion: clevis/v1
kind: Delete
metadata:
  name: plugin-a
  namespace: team-a
spec:
  targetKind: Plugin
```

规则：

- 多 namespace：资源可通过 `metadata.namespace` 指定，`--namespace` 或信封 `namespace` 提供默认值；`applied_resources` 按 namespace 记录归属；
- `prune` 只清理本次 touched namespace 中缺失的资源（若同一资源仍被其他 namespace 拥有则跳过）；`dryRun` 只生成计划与差异，不写 DB、不改运行时；
- `Plugin` 省略的可选字段保留现有值；新插件需提供 `manifest`（`library` 省略时从 manifest 同目录寻找唯一 `.so`）；`mount` 必须为 `/` 开头且不在 `/system`、`/common` 或生命周期命名空间下；挂载与接口集合变化会真实执行 remount/reload（`effective_services` 路由）；
- `Grant` 的 `services` 是该插件完整普通授权集合并替换其普通授权；支持聚合节点路径（按段边界覆盖子树）与 `/**` 归一化；禁止授予 `/`、`/system/**` 或操作内部身份；
- `Delete` 的 `spec.targetKind` 为 `Plugin` 或 `Grant`；删除插件前先做 desired-state import 校验，有依赖者会被拒绝，需在同一文档删除依赖闭包；
- apply 变更写入 DB、快照与审计；dry-run 同样返回 action 列表（`created/updated/deleted/pruned` 等）。

## 8. 测试与演示

```bash
./scripts/demo.sh
./scripts/verify-extended.sh
./scripts/verify-permissions.sh
```

演示与扩展验证覆盖：环境变量配置、`/system/nexusdb` 默认挂载、插件状态/配置经宿主适配器持久化、SQL records 与 KV、普通插件禁授 `/system/**`、在线 grant/revoke/reload/rollback/unload/disable/enable、挂载路由 `/team/alpha/a`、apply dry-run/prune/多 namespace/Delete、严格信任与 token 认证、snapshot list/get/diff/restore、审计、schema v3 迁移、插件 state schema 迁移、构建后端与 `.clevis-packages` 安装/重启持久。`verify-permissions.sh` 专项覆盖：聚合子树授权与边界、revoke 效果、scope 默认继承与移除、系统准入签名要求、普通调用方系统路由/授权拒绝、系统 scope 默认与控制面路径保护、审计、重启持久与篡改库 fail-closed。

NexusDB crate 单测覆盖：SQL/KV/audit/applied/snapshot/scope policy 更新与删除重开持久性、v1 与 v2 数据库迁移 v3（且不从旧 mount 推断系统信任）、`.clevis-shards` 标记锁。

## 9. 当前边界

- 不向普通插件开放任意 SQL 或 `/system/**` 服务；后续如需结构化插件数据再设计宿主代理 API。
- `nexusdb` 系统插件不可热重载，生命周期跟随宿主进程。
- 快照保留最近 64 条；restore 依赖对应插件包与 manifest 仍可用，不负责重新构建二进制；restore 只回退普通插件与显式授权，不回退 `trust_class`/系统插件，也不改写 scope policies。
- 旧版本 KV 中的 `record/` 前缀数据不做自动迁移。
- 事件总线为进程内有界队列、at-most-once；共享 region 为宿主进程内匿名 mmap 零拷贝，跨进程 fd passing 与 Process/Wasm 隔离运行时属 Stage 3。
- NativeBackend 将插件视为可信原生代码，不提供逐操作沙箱；Process/Wasm 仅完成 capability token 签发/校验与后端策略矩阵，执行隔离尚未接入。
