use serde::{Deserialize, Deserializer, Serialize};

/// Local built-in settings category for launch entries and packaging.
pub const LAUNCH_SETTINGS_CATEGORY: &str = "launch";

fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Response shape of the host control method `launch.entries`.
///
/// Every field is optional on the wire so a partial or evolving control plane
/// response can still be rendered without breaking the settings center.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchEntriesResponse {
    #[serde(deserialize_with = "null_default")]
    pub autostart_dir: String,
    #[serde(deserialize_with = "null_default")]
    pub entries: Vec<LaunchEntryView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchEntryView {
    #[serde(deserialize_with = "null_default")]
    pub owner: String,
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(deserialize_with = "null_default")]
    pub kind: String,
    #[serde(deserialize_with = "null_default")]
    pub title: String,
    #[serde(deserialize_with = "null_default")]
    pub description: String,
    #[serde(deserialize_with = "null_default")]
    pub localized: Vec<LaunchLocalizedText>,
    #[serde(deserialize_with = "null_default")]
    pub enabled: bool,
    #[serde(deserialize_with = "null_default")]
    pub target_service: String,
    #[serde(deserialize_with = "null_default")]
    pub target_method: String,
    #[serde(deserialize_with = "null_default")]
    pub order: i64,
    #[serde(deserialize_with = "null_default")]
    pub package: LaunchPackageMetadata,
    #[serde(deserialize_with = "null_default")]
    pub socket: String,
    #[serde(deserialize_with = "null_default")]
    pub autostart: LaunchAutostartStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchLocalizedText {
    #[serde(deserialize_with = "null_default")]
    pub locale: String,
    #[serde(deserialize_with = "null_default")]
    pub title: String,
    #[serde(deserialize_with = "null_default")]
    pub description: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchPackageMetadata {
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "null_default")]
    pub version: String,
    #[serde(deserialize_with = "null_default")]
    pub vendor: String,
    #[serde(deserialize_with = "null_default")]
    pub homepage: String,
    #[serde(deserialize_with = "null_default")]
    pub license: String,
    #[serde(deserialize_with = "null_default")]
    pub categories: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchAutostartStatus {
    #[serde(deserialize_with = "null_default")]
    pub registered: bool,
    #[serde(deserialize_with = "null_default")]
    pub active: bool,
    #[serde(deserialize_with = "null_default")]
    pub record: Option<AutostartRecordView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutostartRecordView {
    #[serde(deserialize_with = "null_default")]
    pub version: u64,
    #[serde(deserialize_with = "null_default")]
    pub entry_id: String,
    #[serde(deserialize_with = "null_default")]
    pub owner: String,
    #[serde(deserialize_with = "null_default")]
    pub title: String,
    #[serde(deserialize_with = "null_default")]
    pub package: String,
    #[serde(deserialize_with = "null_default")]
    pub package_version: String,
    #[serde(deserialize_with = "null_default")]
    pub source: String,
    #[serde(deserialize_with = "null_default")]
    pub registered_at_ms: u64,
}

fn normalize_locale(locale: &str) -> String {
    let lowered = locale.trim().to_ascii_lowercase();
    let base = lowered
        .split(|ch| ch == '.' || ch == '@')
        .next()
        .unwrap_or(lowered.as_str());
    base.replace('_', "-")
}

impl LaunchEntryView {
    /// Resolves the best localized title and description for `locale`.
    ///
    /// Matching is normalized (lowercase, `_` -> `-`, drop `.encoding`/`@modifier`
    /// suffixes): exact locale wins, then the same language prefix such as
    /// `zh` / `en`, and finally the registry's fallback title and description.
    pub fn display_text(&self, locale: &str) -> (String, String) {
        let requested = normalize_locale(locale);
        let mut matched: Option<&LaunchLocalizedText> = None;
        if !requested.is_empty() {
            matched = self
                .localized
                .iter()
                .find(|text| normalize_locale(&text.locale) == requested);
            if matched.is_none() {
                let language = requested.split('-').next().unwrap_or_default();
                if !language.is_empty() {
                    matched = self.localized.iter().find(|text| {
                        normalize_locale(&text.locale)
                            .split('-')
                            .next()
                            .map(|candidate| candidate == language)
                            .unwrap_or(false)
                    });
                }
            }
        }
        if let Some(localized) = matched {
            let title = if localized.title.trim().is_empty() {
                self.title.clone()
            } else {
                localized.title.clone()
            };
            let description = if localized.description.trim().is_empty() {
                self.description.clone()
            } else {
                localized.description.clone()
            };
            (title, description)
        } else {
            (self.title.clone(), self.description.clone())
        }
    }

    pub fn owner_id(&self) -> String {
        match (self.owner.trim().is_empty(), self.id.trim().is_empty()) {
            (true, _) => self.id.trim().to_string(),
            (false, true) => self.owner.trim().to_string(),
            (false, false) => format!("{}/{}", self.owner.trim(), self.id.trim()),
        }
    }

    pub fn target(&self) -> String {
        format!(
            "{} {}",
            self.target_service.trim(),
            self.target_method.trim()
        )
        .trim()
        .to_string()
    }

    pub fn package_label(&self) -> String {
        format!(
            "{} {}",
            self.package.name.trim(),
            self.package.version.trim()
        )
        .trim()
        .to_string()
    }

    pub fn enabled_label(&self) -> &'static str {
        if self.enabled {
            "Enabled"
        } else {
            "Disabled"
        }
    }

    pub fn autostart_source(&self) -> Option<&str> {
        self.autostart
            .record
            .as_ref()
            .map(|record| record.source.trim())
            .filter(|source| !source.is_empty())
    }

    /// Autostart state value for key/value rows: `off`, `on`, or
    /// `on (source)` when a registration record is present.
    pub fn autostart_value(&self) -> String {
        if !self.autostart.registered {
            return "off".to_string();
        }
        match self.autostart_source() {
            Some(source) => format!("on ({source})"),
            None => "on".to_string(),
        }
    }

    pub fn autostart_summary(&self) -> &'static str {
        if self.autostart.registered {
            "Autostart on"
        } else {
            "Autostart off"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_entry() -> LaunchEntryView {
        LaunchEntryView {
            owner: "cli".into(),
            id: "package.demo".into(),
            kind: "launch".into(),
            title: "Package Demo".into(),
            description: "Launch the storage demo keys view".into(),
            localized: vec![
                LaunchLocalizedText {
                    locale: "zh-CN".into(),
                    title: "打包演示".into(),
                    description: "打开存储演示键列表".into(),
                },
                LaunchLocalizedText {
                    locale: "en-US".into(),
                    title: "Package Demo".into(),
                    description: "Launch the storage demo keys view".into(),
                },
            ],
            enabled: true,
            target_service: "/demo/storage-demo".into(),
            target_method: "keys".into(),
            order: 10,
            package: LaunchPackageMetadata {
                name: "clevis-entry-package-demo".into(),
                version: "0.1.0".into(),
                vendor: "Clevis".into(),
                homepage: String::new(),
                license: "LicenseRef-Proprietary".into(),
                categories: "Utility;".into(),
            },
            socket: String::new(),
            autostart: LaunchAutostartStatus {
                registered: true,
                active: true,
                record: Some(AutostartRecordView {
                    version: 1,
                    entry_id: "package.demo".into(),
                    owner: "cli".into(),
                    title: "Package Demo".into(),
                    package: "clevis-entry-package-demo".into(),
                    package_version: "0.1.0".into(),
                    source: "portable-installer".into(),
                    registered_at_ms: 0,
                }),
            },
        }
    }

    #[test]
    fn display_text_selects_exact_then_language_then_fallback() {
        let entry = sample_entry();
        assert_eq!(
            entry.display_text("zh-CN"),
            ("打包演示".to_string(), "打开存储演示键列表".to_string())
        );
        assert_eq!(
            entry.display_text("zh_CN"),
            ("打包演示".to_string(), "打开存储演示键列表".to_string())
        );
        assert_eq!(
            entry.display_text("zh-CN.UTF-8"),
            ("打包演示".to_string(), "打开存储演示键列表".to_string())
        );
        // Same-language prefix fallback when the exact locale is missing.
        assert_eq!(
            entry.display_text("zh-TW"),
            ("打包演示".to_string(), "打开存储演示键列表".to_string())
        );
        assert_eq!(
            entry.display_text("en-US"),
            (
                "Package Demo".to_string(),
                "Launch the storage demo keys view".to_string()
            )
        );
        assert_eq!(
            entry.display_text("en_GB"),
            (
                "Package Demo".to_string(),
                "Launch the storage demo keys view".to_string()
            )
        );
        // Unknown language falls back to the top-level registry text.
        assert_eq!(
            entry.display_text("fr-FR"),
            (
                "Package Demo".to_string(),
                "Launch the storage demo keys view".to_string()
            )
        );
        assert_eq!(
            entry.display_text(""),
            (
                "Package Demo".to_string(),
                "Launch the storage demo keys view".to_string()
            )
        );
    }

    #[test]
    fn helper_accessors_format_metadata() {
        let entry = sample_entry();
        assert_eq!(entry.owner_id(), "cli/package.demo");
        assert_eq!(entry.target(), "/demo/storage-demo keys");
        assert_eq!(entry.package_label(), "clevis-entry-package-demo 0.1.0");
        assert_eq!(entry.enabled_label(), "Enabled");
        assert_eq!(entry.autostart_value(), "on (portable-installer)");
        assert_eq!(entry.autostart_summary(), "Autostart on");

        let mut disabled = entry.clone();
        disabled.enabled = false;
        disabled.autostart = LaunchAutostartStatus::default();
        assert_eq!(disabled.enabled_label(), "Disabled");
        assert_eq!(disabled.autostart_value(), "off");
        assert_eq!(disabled.autostart_summary(), "Autostart off");
    }

    #[test]
    fn deserializes_empty_and_partial_responses() {
        let empty: LaunchEntriesResponse = serde_json::from_value(json!({})).unwrap();
        assert!(empty.entries.is_empty());
        assert_eq!(empty.autostart_dir, "");

        let null_entries: LaunchEntriesResponse =
            serde_json::from_value(json!({"autostart_dir": null, "entries": null})).unwrap();
        assert!(null_entries.entries.is_empty());

        let empty_list: LaunchEntriesResponse =
            serde_json::from_value(json!({"entries": []})).unwrap();
        assert!(empty_list.entries.is_empty());

        let partial: LaunchEntriesResponse = serde_json::from_value(json!({
            "entries": [{"id": "partial.demo"}]
        }))
        .unwrap();
        assert_eq!(partial.entries.len(), 1);
        let entry = &partial.entries[0];
        assert_eq!(entry.id, "partial.demo");
        assert_eq!(entry.owner, "");
        assert!(!entry.enabled);
        assert!(entry.package.name.is_empty());
        assert!(!entry.autostart.registered);
        assert!(entry.autostart.record.is_none());
        assert_eq!(entry.display_text("zh-CN").0, "");
    }

    #[test]
    fn tolerates_missing_and_null_autostart() {
        let value = json!({
            "owner": "cli",
            "id": "package.demo",
            "kind": "launch",
            "title": "Package Demo",
            "description": "Launch the storage demo keys view",
            "enabled": true,
            "target_service": "/demo/storage-demo",
            "target_method": "keys",
            "order": 10,
            "package": null,
            "autostart": null
        });
        let entry: LaunchEntryView = serde_json::from_value(value).unwrap();
        assert!(!entry.autostart.registered);
        assert!(!entry.autostart.active);
        assert!(entry.autostart.record.is_none());
        assert_eq!(entry.autostart_value(), "off");
        assert!(entry.package.name.is_empty());

        let missing: LaunchEntryView = serde_json::from_value(json!({
            "owner": "cli",
            "id": "package.demo",
            "enabled": true
        }))
        .unwrap();
        assert!(!missing.autostart.registered);
        assert_eq!(missing.autostart_value(), "off");

        let null_record: LaunchAutostartStatus = serde_json::from_value(json!({
            "registered": true,
            "active": false,
            "record": null
        }))
        .unwrap();
        assert!(null_record.registered);
        assert!(!null_record.active);
        assert!(null_record.record.is_none());
    }

    #[test]
    fn deserializes_full_contract_entry() {
        let entry: LaunchEntryView = serde_json::from_value(json!({
            "owner": "cli",
            "id": "package.demo",
            "kind": "launch",
            "title": "Package Demo",
            "description": "Launch the storage demo keys view",
            "localized": [{"locale": "zh-CN", "title": "打包演示", "description": "打开存储演示键列表"}],
            "enabled": true,
            "target_service": "/demo/storage-demo",
            "target_method": "keys",
            "order": 10,
            "package": {
                "name": "clevis-entry-package-demo",
                "version": "0.1.0",
                "vendor": "Clevis",
                "homepage": "",
                "license": "LicenseRef-Proprietary",
                "categories": "Utility;"
            },
            "socket": "",
            "autostart": {
                "registered": true,
                "active": true,
                "record": {
                    "version": 1,
                    "entry_id": "package.demo",
                    "owner": "cli",
                    "title": "Package Demo",
                    "package": "clevis-entry-package-demo",
                    "package_version": "0.1.0",
                    "source": "portable-installer",
                    "registered_at_ms": 0
                }
            }
        }))
        .unwrap();
        assert_eq!(entry.owner_id(), "cli/package.demo");
        assert!(entry.autostart.registered);
        assert_eq!(
            entry.autostart.record.as_ref().map(|r| r.source.as_str()),
            Some("portable-installer")
        );
        assert_eq!(entry.display_text("zh_CN").0, "打包演示");
    }
}
