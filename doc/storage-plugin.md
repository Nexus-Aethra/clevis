# NexusDB 系统存储插件（/system/nexusdb）

- 状态：已实现
- 日期：2026-12-20
- 关联：`doc/clevis-design.md`、`doc/rpc-v1.md`

## 1. 定位

NexusDB 以原生系统插件形式打包为 `plugins/system/nexusdb`（crate `clevis-system-nexusdb`，产物 `libclevis_system_nexusdb.so`），挂载在 `/system/nexusdb`。

宿主 `clevis-host` 不直接依赖 NexusDB；只有存储插件的 `.so` 链接 NexusDB。核心仍通过 `clevis_core::StateStore` 抽象访问持久状态，由宿主侧的 `PluginStateStore` 适配器通过 RPC 转发到存储插件。

宿主启动时默认最先加载 `<plugin_dir>/system/nexusdb`，再把其余发现的插件加载进来。

## 2. 服务

| 服务路径 | 后端 | 权限 | 说明 |
| --- | --- | --- | --- |
| `/system/nexusdb/host` | KV `kv` | 仅宿主内部身份 `host` | 保存 `state\0...`、`config\0...` |
| `/system/nexusdb/control` | SQL 表 | 仅宿主内部身份 `host` | 插件注册表、路径、权限、快照 |
| `/system/nexusdb/record` | SQL 表 `records` | 仅宿主内部身份 `host` | 带 `schema_version` 的结构化记录 |
| `/system/nexusdb/kv` | KV `kv` | 仅宿主内部身份 `host` | 通用原始 KV、前缀扫描 |
| `/system/nexusdb/admin` | SQL + KV | 仅宿主内部身份 `host` | `flush`、`stats` |

普通插件没有任何 `/system/**` 服务的授权，也不能通过 `clevis grant` 或 apply 获得：`/system` 是系统命名空间，宿主回调与 apply 会拒绝向非内部身份授予系统路径服务。普通插件的持久化只通过 `host.state_get/set/delete`（由宿主 `PluginStateStore` 适配器转发到 `/system/nexusdb/host`）。`/record`、`/kv`、`/admin` 保留给宿主内部工具和运维。

存储插件自身标记为 `reloadable: false`，宿主拒绝热重载它，避免新旧 generation 同时打开同一个 NexusDB 目录。

## 3. SQL + KV 混合布局

NexusDB 嵌入式实例使用 database `clevis`。

### 3.1 SQL 表（结构化数据）

- `plugins`：`plugin_id PK, version, mount, manifest_path, library_path, enabled, auto_load, updated_at`
- `paths`：`path PK, plugin_id, kind(mount/service/mount+service), version`
- `grants`：`plugin_id, service, UNIQUE(plugin_id, service)`
- `records`：`namespace, record_key, format_version, schema_version, payload BLOB, updated_at, UNIQUE(namespace, record_key)`
- `snapshots`：`seq PK, timestamp_ms, reason, payload TEXT(JSON)`
- `meta`：`meta_key PK, meta_value`

表在插件初始化时用 `CREATE TABLE IF NOT EXISTS` 幂等创建。`replace_paths`、`replace_all_paths`、`replace_grants` 在 SQL 事务中完成。

### 3.2 KV 表（不透明数据）

KV 使用 table `kv`：

| 物理 key | 写入方 | Value |
| --- | --- | --- |
| `state\0{plugin_id}\0{key}` | `/system/nexusdb/host` | 插件私有状态字节 |
| `config\0{plugin_id}` | `/system/nexusdb/host` | 插件配置快照字节 |
| `kv/{namespace}/{key}` | `/system/nexusdb/kv` | 任意二进制 value |

`namespace` 只允许 `[A-Za-z0-9._-]+`。旧版的 `record/` KV 前缀不再使用，结构化记录改存 SQL `records` 表。

### 3.3 两类“状态”

- 插件持久状态：`state\0...` / `config\0...`，插件跨重载、跨重启恢复。
- 某时刻运行时状态：`snapshots` 表，每次启动、reload、grant、revoke 后追加一行，`payload` 为 `ControlSnapshot` JSON；首版保留最近 64 条，用于审计和观察，不自动恢复。

## 4. 配置与插件目录

宿主配置文件默认为当前目录 `clevis.conf`，可通过 `--config PATH` 或环境变量 `CLEVIS_CONFIG` 指定。格式为简洁行式 DSL：

```conf
plugin_dir ./plugins
data_dir ./.clevis-data
control_socket ./.clevis-control.sock
db_shards 1

# 也可以引用环境变量
# plugin_dir ${CLEVIS_PLUGIN_DIR}
# data_dir $CLEVIS_DATA_DIR
# db_shards ${CLEVIS_DB_SHARDS}
```

规则：

- 配置项优先级：CLI 参数（`--plugin-dir`、`--data-dir`、`--control-socket`、`--db-shards`）> 配置文件 > 环境变量兜底（`CLEVIS_PLUGIN_DIR`、`CLEVIS_DATA_DIR`、`CLEVIS_CONTROL_SOCKET`、`CLEVIS_DB_SHARDS`）> 默认值；
- 配置值支持字面量、`$VAR`、`${VAR}`；变量未设置或为空时启动报错；
- 配置文件中的相对字面量路径相对于配置文件所在目录解析；CLI 或环境变量给出的相对路径相对于当前工作目录；
- 默认值：`plugin_dir = ./plugins`、`data_dir = ./.clevis-data`、`control_socket = ./.clevis-control.sock`、`db_shards = 1`；
- `db_shards` 必须为 `1..=available_parallelism()`；NexusDB 路由是 `hash % shards` 且不持久化路由位置，已有数据目录不支持直接修改 shard 数；
- 插件首次成功打开数据目录后写入 `.clevis-shards` 标记，之后启动若配置的 shard 数与标记不一致会直接失败，避免静默数据缺失；旧数据目录无标记时按 1 shard 处理；
- `clevis.conf` 只承担 bootstrap 定位职责，每次启动会读取，但不会把文件配置写回 DB 覆盖控制面状态；
- 控制面状态以 SQL 为权威：启动发现只写入有差异的 `plugins`/`paths`，并保留 apply 管理的 `mount`、`enabled`、`autoLoad`；
- 普通插件 `config\0{plugin_id}` 只在首次或显式提供新旧配置时写入，后续启动继承 DB 中已有配置，不再每次重写；`nexusdb` 与 `cli-control` 的 bootstrap/派生配置不写入 DB。

插件目录包布局：

```text
<plugin_dir>/
  system/nexusdb/
    plugin.clevis
    libclevis_system_nexusdb.so
  <group>/<plugin-dir>/
    plugin.clevis
    <one .so>
```

宿主扫描 `plugin_dir` 下所有包含 `plugin.clevis` 的目录，要求每个包目录恰好一个 `.so`；将插件记录与路径同步进 SQL `plugins`、`paths`。发现的插件默认 `enabled=true`、`auto_load=true`，`nexusdb` 始终最先加载，`cli-control` 优先于普通插件。

## 5. 启动流程

1. 解析配置，得到 `plugin_dir`、`data_dir`、`control_socket`；
2. 创建 Runtime，注入内存 bootstrap 权限：`host -> /system/nexusdb/*`，`cli/cli-control -> /system/cli/*`；
3. 从 `<plugin_dir>/system/nexusdb` 加载系统存储插件，传入 `{"data_dir": ..., "shards": N}`；
4. 扫描 `plugin_dir`，只把有差异的 `plugins` / `paths` 同步进 SQL；
5. 读取 SQL `grants`，与 bootstrap 权限合并后原子替换 Runtime 权限表；
6. 加载启用的插件（`cli-control` 优先）；
7. 追加 `startup` 快照；
8. `serve` 开始监听 Unix control socket。

## 6. 权限与在线控制

- 用户/插件授权以 SQL `grants` 表为权威，按 `(plugin_id, service)` 存储；
- 内部身份 `host`、`cli`、`cli-control` 的 bootstrap 权限只在内存中维护，不写入 DB；
- `/system/**` 服务不可授予普通插件：`host.grant` 与 apply 都会拒绝这类授权；
- ABI v5 的 `HostApi` 包含 `grant`、`revoke`、`permissions`、`plugin_mounts` 回调；
- `cli-control` 的 `grant/revoke` 调用宿主回调更新 Runtime 权限，`serve` 在请求成功后同步写回 SQL `grants` 并追加快照；
- `clevis grant/revoke <plugin-id> <service> --socket PATH` 通过 control socket 生效，无需重启宿主；
- `clevis snapshot --socket PATH` 返回当前控制面快照（与 TUI 使用同一接口）。

## 7. 声明式 apply（YAML）

`clevis apply -f resources.yaml --socket PATH` 通过控制 socket 把资源提交给运行中的宿主（服务 `/system/host/apply`），宿主立即调和 DB、Runtime 权限和插件挂载元数据，并追加一条 `apply` 快照。

支持两种资源：

```yaml
apiVersion: clevis/v1
kind: Plugin
metadata:
  name: plugin-a
spec:
  mount: /team/alpha/a       # 可选，覆盖插件挂载路径
  manifest: plugin-a/plugin.clevis  # 可选，相对 plugin_dir
  library: plugin-a/libclevis_plugin_a.so # 可选，相对 plugin_dir
  version: "0.1.0"           # 可选
  enabled: true              # 可选
  autoLoad: true             # 可选
---
apiVersion: clevis/v1
kind: Grant
metadata:
  name: plugin-a
spec:
  services:
    - /demo/b
```

规则：

- `Plugin` 以 `metadata.name` 为 plugin id；省略的可选字段保留现有值；
- 新插件需要提供 `manifest`（`library` 省略时从 manifest 同目录寻找唯一 `.so`）；
- `mount` 必须是以 `/` 开头的普通路径，不能位于 `/system` 下；挂载变化即时反映到 `paths` 表、DB 快照和 TUI 快照；
- `Grant` 的 `services` 是该插件的完整目标授权集合，apply 会替换该插件原有普通授权；不能授权 `/system/**`，也不能操作内部身份 `host`、`cli`、`cli-control`；
- 已加载插件修改 `library`/`manifest` 会触发 reload，失败则整体返回错误；未加载且启用的插件会被加载；
- `enabled=false` 或 `autoLoad=false` 写入注册表，对已加载插件不强制卸载，下次宿主启动生效；
- 挂载与权限变化不需要重启宿主，重启后从 SQL 恢复。

## 8. 演示与验证

```bash
./scripts/demo.sh
```

stage 3 覆盖：

- 配置文件用 `${CLEVIS_PLUGIN_DIR}` 等环境变量解析路径；
- 宿主默认挂载 `/system/nexusdb`；
- plugin-a 状态经 `host.state_set` -> `/system/nexusdb/host` -> KV 持久化；
- 宿主内部以 `host` 身份验证 SQL `records` 的 `schema_version` 读写和 KV 原始读写；
- 重载 plugin-a 后状态仍在；
- 撤销权限后调用立即被拒绝，重新授权后恢复；
- 普通插件申请 `/system/nexusdb/kv` 授权被拒绝；
- `serve` 下在线 grant/revoke/reload、`apply` 修改挂载与授权、`snapshot` 展示新挂载路径；
- 重启 `serve` 后 apply 的挂载与授权仍从 DB 恢复。

## 9. 当前边界

- 不向普通插件开放任意 SQL 或 `/system/**` 服务；普通插件持久状态用 `host.state_*`，后续如需结构化插件数据再设计宿主代理 API。
- `nexusdb` 系统插件不可热重载，生命周期跟随宿主进程。
- 快照历史保留最近 64 条，暂不做自动回滚恢复。
- 旧版本 KV 中的 `record/` 前缀数据不做自动迁移。
- apply 的 `enabled`/`autoLoad` 变更对已加载插件只写注册表，不执行强制卸载。
