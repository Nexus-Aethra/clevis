# 注册表入口、桌面启动与安装包

- 状态：已实现（含安装包自动启动登记与 host 启动自动拉起）
- 日期：2026-12-23
- 关联：`doc/common-storage.md`、`doc/ui-bridge.md`、`doc/rpc-v1.md`

## 1. 边界与数据流

`/common/registry` 只保存入口描述与打包元数据，不在插件进程里执行构建工具。CLI / 宿主从运行中的宿主解析 launch entry，然后调用 `clevis-package` 生成产物：

```text
registry entry -> clevis registry package / host control launch.package -> clevis-package
               -> DEB / RPM / NSIS EXE / portable tar.gz（每个包内均包含 autostart.json）
installer      -> 登记 <autostart_dir>/<entry-id>.json
host serve     -> 启动时读取自动启动登记 -> registry resolve -> 受控 target RPC（与 clevis launch 同链路）
registry entry -> clevis launch -> host control launch -> registry resolve -> target RPC
```

构建过程不会执行 entry 的 `target_service` / `target_method`。只有用户运行 `clevis launch`、从设置中心点击“启动引导”的打包动作，或 host 每次启动执行自动启动周期时，宿主才解析 entry 并调用目标；目标权限仍由 Runtime 的 grant 规则决定。

## 2. registry v2 入口元数据

`RegistryEntry` / `RegistryRegisterRequest` 在 v1 字段基础上增加：

| 字段 | 用途 |
| --- | --- |
| `localized: list<RegistryLocalizedText>` | 显式多语言标题与描述，元素为 `{locale,title,description}` |
| `icon_png: bytes` | 可选 PNG 图标，最大 512 KiB；为空时打包器生成默认 Clevis 图标 |
| `package: RegistryPackageMetadata` | `name/version/vendor/homepage/license/categories` |
| `socket: string` | 可选启动 socket；为空时使用构建命令的 `--socket` / `--launch-socket` |

`title` / `description` 始终是回退文本。locale 匹配顺序为：规范化后的精确匹配（`zh_CN.UTF-8` → `zh-cn`）> 同语言区域 > 同语言 > v1 回退文本。注册时重复 locale、非法 PNG、超长文本或非法包名/版本会被拒绝。

旧记录使用 `entry/<owner>/<id>` key 与 v1 bincode 布局；v2 使用 `entry-v2/<owner>/<id>`。首次读取时 registry 自动把 v1 记录迁移为 v2、补齐默认包元数据并删除旧 key，因此已有 `system.status` 不会因结构扩展变成 `CORRUPT`。

### 2.1 自动启动登记（独立于 registry v2）

自动启动状态**不扩展 registry v2 schema**，因此已有 v1/v2 条目与迁移逻辑保持完全兼容。每个登记的 launch 入口对应一个独立 JSON 文件：

```text
<autostart_dir>/<entry-id>.json
```

- `autostart_dir` 解析优先级：`--autostart-dir DIR` > `clevis.conf` 的 `autostart_dir` > 环境变量 `CLEVIS_AUTOSTART_DIR` > 默认 `<data_dir>/autostart`；目录创建为 0700、记录文件 0600，写入使用临时文件 + rename 原子替换；该配置在运行期不可变。
- 记录格式（schema version 1）：`{version, entry_id, owner, title, package, package_version, source, registered_at_ms}`；`source` 标识 `control` / `deb-installer` / `rpm-installer` / `windows-installer` / `portable-installer` 等来源。
- 宿主每次启动按记录实时解析 registry：禁用、移除、目标缺失或调用失败不会阻塞其他入口；损坏/版本不支持的记录会被跳过并写入日志与审计，不影响宿主启动。
- 控制面接口（`/system/host/control`）：
  - `launch.entries {}`：列出所有 owner 的 `kind=launch` 入口（含禁用）及 `autostart: {registered, active, record}` 状态、`autostart_dir`；设置中心“启动引导”页面使用该数据。
  - `launch.package {id, formats?|format?, out_dir?}`：宿主以 `cli` 身份 resolve entry，调用 `clevis-package` 生成安装包；未指定 `out_dir` 时输出到 `<data_dir>/packages/<entry-slug>`；使用与 host 同目录的 `clevis` 二进制（或 `CLEVIS_CLI_BIN`），可选 `CLEVIS_WINDOWS_CLEVIS_BIN`；成功/失败写入 `registry.package` 审计。
  - `autostart.list {}` / `autostart.enable {id, source?}` / `autostart.disable {id}`：查看、登记、移除持久化自动启动记录（写入/删除 `<autostart_dir>/<entry-id>.json` 并记录 `autostart` 审计）。
- CLI 对应命令：`clevis autostart list|enable <entry-id>|disable <entry-id> [--socket PATH]`（`remove` 为 `disable` 别名）。

## 3. 命令

### 3.1 注册与查看

```bash
clevis registry list --socket .clevis-ui/control.sock
clevis registry show system.status --socket .clevis-ui/control.sock
clevis registry register --file entry.json --socket .clevis-ui/control.sock
clevis autostart list --socket .clevis-ui/control.sock
clevis autostart enable system.status --socket .clevis-ui/control.sock
clevis autostart disable system.status --socket .clevis-ui/control.sock
```

`entry.json` 示例：

```json
{
  "owner": "cli",
  "id": "system.status",
  "kind": "launch",
  "title": "System Status",
  "description": "Show system status",
  "icon": "system-status",
  "target_service": "/ui/render/r-gpui",
  "target_method": "info",
  "payload": [],
  "order": 1,
  "enabled": true,
  "localized": [
    {"locale": "zh-CN", "title": "系统状态", "description": "查看系统状态"},
    {"locale": "en-US", "title": "System Status", "description": "Show system status"}
  ],
  "icon_png": [],
  "package": {
    "name": "clevis-entry-system-status",
    "version": "0.1.0",
    "vendor": "Clevis",
    "homepage": "",
    "license": "LicenseRef-Proprietary",
    "categories": "Utility;"
  },
  "socket": ""
}
```

可用 `--icon PNG` 直接写入图标，或用 `--payload-hex HEX` 覆盖字节负载。普通插件只能写自己的 owner；`cli` / `host` / `cli-control` 可代管其他 owner。

### 3.2 构建

```bash
clevis registry package system.status \
  --format all \
  --out dist \
  --socket .clevis-ui/control.sock
```

`--format` 可为 `deb`、`rpm`、`windows`、`portable` 或逗号分隔组合；`all` 构建全部格式。常用覆盖项：`--name`、`--version`、`--release`、`--vendor`、`--homepage`、`--license`、`--icon`、`--clevis-bin`、`--launch-socket`、`--windows-clevis`、`--autostart-dir`。未指定 `--autostart-dir` 时 CLI 从宿主 `autostart.list` 读取当前宿主使用的目录并嵌入安装脚本；从 UI/宿主控制方法 `launch.package` 构建时使用宿主自身的 `autostart_dir`。

### 3.3 桌面入口、启动与启动时自动拉起

```bash
clevis registry desktop system.status \
  --prefix /opt/clevis/entries/system-status \
  --out system-status.desktop \
  --socket .clevis-ui/control.sock

clevis launch system.status --socket .clevis-ui/control.sock
```

宿主控制方法 `launch {id}` 会：

1. 以 `cli` 身份调用 `/common/registry resolve`；
2. 校验 entry 为 enabled launch 且目标非空；
3. 对 `/ui/render/r-gpui info` 先调用 `activate`，让已有窗口回到前台；
4. 调用目标 RPC，并记录审计事件（actor `cli`、action `launch`、target entry id、outcome `ok`/`denied`）。

**Kernel 宿主启动流程（现行）**：旧 HostSystem 的 `HostSystem::start` / `run_startup_autostart()` 已删除。现在安装包提供 `clevis-desktop` 引导程序：首次运行初始化 profile，拉起 `clevis-host serve --plugin-dir <install_root>/plugins --default-plugins ui-bridge,ui-renderer`，宿主自动创建并启动 `default` v-kernel，其中 `ui-renderer` 插件打开 GPUI 窗口；`--compact` 通过该 v-kernel 的 `ui-renderer` 配置项 `window_mode` 切换 900×640 小窗。已有 Kernel 进程时只设置配置并重启 `default` 实例。**Windows 托盘**：`clevis-desktop` 在 Windows 上完成首次引导后不退出，而是创建隐藏窗口与 `Shell_NotifyIconW` 通知区域图标（`share/icons/clevis.ico`），右键菜单提供 `Clevis Host: 运行中/未运行` 状态、`打开主窗口`、`打开小窗 (900×640)`、`重启 Clevis Host`（`host.shutdown` 后重新拉起宿主与默认实例）和 `退出 Clevis`（`host.shutdown` 并移除图标）；双击图标打开主窗口，再次运行 `clevis-desktop`（含 `Clevis Compact` 快捷方式）通过命名互斥量与隐藏窗口消息通知已有托盘重开窗口。以下旧自动启动记录格式与 `clevis launch` 链路仅作为历史设计保留，当前 Kernel 宿主不执行 host autostart 且 `launch.entries` 返回空列表：

1. 扫描 `<autostart_dir>/*.json`（按文件名稳定排序），解析并校验 `AutostartRecord`；
2. 以已认证的 `cli` 身份 `/common/registry resolve` 对应 `entry_id`；
3. 与 `clevis launch` 复用同一条受控调用链（`invoke_launch_entry`：同样的 enabled/target/payload 校验、`r-gpui` activate 与目标 RPC 调用，调用身份均为 `cli`，目标权限仍由 runtime grant 决定）；
4. 每个入口的结果写入日志与审计（actor `host`、action `autostart`、target entry id）：
   - 成功：`println!("autostart: entry <id>: ok (<service> <method>)")`，outcome `ok`；
   - 入口禁用：`autostart: entry <id> skipped: disabled`，outcome `skipped`，不调用目标；
   - 记录损坏/版本不支持/registry 缺失/目标缺失/调用失败：`eprintln!("autostart: entry <id> failed: ...")`，outcome `denied`；
   - 任一条目失败仅记录并继续下一条，不崩溃、不阻塞后续入口。
5. 禁用 registry 条目（`enabled=false`）后即使记录仍存在也会跳过；`clevis autostart disable <id>` 或卸载安装包删除记录文件后不再触发。

## 4. 产物与安装目录

| 格式 | 构建方式 | 安装目录 | 图标 | 自动启动登记/清理 |
| --- | --- | --- | --- | --- |
| DEB | `dpkg-deb --build --root-owner-group` | 固定 `/opt/clevis/entries/<slug>` | `/usr/share/applications/<slug>.desktop` | 包含 `<install_root>/autostart.json`；`DEBIAN/postinst` 在 `configure` 时登记，`DEBIAN/prerm` 在 `remove|deconfigure` 时清理；升级不删除旧登记 |
| RPM | 纯 Rust `rpm` crate，无 `rpmbuild` 依赖 | 固定 `/opt/clevis/entries/<slug>` | `/usr/share/applications/<slug>.desktop` | 包含 `<install_root>/autostart.json`；`post_install` 登记，`pre_uninstall` 仅在 `$1 = 0`（真正卸载）时清理；升级保留/覆盖 |
| Windows | NSIS + MinGW GUI launcher | 安装器让用户选择，默认 `$LOCALAPPDATA\Clevis Entries\<slug>` | Desktop 与 Start Menu `.lnk` | 包含 `autostart.json`；安装时复制到 `$APPDATA\Clevis\autostart\<entry-id>.json` 并写 `HKCU\Software\Clevis\Autostart\<entry-id>`；卸载时删除两者及安装目录文件 |
| Portable | `tar.gz` + `install.sh` / `uninstall.sh` | 运行 `install.sh` 时选择或 `--prefix DIR` | 用户 Desktop 与 applications 目录中的 `.desktop` | 包含 `autostart.json`；`install.sh` 默认登记（`--no-autostart` 可跳过）并复制到前缀，`uninstall.sh --prefix DIR` 清理前缀文件、桌面/应用菜单入口与自动启动记录 |

DEB/RPM 的系统包格式不提供任意目录选择；需要“选文件夹并创建桌面图标”的用户应使用 portable 或 Windows 安装器。便携包示例：

```bash
tar -xzf clevis-entry-system-status-0.1.0-portable.tar.gz
cd clevis-entry-system-status-0.1.0-portable
./install.sh                    # 交互选择目录并登记自动启动
./install.sh --prefix "$HOME/Applications/Clevis Entries" --no-desktop --no-autostart
./uninstall.sh --prefix "$HOME/Applications/Clevis Entries"
```

`install.sh` 会把随包 CLI 复制到所选目录，生成相对路径启动器，并在桌面与应用菜单创建本地化 `.desktop`；同时把 `autostart.json` 复制到构建时嵌入的 `autostart_dir`。路径含空格时会正确引用 `Exec`。`uninstall.sh` 只删除已知的安装文件与对应自动启动记录，不执行任意目录递归删除。

**本地构建范围说明**：当前安装包在构建时嵌入 `clevis` CLI、控制 socket 路径与 `autostart_dir`（DEB/RPM 亦然），因此适合本机/同一宿主用户的受控分发；DEB/RPM 以 root 安装到用户目录时需确认目录属主/权限与运行 host 的用户一致。它们不是通用的跨机器发行包。

### 设置中心“启动引导”页面

GPUI 设置中心新增非 Core 的本地分类 `launch`（英文 `Launch Guides`、简体中文“启动引导”），列出 `launch.entries` 返回的所有 launch 入口（所有 owner、含禁用状态），显示本地化标题/描述、`owner/id`、目标 `service method`、包名/版本、启用状态与自动启动状态（含来源与 inactive 提示），无入口时显示空态。每个入口提供：

- `Package portable` / `Package DEB` / `Package RPM` / `Package Windows` 按钮：通过本地动作 `launch.package` 入队到 UI worker，再调用宿主控制方法 `launch.package`（不拼 shell 命令、不绕过宿主控制面）；UI 线程不阻塞，成功后页面显示生成格式与完整输出路径，失败显示明确错误且不破坏 UI/宿主；
- `Enable autostart` / `Disable autostart` 按钮：调用宿主 `autostart.enable/disable`，状态即时回读并持久化；
- `Refresh` 与每个入口的 summary 行（`list_item`）也可触发刷新；入口超过 48 项时页面提供 `Previous` / `Next` 分页（`launch.page.prev` / `launch.page.next`），所有入口均可翻页访问；页面元素 ID 与自动化用法见 `doc/ui-bridge.md`。

### Windows 范围说明

当前 Clevis 宿主使用 Unix socket + `SO_PEERCRED`，宿主二进制本身仍是 Linux/Unix 实现。Windows 产物是**可交叉构建的入口安装包**：包含原生 `clevis-launch.exe`、ICO、entry.json、autostart.json、本地化快捷方式与卸载器。安装包会登记 Windows 侧自动启动占位（`%APPDATA%\Clevis\autostart\<entry-id>.json` 与 `HKCU\Software\Clevis\Autostart`），但 **Windows 宿主自动读取并拉起尚未实现**；默认不包含 Windows 宿主，运行时若同目录没有 `clevis.exe`，启动器会明确提示。提供 Windows 兼容客户端后可重新构建：

```bash
clevis registry package system.status --format windows \
  --windows-clevis /path/to/clevis.exe --out dist --socket .clevis-ui/control.sock
```

这不等于已经实现 Windows 宿主或 Windows 控制传输。

## 5. 语言方案

当前语言问题分为三层，均不依赖隐式机器翻译：

1. **UI chrome**：`clevis-ui-gpui::i18n` 按 `CLEVIS_UI_LANG` > `LC_ALL` / `LC_MESSAGES` / `LANG` 选择英文或简体中文；只翻译固定界面标签与动态模板。节点 ID、action、payload 保持不变。
2. **CJK 字体**：GPUI 字体栈加入 `Noto Sans CJK SC/TC/JP`、`Noto Sans SC`、`WenQuanYi Zen Hei`、`Droid Sans Fallback` 等回退，避免中文方框字。
3. **入口与安装包数据**：registry v2 的 `localized` 是显式数据源。Linux 生成 `Name[zh_CN]` / `Comment[zh_CN]` 等 `.desktop` 字段；Windows NSIS 使用 English / SimpChinese 语言资源选择快捷方式名称。locale 不匹配时回退到 `title` / `description`。设置中心“启动引导”按当前 UI 语言从 `localized` 选择入口标题/描述，数据文本本身不进入翻译字典。

插件清单描述、接口路径、插件 ID 与远端 surface 文本仍按数据原样展示；需要翻译的内容由插件作者显式提供，而不是把任意数据送进 UI 字典。

## 6. 验收与限制

```bash
./scripts/verify-registry.sh   # v2 结构、owner 隔离、本地化、v1 迁移、重启持久化
./scripts/verify-package.sh    # launch、desktop、DEB/RPM/NSIS/portable、自选目录安装、自动启动登记/清理与重启触发
./scripts/verify-autostart.sh  # 自动启动持久化、禁用/失败不阻塞、host 重启再次触发、移除后停止
xvfb-run -a -s "-screen 0 2000x1200x24" ./scripts/e2e-ui-launch.sh  # 真实 GPUI 启动引导页
```

`verify-package.sh` 会检查 DEB control/内容与 postinst/prerm、RPM lead 与内层 cpio 及脚本声明、NSIS 中的启动器与 autostart 内容、便携包安装目录/自动启动登记与卸载清理、含空格路径的 `Exec` 引号、本地化桌面入口，并运行安装后的启动器以及便携包安装后的 host 重启自动触发。`verify-autostart.sh` 覆盖控制面 enable/list/disable、首次 host 启动触发、重启再次触发、禁用跳过、缺失目标失败不阻塞后续入口、移除记录后不再触发和手动 `clevis launch` 兼容。

已知限制：自动启动目标是同步执行的受控 RPC，启动周期在控制 socket 绑定前完成，耗时目标会推迟 socket 可见时间；自动启动与 `clevis launch` 一样使用已认证的 `cli` 身份，跨重启可用权限以 bootstrap 授予 `cli` 的服务为主（如 `/ui/render`、`/common/initial`、`/common/storage`、`/common/registry`、`/system/cli/*`），普通插件服务若只在运行期通过 `clevis grant cli <service>` 临时授权，host 重启后按既有保留身份策略不会从 DB 恢复该授权，自动启动会记录 denied 审计而不会崩溃，需要跨重启的目标应使用 bootstrap 可达服务或调整授权模型；Windows 自动启动仅为打包/登记占位（无 Windows host）；包构建依赖本机工具链（DEB 需要 `dpkg-deb`，Windows 需要 `makensis` 与 `x86_64-w64-mingw32-gcc`）；DEB/RPM 脚本在登记失败时仅输出 warning 而不令包管理器安装失败；UI 打包请求在宿主单线程控制循环中同步执行（worker 使用 180s 超时，UI 主线程保持响应）；host 当前没有优雅停机钩子，NexusDB 默认周期 WAL fsync 约 1 秒，因此 e2e 脚本在 SIGTERM 前等待 1.5 秒，宿主被立即强杀时最近约 1 秒的审计/控制面写入可能尚未落盘。
