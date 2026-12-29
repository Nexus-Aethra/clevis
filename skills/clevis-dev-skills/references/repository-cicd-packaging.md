# 内核全局插件仓库、plugins-repo 与 CI/CD 打包

> 基线：2026-12-29 `main`（含 kernel 级全局插件仓库、`plugins-repo` 导出/导入、`cicd` 安装包构筑与生命周期同步交接）。源码：`crates/runtime/clevis-core/src/kernel/{repository,catalog,bootstrap}.rs`、`plugins/common/plugins-repo/src/package/*`、`plugins/common/cicd/src/{lib,model,resolve,installer,native_installer}.rs`、`doc/{cicd,plugins-repo}.md`。

## 1. 内核全局插件仓库与 v-kernel

- 内核维护**一份全局插件仓库/目录**和共享 `LibraryCache`；多个 v-kernel 从同一目录选择插件，不各自拷贝动态库。
- CLI：
  - `clevis plugin load <package-dir> [--message TEXT] --socket S`：把一个已构建插件包（包含 `plugin.clevis` + 唯一动态库）发布进内核仓库；重复同版本且字节一致时幂等处理。
  - `clevis plugin catalog --socket S`：列出当前内核仓库中可供 v-kernel 选择的插件（id/version/interface/artifact 等）。
  - `clevis vkernel install <vkernel-id> <plugin_id> --socket S` / `uninstall ...`：把仓库插件 pin 到指定 v-kernel 实例；运行中的实例会重启，失败回滚。
  - 内核仓库位于当前 profile 的 `<data_dir>/kernel/repo`（内容寻址，按 revision 管理）；`clevis repo list/show/diff/publish/import-path/rollback/gc` 是同一仓库的底层管理/查看命令，`plugin load` 发布后会立即刷新 kernel catalog，新插件无需重启宿主即可被各 v-kernel 实例选择。
- 清单层约束：
  - `layer kernel-public`：由宿主按 `/system/...` 路径承载，要求 system trust、effective HostApi 11 与 `CAP_KERNEL_SERVICE`；只能作为 v-kernel kernel service 加载。
  - `layer kernel-internal`：要求 system trust，供宿主内部/legacy `serve --config` 加载的 `/common/*` 控制插件（如 `cicd`、`plugins-repo`）使用。
  - `requires kernel <service-id> <api-version>` 仅 `layer v-kernel` 可写。

## 2. `/common/plugins-repo` 仓库管理与可移植包

`plugins/common/plugins-repo`（crate `clevis-common-plugins-repo`，mount `/common/plugins-repo`，layer `kernel-internal`，import `/common/storage`）是宿主插件目录的唯一仓库管理插件；所有方法为 `rpc(bytes) -> bytes` JSON payload。

### 2.1 常用方法

| 方法 | 请求 | 作用 |
|---|---|---|
| `status` / `list` | `{}` | 仓库根、插件库存、来源、启用意图与元数据 |
| `set_enabled` | `{plugin_id, enabled}` | 记录 `desired_enabled` 并原子写入 `<plugin_dir>/.clevis-repo/enabled.json`（`trust_class=system` 拒绝）；不直接热装载/卸载，legacy `clevis-host serve` 下次启动按该列表覆盖普通插件 enabled，控制面 enable/disable/unload/历史恢复也会同步写入 |
| `inspect` | `{path}` | 识别外部插件目录、bundle 目录或 ZIP，返回冲突列表 |
| `import_path` / `import_archive` | `{path, policy?, overwrite?}` | 导入外部目录或 portable ZIP 包 |
| `export_plugin` | `{plugin_id, out, overwrite?}` | 导出单个已安装/已发现插件为 ZIP |
| `export_bundle` | `{plugin_ids, out, name?, version?, description?, overwrite?}` | 按顺序导出多个插件为 bundle ZIP（`cicd` 的 `plugin_bundle` 依赖它） |
| `sources_list` / `source_add` / `source_remove` | `{}` / `{name, location}` / `{name}` | 管理 `file://` 或本机路径 remote source |
| `remote_list` / `remote_install` | `{name}` / `{name, plugin_id, version?, overwrite?}` | 浏览/安装 remote source 内的插件 |

### 2.2 导出格式与校验

- ZIP 根目录必须有 `clevis-package.json`，记录 `format_version`、`kind`（`plugin`/`bundle`）、平台（`<os>-<arch>` 或 `any`）、bundle 元数据与各插件 `plugin_id`/`version`/`mount`/`artifact`/`artifact_sha256`/`manifest_sha256`/`interface_hash`（可选签名与 `artifact.json` 的 SHA-256）。
- 单插件 ZIP 根目录只允许 `clevis-package.json`、`plugin.clevis`、单个动态库、可选 `<artifact>.sig` 与 `artifact.json`；bundle ZIP 根目录只允许 `clevis-package.json`、`bundle.clevis` 与 `plugins/<plugin_id>/...`，且 `plugins/` 下只能出现索引列出的目录。
- 导入默认 `policy=reject`（别名 `none`/`fail`），已有同 id/version 但字节不同或存在其他版本返回 `CONFLICT`；`policy=replace`（别名 `overwrite`）允许替换普通插件，失败回滚备份；同 id 同版本且全部文件字节一致时**静默幂等成功**（`unchanged:true`）。
- 外部导入只接受普通插件：保留 id（`host`/`cli`/`cli-control`/`nexusdb`）和 `/system`、`/common` mount 返回 `FORBIDDEN`。`export_plugin`/`export_bundle` 可导出系统插件供发布流水线使用，但这类包不能由普通 `import_archive`/`import_path` 装回；系统插件应由安装器/受管系统目录放置。
- 导入前全量校验所有条目（拒绝绝对路径、`..`、反斜杠、符号链接、重复项、超限解压）；写入采用临时目录 + 原子 rename，文件提交与元数据写入事务化，失败逆序回滚。
- 授权：通常需要 `cli -> /common/plugins-repo`、`cicd -> /common/plugins-repo`、`plugins-repo -> /common/storage`；权限是显式 grant，不随 manifest `import` 自动授予。

## 3. `/common/cicd` 制品选择与构筑

`plugins/common/cicd`（mount `/common/cicd`，layer `kernel-internal`）由 **legacy** `clevis-host serve --config <clevis.conf>` 加载；`serve --headless` 的 v-kernel 控制面不暴露 `/common/cicd`，CI 中必须启动普通宿主。

### 3.1 配置与调用

- 配置文件：默认 `cicd.json` 或显式传参；示例如仓库根 `cicd.example.json`，`format_version:1` + `profiles.<name>.{description,out_dir,artifacts[]}`。
- 每个 artifact 指定 `name`、`kind`（`plugin_bundle` 或 `installer`）、`plugins`（从 `/common/plugins-repo` 解析的插件 id 列表）、`version` 等；`installer` 还需 `platform`/`format`（`linux` + `zip|tar.gz|deb|rpm`，`windows` + `zip|tar.gz|exe`）。
- 调用方法（JSON payload）：
  ```bash
  clevis grant cli /common/cicd --socket "$SOCK"
  clevis call /common/cicd profiles --socket "$SOCK" --payload '{"workspace":"."}'
  clevis call /common/cicd plan     --socket "$SOCK" --payload '{"workspace":".","profile":"core","kinds":["installer"]}'
  clevis call /common/cicd build    --socket "$SOCK" --payload '{"workspace":".","profile":"core","artifacts":["clevis-linux","clevis-linux-rpm"]}'
  ```
- 选择：`kinds` 只保留指定类别（`plugin_bundle` / `installer`）；`artifacts` 选择 profile 中指定名字的多个制品（可批量一次构建）；`plan` 先做选择/解析/冲突检查不落盘。
- 包仓库：`CLEVIS_PLUGIN_DIR` 指向含全部可选插件的 package repository（镜像 `sys/...`、`common/...`、`example/...` 布局）；宿主 `plugin_dir` 只放 legacy 可加载的控制插件（`sys/nexusdb`、`sys/cli-control`、`common/storage`、`common/plugins-repo`、`common/cicd` 等）。
- 常见授权：`cli -> /common/cicd`、`cli -> /common/plugins-repo`、`cicd -> /common/plugins-repo`、`plugins-repo -> /common/storage`。插件 caller 的 grant 存于宿主控制快照并随 `data_dir` 持久化；`cli` 保留身份 grant 不持久化，新 CI host/新 `data_dir` 需重新 `clevis grant cli ...`。

### 3.2 制品类型

| kind / format | 产物 | 说明 |
|---|---|---|
| `plugin_bundle` | `<name>-<version>.zip` | 调 `plugins-repo.export_bundle` 导出所选插件，ZIP 布局 `clevis-package.json`、`bundle.clevis`、`plugins/<plugin_id>/...`；普通插件可 `import_archive`，含 `/system`/`/common` 的包作为安装器系统载荷 |
| `installer` + `zip`/`tar.gz` | `<name>-<version>-<platform>.zip/.tar.gz` | portable 框架安装目录：`bin/clevis[.exe]`、`bin/clevis-host[.exe]`、`plugins/<rel_path>/...`、`VERSION`、`clevis-installer.json`、`install.sh`/`install.ps1` |
| `installer` + `deb` | `<name>_<version>_<arch>.deb` | 需 Linux + `dpkg-deb`；安装 `/opt/clevis`，创建 `/usr/bin/clevis`/`clevis-host` 符号链接并写 `/opt/clevis/.config` |
| `installer` + `rpm` | `<name>-<version>-1.<arch>.rpm` | 需 Linux；用 Rust `rpm` crate 进程内构建（无需 `rpmbuild`），布局同 DEB；RPM 版本禁止 `-`/`_`，alpha 版本不可直接用于 RPM |
| `installer` + `exe` | `<name>-<version>-windows-setup.exe` | 需 Windows + `makensis`（或 `CLEVIS_MAKENSIS`）；NSIS 安装页、安装器、写 `.config`、持久化 `CLEVISHOME`/`CLEVIS_PLUGIN_DIR` 用户环境变量并带 uninstaller |

- 版本与框架版本解耦：每个 artifact 的 `version` 独立；bundle 只包含选择的插件，可独立于框架重新发布。
- 打包元数据约束：DEB 名称小写 ASCII `a-z0-9+.-`，版本以数字开头且不含 `_`；RPM 版本不含 `-`/`_`；`install_scripts` 仅 portable `zip`/`tar.gz` 支持。
- 已知限制（2026-12-29 前）：Linux `deb`/`rpm` 会创建 `/usr/bin/clevis` 与 `/usr/bin/clevis-host` 两个符号链接并写 `/opt/clevis/.config`；但 `clevis-host` 的插件目录解析并不自动读取 `.config`，直接运行仍需设置 `CLEVIS_PLUGIN_DIR=/opt/clevis/plugins` 或提供 host 配置（Windows NSIS 已设置对应环境变量）。
- 本地验证：`cargo test -p clevis-common-cicd --lib --locked`、`cargo run -q -p clevis-cli -- rpc check plugins/common/cicd`；Linux 可验证计划、portable、DEB 与 RPM（RPM 由 Rust `rpm` crate 进程内构建，无需 `rpmbuild`）；Windows NSIS `.exe` 需要 Windows + `makensis`。
