use clevis_rpc::RpcError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const CONFIG_FORMAT_VERSION: u32 = 1;
pub const DEFAULT_VERSION: &str = "0.1.0";
pub const DEFAULT_OUT_DIR: &str = "dist";
pub const DEFAULT_BIN_DIR: &str = "target/release";
pub const PLUGIN_ID: &str = "cicd";

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default, deny_unknown_fields)]
pub struct BuildInput {
    pub workspace: Option<String>,
    pub config: Option<String>,
    pub profile: Option<String>,
    pub artifacts: Option<ArtifactSelector>,
    #[serde(default)]
    pub kinds: Option<Vec<ArtifactKind>>,
    pub out_dir: Option<String>,
    pub overwrite: Option<bool>,
    pub bin_dir: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum ArtifactSelector {
    Names(Vec<String>),
    Specs(Vec<ArtifactSpec>),
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct CicdConfig {
    #[serde(default = "default_config_format_version")]
    pub format_version: u32,
    #[serde(default)]
    pub profiles: BTreeMap<String, ProfileSpec>,
}

fn default_config_format_version() -> u32 {
    CONFIG_FORMAT_VERSION
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ProfileSpec {
    pub description: String,
    pub out_dir: Option<String>,
    pub artifacts: Vec<ArtifactSpec>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct ArtifactSpec {
    pub name: String,
    pub kind: ArtifactKind,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub plugins: Option<Vec<String>>,
    #[serde(default)]
    pub include_all: Option<bool>,
    #[serde(default)]
    pub exclude_plugins: Option<Vec<String>>,
    #[serde(default)]
    pub bundle_id: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub platform: Option<Platform>,
    #[serde(default)]
    pub format: Option<InstallerFormat>,
    #[serde(default)]
    pub bin_dir: Option<String>,
    #[serde(default)]
    pub binaries: Option<BinariesSpec>,
    #[serde(default)]
    pub install_scripts: Option<bool>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    PluginBundle,
    Installer,
}

impl ArtifactKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PluginBundle => "plugin_bundle",
            Self::Installer => "installer",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Linux,
    Windows,
}

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Windows => "windows",
        }
    }

    pub fn default_format(self) -> InstallerFormat {
        match self {
            Self::Linux => InstallerFormat::TarGz,
            Self::Windows => InstallerFormat::Zip,
        }
    }

    pub fn binary_names(self) -> (&'static str, &'static str) {
        match self {
            Self::Linux => ("clevis", "clevis-host"),
            Self::Windows => ("clevis.exe", "clevis-host.exe"),
        }
    }

    pub fn desktop_binary_name(self) -> &'static str {
        match self {
            Self::Linux => "clevis-desktop",
            Self::Windows => "clevis-desktop.exe",
        }
    }

    pub fn install_script_name(self) -> &'static str {
        match self {
            Self::Linux => "install.sh",
            Self::Windows => "install.ps1",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallerFormat {
    #[serde(rename = "zip")]
    Zip,
    #[serde(rename = "tar.gz", alias = "tgz")]
    TarGz,
    #[serde(rename = "deb")]
    Deb,
    #[serde(rename = "rpm")]
    Rpm,
    #[serde(rename = "exe", alias = "nsis")]
    Exe,
}

impl InstallerFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::TarGz => "tar.gz",
            Self::Deb => "deb",
            Self::Rpm => "rpm",
            Self::Exe => "exe",
        }
    }

    pub fn extension(self) -> &'static str {
        self.as_str()
    }

    pub fn is_portable(self) -> bool {
        matches!(self, Self::Zip | Self::TarGz)
    }

    pub fn platform_compatible(self, platform: Platform) -> bool {
        match self {
            Self::Zip | Self::TarGz => true,
            Self::Deb | Self::Rpm => platform == Platform::Linux,
            Self::Exe => platform == Platform::Windows,
        }
    }
}

pub fn deb_architecture() -> Result<&'static str, RpcError> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("amd64"),
        "aarch64" => Ok("arm64"),
        other => Err(RpcError::new(
            "UNSUPPORTED",
            format!("unsupported DEB architecture: {other}"),
        )),
    }
}

pub fn rpm_architecture() -> Result<&'static str, RpcError> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("x86_64"),
        "aarch64" => Ok("aarch64"),
        other => Err(RpcError::new(
            "UNSUPPORTED",
            format!("unsupported RPM architecture: {other}"),
        )),
    }
}

pub fn validate_format_metadata(
    format: InstallerFormat,
    name: &str,
    version: &str,
) -> Result<(), RpcError> {
    match format {
        InstallerFormat::Deb => {
            if !name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
                || !name.chars().all(|ch| {
                    ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '+' | '-' | '.')
                })
            {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!(
                        "deb artifact name must contain only lowercase ASCII letters, digits, '+', '-', or '.': {name}"
                    ),
                ));
            }
            if !version.chars().next().is_some_and(|ch| ch.is_ascii_digit())
                || version.contains('_')
                || !version
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '+'))
            {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!("deb artifact version is not valid for Debian packages: {version}"),
                ));
            }
        }
        InstallerFormat::Rpm => {
            if version.contains('-') || version.contains('_') {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!("rpm artifact version must not contain '-' or '_': {version}"),
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn installer_filename(
    format: InstallerFormat,
    name: &str,
    version: &str,
    platform: Platform,
) -> Result<String, RpcError> {
    Ok(match format {
        InstallerFormat::Zip | InstallerFormat::TarGz => {
            format!(
                "{name}-{version}-{}.{}",
                platform.as_str(),
                format.extension()
            )
        }
        InstallerFormat::Deb => {
            format!("{name}_{version}_{}.deb", deb_architecture()?)
        }
        InstallerFormat::Rpm => {
            format!("{name}-{version}-1.{}.rpm", rpm_architecture()?)
        }
        InstallerFormat::Exe => format!("{name}-{version}-windows-setup.exe"),
    })
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default, deny_unknown_fields)]
pub struct BinariesSpec {
    pub clevis: Option<String>,
    pub clevis_host: Option<String>,
    pub clevis_desktop: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoPlugin {
    pub plugin_id: String,
    pub version: String,
    pub mount: String,
    pub declared_mount: String,
    pub backend: String,
    pub artifact: String,
    pub artifact_sha256: String,
    pub category: String,
    pub rel_path: String,
    pub trust_class: String,
    pub description: String,
    pub interface_hash: String,
    pub error: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct RepoInventory {
    #[serde(default)]
    pub repo_root: String,
    #[serde(default)]
    pub repo_root_error: Option<String>,
    #[serde(default)]
    pub plugins: Vec<RepoPlugin>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PlannedArtifact {
    pub name: String,
    pub kind: String,
    pub description: String,
    pub out: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle: Option<BundlePlan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installer: Option<InstallerPlan>,
    pub plugins: Vec<RepoPlugin>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BundlePlan {
    pub bundle_id: String,
    pub version: String,
    pub description: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct InstallerPlan {
    pub platform: Platform,
    pub format: InstallerFormat,
    pub version: String,
    pub root_dir: String,
    pub bin_dir: String,
    pub clevis_binary: String,
    pub clevis_host_binary: String,
    #[serde(default)]
    pub clevis_desktop_binary: Option<String>,
    pub install_scripts: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BuildPlan {
    pub ok: bool,
    pub workspace: String,
    pub out_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub overwrite: bool,
    pub artifacts: Vec<PlannedArtifact>,
}

pub fn validate_component(label: &str, value: &str) -> Result<(), RpcError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{label} must be 1-64 characters"),
        ));
    }
    if trimmed != value {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{label} must not contain leading or trailing whitespace"),
        ));
    }
    let first = value.chars().next().unwrap_or_default();
    if !first.is_ascii_alphanumeric() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{label} must start with an ASCII letter or digit: {value}"),
        ));
    }
    if !value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{label} contains unsupported characters: {value}"),
        ));
    }
    if value.contains("..") {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{label} must not contain '..': {value}"),
        ));
    }
    Ok(())
}

pub fn validate_version(label: &str, value: &str) -> Result<(), RpcError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{label} must be 1-64 characters"),
        ));
    }
    if trimmed != value {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{label} must not contain leading or trailing whitespace"),
        ));
    }
    if !value.chars().any(|ch| ch.is_ascii_alphanumeric())
        || !value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | '+'))
    {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{label} contains unsupported characters: {value}"),
        ));
    }
    Ok(())
}

pub fn validate_relative_path(label: &str, value: &str) -> Result<(), RpcError> {
    if value.trim().is_empty() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{label} must not be empty"),
        ));
    }
    if value.contains(['\\', ':', '\0']) {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{label} contains unsafe path characters: {value}"),
        ));
    }
    let path = std::path::Path::new(value);
    if path.is_absolute() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{label} must be relative: {value}"),
        ));
    }
    for component in path.components() {
        if !matches!(component, std::path::Component::Normal(_)) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("{label} contains unsafe path components: {value}"),
            ));
        }
    }
    Ok(())
}
