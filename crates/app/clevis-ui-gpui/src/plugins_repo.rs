use crate::i18n;
use clevis_ui::{
    UiContribution, UiNode, UiSlot, UiSurface, UiTextStyle, UiTone, UI_PROTOCOL_VERSION,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

/// Local built-in settings category for the plugin repository manager.
pub const PLUGINS_SETTINGS_CATEGORY: &str = "plugins";

pub const REPO_SERVICE: &str = "/common/plugins-repo";
pub const PAGE_SIZE: usize = 24;

/// Host runtime state for one repository entry, taken from the control snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostState {
    pub loaded: bool,
    pub enabled: bool,
}

fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoStatusView {
    #[serde(deserialize_with = "null_default")]
    pub repo_root: String,
    #[serde(deserialize_with = "null_default")]
    pub repo_root_error: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub plugin_count: usize,
    #[serde(deserialize_with = "null_default")]
    pub source_count: usize,
    #[serde(deserialize_with = "null_default")]
    pub platform: String,
    #[serde(deserialize_with = "null_default")]
    pub storage_path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoPluginView {
    #[serde(deserialize_with = "null_default")]
    pub plugin_id: String,
    #[serde(deserialize_with = "null_default")]
    pub version: String,
    #[serde(deserialize_with = "null_default")]
    pub mount: String,
    #[serde(deserialize_with = "null_default")]
    pub declared_mount: String,
    #[serde(deserialize_with = "null_default")]
    pub backend: String,
    #[serde(deserialize_with = "null_default")]
    pub artifact: String,
    #[serde(deserialize_with = "null_default")]
    pub artifact_sha256: String,
    #[serde(deserialize_with = "null_default")]
    pub category: String,
    #[serde(deserialize_with = "null_default")]
    pub rel_path: String,
    #[serde(deserialize_with = "null_default")]
    pub trust_class: String,
    #[serde(deserialize_with = "null_default")]
    pub discovered: bool,
    #[serde(deserialize_with = "null_default")]
    pub managed: bool,
    #[serde(deserialize_with = "null_default")]
    pub source: String,
    #[serde(deserialize_with = "null_default")]
    pub origin: String,
    #[serde(deserialize_with = "null_default")]
    pub desired_enabled: Option<bool>,
    #[serde(deserialize_with = "null_default")]
    pub description: String,
    #[serde(deserialize_with = "null_default")]
    pub interface_hash: String,
    #[serde(deserialize_with = "null_default")]
    pub error: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoListView {
    #[serde(deserialize_with = "null_default")]
    pub repo_root: String,
    #[serde(deserialize_with = "null_default")]
    pub repo_root_error: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub platform: String,
    #[serde(deserialize_with = "null_default")]
    pub plugins: Vec<RepoPluginView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoSourceView {
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "null_default")]
    pub location: String,
    #[serde(deserialize_with = "null_default")]
    pub added_at_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoSourcesView {
    #[serde(deserialize_with = "null_default")]
    pub sources: Vec<RepoSourceView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoInspectPluginView {
    #[serde(deserialize_with = "null_default")]
    pub plugin_id: String,
    #[serde(deserialize_with = "null_default")]
    pub version: String,
    #[serde(deserialize_with = "null_default")]
    pub mount: String,
    #[serde(deserialize_with = "null_default")]
    pub backend: String,
    #[serde(deserialize_with = "null_default")]
    pub artifact: String,
    #[serde(deserialize_with = "null_default")]
    pub artifact_sha256: String,
    #[serde(deserialize_with = "null_default")]
    pub interface_hash: String,
    #[serde(deserialize_with = "null_default")]
    pub rel_path: String,
    #[serde(deserialize_with = "null_default")]
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoConflictView {
    #[serde(deserialize_with = "null_default")]
    pub kind: String,
    #[serde(deserialize_with = "null_default")]
    pub plugin_id: String,
    #[serde(deserialize_with = "null_default")]
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoInspectView {
    #[serde(deserialize_with = "null_default")]
    pub path: String,
    #[serde(deserialize_with = "null_default")]
    pub found: bool,
    #[serde(deserialize_with = "null_default")]
    pub kind: String,
    #[serde(deserialize_with = "null_default")]
    pub importable: bool,
    #[serde(deserialize_with = "null_default")]
    pub in_repository: bool,
    #[serde(deserialize_with = "null_default")]
    pub bundle: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub plugins: Vec<RepoInspectPluginView>,
    #[serde(deserialize_with = "null_default")]
    pub conflicts: Vec<RepoConflictView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteEntryView {
    #[serde(deserialize_with = "null_default")]
    pub plugin_id: String,
    #[serde(deserialize_with = "null_default")]
    pub version: String,
    #[serde(deserialize_with = "null_default")]
    pub mount: String,
    #[serde(deserialize_with = "null_default")]
    pub backend: String,
    #[serde(deserialize_with = "null_default")]
    pub description: String,
    #[serde(deserialize_with = "null_default")]
    pub artifact: String,
    #[serde(deserialize_with = "null_default")]
    pub artifact_sha256: String,
    #[serde(deserialize_with = "null_default")]
    pub platform: String,
    #[serde(deserialize_with = "null_default")]
    pub compatible: bool,
    #[serde(deserialize_with = "null_default")]
    pub installed: bool,
    #[serde(deserialize_with = "null_default")]
    pub package_path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteListView {
    #[serde(deserialize_with = "null_default")]
    pub source: String,
    #[serde(deserialize_with = "null_default")]
    pub location: String,
    #[serde(deserialize_with = "null_default")]
    pub platform: String,
    #[serde(deserialize_with = "null_default")]
    pub entries: Vec<RemoteEntryView>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepoView {
    #[default]
    Repository,
    External,
    Remote,
}

impl RepoView {
    pub fn key(self) -> &'static str {
        match self {
            Self::Repository => "repository",
            Self::External => "external",
            Self::Remote => "remote",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Repository => "Repository",
            Self::External => "External import",
            Self::Remote => "Remote sources",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "repository" => Some(Self::Repository),
            "external" => Some(Self::External),
            "remote" => Some(Self::Remote),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PluginsRepoState {
    pub view: RepoView,
    pub loaded: bool,
    pub status: RepoStatusView,
    pub list: RepoListView,
    pub sources: Vec<RepoSourceView>,
    pub remote: BTreeMap<String, RemoteListView>,
    pub remote_error: BTreeMap<String, String>,
    pub inspect: Option<RepoInspectView>,
    pub inspect_error: Option<String>,
    pub inspect_path: String,
    pub path_input: String,
    pub source_name_input: String,
    pub source_location_input: String,
    pub feedback: Option<(String, UiTone)>,
    pub error: Option<String>,
    pub page: usize,
}

fn text(id: &str, value: impl Into<String>, style: UiTextStyle) -> UiNode {
    UiNode::Text {
        id: id.into(),
        text: i18n::localize(&value.into()),
        style,
    }
}

fn raw_text(id: &str, value: impl Into<String>, style: UiTextStyle) -> UiNode {
    UiNode::Text {
        id: id.into(),
        text: value.into(),
        style,
    }
}

fn badge(id: &str, value: impl Into<String>, tone: UiTone) -> UiNode {
    UiNode::Badge {
        id: id.into(),
        text: i18n::localize(&value.into()),
        tone,
    }
}

fn kv(id: &str, label: &str, value: impl Into<String>, tone: UiTone) -> UiNode {
    UiNode::KeyValue {
        id: id.into(),
        label: i18n::localize(label),
        value: value.into(),
        tone,
    }
}

fn button(
    id: &str,
    label: &str,
    action: &str,
    payload: Option<serde_json::Value>,
    tone: UiTone,
    disabled: bool,
) -> UiNode {
    UiNode::Button {
        id: id.into(),
        label: i18n::localize(label),
        action: action.into(),
        payload,
        tone,
        selected: false,
        disabled,
        compact: true,
    }
}

fn tab_button(id: &str, view: RepoView, current: RepoView) -> UiNode {
    UiNode::Button {
        id: id.into(),
        label: i18n::localize(view.label()),
        action: "plugins.repo.view".into(),
        payload: Some(json!({"view": view.key()})),
        tone: if view == current {
            UiTone::Info
        } else {
            UiTone::Neutral
        },
        selected: view == current,
        disabled: false,
        compact: true,
    }
}

fn input(
    id: &str,
    label: &str,
    placeholder: &str,
    value: &str,
    action: &str,
    change_action: &str,
) -> UiNode {
    UiNode::TextInput {
        id: id.into(),
        label: Some(i18n::localize(label)),
        placeholder: Some(i18n::localize(placeholder)),
        value: if value.is_empty() {
            None
        } else {
            Some(value.to_string())
        },
        action: action.into(),
        change_action: Some(change_action.into()),
        payload: None,
        disabled: false,
        autofocus: false,
        escape_action: None,
    }
}

fn row(id: &str, gap: u8, children: Vec<UiNode>) -> UiNode {
    UiNode::Row {
        id: id.into(),
        gap: Some(gap),
        children,
    }
}

fn column(id: &str, gap: u8, children: Vec<UiNode>) -> UiNode {
    UiNode::Column {
        id: id.into(),
        gap: Some(gap),
        children,
    }
}

fn grid(id: &str, columns: u8, children: Vec<UiNode>) -> UiNode {
    UiNode::Grid {
        id: id.into(),
        columns,
        children,
    }
}

fn panel(id: &str, tone: Option<UiTone>, children: Vec<UiNode>) -> UiNode {
    UiNode::Panel {
        id: id.into(),
        title: None,
        tone,
        grow: false,
        padding: None,
        max_width: None,
        align: None,
        elevated: false,
        children,
    }
}

fn divider(id: &str) -> UiNode {
    UiNode::Divider { id: id.into() }
}

fn spacer(id: &str) -> UiNode {
    UiNode::Spacer {
        id: id.into(),
        size: None,
        grow: true,
    }
}

fn slug(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars().take(64) {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "entry".into()
    } else {
        out
    }
}

fn clip(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

fn source_tone(source: &str) -> UiTone {
    match source {
        "external" => UiTone::Warning,
        "remote" => UiTone::Info,
        _ => UiTone::Neutral,
    }
}

fn source_label(source: &str) -> &str {
    match source {
        "external" => "External import",
        "remote" => "Remote download",
        "repository" => "Repository",
        other => other,
    }
}

fn plugin_entry_panel(entry: &RepoPluginView, host: Option<&HostState>) -> UiNode {
    let prefix = format!("plugins.repo.entry.{}", slug(&entry.plugin_id));
    let display = if entry.plugin_id.is_empty() {
        entry.rel_path.clone()
    } else {
        entry.plugin_id.clone()
    };
    let (loaded, enabled) = match host {
        Some(host) => (host.loaded, host.enabled),
        None => (false, entry.desired_enabled.unwrap_or(true)),
    };
    let badge_label = source_label(&entry.source);
    let badge_tone = source_tone(&entry.source);
    let subtitle = format!(
        "{} · {} · {} · {} · {}",
        entry.version,
        if entry.mount.is_empty() {
            "-"
        } else {
            entry.mount.as_str()
        },
        entry.backend,
        entry.rel_path,
        if loaded {
            "loaded"
        } else if enabled {
            "enabled"
        } else {
            "disabled"
        }
    );
    let mut children = vec![UiNode::ListItem {
        id: format!("{prefix}.summary"),
        title: clip(&display, 120),
        subtitle: Some(clip(&subtitle, 150)),
        badge: Some(i18n::localize(badge_label)),
        badge_tone,
        icon: None,
        action: "plugins.repo.refresh".to_string(),
        payload: None,
        selected: false,
        disabled: false,
        depth: None,
    }];
    if !entry.description.trim().is_empty() {
        children.push(raw_text(
            &format!("{prefix}.description"),
            clip(&entry.description, 300),
            UiTextStyle::Small,
        ));
    }
    children.push(grid(
        &format!("{prefix}.meta"),
        2,
        vec![
            kv(
                &format!("{prefix}.kv.mount"),
                "Mount",
                if entry.mount.is_empty() {
                    "-"
                } else {
                    entry.mount.as_str()
                },
                UiTone::Neutral,
            ),
            kv(
                &format!("{prefix}.kv.backend"),
                "Backend",
                entry.backend.clone(),
                UiTone::Neutral,
            ),
            kv(
                &format!("{prefix}.kv.artifact"),
                "Artifact",
                entry.artifact.clone(),
                UiTone::Neutral,
            ),
            kv(
                &format!("{prefix}.kv.trust"),
                "Trust",
                entry.trust_class.clone(),
                UiTone::Neutral,
            ),
            kv(
                &format!("{prefix}.kv.source"),
                "Source",
                source_label(&entry.source).to_string(),
                badge_tone,
            ),
            kv(
                &format!("{prefix}.kv.path"),
                "Repository path",
                entry.rel_path.clone(),
                UiTone::Neutral,
            ),
            kv(
                &format!("{prefix}.kv.hash"),
                "SHA-256",
                clip(&entry.artifact_sha256, 32),
                UiTone::Neutral,
            ),
            kv(
                &format!("{prefix}.kv.loaded"),
                "Host state",
                if loaded {
                    "loaded".to_string()
                } else if enabled {
                    "enabled, not loaded".to_string()
                } else {
                    "disabled".to_string()
                },
                if loaded {
                    UiTone::Success
                } else if enabled {
                    UiTone::Warning
                } else {
                    UiTone::Neutral
                },
            ),
        ],
    ));
    if !entry.error.trim().is_empty() {
        children.push(row(
            &format!("{prefix}.error.row"),
            2,
            vec![
                badge(&format!("{prefix}.error.badge"), "ERROR", UiTone::Danger),
                raw_text(
                    &format!("{prefix}.error.text"),
                    clip(&entry.error, 400),
                    UiTextStyle::Small,
                ),
            ],
        ));
    }
    let mut actions = Vec::new();
    if enabled {
        actions.push(button(
            &format!("{prefix}.disable"),
            "Disable",
            "plugins.repo.disable",
            Some(json!({"plugin_id": entry.plugin_id})),
            UiTone::Warning,
            entry.trust_class == "system",
        ));
    } else {
        actions.push(button(
            &format!("{prefix}.enable"),
            "Enable",
            "plugins.repo.enable",
            Some(json!({"plugin_id": entry.plugin_id})),
            UiTone::Info,
            entry.trust_class == "system",
        ));
    }
    actions.push(button(
        &format!("{prefix}.inspect"),
        "Inspect path",
        "plugins.repo.inspect",
        Some(json!({"path": entry.rel_path})),
        UiTone::Neutral,
        entry.rel_path.is_empty(),
    ));
    children.push(row(&format!("{prefix}.actions"), 2, actions));
    panel(
        &prefix,
        None,
        vec![column(&format!("{prefix}.body"), 2, children)],
    )
}

fn inspect_panel(state: &PluginsRepoState) -> UiNode {
    let mut children = vec![
        text(
            "plugins.repo.inspect.title",
            "External plugin detection and import",
            UiTextStyle::Label,
        ),
        text(
            "plugins.repo.inspect.hint",
            "Enter an absolute path to a plugin directory (or its plugin.clevis / bundle.clevis file) and press Enter to inspect it.",
            UiTextStyle::Small,
        ),
        input(
            "plugins.repo.inspect.path",
            "External path",
            "/absolute/path/to/plugin-dir",
            &state.path_input,
            "plugins.repo.inspect",
            "plugins.repo.store.path",
        ),
    ];
    children.push(row(
        "plugins.repo.inspect.actions.top",
        2,
        vec![button(
            "plugins.repo.inspect.run",
            "Inspect",
            "plugins.repo.inspect",
            None,
            UiTone::Info,
            false,
        )],
    ));
    if let Some(error) = &state.inspect_error {
        children.push(row(
            "plugins.repo.inspect.error.row",
            2,
            vec![
                badge("plugins.repo.inspect.error.badge", "ERROR", UiTone::Danger),
                raw_text(
                    "plugins.repo.inspect.error.text",
                    clip(error, 600),
                    UiTextStyle::Small,
                ),
            ],
        ));
    }
    if let Some(inspect) = &state.inspect {
        children.push(kv(
            "plugins.repo.inspect.kind",
            "Detected",
            format!(
                "{} ({})",
                inspect.kind,
                if inspect.found { "found" } else { "missing" }
            ),
            if inspect.found {
                UiTone::Info
            } else {
                UiTone::Danger
            },
        ));
        children.push(kv(
            "plugins.repo.inspect.path.value",
            "Path",
            inspect.path.clone(),
            UiTone::Neutral,
        ));
        for (index, plugin) in inspect.plugins.iter().take(12).enumerate() {
            let prefix = format!("plugins.repo.inspect.plugin.{index}");
            children.push(panel(
                &prefix,
                None,
                vec![column(
                    &format!("{prefix}.body"),
                    1,
                    vec![
                        raw_text(
                            &format!("{prefix}.title"),
                            format!("{} {}", plugin.plugin_id, plugin.version),
                            UiTextStyle::Body,
                        ),
                        raw_text(
                            &format!("{prefix}.meta"),
                            format!(
                                "mount {} · backend {} · artifact {} · sha256 {}",
                                if plugin.mount.is_empty() {
                                    "-"
                                } else {
                                    plugin.mount.as_str()
                                },
                                plugin.backend,
                                if plugin.artifact.is_empty() {
                                    "-"
                                } else {
                                    plugin.artifact.as_str()
                                },
                                clip(&plugin.artifact_sha256, 40)
                            ),
                            UiTextStyle::Mono,
                        ),
                    ],
                )],
            ));
        }
        for (index, conflict) in inspect.conflicts.iter().take(8).enumerate() {
            children.push(row(
                &format!("plugins.repo.inspect.conflict.{index}"),
                2,
                vec![
                    badge(
                        &format!("plugins.repo.inspect.conflict.{index}.badge"),
                        conflict.kind.clone(),
                        UiTone::Warning,
                    ),
                    raw_text(
                        &format!("plugins.repo.inspect.conflict.{index}.text"),
                        clip(&conflict.message, 400),
                        UiTextStyle::Small,
                    ),
                ],
            ));
        }
        if inspect.kind == "bundle" {
            children.push(text(
                "plugins.repo.inspect.bundle.note",
                "Bundles are inspect-only in this version: import each listed plugin directory separately.",
                UiTextStyle::Small,
            ));
        }
        children.push(row(
            "plugins.repo.inspect.actions",
            2,
            vec![
                button(
                    "plugins.repo.inspect.import",
                    "Import into repository",
                    "plugins.repo.import",
                    Some(json!({"path": inspect.path, "overwrite": false})),
                    UiTone::Info,
                    !inspect.importable || inspect.kind != "plugin",
                ),
                button(
                    "plugins.repo.inspect.import_overwrite",
                    "Replace existing",
                    "plugins.repo.import",
                    Some(json!({"path": inspect.path, "overwrite": true})),
                    UiTone::Warning,
                    inspect.kind != "plugin",
                ),
            ],
        ));
    }
    panel(
        "plugins.repo.inspect",
        None,
        vec![column("plugins.repo.inspect.body", 2, children)],
    )
}

fn remote_panel(state: &PluginsRepoState) -> UiNode {
    let mut children = vec![
        text(
            "plugins.repo.remote.title",
            "Remote sources",
            UiTextStyle::Label,
        ),
        text(
            "plugins.repo.remote.hint",
            "Remote sources are file:// index locations in this version. Network (http) sources are reported as unsupported instead of being faked.",
            UiTextStyle::Small,
        ),
        row(
            "plugins.repo.remote.inputs",
            2,
            vec![
                input(
                    "plugins.repo.remote.name",
                    "Source name",
                    "team-index",
                    &state.source_name_input,
                    "plugins.repo.source.name",
                    "plugins.repo.store.name",
                ),
                input(
                    "plugins.repo.remote.location",
                    "Index location",
                    "/absolute/path/to/index.json",
                    &state.source_location_input,
                    "plugins.repo.source.location",
                    "plugins.repo.store.location",
                ),
            ],
        ),
        row(
            "plugins.repo.remote.add.row",
            2,
            vec![button(
                "plugins.repo.remote.add",
                "Add source",
                "plugins.repo.source.add",
                Some(json!({
                    "name": state.source_name_input,
                    "location": state.source_location_input,
                })),
                UiTone::Info,
                state.source_name_input.trim().is_empty()
                    || state.source_location_input.trim().is_empty(),
            )],
        ),
    ];
    if state.sources.is_empty() {
        children.push(text(
            "plugins.repo.remote.empty",
            "No remote sources registered.",
            UiTextStyle::Muted,
        ));
    }
    for source in &state.sources {
        let prefix = format!("plugins.repo.remote.source.{}", slug(&source.name));
        let mut panel_children = vec![UiNode::ListItem {
            id: format!("{prefix}.summary"),
            title: source.name.clone(),
            subtitle: Some(clip(&source.location, 150)),
            badge: Some("file".into()),
            badge_tone: UiTone::Neutral,
            icon: None,
            action: "plugins.repo.refresh".to_string(),
            payload: None,
            selected: false,
            disabled: false,
            depth: None,
        }];
        panel_children.push(row(
            &format!("{prefix}.actions"),
            2,
            vec![
                button(
                    &format!("{prefix}.browse"),
                    "Browse",
                    "plugins.repo.remote.list",
                    Some(json!({"name": source.name})),
                    UiTone::Info,
                    false,
                ),
                button(
                    &format!("{prefix}.remove"),
                    "Remove",
                    "plugins.repo.source.remove",
                    Some(json!({"name": source.name})),
                    UiTone::Warning,
                    false,
                ),
            ],
        ));
        if let Some(error) = state.remote_error.get(&source.name) {
            panel_children.push(row(
                &format!("{prefix}.error.row"),
                2,
                vec![
                    badge(&format!("{prefix}.error.badge"), "ERROR", UiTone::Danger),
                    raw_text(
                        &format!("{prefix}.error.text"),
                        clip(error, 500),
                        UiTextStyle::Small,
                    ),
                ],
            ));
        }
        if let Some(list) = state.remote.get(&source.name) {
            if list.entries.is_empty() {
                panel_children.push(text(
                    &format!("{prefix}.empty"),
                    "This source lists no plugins.",
                    UiTextStyle::Small,
                ));
            }
            for (index, entry) in list.entries.iter().take(24).enumerate() {
                let entry_prefix = format!("{prefix}.entry.{index}");
                let mut entry_children = vec![UiNode::ListItem {
                    id: format!("{entry_prefix}.summary"),
                    title: format!("{} {}", entry.plugin_id, entry.version),
                    subtitle: Some(clip(
                        &format!(
                            "{} · {} · sha256 {}",
                            if entry.mount.is_empty() {
                                "-"
                            } else {
                                entry.mount.as_str()
                            },
                            if entry.platform.is_empty() {
                                "any"
                            } else {
                                entry.platform.as_str()
                            },
                            clip(&entry.artifact_sha256, 24)
                        ),
                        150,
                    )),
                    badge: Some(if entry.installed {
                        "installed".into()
                    } else {
                        "available".into()
                    }),
                    badge_tone: if entry.installed {
                        UiTone::Success
                    } else {
                        UiTone::Info
                    },
                    icon: None,
                    action: "plugins.repo.refresh".to_string(),
                    payload: None,
                    selected: false,
                    disabled: false,
                    depth: None,
                }];
                if !entry.compatible {
                    entry_children.push(badge(
                        &format!("{entry_prefix}.incompatible"),
                        "incompatible platform",
                        UiTone::Danger,
                    ));
                }
                entry_children.push(row(
                    &format!("{entry_prefix}.actions"),
                    2,
                    vec![
                        button(
                            &format!("{entry_prefix}.install"),
                            "Download",
                            "plugins.repo.remote.install",
                            Some(json!({
                                "name": source.name,
                                "plugin_id": entry.plugin_id,
                                "version": entry.version,
                                "overwrite": false,
                            })),
                            UiTone::Info,
                            !entry.compatible,
                        ),
                        button(
                            &format!("{entry_prefix}.update"),
                            "Update",
                            "plugins.repo.remote.install",
                            Some(json!({
                                "name": source.name,
                                "plugin_id": entry.plugin_id,
                                "version": entry.version,
                                "overwrite": true,
                            })),
                            UiTone::Warning,
                            !entry.compatible,
                        ),
                    ],
                ));
                panel_children.push(panel(
                    &entry_prefix,
                    None,
                    vec![column(&format!("{entry_prefix}.body"), 1, entry_children)],
                ));
            }
        }
        children.push(panel(
            &prefix,
            None,
            vec![column(&format!("{prefix}.body"), 2, panel_children)],
        ));
    }
    panel(
        "plugins.repo.remote",
        None,
        vec![column("plugins.repo.remote.body", 2, children)],
    )
}

pub fn plugins_repo_surface(
    state: &PluginsRepoState,
    hosts: &BTreeMap<String, HostState>,
) -> UiSurface {
    let total = state.list.plugins.len();
    let total_pages = if total == 0 {
        1
    } else {
        total.div_ceil(PAGE_SIZE)
    };
    let page = state.page.min(total_pages - 1);
    let mut header = vec![
        text("plugins.repo.title", "Plugins", UiTextStyle::Heading),
        spacer("plugins.repo.header.spacer"),
        badge(
            "plugins.repo.header.badge",
            format!("{} installed", total),
            UiTone::Info,
        ),
    ];
    if total_pages > 1 {
        header.push(button(
            "plugins.repo.page.prev",
            "Previous",
            "plugins.repo.page.prev",
            None,
            UiTone::Neutral,
            page == 0,
        ));
        header.push(text(
            "plugins.repo.page.label",
            format!("Page {}/{}", page + 1, total_pages),
            UiTextStyle::Small,
        ));
        header.push(button(
            "plugins.repo.page.next",
            "Next",
            "plugins.repo.page.next",
            None,
            UiTone::Neutral,
            page + 1 >= total_pages,
        ));
    }
    header.push(button(
        "plugins.repo.refresh",
        "Refresh",
        "plugins.repo.refresh",
        None,
        UiTone::Neutral,
        false,
    ));
    let mut children = vec![
        row("plugins.repo.header", 2, header),
        text(
            "plugins.repo.description",
            "Repository inventory from the host plugin directory, with persisted enable intent, external import and file remote sources.",
            UiTextStyle::Muted,
        ),
        kv(
            "plugins.repo.root",
            "Repository root",
            if state.status.repo_root.is_empty() {
                state.list.repo_root.clone()
            } else {
                state.status.repo_root.clone()
            },
            UiTone::Neutral,
        ),
        kv(
            "plugins.repo.platform",
            "Platform",
            if state.status.platform.is_empty() {
                state.list.platform.clone()
            } else {
                state.status.platform.clone()
            },
            UiTone::Neutral,
        ),
    ];
    if let Some(error) = state
        .status
        .repo_root_error
        .clone()
        .or_else(|| state.list.repo_root_error.clone())
    {
        children.push(row(
            "plugins.repo.root.error.row",
            2,
            vec![
                badge("plugins.repo.root.error.badge", "ERROR", UiTone::Danger),
                raw_text(
                    "plugins.repo.root.error.text",
                    clip(&error, 500),
                    UiTextStyle::Small,
                ),
            ],
        ));
    }
    if let Some(error) = &state.error {
        children.push(row(
            "plugins.repo.error.row",
            2,
            vec![
                badge("plugins.repo.error.badge", "ERROR", UiTone::Danger),
                raw_text(
                    "plugins.repo.error.text",
                    clip(error, 700),
                    UiTextStyle::Small,
                ),
            ],
        ));
    }
    if let Some((message, tone)) = &state.feedback {
        let label = match tone {
            UiTone::Danger => "ERROR",
            UiTone::Warning => "NOTICE",
            UiTone::Success => "OK",
            _ => "INFO",
        };
        children.push(list_feedback(
            "plugins.repo.feedback",
            message,
            label,
            *tone,
        ));
    }
    children.push(divider("plugins.repo.divider.views"));
    children.push(row(
        "plugins.repo.tabs",
        2,
        vec![
            tab_button(
                "plugins.repo.view.repository",
                RepoView::Repository,
                state.view,
            ),
            tab_button("plugins.repo.view.external", RepoView::External, state.view),
            tab_button("plugins.repo.view.remote", RepoView::Remote, state.view),
        ],
    ));
    match state.view {
        RepoView::Repository => {
            if state.list.plugins.is_empty() {
                children.push(text(
                    "plugins.repo.empty.title",
                    if state.loaded {
                        "No plugins found in the repository."
                    } else {
                        "Loading the plugin repository inventory..."
                    },
                    UiTextStyle::Muted,
                ));
            } else {
                let start = page * PAGE_SIZE;
                let end = (start + PAGE_SIZE).min(total);
                for entry in state.list.plugins.iter().take(end).skip(start) {
                    children.push(plugin_entry_panel(entry, hosts.get(&entry.plugin_id)));
                }
            }
        }
        RepoView::External => children.push(inspect_panel(state)),
        RepoView::Remote => children.push(remote_panel(state)),
    }
    UiSurface {
        owner: "renderer".into(),
        seq: 0,
        contribution: UiContribution {
            protocol: UI_PROTOCOL_VERSION,
            surface_id: "clevis.plugins".into(),
            title: Some("Clevis Plugins".into()),
            window: "settings".into(),
            category: Some(PLUGINS_SETTINGS_CATEGORY.into()),
            chrome: None,
            slot: UiSlot::Center,
            order: 0,
            root: column("plugins.repo.page", 3, children),
        },
    }
}

fn list_feedback(id: &str, message: &str, label: &str, tone: UiTone) -> UiNode {
    UiNode::ListItem {
        id: id.into(),
        title: i18n::localize("Repository result"),
        subtitle: Some(clip(message, 150)),
        badge: Some(label.to_string()),
        badge_tone: tone,
        icon: None,
        action: "plugins.repo.refresh".to_string(),
        payload: None,
        selected: false,
        disabled: false,
        depth: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_ui::validate_contribution;

    fn state() -> PluginsRepoState {
        let mut state = PluginsRepoState::default();
        state.loaded = true;
        state.status = RepoStatusView {
            repo_root: "/tmp/plugins".into(),
            plugin_count: 1,
            platform: "linux-x86_64".into(),
            ..Default::default()
        };
        state.list = RepoListView {
            repo_root: "/tmp/plugins".into(),
            plugins: vec![RepoPluginView {
                plugin_id: "demo-plugin".into(),
                version: "0.1.0".into(),
                mount: "/demo/demo".into(),
                backend: "native".into(),
                artifact: "libdemo.so".into(),
                artifact_sha256: "abc".into(),
                category: "example".into(),
                rel_path: "example/demo".into(),
                trust_class: "ordinary".into(),
                discovered: true,
                source: "external".into(),
                desired_enabled: Some(false),
                ..Default::default()
            }],
            ..Default::default()
        };
        state
    }

    fn surface_json(view: RepoView) -> String {
        let mut state = state();
        state.view = view;
        let surface = plugins_repo_surface(&state, &BTreeMap::new());
        validate_contribution(&surface.contribution).unwrap();
        assert_eq!(surface.contribution.category.as_deref(), Some("plugins"));
        assert_eq!(surface.contribution.window, "settings");
        serde_json::to_string(&surface.contribution).unwrap()
    }

    #[test]
    fn repository_view_lists_inventory_with_source_and_host_state() {
        let json = surface_json(RepoView::Repository);
        let external_label = i18n::localize("External import");
        for needle in [
            "plugins.repo.entry.demo-plugin.summary",
            external_label.as_str(),
            "plugins.repo.root",
            "plugins.repo.view.external",
            "plugins.repo.view.remote",
        ] {
            assert!(json.contains(needle), "missing {needle}");
        }
        assert!(!json.contains("plugins.repo.inspect.path"));
        assert!(!json.contains("plugins.repo.remote.add"));
    }

    #[test]
    fn external_view_renders_inspect_and_import_controls() {
        let json = surface_json(RepoView::External);
        let title = i18n::localize("External plugin detection and import");
        for needle in [
            "plugins.repo.inspect.path",
            "plugins.repo.inspect.run",
            title.as_str(),
        ] {
            assert!(json.contains(needle), "missing {needle}");
        }
        assert!(!json.contains("plugins.repo.entry.demo-plugin.summary"));
    }

    #[test]
    fn remote_view_renders_source_controls() {
        let json = surface_json(RepoView::Remote);
        let title = i18n::localize("Remote sources");
        for needle in [
            "plugins.repo.remote.name",
            "plugins.repo.remote.location",
            "plugins.repo.remote.add",
            title.as_str(),
        ] {
            assert!(json.contains(needle), "missing {needle}");
        }
        assert!(!json.contains("plugins.repo.inspect.path"));
    }

    #[test]
    fn host_state_drives_enable_or_disable_button() {
        let state = state();
        let mut hosts = BTreeMap::new();
        hosts.insert(
            "demo-plugin".to_string(),
            HostState {
                loaded: true,
                enabled: true,
            },
        );
        let surface = plugins_repo_surface(&state, &hosts);
        let json = serde_json::to_string(&surface.contribution).unwrap();
        assert!(json.contains("plugins.repo.entry.demo-plugin.disable"));
        assert!(!json.contains("plugins.repo.entry.demo-plugin.enable"));
    }
}
