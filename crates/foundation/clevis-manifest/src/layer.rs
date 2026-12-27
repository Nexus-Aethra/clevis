use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

/// Plugin execution/layer classification from design §4.1.
///
/// Legacy manifests without a `layer` directive default to [`Layer::VKernel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Layer {
    #[serde(rename = "v-kernel")]
    VKernel,
    #[serde(rename = "kernel-public")]
    KernelPublic,
    #[serde(rename = "kernel-internal")]
    KernelInternal,
}

impl Default for Layer {
    fn default() -> Self {
        Self::VKernel
    }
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

impl FromStr for Layer {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| {
            format!("unsupported layer value {value:?}; expected v-kernel, kernel-public or kernel-internal")
        })
    }
}

/// A kernel-public service requirement declared as
/// `requires kernel <service_id> <api_version>`.
///
/// Serialized in repository entries as `kernel:<service_id>@<api_version>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Requirement {
    pub service_id: String,
    pub api_version: u32,
}

/// Validates the logical service id part of a kernel requirement.
pub fn validate_requirement_service_id(service_id: &str) -> Result<(), String> {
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

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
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
