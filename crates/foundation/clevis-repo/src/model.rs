use crate::error::RepoError;
use crate::util::{
    package_rel_path, validate_artifact_name, validate_interface_hash_hex, validate_platform_value,
    validate_plugin_id_component, validate_sha256_hex, validate_version_component, HASH12_LEN,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::Path;
use std::str::FromStr;

pub const FORMAT_VERSION: u32 = 1;
pub const PACKAGE_FORMAT_VERSION: u32 = 1;
pub const CAP_SYNC: u64 = 1;
pub const CAP_KERNEL_SERVICE: u64 = 1 << 5;
pub const KERNEL_API_V10: u32 = 10;
pub const DEFAULT_RETAIN_REVISIONS: u64 = 32;
pub const DEFAULT_GC_GRACE_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Layer {
    #[serde(rename = "v-kernel")]
    VKernel,
    #[serde(rename = "kernel-public")]
    KernelPublic,
    #[serde(rename = "kernel-internal")]
    KernelInternal,
}

impl Layer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::VKernel => "v-kernel",
            Self::KernelPublic => "kernel-public",
            Self::KernelInternal => "kernel-internal",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "v-kernel" => Some(Self::VKernel),
            "kernel-public" => Some(Self::KernelPublic),
            "kernel-internal" => Some(Self::KernelInternal),
            _ => None,
        }
    }
}

impl fmt::Display for Layer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrustClass {
    System,
    Ordinary,
}

impl TrustClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Ordinary => "ordinary",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "system" => Some(Self::System),
            "ordinary" => Some(Self::Ordinary),
            _ => None,
        }
    }
}

impl fmt::Display for TrustClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum EntrySource {
    #[serde(rename = "builtin")]
    Builtin,
    #[serde(rename = "publish")]
    Publish,
    #[serde(rename = "import-path", alias = "external")]
    ImportPath,
    #[serde(rename = "remote")]
    Remote,
}

impl EntrySource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Publish => "publish",
            Self::ImportPath => "import-path",
            Self::Remote => "remote",
        }
    }
}

impl fmt::Display for EntrySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A kernel service requirement declared as `requires kernel <service_id> <api_version>`,
/// serialized in revision entries as `kernel:<service_id>@<api_version>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Requirement {
    pub service_id: String,
    pub api_version: u32,
}

fn validate_requirement_service_id(service_id: &str) -> Result<(), String> {
    if service_id.is_empty() || service_id.len() > 64 {
        return Err("service id must be 1..=64 characters".into());
    }
    let first = service_id.chars().next().unwrap();
    if !first.is_ascii_alphanumeric() {
        return Err("service id must start with an ASCII letter or digit".into());
    }
    if !service_id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err("service id contains unsupported characters".into());
    }
    if service_id == "." || service_id == ".." {
        return Err("service id cannot be a dot path component".into());
    }
    Ok(())
}

impl Requirement {
    pub fn new(service_id: impl Into<String>, api_version: u32) -> Result<Self, String> {
        let service_id = service_id.into();
        validate_requirement_service_id(&service_id)?;
        if api_version == 0 {
            return Err("kernel service API version must be >= 1".into());
        }
        Ok(Self {
            service_id,
            api_version,
        })
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let rest = text
            .strip_prefix("kernel:")
            .ok_or_else(|| format!("requirement must start with kernel:, got {text:?}"))?;
        let (service_id, api_version) = rest.split_once('@').ok_or_else(|| {
            format!("requirement must be kernel:<service>@<api_version>, got {text:?}")
        })?;
        if api_version.contains('@') {
            return Err(format!("invalid kernel requirement: {text:?}"));
        }
        let api_version: u32 = api_version
            .parse()
            .map_err(|_| format!("invalid kernel service API version in {text:?}"))?;
        Self::new(service_id.to_string(), api_version)
    }

    pub fn validate(&self) -> Result<(), String> {
        Self::new(self.service_id.clone(), self.api_version).map(|_| ())
    }
}

impl fmt::Display for Requirement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "kernel:{}@{}", self.service_id, self.api_version)
    }
}

impl FromStr for Requirement {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for Requirement {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Requirement {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

pub fn validate_layer_rules(
    trust_class: TrustClass,
    layer: Layer,
    api_min: u32,
    api_max: u32,
    capabilities: u64,
    requires: &[Requirement],
) -> Result<(), RepoError> {
    if api_min == 0 {
        return Err(RepoError::layer("api_min must be >= 1"));
    }
    if api_min > api_max {
        return Err(RepoError::layer(format!(
            "api_min {api_min} must be <= api_max {api_max}"
        )));
    }
    let mut services = HashSet::new();
    for requirement in requires {
        requirement.validate().map_err(RepoError::layer)?;
        if !services.insert(requirement.service_id.clone()) {
            return Err(RepoError::layer(format!(
                "duplicate kernel requirement for service {}",
                requirement.service_id
            )));
        }
    }
    match layer {
        Layer::VKernel => {}
        Layer::KernelPublic => {
            if trust_class != TrustClass::System {
                return Err(RepoError::trust(format!(
                    "layer kernel-public requires trust_class=system, got {}",
                    trust_class.as_str()
                )));
            }
            if !(api_min <= KERNEL_API_V10 && api_max >= KERNEL_API_V10) {
                return Err(RepoError::layer(format!(
                    "layer kernel-public requires HostApi v{KERNEL_API_V10} compatibility (api range {api_min}..={api_max})"
                )));
            }
            if capabilities & CAP_KERNEL_SERVICE == 0 {
                return Err(RepoError::layer(format!(
                    "layer kernel-public requires CAP_KERNEL_SERVICE (bit {}), got capabilities 0x{capabilities:x}",
                    (CAP_KERNEL_SERVICE as f64).log2() as u32
                )));
            }
            if !requires.is_empty() {
                return Err(RepoError::layer(
                    "layer kernel-public must not declare requires kernel",
                ));
            }
        }
        Layer::KernelInternal => {
            if trust_class != TrustClass::System {
                return Err(RepoError::trust(format!(
                    "layer kernel-internal requires trust_class=system, got {}",
                    trust_class.as_str()
                )));
            }
            if !requires.is_empty() {
                return Err(RepoError::layer(
                    "layer kernel-internal must not declare requires kernel",
                ));
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RepoFormat {
    pub format_version: u32,
    pub hash_algorithm: String,
    pub created_at_ms: u64,
}

impl RepoFormat {
    pub fn validate(&self, path: &Path) -> Result<(), RepoError> {
        if self.format_version != FORMAT_VERSION {
            return Err(RepoError::UnsupportedFormat {
                path: path.display().to_string(),
                found: self.format_version,
                expected: FORMAT_VERSION,
            });
        }
        if self.hash_algorithm != "sha256" {
            return Err(RepoError::corrupt(
                path,
                format!("unsupported hash_algorithm {:?}", self.hash_algorithm),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Head {
    pub format_version: u32,
    pub revision: u64,
    pub revision_sha256: String,
    pub updated_at_ms: u64,
}

impl Head {
    pub fn validate(&self, path: &Path) -> Result<(), RepoError> {
        if self.format_version != FORMAT_VERSION {
            return Err(RepoError::UnsupportedFormat {
                path: path.display().to_string(),
                found: self.format_version,
                expected: FORMAT_VERSION,
            });
        }
        if !crate::util::is_lower_hex(&self.revision_sha256, 64) {
            return Err(RepoError::corrupt(
                path,
                "revision_sha256 must be 64 lowercase hex characters",
            ));
        }
        Ok(())
    }
}

/// Catalog/package metadata only: hashes, identity and placement. Plugin or
/// v-kernel instance business data must live in kernel-managed physical stores
/// under `<data_dir>/stores/`, never in revision/meta JSON or the config file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub plugin_id: String,
    pub version: String,
    pub platform: String,
    pub trust_class: TrustClass,
    pub layer: Layer,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Requirement>,
    pub package: String,
    pub artifact: String,
    pub artifact_sha256: String,
    pub manifest_sha256: String,
    pub interface_hash: String,
    pub state_schema: u32,
    pub api_min: u32,
    pub api_max: u32,
    pub capabilities: u64,
    pub source: EntrySource,
}

impl Entry {
    pub fn validate(&self) -> Result<(), RepoError> {
        validate_plugin_id_component(&self.plugin_id, &self.plugin_id)?;
        validate_version_component(&self.version)?;
        validate_platform_value(&self.platform)?;
        validate_artifact_name(&self.artifact)?;
        validate_sha256_hex("artifact_sha256", &self.artifact_sha256).map_err(|_| {
            RepoError::corrupt(
                &self.package,
                "entry artifact_sha256 must be 64 lowercase hex characters",
            )
        })?;
        validate_sha256_hex("manifest_sha256", &self.manifest_sha256).map_err(|_| {
            RepoError::corrupt(
                &self.package,
                "entry manifest_sha256 must be 64 lowercase hex characters",
            )
        })?;
        if !crate::util::is_lower_hex(&self.interface_hash, 16) {
            return Err(RepoError::corrupt(
                &self.package,
                "entry interface_hash must be 16 lowercase hex characters",
            ));
        }
        if self.state_schema == 0 {
            return Err(RepoError::layer("entry state_schema must be >= 1"));
        }
        let expected_package =
            package_rel_path(&self.plugin_id, &self.version, &self.artifact_sha256);
        if self.package != expected_package {
            return Err(RepoError::corrupt(
                &self.package,
                format!(
                    "entry package path must be {expected_package:?} for plugin {} version {}",
                    self.plugin_id, self.version
                ),
            ));
        }
        validate_layer_rules(
            self.trust_class,
            self.layer,
            self.api_min,
            self.api_max,
            self.capabilities,
            &self.requires,
        )?;
        Ok(())
    }

    pub fn artifact_hash12(&self) -> &str {
        &self.artifact_sha256[..HASH12_LEN.min(self.artifact_sha256.len())]
    }

    /// Compares the immutable package identity, excluding provenance `source`.
    pub fn same_package_identity(&self, other: &Entry) -> bool {
        self.plugin_id == other.plugin_id
            && self.version == other.version
            && self.platform == other.platform
            && self.trust_class == other.trust_class
            && self.layer == other.layer
            && self.requires == other.requires
            && self.package == other.package
            && self.artifact == other.artifact
            && self.artifact_sha256 == other.artifact_sha256
            && self.manifest_sha256 == other.manifest_sha256
            && self.interface_hash == other.interface_hash
            && self.state_schema == other.state_schema
            && self.api_min == other.api_min
            && self.api_max == other.api_max
            && self.capabilities == other.capabilities
    }

    pub fn to_pin(&self) -> PluginPin {
        PluginPin {
            layer: self.layer,
            version: Some(self.version.clone()),
            platform: Some(self.platform.clone()),
            artifact_sha256: self.artifact_sha256.clone(),
            manifest_sha256: self.manifest_sha256.clone(),
            interface_hash: self.interface_hash.clone(),
            state_schema: self.state_schema,
            trust_class: self.trust_class,
            requires: self.requires.clone(),
        }
    }
}

/// Pin written for a v-kernel plugin. Shape matches `vkernel.json` pins in the
/// design examples; `version`, `platform` and `requires` are optional for
/// compatibility with minimal pins.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginPin {
    pub layer: Layer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    pub artifact_sha256: String,
    pub manifest_sha256: String,
    pub interface_hash: String,
    pub state_schema: u32,
    pub trust_class: TrustClass,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Requirement>,
}

impl PluginPin {
    pub fn new(
        layer: Layer,
        trust_class: TrustClass,
        artifact_sha256: impl Into<String>,
        manifest_sha256: impl Into<String>,
        interface_hash: impl Into<String>,
        state_schema: u32,
    ) -> Self {
        Self {
            layer,
            version: None,
            platform: None,
            artifact_sha256: artifact_sha256.into(),
            manifest_sha256: manifest_sha256.into(),
            interface_hash: interface_hash.into(),
            state_schema,
            trust_class,
            requires: Vec::new(),
        }
    }

    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    pub fn with_platform(mut self, platform: impl Into<String>) -> Self {
        self.platform = Some(platform.into());
        self
    }

    pub fn with_requires(mut self, requires: Vec<Requirement>) -> Self {
        self.requires = requires;
        self
    }

    pub fn validate(&self, plugin_id: &str) -> Result<(), RepoError> {
        validate_sha256_hex(plugin_id, &self.artifact_sha256)?;
        validate_sha256_hex(plugin_id, &self.manifest_sha256)?;
        validate_interface_hash_hex(plugin_id, &self.interface_hash)?;
        if self.state_schema == 0 {
            return Err(RepoError::PinInvalid {
                plugin_id: plugin_id.to_string(),
                message: "state_schema must be >= 1".into(),
            });
        }
        match self.layer {
            Layer::VKernel => {}
            Layer::KernelPublic => {
                if self.trust_class != TrustClass::System {
                    return Err(RepoError::PinInvalid {
                        plugin_id: plugin_id.to_string(),
                        message: "layer kernel-public requires trust_class=system".into(),
                    });
                }
            }
            Layer::KernelInternal => {
                if self.trust_class != TrustClass::System {
                    return Err(RepoError::PinInvalid {
                        plugin_id: plugin_id.to_string(),
                        message: "layer kernel-internal requires trust_class=system".into(),
                    });
                }
            }
        }
        if self.layer != Layer::VKernel && !self.requires.is_empty() {
            return Err(RepoError::PinInvalid {
                plugin_id: plugin_id.to_string(),
                message: "requires kernel is only valid for layer v-kernel pins".into(),
            });
        }
        let mut seen = HashSet::new();
        for requirement in &self.requires {
            requirement
                .validate()
                .map_err(|message| RepoError::PinInvalid {
                    plugin_id: plugin_id.to_string(),
                    message,
                })?;
            if !seen.insert(requirement.service_id.clone()) {
                return Err(RepoError::PinInvalid {
                    plugin_id: plugin_id.to_string(),
                    message: format!(
                        "duplicate kernel requirement for service {}",
                        requirement.service_id
                    ),
                });
            }
        }
        if let Some(version) = &self.version {
            validate_version_component(version).map_err(|error| RepoError::PinInvalid {
                plugin_id: plugin_id.to_string(),
                message: error.to_string(),
            })?;
        }
        if let Some(platform) = &self.platform {
            validate_platform_value(platform).map_err(|error| RepoError::PinInvalid {
                plugin_id: plugin_id.to_string(),
                message: error.to_string(),
            })?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinsDocument {
    pub format_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_services: Option<Vec<String>>,
    pub pins: BTreeMap<String, PluginPin>,
}

impl PinsDocument {
    pub fn validate(&self, path: &Path) -> Result<(), RepoError> {
        if self.format_version != FORMAT_VERSION {
            return Err(RepoError::UnsupportedFormat {
                path: path.display().to_string(),
                found: self.format_version,
                expected: FORMAT_VERSION,
            });
        }
        for (plugin_id, pin) in &self.pins {
            pin.validate(plugin_id)?;
        }
        if let Some(services) = &self.kernel_services {
            let mut seen = HashSet::new();
            for service in services {
                validate_requirement_service_id(service).map_err(|message| {
                    RepoError::PinInvalid {
                        plugin_id: service.clone(),
                        message,
                    }
                })?;
                if !seen.insert(service) {
                    return Err(RepoError::PinInvalid {
                        plugin_id: service.clone(),
                        message: "duplicate entry in kernel_services".into(),
                    });
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub format_version: u32,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u64>,
    pub created_at_ms: u64,
    pub message: String,
    pub entries: Vec<Entry>,
}

impl Revision {
    pub fn validate(&self, path: &Path) -> Result<(), RepoError> {
        if self.format_version != FORMAT_VERSION {
            return Err(RepoError::UnsupportedFormat {
                path: path.display().to_string(),
                found: self.format_version,
                expected: FORMAT_VERSION,
            });
        }
        match (self.revision, self.parent) {
            (0, None) => {}
            (0, Some(parent)) => {
                return Err(RepoError::corrupt(
                    path,
                    format!("revision 0 must not have a parent, got {parent}"),
                ));
            }
            (revision, Some(parent)) if parent + 1 == revision => {}
            (revision, parent) => {
                return Err(RepoError::corrupt(
                    path,
                    format!(
                        "revision {revision} must have parent {:?} for linear history, got {parent:?}",
                        revision.checked_sub(1)
                    ),
                ));
            }
        }
        let mut plugin_ids = HashSet::new();
        for entry in &self.entries {
            entry.validate()?;
            if !plugin_ids.insert(entry.plugin_id.clone()) {
                return Err(RepoError::corrupt(
                    path,
                    format!("duplicate plugin id {:?} in revision", entry.plugin_id),
                ));
            }
        }
        Ok(())
    }

    pub fn entry(&self, plugin_id: &str) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|entry| entry.plugin_id == plugin_id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PackageMeta {
    pub format_version: u32,
    pub plugin_id: String,
    pub version: String,
    pub platform: String,
    pub trust_class: TrustClass,
    pub layer: Layer,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Requirement>,
    pub artifact: String,
    pub artifact_sha256: String,
    pub artifact_size: u64,
    pub manifest_sha256: String,
    pub manifest_size: u64,
    pub interface_hash: String,
    pub state_schema: u32,
    pub api_min: u32,
    pub api_max: u32,
    pub capabilities: u64,
    pub source: EntrySource,
    pub created_at_ms: u64,
}

impl PackageMeta {
    pub fn validate(&self, path: &Path) -> Result<(), RepoError> {
        if self.format_version != PACKAGE_FORMAT_VERSION {
            return Err(RepoError::UnsupportedFormat {
                path: path.display().to_string(),
                found: self.format_version,
                expected: PACKAGE_FORMAT_VERSION,
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CatalogView {
    pub format_version: u32,
    pub revision: u64,
    pub revision_sha256: String,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EntryDetail {
    pub format_version: u32,
    pub revision: u64,
    pub revision_sha256: String,
    pub entry: Entry,
    pub package_path: String,
    pub manifest_present: bool,
    pub artifact_present: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChangedEntry {
    pub plugin_id: String,
    pub from: Entry,
    pub to: Entry,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RevisionDiff {
    pub format_version: u32,
    pub from_revision: u64,
    pub to_revision: u64,
    pub added: Vec<Entry>,
    pub removed: Vec<Entry>,
    pub changed: Vec<ChangedEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RepoStatus {
    pub format_version: u32,
    pub head_revision: u64,
    pub head_revision_sha256: String,
    pub current_entries: usize,
    pub revisions_stored: Vec<u64>,
    pub packages_on_disk: usize,
    pub packages_referenced_by_head: usize,
    pub missing_head_packages: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PublishOutcome {
    pub format_version: u32,
    pub revision: u64,
    pub revision_sha256: String,
    pub head_changed: bool,
    pub unchanged: bool,
    pub entry: Entry,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ImportLegacyOutcome {
    pub format_version: u32,
    pub revision: u64,
    pub revision_sha256: String,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RollbackOutcome {
    pub format_version: u32,
    pub revision: u64,
    pub revision_sha256: String,
    pub parent: u64,
    pub target_revision: u64,
    pub entries: usize,
}
