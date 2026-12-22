# 注册表入口、桌面启动与安装包

- 状态：已实现
- 日期：2026-12-22
- 关联：`doc/common-storage.md`、`doc/ui-bridge.md`、`doc/rpc-v1.md`

## 1. 边界与数据流

`/common/registry` 只保存入口描述与打包元数据，不在插件进程里执行构建工具。CLI 从运行中的宿主解析 launch entry，然后调用 `clevis-package` 生成产物：

```text
registry entry -> clevis registry package -> clevis-package -> DEB / RPM / NSIS EXE / portable tar.gz
registry entry -> clevis launch -> host control launch -> registry resolve -> target RPC
```

构建过程不会执行 entry 的 `target_service` / `target_method`。只有用户运行 `clevis launch` 或安装后的启动器时，宿主才解析 entry 并以已认证控制面的 `cli` 身份调用目标；目标权限仍由 Runtime 的 grant 规则决定。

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

## 3. 命令

### 3.1 注册与查看

```bash
clevis registry list --socket .clevis-ui/control.sock
clevis registry show system.status --socket .clevis-ui/control.sock
clevis registry register --file entry.json --socket .clevis-ui/control.sock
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

`--format` 可为 `deb`、`rpm`、`windows`、`portable` 或逗号分隔组合；`all` 构建全部格式。常用覆盖项：`--name`、`--version`、`--release`、`--vendor`、`--homepage`、`--license`、`--icon`、`--clevis-bin`、`--launch-socket`、`--windows-clevis`。

### 3.3 桌面入口与启动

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
4. 调用目标 RPC，并记录审计事件。

## 4. 产物与安装目录

| 格式 | 构建方式 | 安装目录 | 图标 |
| --- | --- | --- | --- |
| DEB | `dpkg-deb --build --root-owner-group` | 固定 `/opt/clevis/entries/<slug>` | `/usr/share/applications/<slug>.desktop` |
| RPM | 纯 Rust `rpm` crate，无 `rpmbuild` 依赖 | 固定 `/opt/clevis/entries/<slug>` | `/usr/share/applications/<slug>.desktop` |
| Windows | NSIS + MinGW GUI launcher | 安装器让用户选择，默认 `$LOCALAPPDATA\Clevis Entries\<slug>` | Desktop 与 Start Menu `.lnk` |
| Portable | `tar.gz` + `install.sh` | 运行 `install.sh` 时选择或 `--prefix DIR` | 用户 Desktop 与 applications 目录中的 `.desktop` |

DEB/RPM 的系统包格式不提供任意目录选择；需要“选文件夹并创建桌面图标”的用户应使用 portable 或 Windows 安装器。便携包示例：

```bash
tar -xzf clevis-entry-system-status-0.1.0-portable.tar.gz
cd clevis-entry-system-status-0.1.0-portable
./install.sh                    # 交互选择目录
./install.sh --prefix "$HOME/Applications/Clevis Entries" --no-desktop
```

`install.sh` 会把随包 CLI 复制到所选目录，生成相对路径启动器，并在桌面与应用菜单创建本地化 `.desktop`。路径含空格时会正确引用 `Exec`。

### Windows 范围说明

当前 Clevis 宿主使用 Unix socket + `SO_PEERCRED`，宿主二进制本身仍是 Linux/Unix 实现。Windows 产物是**可交叉构建的入口安装包**：包含原生 `clevis-launch.exe`、ICO、entry.json、本地化快捷方式与卸载器。默认不包含 Windows 宿主；运行时若同目录没有 `clevis.exe`，启动器会明确提示。提供 Windows 兼容客户端后可重新构建：

```bash
clevis registry package system.status --format windows \
  --windows-clevis /path/to/clevis.exe --out dist --socket .clevis-ui/control.sock
```

这不等于已经实现 Windows 宿主或 Windows 控制传输。

## 5. 语言方案

当前语言问题分为三层，均不依赖隐式机器翻译：

1. **UI chrome**：`clevis-ui-gpui::i18n` 按 `CLEVIS_UI_LANG` > `LC_ALL` / `LC_MESSAGES` / `LANG` 选择英文或简体中文；只翻译固定界面标签与动态模板。节点 ID、action、payload 保持不变。
2. **CJK 字体**：GPUI 字体栈加入 `Noto Sans CJK SC/TC/JP`、`Noto Sans SC`、`WenQuanYi Zen Hei`、`Droid Sans Fallback` 等回退，避免中文方框字。
3. **入口与安装包数据**：registry v2 的 `localized` 是显式数据源。Linux 生成 `Name[zh_CN]` / `Comment[zh_CN]` 等 `.desktop` 字段；Windows NSIS 使用 English / SimpChinese 语言资源选择快捷方式名称。locale 不匹配时回退到 `title` / `description`。

插件清单描述、接口路径、插件 ID 与远端 surface 文本仍按数据原样展示；需要翻译的内容由插件作者显式提供，而不是把任意数据送进 UI 字典。

## 6. 验收

```bash
./scripts/verify-registry.sh   # v2 结构、owner 隔离、本地化、v1 迁移、重启持久化
./scripts/verify-package.sh    # launch、desktop、DEB/RPM/NSIS/portable、自选目录安装
```

`verify-package.sh` 会检查 DEB control/内容、RPM lead 与内层 cpio、NSIS 中的启动器、便携包安装目录、含空格路径的 `Exec` 引号、本地化桌面入口，并运行安装后的启动器。
