use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    En,
    Zh,
}

static LANGUAGE: OnceLock<Language> = OnceLock::new();

pub fn current() -> Language {
    *LANGUAGE.get_or_init(detect_language)
}

fn detect_language() -> Language {
    if let Ok(raw) = std::env::var("CLEVIS_UI_LANG") {
        let value = raw.trim().to_ascii_lowercase();
        if !value.is_empty() && value != "auto" {
            if value == "zh" || value.starts_with("zh-") || value.starts_with("zh_") {
                return Language::Zh;
            }
            if value == "en" || value.starts_with("en-") || value.starts_with("en_") {
                return Language::En;
            }
        }
    }
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(raw) = std::env::var(key) {
            let value = raw.trim().to_ascii_lowercase();
            if value.is_empty() {
                continue;
            }
            if value.starts_with("zh") {
                return Language::Zh;
            }
            if value != "c" && value != "posix" {
                return Language::En;
            }
        }
    }
    if let Some(locale) = clevis_platform::locale::system_locale() {
        if locale.trim().to_ascii_lowercase().starts_with("zh") {
            return Language::Zh;
        }
    }
    Language::En
}

/// Localizes UI chrome text. Plugin-provided data (descriptions, paths, ids)
/// is returned unchanged unless it exactly matches a known chrome label.
pub fn localize(text: &str) -> String {
    match current() {
        Language::En => text.to_string(),
        Language::Zh => localize_zh(text),
    }
}

fn localize_zh(text: &str) -> String {
    if let Some(dynamic) = localize_dynamic(text) {
        return dynamic;
    }
    match text {
        "CONTROL PLANE" => "控制平面".into(),
        "Offline" => "未连接".into(),
        "Connected" => "已连接".into(),
        "Connecting" => "连接中".into(),
        "UI bridge unavailable" => "UI 桥不可用".into(),
        "Show activity" => "显示活动".into(),
        "Refresh" => "刷新".into(),
        "Settings" => "设置".into(),
        "Close settings" => "关闭设置".into(),
        "Core" => "核心".into(),
        "Instances" => "实例".into(),
        "Plugin repository" => "插件仓库".into(),
        "Brief" => "简略".into(),
        "Detailed" => "详细".into(),
        "Back" => "返回".into(),
        "Expand" => "展开".into(),
        "Collapse" => "收起".into(),
        "Open" => "打开".into(),
        "Instance actions" => "实例操作".into(),
        "Close" => "关闭".into(),
        "components" => "组件模板".into(),
        "Tree" => "树形视图".into(),
        "Folders" => "文件夹".into(),
        "Graph" => "关系图".into(),
        "Tree view" => "树形视图".into(),
        "No plugins in this folder" => "此文件夹下暂无插件".into(),
        "Click a v-kernel plugin to toggle it for new instance creation" => "勾选 v-kernel 插件后，在核心页点左侧 + 新建实例会默认带上它们".into(),
        "No v-kernel instances yet. Create one below." => "暂无 v-kernel 实例，可在下方新建".into(),
        "No v-kernel selected. Select an instance on the left or create one below." => "尚未选择实例，请在左侧选择或下方新建一个实例".into(),
        "Loading instances…" => "正在加载实例…".into(),
        "Loading plugin tree…" => "正在加载插件树…".into(),
        "Loading plugin repository…" => "正在加载插件仓库…".into(),
        "Active instances" => "激活实例".into(),
        "Active" => "激活".into(),
        "No active v-kernel instances." => "当前没有激活的 v-kernel 实例。".into(),
        "No v-kernel instances yet." => "尚无 v-kernel 实例。".into(),
        "Active v-kernel instances and their plugin trees. Select an instance to inspect the plugins mounted in it." => {
            "当前激活的 v-kernel 实例及其插件树。选择实例可查看其挂载的插件。".into()
        }
        "Plugin tree" => "插件树".into(),
        "No plugins are installed in this instance." => "此实例中尚未安装插件。".into(),
        "bootstrap" => "引导注入".into(),
        "loaded" => "已加载".into(),
        "selected" => "已选择".into(),
        "Unavailable" => "不可用".into(),
        "General" => "通用".into(),
        "Kernel" => "内核".into(),
        "Data location" => "数据位置".into(),
        "Data directory" => "数据目录".into(),
        "Current location" => "当前位置".into(),
        "Move data directory" => "迁移数据目录".into(),
        "Current data directory" => "当前数据目录".into(),
        "Storage location" => "存储位置".into(),
        "Change location" => "更改位置".into(),
        "Select new data directory" => "选择新的数据目录".into(),
        "Confirm the migration to the selected directory" => "请确认迁移到所选目录".into(),
        "New data directory" => "新数据目录".into(),
        "Review migration" => "检查迁移".into(),
        "Confirm migration" => "确认迁移".into(),
        "Confirm action" => "确认操作".into(),
        "Layout" => "布局".into(),
        "Config root" => "配置根目录".into(),
        "V-kernel name" => "v-kernel 名称".into(),
        "Display name (optional)" => "显示名称（可选）".into(),
        "e.g. work" => "例如 work".into(),
        "Shown in the window title" => "显示在窗口标题中".into(),
        "New v-kernel" => "新建 v-kernel".into(),
        "Selectable v-kernel plugins" => "可选 v-kernel 插件".into(),
        "Create v-kernel" => "创建 v-kernel".into(),
        "Start, stop, enable, disable and switch v-kernels. Each v-kernel owns isolated plugin state/config in the kernel data store." => {
            "启动、停止、启用、禁用并切换 v-kernel。每个 v-kernel 都在内核数据存储中拥有隔离的插件状态与配置。".into()
        }
        "Kernel control unavailable" => "内核控制面不可用".into(),
        "Data location unavailable" => "数据位置不可用".into(),
        "Kernel services" => "内核服务".into(),
        "Current" => "当前".into(),
        "Current v-kernel" => "当前 v-kernel".into(),
        "V-kernels" => "v-kernel 数量".into(),
        "Start" => "启动".into(),
        "Stop" => "停止".into(),
        "Switch" => "切换".into(),
        "Last error" => "最近错误".into(),
        "Degraded" => "降级".into(),
        "Stale" => "已过期".into(),
        "No v-kernels yet" => "尚无 v-kernel".into(),
        "Create the first v-kernel below to start using isolated plugin sets." => {
            "在下方创建第一个 v-kernel，开始使用隔离的插件集合。".into()
        }
        "Choose a unique id and the v-kernel plugins to run in it. Only v-kernel layer plugins are offered." => {
            "选择唯一标识以及要运行的 v-kernel 插件。仅提供 v-kernel 层的插件。".into()
        }
        "The tiny config root stores only clevis.conf with the user-selected data_dir; repositories, stores, blobs and snapshots live under data_dir." => {
            "极小的配置根目录仅保存 clevis.conf 及用户选择的 data_dir；仓库、存储、blob 与快照都位于 data_dir 下。".into()
        }
        "Choose an empty directory outside the config root (absolute paths are recommended; relative input is normalized). Clevis copies and verifies every file, atomically switches clevis.conf, and keeps the old data directory as a backup." => {
            "选择一个配置根目录之外的空目录（建议使用绝对路径；相对路径会被规范化）。Clevis 会复制并校验每个文件，原子切换 clevis.conf，并将旧数据目录保留为备份。".into()
        }
        "Changing data_dir requires stopping all v-kernels and the host first. While the host is running the kernel lock rejects the migration with DATA_DIR_CHANGE_REQUIRES_STOP." => {
            "更改 data_dir 前必须停止所有 v-kernel 与宿主。宿主运行时内核锁会以 DATA_DIR_CHANGE_REQUIRES_STOP 拒绝迁移。".into()
        }
        "Launch Guides" => "启动引导".into(),
        "Appearance" => "外观".into(),
        "Theme" => "主题".into(),
        "Dark" => "深色".into(),
        "Light" => "浅色".into(),
        "System" => "跟随系统".into(),
        "Accent color" => "强调色".into(),
        "Accent" => "强调色".into(),
        "Blue" => "蓝色".into(),
        "Violet" => "紫色".into(),
        "Emerald" => "翠绿".into(),
        "Amber" => "琥珀".into(),
        "Rose" => "玫红".into(),
        "system" => "系统".into(),
        "Preview" => "预览".into(),
        "Primary" => "主按钮".into(),
        "Active theme:" => "当前主题：".into(),
        "System follows the desktop appearance; currently" => "跟随系统桌面外观，当前为".into(),
        "Appearance preferences apply immediately to the Clevis shell and connected UI surfaces, and are saved across host restarts." => {
            "外观偏好会立即应用到 Clevis 外壳与连接的 UI 界面，并在宿主重启后保持。".into()
        }
        "Accent color drives primary buttons, focus rings, selections and highlighted surfaces across Clevis and Banana." => {
            "强调色会应用于 Clevis 与 Banana 的主按钮、焦点环、选中项和高亮界面。".into()
        }
        "Primary buttons, active selections and focus rings update instantly." => {
            "主按钮、选中项与焦点环会立即更新。".into()
        }
        "Saved to the ui-renderer plugin configuration and restored on the next host start." => {
            "保存至 ui-renderer 插件配置，并在下次启动宿主时恢复。".into()
        }
        "Startup entries from /common/registry with package generation and host autostart control." => {
            "来自 /common/registry 的启动入口，可生成安装包并控制宿主自动启动。".into()
        }
        "No launch entries registered." => "尚未注册启动入口。".into(),
        "Desktop entry" => "桌面入口".into(),
        "Desktop entry and optional /common/registry startup entries." => {
            "桌面入口与可选的 /common/registry 启动入口。".into()
        }
        "No Kernel-managed launch entries." => "当前 Kernel 模式没有可管理的注册启动入口。".into(),
        "clevis-desktop launcher not found next to clevis-host" => {
            "未在 clevis-host 同级找到 clevis-desktop 引导程序".into()
        }
        "The Clevis / Clevis Compact shortcuts start the installer-provided clevis-desktop launcher, which spawns clevis-host directly. It is not registered as a /common/registry kind=launch entry, and Kernel mode does not manage legacy launch entries or autostart." => {
            "Clevis / Clevis Compact 快捷方式启动安装包自带的 clevis-desktop 引导程序，由它直接拉起 clevis-host；它不是 /common/registry 的 kind=launch 入口，当前 Kernel 模式不管理旧版 HostSystem 启动入口或自动启动。".into()
        }
        "Register a kind=launch entry in /common/registry to manage startup guides and packages." => {
            "请在 /common/registry 注册 kind=launch 入口以管理启动引导与安装包。".into()
        }
        "Last package result" => "最近打包结果".into(),
        "Package portable" => "生成便携包".into(),
        "Package DEB" => "生成 DEB".into(),
        "Package RPM" => "生成 RPM".into(),
        "Package Windows" => "生成 Windows 安装包".into(),
        "Enable autostart" => "启用自动启动".into(),
        "Disable autostart" => "停用自动启动".into(),
        "Enabled" => "已启用".into(),
        "Disabled" => "已禁用".into(),
        "Autostart on" => "自动启动：开".into(),
        "Autostart off" => "自动启动：关".into(),
        "Previous" => "上一页".into(),
        "Next" => "下一页".into(),
        "Owner/id" => "所有者/ID".into(),
        "Target" => "目标".into(),
        "Package" => "安装包".into(),
        "Autostart" => "自动启动".into(),
        "inactive" => "未激活".into(),
        "No settings in this category." => "此分类中暂无设置页面。".into(),
        "ERROR" => "错误".into(),
        "NOTICE" => "提示".into(),
        "OK" => "成功".into(),
        "INFO" => "信息".into(),
        "CONTROL" => "控制".into(),
        "LIBRARY" => "资源库".into(),
        "No plugins discovered." => "未发现插件。".into(),
        "Up" => "上级".into(),
        "root" => "根".into(),
        "This folder has no plugins." => "此文件夹中没有插件。".into(),
        "Connecting to the control socket..." => "正在连接控制套接字…".into(),
        "INSPECTOR" => "检查器".into(),
        "DEPENDENCY GRAPH" => "依赖图".into(),
        "Clevis Host" => "Clevis 宿主".into(),
        "control plane" => "控制平面".into(),
        "Reset" => "重置".into(),
        "Rooted live dependency graph. Click a plugin node to open its full page; drag to pan, scroll to zoom." => {
            "以宿主为根的实时依赖图。点击插件节点打开完整页面；拖拽平移，滚轮缩放。".into()
        }
        "Clevis Host is the root; arrows point from each depender to the provider it imports (edge labels show the interface path)." => {
            "Clevis 宿主为根；箭头从依赖方指向其导入的提供方（边标签显示接口路径）。".into()
        }
        "Open details" => "打开详情".into(),
        "Back to graph" => "返回图谱".into(),
        "Back to map" => "返回图谱".into(),
        "Back to interfaces" => "返回接口".into(),
        "Reload" => "重载".into(),
        "Rollback" => "回滚".into(),
        "Disable" => "禁用".into(),
        "Unload" => "卸载".into(),
        "Enable" => "启用".into(),
        "Confirm" => "确认".into(),
        "Cancel" => "取消".into(),
        "CONFIRM ACTION" => "确认操作".into(),
        "ACTIVITY" => "活动".into(),
        "Hide" => "隐藏".into(),
        "REMOTE" => "远端".into(),
        "UI BRIDGE" => "UI 桥".into(),
        "No audit events yet." => "暂无审计事件。".into(),
        "OVERVIEW" => "概览".into(),
        "SERVICES" => "服务".into(),
        "ACCESS" => "访问".into(),
        "History" => "历史".into(),
        "Overview" => "概览".into(),
        "Services" => "服务".into(),
        "Access" => "访问".into(),
        "Interfaces" => "接口".into(),
        "PROVIDES" => "提供接口".into(),
        "IMPORTS" => "导入接口".into(),
        "PROVIDE" => "提供".into(),
        "IMPORT" => "导入".into(),
        "METHODS" => "方法".into(),
        "Path" => "路径".into(),
        "Declared mount" => "声明挂载".into(),
        "Manifest path" => "清单路径".into(),
        "Artifact" => "构件".into(),
        "State schema" => "状态版本".into(),
        "Priority" => "优先级".into(),
        "Generation" => "代号".into(),
        "Active calls" => "活跃调用".into(),
        "Direct" => "直接授权".into(),
        "Inherited" => "继承授权".into(),
        "Effective" => "有效授权".into(),
        "None" => "无".into(),
        "RETIRED GENERATIONS" => "已退役代".into(),
        "No retired generations" => "无已退役代".into(),
        "No services registered" => "未注册服务".into(),
        "No methods declared" => "未声明方法".into(),
        "No interfaces declared" => "未声明接口".into(),
        "Interface not found in the current manifest." => "当前清单中未找到该接口。".into(),
        "No description" => "无描述".into(),
        "No manifest description" => "无清单描述".into(),
        "optional" => "可选".into(),
        "Refreshing control snapshot and UI bridge" => "正在刷新控制快照与 UI 桥".into(),
        _ => text.to_string(),
    }
}

fn localize_dynamic(text: &str) -> Option<String> {
    if let Some(rest) = text.strip_prefix("Control plane unavailable: ") {
        return Some(format!("控制平面不可用：{rest}"));
    }
    if let Some(rest) = text.strip_prefix("Unknown local action: ") {
        return Some(format!("未知本地操作：{rest}"));
    }
    if let Some(rest) = text.strip_prefix("Requested ") {
        return Some(format!("已请求{}", localize_zh(rest)));
    }
    if let Some(rest) = text.strip_prefix("Dispatched ") {
        if let Some((action, owner)) = rest.split_once(" to ") {
            return Some(format!("已派发 {action} 至 {owner}"));
        }
    }
    if let Some(rest) = text.strip_prefix("Focused on ") {
        if let Some((focused, _)) = rest.split_once(':') {
            return Some(format!("已聚焦{focused}：高亮箭头标注其直接导入与依赖方。"));
        }
    }
    if let Some(rest) = text.strip_prefix("Page ") {
        if let Some((page, total)) = rest.split_once('/') {
            if page.parse::<usize>().is_ok() && total.parse::<usize>().is_ok() {
                return Some(format!("第 {page}/{total} 页"));
            }
        }
    }
    if let Some(rest) = text.strip_prefix('+') {
        if let Some(number) = rest.strip_suffix(" more plugins") {
            if number.parse::<usize>().is_ok() {
                return Some(format!("还有 {number} 个插件"));
            }
        }
    }
    if let Some(number) = text.strip_suffix(" plugins") {
        if number.parse::<usize>().is_ok() {
            return Some(format!("{number} 个插件"));
        }
        if let Some((prefix, count)) = number.rsplit_once(" · ") {
            if count.parse::<usize>().is_ok() {
                return Some(format!("{prefix} · {count} 个插件"));
            }
        }
    }
    if let Some(number) = text.strip_suffix(" imports") {
        if number.parse::<usize>().is_ok() {
            return Some(format!("{number} 条导入"));
        }
    }
    if let Some(number) = text.strip_suffix(" events") {
        if number.parse::<usize>().is_ok() {
            return Some(format!("{number} 条事件"));
        }
    }
    if let Some(number) = text.strip_suffix(" retired") {
        if number.parse::<usize>().is_ok() {
            return Some(format!("{number} 个已退役"));
        }
    }
    if let Some(number) = text.strip_prefix("gen ") {
        if number.parse::<usize>().is_ok() {
            return Some(format!("第 {number} 代"));
        }
    }
    if let Some(rest) = text.strip_suffix(" · optional") {
        let translated = localize_zh(rest);
        if translated != rest {
            return Some(format!("{translated} · 可选"));
        }
        return Some(format!("{rest} · 可选"));
    }
    if let Some(rest) = text.strip_prefix("PROVIDE · ") {
        if let Some(number) = rest.strip_suffix(" methods") {
            if number.parse::<usize>().is_ok() {
                return Some(format!("提供 · {number} 个方法"));
            }
        }
    }
    if let Some(rest) = text.strip_prefix("IMPORT · ") {
        if let Some(number) = rest.strip_suffix(" methods") {
            if number.parse::<usize>().is_ok() {
                return Some(format!("导入 · {number} 个方法"));
            }
        }
    }
    if let Some(rest) = text.strip_suffix("? This changes the live control plane.") {
        return Some(format!("{}？此操作会变更实时控制平面。", localize_zh(rest)));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translations_cover_chrome_and_dynamic_labels() {
        assert_eq!(localize_zh("Refresh"), "刷新");
        assert_eq!(localize_zh("Settings"), "设置");
        assert_eq!(localize_zh("Close settings"), "关闭设置");
        assert_eq!(localize_zh("Core"), "核心");
        assert_eq!(localize_zh("General"), "通用");
        assert_eq!(localize_zh("Theme"), "主题");
        assert_eq!(localize_zh("Dark"), "深色");
        assert_eq!(localize_zh("Light"), "浅色");
        assert_eq!(localize_zh("System"), "跟随系统");
        assert_eq!(localize_zh("Accent color"), "强调色");
        assert_eq!(
            localize_zh("No settings in this category."),
            "此分类中暂无设置页面。"
        );
        assert_eq!(localize_zh("Open details"), "打开详情");
        assert_eq!(localize_zh("3 plugins"), "3 个插件");
        assert_eq!(
            localize_zh("NativeBackend · 4 plugins"),
            "NativeBackend · 4 个插件"
        );
        assert_eq!(localize_zh("+12 more plugins"), "还有 12 个插件");
        assert_eq!(localize_zh("PROVIDE · 2 methods"), "提供 · 2 个方法");
        assert_eq!(
            localize_zh("IMPORT · 1 methods · optional"),
            "导入 · 1 个方法 · 可选"
        );
        assert_eq!(
            localize_zh("Reload? This changes the live control plane."),
            "重载？此操作会变更实时控制平面。"
        );
        assert_eq!(localize_zh("plugin-id"), "plugin-id");
    }

    #[test]
    fn translations_cover_launch_guides_chrome() {
        assert_eq!(localize_zh("Launch Guides"), "启动引导");
        assert_eq!(
            localize_zh(
                "Startup entries from /common/registry with package generation and host autostart control."
            ),
            "来自 /common/registry 的启动入口，可生成安装包并控制宿主自动启动。"
        );
        assert_eq!(localize_zh("Desktop entry"), "桌面入口");
        assert_eq!(
            localize_zh("No Kernel-managed launch entries."),
            "当前 Kernel 模式没有可管理的注册启动入口。"
        );
        assert_eq!(localize_zh("Last package result"), "最近打包结果");
        assert_eq!(localize_zh("Package portable"), "生成便携包");
        assert_eq!(localize_zh("Package DEB"), "生成 DEB");
        assert_eq!(localize_zh("Package RPM"), "生成 RPM");
        assert_eq!(localize_zh("Package Windows"), "生成 Windows 安装包");
        assert_eq!(localize_zh("Enable autostart"), "启用自动启动");
        assert_eq!(localize_zh("Disable autostart"), "停用自动启动");
        assert_eq!(localize_zh("Enabled"), "已启用");
        assert_eq!(localize_zh("loaded"), "已加载");
        assert_eq!(localize_zh("selected"), "已选择");
        assert_eq!(localize_zh("Unavailable"), "不可用");
        assert_eq!(localize_zh("Disabled"), "已禁用");
        assert_eq!(localize_zh("Autostart on"), "自动启动：开");
        assert_eq!(localize_zh("Autostart off"), "自动启动：关");
        assert_eq!(localize_zh("Previous"), "上一页");
        assert_eq!(localize_zh("Next"), "下一页");
        assert_eq!(localize_zh("Page 2/3"), "第 2/3 页");
        // Registry data must stay verbatim.
        assert_eq!(localize_zh("Package Demo"), "Package Demo");
        assert_eq!(localize_zh("portable-installer"), "portable-installer");
    }
}
