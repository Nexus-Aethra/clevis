# plugins-repo 插件仓库管理

- 状态：已实现（本地仓库 + 外部导入 + file:// 远程源）
- 日期：2026-12-24
- 关联：`doc/common-storage.md`、`doc/code-layout.md`、`doc/clevis-design.md`

## 1. 仓库根就是 host 的插件存储路径

`plugins-repo` 不另建目录，仓库根恒等于 host 的 `config.plugin_dir`。host 侧解析顺序（`crates/app/clevis-host/src/config.rs`）：

1. `--plugin-dir`
2. `clevis.conf` 的 `plugin_dir`
3. `CLEVIS_PLUGIN_DIR`
4. 默认 `<config 基准目录>/plugins`

因此插件列表看到的正是 host 真正会扫描并加载的那一份文件；打包后的桌面发行版中该目录位于每用户数据目录下（Windows 为 `%APPDATA%\Clevis` 下由 host 配置指定的目录），不另建第二套仓库。

插件侧如何拿到这个路径（`plugins/common/plugins-repo/src/lib.rs::resolve_repo_root`）：

1. `CLEVIS_HOST_PLUGIN_DIR`——`host serve` 启动时导出，机制与已有的 `CLEVIS_HOST_CONTROL_SOCKET` 相同；
2. `CLEVIS_PLUGIN_DIR`；
3. 从已加载的 `lib*.so` 路径向上回推三级：`<repo>/<category>/<plugin>/libx.so` → `<repo>`，并要求该目录下存在 `sys/` 或 `common/`。

三者都失败时插件仍可加载，但 `status`/`list` 返回 `repo_root_error`，UI 原样显示该错误，不伪造空列表。

## 2. 插件契约

- crate：`clevis-common-plugins-repo`，产物 `libclevis_common_plugins_repo.so`
- 挂载：`/common/plugins-repo`，`state 1`，`concurrency 2`
- 导入：`/common/storage 1`
- 授权（bootstrap）：`cli` / `host` → `/common/plugins-repo`，`plugins-repo` → `/common/storage`
- 所有方法都是 `rpc(bytes) -> bytes`，payload 为 JSON 对象

| 方法 | 请求 | 说明 |
| --- | --- | --- |
| `status` | `{}` | 仓库根、插件计数、来源数、平台标记 |
| `list` | `{}` | 已装插件清单 |
| `set_enabled` | `{plugin_id, enabled}` | 记录启用意图（不直接加载/卸载） |
| `inspect` | `{path}` | 识别外部插件/包，返回识别结果与冲突 |
| `import_path` | `{path, overwrite?}` | 把外部插件拷进仓库 |
| `sources_list` | `{}` | 已注册远程源 |
| `source_add` | `{name, location}` | 注册 `file://` 源 |
| `source_remove` | `{name}` | 移除源 |
| `remote_list` | `{name}` | 列出源内可下载插件 |
| `remote_install` | `{name, plugin_id, version?, overwrite?}` | 下载、校验、入仓 |

`list` 每项字段：`plugin_id`、`version`、`mount`、`declared_mount`、`backend`、`artifact`、`artifact_sha256`、`category`、`rel_path`、`trust_class`、`discovered`、`managed`、`source`（`repository` / `external` / `remote`）、`origin`、`desired_enabled`、`description`、`interface_hash`、`error`。

## 3. storage 键结构

路径固定为插件自身挂载 `/common/plugins-repo`（`/common/storage` 会按调用方 mount 做路径隔离）。

| key | 内容 |
| --- | --- |
| `repo/v1/entry/<hex(plugin_id)>` | `EntryMeta{format_version, plugin_id, version, source, origin, imported_at_ms, desired_enabled, note}` |
| `repo/v1/source/<hex(name)>` | `SourceMeta{format_version, name, location, added_at_ms}` |

只保存 id、版本、来源类别、来源路径与启用意图，不保存密钥、令牌或任何凭据；`hex()` 编码避免 key 冲突。记录损坏返回 `STATE_CORRUPT`，不会静默重置。

## 4. 外部插件识别与导入

`inspect` 接受：插件目录、`plugin.clevis` 文件、`bundle.clevis` 文件。返回 `path`、`found`、`kind`（`plugin` / `bundle`）、`importable`、`in_repository`、`plugins[]`（id / version / mount / backend / artifact / artifact_sha256 / interface_hash / rel_path）与 `conflicts[]`。

冲突分类（`kind`）：

| kind | 含义 | 是否阻断导入 |
| --- | --- | --- |
| `duplicate_same_version` | 仓库已有同 id 同版本 | 否（需显式覆盖） |
| `upgrade_available` | 仓库已有同 id 不同版本 | 否（需显式覆盖） |
| `mount_conflict` | mount 已被其他插件占用 | 是 |
| `reserved_id` | `host` / `cli` / `cli-control` / `nexusdb` | 是 |
| `system_plugin` | 声明 `/system` 或 `/common` 挂载 | 是 |
| `missing_artifact` | 目录里找不到唯一原生库 | 是 |
| `bundle_import_unsupported` | bundle 目前只读识别 | 是 |

`import_path` 规则：

- 落点为仓库内 `external/<plugin_id>`，与既有 `sys/`、`common/`、`example/` 分类目录同级，不覆盖它们；
- 复制前算源 artifact 的 SHA-256，复制后再算落点文件，两者必须一致，否则删除落点并返回 `HASH_MISMATCH`；
- 目标已存在时必须 `overwrite=true`，否则 `CONFLICT`；
- 拒绝保留 id 与 `/system`、`/common` 挂载（`FORBIDDEN`）；
- 成功后写 `EntryMeta.source = "external"`，列表与 UI 标注“外部导入”，`origin` 记录外部源路径；
- 需要重启 host（或重新加载）才会被加载，返回值以 `loaded_on_next_start: true` 明示。

bundle 当前只做只读识别：`resolve_bundle` 会列出包内每个插件的 id / version / mount，但 `importable=false` 并返回 `bundle_import_unsupported`，不静默降级成单插件导入。

## 5. 远程源与 index.json

当前只支持 `file://` 或本机绝对路径；`http(s)://` 明确返回 `UNSUPPORTED`，不做假实现。

```json
{
  "format_version": 1,
  "source_id": "local-smoke",
  "plugins": [
    {
      "id": "storage-demo",
      "version": "0.1.0",
      "mount": "/demo/storage-demo",
      "backend": "native",
      "description": "…",
      "artifact": "libclevis_plugin_storage_demo.so",
      "artifact_sha256": "<64 hex>",
      "package_dir": "packages/storage-demo-0.1.0",
      "platform": "linux-x86_64",
      "files": [{"path": "plugin.clevis", "sha256": "<64 hex>"}]
    }
  ]
}
```

字段含义：`format_version` 目前必须为 `1`；`platform` 取 `<os>-<arch>`（如 `linux-x86_64`），`any` 或空表示不限；`package_dir` 相对 index.json 所在目录且必须是其子目录；`files` 为需要额外校验的包内文件。

`remote_install` 的校验顺序（任一步失败即中止并清理落点）：

1. 平台标记与当前 host 匹配；
2. `artifact_sha256` 非空（拒绝不可校验的下载）；
3. 目标 mount 不是 `/system` / `/common`；
4. `package_dir` 在源根内且存在；
5. 源 artifact 的 SHA-256 与 index 一致；
6. `files[]` 每个文件 SHA-256 与 index 一致；
7. 复制到仓库 `remote/<plugin_id>` 后重新校验 artifact 哈希；
8. 下载到的 `plugin.clevis` 的 id / version 与 index 一致。

成功后写 `EntryMeta.source = "remote"`、`origin = "<source>:<index 路径>"`。更新已装版本需 `overwrite=true`（UI 上对应“更新”按钮）。校验失败的包不会留下残留目录，已装插件也不会被破坏。

## 6. 启用 / 禁用语义

真正决定“下次启动是否加载”的是 host 控制面的 `plugin.enable` / `plugin.disable`：它把 `enabled` 持久化进控制面记录，`HostSystem::start` 组装加载顺序时按 `record.enabled && record.auto_load` 过滤。

`plugins-repo` 的 `set_enabled` 只写“期望状态”到 `/common/storage`（`desired_enabled`），用于仓库视图保留来源与意图，本身不加载或卸载插件。设置壳 Plugins 页的启用/禁用按钮走 host 控制面，并把同一意图同步写入 `set_enabled`，两者不会互相矛盾。

限制：

- 保留 id `host`、`cli`、`cli-control`、`nexusdb` 不可在线启停；
- `trust_class=system` 的插件（`sys/`、`common/` 目录下，含 `storage`、`nexusdb`、`plugins-repo` 自身）在 UI 中禁止启停，避免关掉共享存储或仓库服务本身；
- 禁用在下一次启动生效（运行中的实例由 `unload` 走排空流程），这是 host 既有语义，不额外造开关。

## 7. 设置壳 Plugins 页

`crates/app/clevis-ui-gpui/src/plugins_repo.rs` 提供 `plugins` 分类页：

- 顶部：仓库根、平台、插件计数、刷新与分页；
- 插件卡片：来源徽章（仓库 / 外部导入 / 远程下载）、mount、backend、artifact、SHA-256、仓库内路径、宿主 loaded/enabled 状态、启用/禁用、识别该路径；
- 外部识别区：路径输入、识别结果、冲突列表、“导入仓库”与“覆盖已有”；
- 远程源区：源名与 index 位置输入、添加/移除/浏览、每个条目的下载/更新与兼容性标记；
- 所有失败（加载失败、hash 不匹配、冲突、HTTP 源不支持）都以错误徽章 + 原文呈现，不吞错。

数据链路：worker 通过控制面 `call` 调 `/common/plugins-repo`（1.5s 轮询 + 动作后立即刷新），`loaded` / `enabled` 取自控制面快照，因此页面显示的是 host 真实状态而不是插件自报。

## 8. 未做 / 受限

- 远程源只支持 `file://` 与本机绝对路径，HTTP(S) 索引与下载未实现；
- bundle 只读识别，未实现整包导入；
- 未实现插件删除与入仓记录清理（只能禁用）、未实现依赖联动（禁用被依赖插件时不会提示依赖方）；
- 未实现远程源签名校验，当前只有 SHA-256 完整性校验。
