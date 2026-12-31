# plugins-repo 插件包导出与导入

`plugins/common/plugins-repo`（挂载 `/common/plugins-repo`，layer `kernel-internal`）除了 inventory、enable intent、目录导入和 file remote source 之外，还负责可移植插件包的单体/批量导出与导入。

## v-kernel 实例内的虚拟只读视图

当 kernel catalog 中存在 layer `kernel-internal` 的 `plugins-repo` 时，每个 v-kernel runtime 自动装配一个进程内虚拟 `plugins-repo`（不写入实例记录的 `plugins`/`pins`），通过正常路由与权限层提供：

- `/common/plugins-repo`：只读方法 `status`、`list`、`inspect`、`sources_list`、`remote_list`，数据来自 kernel catalog 与本实例记录的 `installed` 标记。
- `/common/plugins-repo-admin`：宿主专用的兄弟接口路径；`set_enabled`、`import_path`、`import_archive`、`export_plugin`、`export_bundle`、`source_add`、`source_remove`、`remote_install` 等写方法在 v-kernel 内一律返回 `NOT_SUPPORTED`，不会修改全局仓库。

普通 `clevis vkernel install/uninstall` 不可手工操作该虚拟插件（以及 `storage`/`registry`/`clevis-gateway`/`nexusdb` 等其它虚拟插件），返回 `PLUGIN_VIRTUAL_PROTECTED`；`plugin-bridge` 仍返回 `PLUGIN_BOOTSTRAPPED`。

## 便携包格式

导出产物是 ZIP 文件，根目录包含 `clevis-package.json`：

- `plugin` 包：`plugin.clevis`、单个平台动态库（`.so`/`.dll`/`.dylib`）、可选 `<artifact>.sig` 与 `artifact.json`。
- `bundle` 包：`bundle.clevis` 与 `plugins/<plugin-id>/...`（每个插件目录保持与单体包相同的文件结构）。

`clevis-package.json` 记录 `format_version`、`kind`、导出平台（`<os>-<arch>`，或 `any`）、bundle 元数据以及每个插件的 `plugin_id`、`version`、`mount`、`artifact`、`artifact_sha256`、`manifest_sha256`、`interface_hash`，存在签名或 `artifact.json` 时还记录 `signature_sha256`、`artifact_json_sha256`（缺省字段视为无该文件）。

归档布局是严格校验的：单插件 ZIP 根目录只允许 `clevis-package.json`、`plugin.clevis`、动态库、可选 `<artifact>.sig` 与 `artifact.json`；bundle ZIP 根目录只允许 `clevis-package.json`、`bundle.clevis` 与 `plugins/`，且 `plugins/` 下只能出现索引列出的插件目录。bundle ZIP 根目录夹带 `plugin.clevis`、或多出其他条目都会被 `BAD_REQUEST` 拒绝，不会写入仓库。目录导入（`import_path` 指向目录）更宽松：bundle 目录按 `bundle.clevis` 驱动解析，不要求 `plugins/<id>` 布局；但同一目录同时含 `plugin.clevis` 与 `bundle.clevis` 会被视为歧义并拒绝。

## RPC 方法

所有方法都走 `/common/plugins-repo` 的 `bytes` JSON payload：

- `export_plugin`：`{plugin_id, out, overwrite?}`，从当前 repo inventory 导出一个已安装/已发现插件到 `out`（相对路径基于 repo root；默认拒绝覆盖已有文件）。返回包大小、SHA-256、平台和插件元数据。
- `export_bundle`：`{plugin_ids: [...], out, name?, version?, description?, overwrite?}`，按顺序导出多个插件为 bundle ZIP（默认 `name=clevis-bundle`、`version=1.0.0`、`description=Clevis plugin bundle`）。重复 id、重复 mount、无库目录或非法 bundle 元数据会被拒绝。
- `import_archive`：`{path, policy?, overwrite?}`，直接导入单个插件 ZIP 或 bundle ZIP。`import_path` 也可以接受 ZIP 文件路径。
- `import_path`：`{path, policy?, overwrite?}`，支持单个插件目录、`bundle.clevis` 目录以及 ZIP 归档。bundle 传输包会展开为仓库中的独立插件（落盘到 `external/<plugin_id>`），不保留 bundle 索引本身。

## 导入策略与幂等性

`policy` 取值：

- `reject`（默认；别名 `none`/`fail`）：已有相同插件 id/version 且包内容字节不同，或已有同 id 的其他版本时，返回 `CONFLICT` 拒绝导入，不改动仓库。
- `replace`（别名 `overwrite`）：允许用新包替换已有普通插件（在已有路径原地替换，失败会回滚备份目录）。兼容旧字段 `overwrite: true`。

相同 `plugin_id` + 相同 `version` 且包内容完全一致（`plugin.clevis`、动态库文件与 SHA-256、可选签名、`artifact.json` 全部一致）时，**静默幂等成功**：不重写文件，返回 `unchanged: true`，bundle 中已存在且相同的插件逐项跳过。

## 校验与安全边界

- 导入前校验 ZIP 条目路径（拒绝绝对路径、`..`、反斜杠、符号链接、重复条目）、文件数量与解压体积上限，以及上文所述的根目录/`plugins/` 白名单。
- 核对 `clevis-package.json` 的格式版本、平台、manifest、artifact 以及可选签名/`artifact.json` 哈希；平台不匹配返回 `INCOMPATIBLE`，哈希不匹配返回 `HASH_MISMATCH`。导出时先快照 manifest/签名/`artifact.json` 字节，再据此生成索引和归档，避免导出窗口内文件变化导致哈希漂移。
- 外部导入只接受普通插件：保留 id（`host`/`cli`/`cli-control`/`nexusdb`）与 `/system`、`/common` mount 均返回 `FORBIDDEN`；系统插件由框架安装器/受管系统目录安装。`export_plugin`/`export_bundle` 出于发布打包需要允许导出库存中的系统插件，但这类包不能通过普通 `import_archive`/`import_path` 装回。
- 导入前先规划并全量校验所有插件，任何冲突/非法项都会在写入前返回错误；落盘使用临时目录 + 原子 rename，替换失败恢复备份。
- 文件提交（备份仍保留时）与仓库 `EntryMeta` 写入处于同一事务：先提交插件目录，再调用元数据写入回调；回调失败会回滚全部已提交目录（新增目录删除、被替换目录从备份恢复），并返回原始错误或 `ROLLBACK_FAILED`（文件回滚失败）。元数据写入内部若部分 `EntryMeta` 写入失败，会逆序恢复旧值或删除新增 key；该恢复也失败时返回 `METADATA_ROLLBACK_FAILED`。只有文件与元数据都成功后才删除备份目录。


## 启用意图（enable list）

`set_enabled` 除了把 `desired_enabled` 写入仓库元数据，还会原子写入 `<repo_root>/.clevis-repo/enabled.json`（格式 `{"format_version":1,"entries":{"<plugin_id>":true|false}}`）。`trust_class=system` 的插件会被 `FORBIDDEN` 拒绝，不能从仓库禁用；保留身份另由导入/discovery 校验拒绝。

`enabled.json` 是旧 HostSystem 控制面的遗留启用意图文件；新 Kernel 宿主使用 kernel metadata / v-kernel metadata 管理实例与插件状态，不再读取该文件。`CLEVIS_HOST_PLUGIN_DIR` 也不再使用。
