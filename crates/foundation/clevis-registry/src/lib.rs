use serde::{Deserialize, Serialize};

pub const REGISTRY_SERVICE: &str = "/common/registry";
pub const REGISTRY_VERSION: u32 = 2;
pub const MAX_ICON_PNG_BYTES: usize = 512 * 1024;
pub const AUTOSTART_RECORD_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryLocalizedText {
    pub locale: String,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryPackageMetadata {
    pub name: String,
    pub version: String,
    pub vendor: String,
    pub homepage: String,
    pub license: String,
    pub categories: String,
}

impl Default for RegistryPackageMetadata {
    fn default() -> Self {
        Self {
            name: String::new(),
            version: String::new(),
            vendor: String::new(),
            homepage: String::new(),
            license: String::new(),
            categories: String::new(),
        }
    }
}

impl RegistryPackageMetadata {
    pub fn normalized(&self, entry_id: &str) -> Self {
        Self {
            name: if self.name.trim().is_empty() {
                format!("clevis-entry-{}", sanitize_package_component(entry_id))
            } else {
                self.name.trim().to_string()
            },
            version: if self.version.trim().is_empty() {
                "0.1.0".to_string()
            } else {
                self.version.trim().to_string()
            },
            vendor: if self.vendor.trim().is_empty() {
                "Clevis".to_string()
            } else {
                self.vendor.trim().to_string()
            },
            homepage: self.homepage.trim().to_string(),
            license: if self.license.trim().is_empty() {
                "LicenseRef-Proprietary".to_string()
            } else {
                self.license.trim().to_string()
            },
            categories: if self.categories.trim().is_empty() {
                "Utility;".to_string()
            } else {
                self.categories.trim().to_string()
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryEntry {
    pub owner: String,
    pub owner_mount: String,
    pub id: String,
    pub kind: String,
    pub title: String,
    pub description: String,
    pub icon: String,
    pub target_service: String,
    pub target_method: String,
    pub payload: Vec<u8>,
    pub order: u32,
    pub enabled: bool,
    pub localized: Vec<RegistryLocalizedText>,
    pub icon_png: Vec<u8>,
    pub package: RegistryPackageMetadata,
    pub socket: String,
}

/// Describes a launch entry registered for automatic startup. Stored as
/// `<autostart_dir>/<entry_id>.json`, independent of the registry v2 schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutostartRecord {
    pub version: u32,
    pub entry_id: String,
    pub owner: String,
    pub title: String,
    pub package: String,
    pub package_version: String,
    pub source: String,
    #[serde(default)]
    pub registered_at_ms: u64,
}

impl AutostartRecord {
    pub fn new(entry: &RegistryEntry, source: &str, registered_at_ms: u64) -> Self {
        let package = entry.package.normalized(&entry.id);
        Self {
            version: AUTOSTART_RECORD_VERSION,
            entry_id: entry.id.clone(),
            owner: entry.owner.clone(),
            title: entry.title.clone(),
            package: package.name,
            package_version: package.version,
            source: source.to_string(),
            registered_at_ms,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.version != AUTOSTART_RECORD_VERSION {
            return Err(format!(
                "unsupported autostart record version: {}",
                self.version
            ));
        }
        autostart_file_name(&self.entry_id)?;
        if self.owner.is_empty()
            || self.owner.len() > 128
            || !self
                .owner
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
        {
            return Err(format!("invalid autostart owner: {}", self.owner));
        }
        validate_autostart_text("source", &self.source, 128)?;
        validate_autostart_text("title", &self.title, 256)?;
        validate_autostart_text("package", &self.package, 128)?;
        validate_autostart_text("package_version", &self.package_version, 64)?;
        Ok(())
    }
}

fn validate_autostart_text(label: &str, value: &str, max: usize) -> Result<(), String> {
    if value.len() > max || value.chars().any(char::is_control) {
        return Err(format!("invalid autostart {label}"));
    }
    Ok(())
}

pub fn autostart_file_name(entry_id: &str) -> Result<String, String> {
    if entry_id.is_empty()
        || entry_id.len() > 128
        || !entry_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(format!("invalid autostart entry id: {entry_id}"));
    }
    Ok(format!("{entry_id}.json"))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RegistryRegisterRequest {
    pub owner: String,
    pub id: String,
    pub kind: String,
    pub title: String,
    pub description: String,
    pub icon: String,
    pub target_service: String,
    pub target_method: String,
    pub payload: Vec<u8>,
    pub order: u32,
    pub enabled: bool,
    pub localized: Vec<RegistryLocalizedText>,
    pub icon_png: Vec<u8>,
    pub package: RegistryPackageMetadata,
    pub socket: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryRemoveRequest {
    pub owner: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryListRequest {
    pub owner: String,
    pub kind: String,
    pub prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryListResponse {
    pub entries: Vec<RegistryEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryResolveRequest {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryResolveResponse {
    pub found: bool,
    pub entry: RegistryEntry,
}

/// Version 1 layout retained only for durable registry migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryEntryV1 {
    pub owner: String,
    pub owner_mount: String,
    pub id: String,
    pub kind: String,
    pub title: String,
    pub description: String,
    pub icon: String,
    pub target_service: String,
    pub target_method: String,
    pub payload: Vec<u8>,
    pub order: u32,
    pub enabled: bool,
}

impl From<RegistryEntryV1> for RegistryEntry {
    fn from(value: RegistryEntryV1) -> Self {
        Self {
            owner: value.owner,
            owner_mount: value.owner_mount,
            id: value.id,
            kind: value.kind,
            title: value.title,
            description: value.description,
            icon: value.icon,
            target_service: value.target_service,
            target_method: value.target_method,
            payload: value.payload,
            order: value.order,
            enabled: value.enabled,
            localized: Vec::new(),
            icon_png: Vec::new(),
            package: RegistryPackageMetadata::default(),
            socket: String::new(),
        }
    }
}

impl RegistryEntry {
    pub fn empty() -> Self {
        Self {
            owner: String::new(),
            owner_mount: String::new(),
            id: String::new(),
            kind: String::new(),
            title: String::new(),
            description: String::new(),
            icon: String::new(),
            target_service: String::new(),
            target_method: String::new(),
            payload: Vec::new(),
            order: 0,
            enabled: false,
            localized: Vec::new(),
            icon_png: Vec::new(),
            package: RegistryPackageMetadata::default(),
            socket: String::new(),
        }
    }

    pub fn text_for_locale(&self, requested: &str) -> (&str, &str) {
        let requested = normalize_locale(requested);
        if requested.is_empty() {
            return (&self.title, &self.description);
        }
        let mut best: Option<(&RegistryLocalizedText, u8)> = None;
        for text in &self.localized {
            let candidate = normalize_locale(&text.locale);
            let score = locale_score(&requested, &candidate);
            if score > 0 && best.map(|(_, current)| score > current).unwrap_or(true) {
                best = Some((text, score));
            }
        }
        match best {
            Some((text, _)) => (&text.title, &text.description),
            None => (&self.title, &self.description),
        }
    }
}

pub fn normalize_locale(raw: &str) -> String {
    let mut value = raw.trim().replace('_', "-");
    if value.eq_ignore_ascii_case("C") || value.eq_ignore_ascii_case("POSIX") {
        return String::new();
    }
    if let Some((language, _)) = value.split_once('.') {
        value = language.to_string();
    }
    if let Some((language, _)) = value.split_once('@') {
        value = language.to_string();
    }
    value.to_ascii_lowercase()
}

fn locale_score(requested: &str, candidate: &str) -> u8 {
    if requested == candidate {
        return 3;
    }
    let requested_parts: Vec<&str> = requested.split('-').collect();
    let candidate_parts: Vec<&str> = candidate.split('-').collect();
    if requested_parts.first().copied() != candidate_parts.first().copied() {
        return 0;
    }
    if requested_parts.len() >= 2 && candidate_parts.len() >= 2 {
        if requested_parts[1..] == candidate_parts[1..] {
            return 2;
        }
    }
    1
}

pub fn sanitize_package_component(raw: &str) -> String {
    let mut out = String::new();
    let mut separator = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if separator && !out.is_empty() {
                out.push('-');
            }
            separator = false;
            out.push(ch.to_ascii_lowercase());
        } else {
            separator = true;
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "entry".to_string()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_matching_prefers_exact_then_region_then_language() {
        let mut entry = RegistryEntry::empty();
        entry.title = "Fallback".into();
        entry.description = "Fallback description".into();
        entry.localized = vec![
            RegistryLocalizedText {
                locale: "zh".into(),
                title: "中文".into(),
                description: "中文说明".into(),
            },
            RegistryLocalizedText {
                locale: "zh-CN".into(),
                title: "简体中文".into(),
                description: "简体中文说明".into(),
            },
            RegistryLocalizedText {
                locale: "en-US".into(),
                title: "English".into(),
                description: "English description".into(),
            },
        ];
        assert_eq!(
            entry.text_for_locale("zh_CN.UTF-8"),
            ("简体中文", "简体中文说明")
        );
        assert_eq!(entry.text_for_locale("zh-Hans"), ("中文", "中文说明"));
        assert_eq!(
            entry.text_for_locale("en-GB"),
            ("English", "English description")
        );
        assert_eq!(
            entry.text_for_locale("fr"),
            ("Fallback", "Fallback description")
        );
    }

    #[test]
    fn package_defaults_are_stable() {
        let metadata = RegistryPackageMetadata::default().normalized("System.Status");
        assert_eq!(metadata.name, "clevis-entry-system-status");
        assert_eq!(metadata.version, "0.1.0");
        assert_eq!(metadata.vendor, "Clevis");
    }

    #[test]
    fn autostart_record_roundtrips_and_validates() {
        let mut entry = RegistryEntry::empty();
        entry.owner = "cli".into();
        entry.id = "system.status".into();
        entry.title = "System Status".into();
        let record = AutostartRecord::new(&entry, "control", 12345);
        assert_eq!(record.version, AUTOSTART_RECORD_VERSION);
        assert_eq!(record.entry_id, "system.status");
        assert_eq!(record.owner, "cli");
        assert_eq!(record.title, "System Status");
        assert_eq!(record.package, "clevis-entry-system-status");
        assert_eq!(record.package_version, "0.1.0");
        assert_eq!(record.source, "control");
        assert_eq!(record.registered_at_ms, 12345);
        assert!(record.validate().is_ok());

        let encoded = serde_json::to_vec(&record).unwrap();
        let decoded: AutostartRecord = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, record);

        let without_ms = format!(
            "{{\"version\":1,\"entry_id\":\"system.status\",\"owner\":\"cli\",\"title\":\"System Status\",\"package\":\"pkg\",\"package_version\":\"1.0.0\",\"source\":\"control\"}}"
        );
        let parsed: AutostartRecord = serde_json::from_str(&without_ms).unwrap();
        assert_eq!(parsed.registered_at_ms, 0);
        assert!(parsed.validate().is_ok());
    }

    #[test]
    fn autostart_record_rejects_invalid_fields() {
        let mut record = AutostartRecord {
            version: 2,
            entry_id: "system.status".into(),
            owner: "cli".into(),
            title: "System Status".into(),
            package: "pkg".into(),
            package_version: "1.0.0".into(),
            source: "control".into(),
            registered_at_ms: 0,
        };
        assert!(record.validate().unwrap_err().contains("version"));
        record.version = 1;
        assert!(record.validate().is_ok());

        for bad_id in ["", "../evil", "a/b", "a b", &"a".repeat(129)] {
            record.entry_id = bad_id.to_string();
            assert!(record.validate().is_err(), "expected invalid id {bad_id:?}");
        }
        record.entry_id = "system.status".into();
        record.owner = String::new();
        assert!(record.validate().is_err());
        record.owner = "bad owner".into();
        assert!(record.validate().is_err());
        record.owner = "cli".into();
        record.source = "bad\nsource".into();
        assert!(record.validate().is_err());
        record.source = "x".repeat(129);
        assert!(record.validate().is_err());
    }

    #[test]
    fn autostart_file_name_checks_entry_id() {
        assert_eq!(
            autostart_file_name("system.status").unwrap(),
            "system.status.json"
        );
        assert_eq!(autostart_file_name("a_b-c.D9").unwrap(), "a_b-c.D9.json");
        assert!(autostart_file_name("").is_err());
        assert!(autostart_file_name("..").is_ok());
        assert!(autostart_file_name("../x").is_err());
        assert!(autostart_file_name("a/b").is_err());
        assert!(autostart_file_name("a b").is_err());
        assert!(autostart_file_name(&"a".repeat(128)).is_ok());
        assert!(autostart_file_name(&"a".repeat(129)).is_err());
    }
}
