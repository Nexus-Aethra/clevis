use crate::error::RepoError;
use crate::model::{Entry, Layer, PluginPin, Requirement, TrustClass, FORMAT_VERSION};
use crate::repo::Repo;
use crate::revision::load_head_and_revision;
use crate::store::verify_package;
use crate::util::{host_platform, validate_plugin_id_component};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResolvedPackage {
    pub plugin_id: String,
    pub revision: u64,
    pub pin: PluginPin,
    pub entry: Entry,
    pub package_path: String,
    pub manifest_path: String,
    pub artifact_path: String,
    pub manifest_size: u64,
    pub artifact_size: u64,
    pub signature_present: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResolvedSet {
    pub format_version: u32,
    pub revision: u64,
    pub revision_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_services: Option<Vec<String>>,
    pub packages: BTreeMap<String, ResolvedPackage>,
}

impl Repo {
    /// Resolves a complete pin set from a revision, verifying catalog entries,
    /// pin identity fields (artifact/manifest/interface/schema/layer/trust),
    /// package integrity, platform compatibility and kernel requirements.
    pub fn resolve_pins(
        &self,
        revision: u64,
        pins: &BTreeMap<String, PluginPin>,
    ) -> Result<ResolvedSet, RepoError> {
        self.resolve_pins_with_selection(revision, pins, None)
    }

    pub fn resolve_pins_with_selection(
        &self,
        revision: u64,
        pins: &BTreeMap<String, PluginPin>,
        kernel_services: Option<&[String]>,
    ) -> Result<ResolvedSet, RepoError> {
        let head = self.head()?;
        let (rev, revision_sha256) = if revision == head.revision {
            let (_, rev, sha) = load_head_and_revision(&self.root)?;
            (rev, sha)
        } else {
            crate::revision::load_revision_with_sha(&self.root, revision)?
        };
        let catalog: BTreeMap<String, Entry> = rev
            .entries
            .into_iter()
            .map(|entry| (entry.plugin_id.clone(), entry))
            .collect();

        let mut selected_set: Option<HashSet<String>> = None;
        if let Some(services) = kernel_services {
            let mut seen = HashSet::new();
            for service_id in services {
                validate_plugin_id_component(service_id, service_id).map_err(|_| {
                    RepoError::PinInvalid {
                        plugin_id: service_id.clone(),
                        message: "invalid kernel_services entry".into(),
                    }
                })?;
                if !seen.insert(service_id.clone()) {
                    return Err(RepoError::PinInvalid {
                        plugin_id: service_id.clone(),
                        message: "duplicate entry in kernel_services".into(),
                    });
                }
                let Some(entry) = catalog.get(service_id) else {
                    return Err(RepoError::KernelServiceUnavailable {
                        plugin_id: "kernel_services".into(),
                        service_id: service_id.clone(),
                        reason: "selected kernel service is not present in revision".into(),
                    });
                };
                if entry.layer != Layer::KernelPublic || entry.trust_class != TrustClass::System {
                    return Err(RepoError::KernelServiceUnavailable {
                        plugin_id: "kernel_services".into(),
                        service_id: service_id.clone(),
                        reason: format!(
                            "selected service has layer {} trust {}; expected kernel-public/system",
                            entry.layer, entry.trust_class
                        ),
                    });
                }
            }
            selected_set = Some(seen);
        }

        let mut service_versions: BTreeMap<String, u32> = BTreeMap::new();
        if let Some(selected) = &selected_set {
            for service_id in selected {
                let entry = catalog.get(service_id).expect("validated selected service");
                let version = self.kernel_service_api_version(entry, &mut service_versions)?;
                let _ = version;
            }
        }

        let mut packages = BTreeMap::new();
        for (plugin_id, pin) in pins {
            validate_plugin_id_component(plugin_id, plugin_id)?;
            pin.validate(plugin_id)?;
            let Some(entry) = catalog.get(plugin_id) else {
                return Err(RepoError::EntryNotFound {
                    plugin_id: plugin_id.clone(),
                    revision,
                });
            };
            compare_pin_to_entry(plugin_id, pin, entry)?;
            let verified = verify_package(&self.root, entry)?;
            if entry.platform != "any" && entry.platform != host_platform() {
                return Err(RepoError::PlatformMismatch {
                    plugin_id: plugin_id.clone(),
                    platform: entry.platform.clone(),
                    host: host_platform(),
                });
            }
            for requirement in &entry.requires {
                let Some(service) = catalog.get(&requirement.service_id) else {
                    return Err(RepoError::RequirementUnresolved {
                        plugin_id: plugin_id.clone(),
                        requirement: requirement.to_string(),
                    });
                };
                if service.layer != Layer::KernelPublic || service.trust_class != TrustClass::System
                {
                    return Err(RepoError::KernelServiceUnavailable {
                        plugin_id: plugin_id.clone(),
                        service_id: requirement.service_id.clone(),
                        reason: format!(
                            "service has layer {} trust {}; expected kernel-public/system",
                            service.layer, service.trust_class
                        ),
                    });
                }
                if let Some(selected) = &selected_set {
                    if !selected.contains(&requirement.service_id) {
                        return Err(RepoError::KernelServiceNotSelected {
                            plugin_id: plugin_id.clone(),
                            service_id: requirement.service_id.clone(),
                        });
                    }
                }
                let available = self.kernel_service_api_version(service, &mut service_versions)?;
                if available < requirement.api_version {
                    return Err(RepoError::KernelServiceVersionMismatch {
                        plugin_id: plugin_id.clone(),
                        requirement: requirement.to_string(),
                        service_id: requirement.service_id.clone(),
                        available,
                    });
                }
            }
            packages.insert(
                plugin_id.clone(),
                ResolvedPackage {
                    plugin_id: plugin_id.clone(),
                    revision,
                    pin: pin.clone(),
                    entry: entry.clone(),
                    package_path: verified.package_dir.to_string_lossy().into_owned(),
                    manifest_path: verified.manifest_path.to_string_lossy().into_owned(),
                    artifact_path: verified.artifact_path.to_string_lossy().into_owned(),
                    manifest_size: verified.manifest_size,
                    artifact_size: verified.artifact_size,
                    signature_present: verified.signature_path.is_some(),
                },
            );
        }
        Ok(ResolvedSet {
            format_version: FORMAT_VERSION,
            revision,
            revision_sha256,
            kernel_services: kernel_services.map(|services| services.to_vec()),
            packages,
        })
    }

    pub fn resolve_pin(
        &self,
        revision: u64,
        plugin_id: &str,
        pin: &PluginPin,
    ) -> Result<ResolvedPackage, RepoError> {
        let mut pins = BTreeMap::new();
        pins.insert(plugin_id.to_string(), pin.clone());
        let mut resolved = self.resolve_pins(revision, &pins)?;
        resolved.packages.remove(plugin_id).ok_or_else(|| {
            EntryNotFoundCompat {
                plugin_id: plugin_id.to_string(),
                revision,
            }
            .into()
        })
    }

    fn kernel_service_api_version(
        &self,
        entry: &Entry,
        cache: &mut BTreeMap<String, u32>,
    ) -> Result<u32, RepoError> {
        if let Some(version) = cache.get(&entry.plugin_id) {
            return Ok(*version);
        }
        // Verify the full package before trusting its manifest for API version.
        let _ = verify_package(&self.root, entry)?;
        let manifest = self.load_entry_manifest(entry)?;
        let version = manifest.kernel_api_version();
        cache.insert(entry.plugin_id.clone(), version);
        Ok(version)
    }
}

fn compare_pin_to_entry(plugin_id: &str, pin: &PluginPin, entry: &Entry) -> Result<(), RepoError> {
    check_field(
        plugin_id,
        "artifact_sha256",
        &pin.artifact_sha256,
        &entry.artifact_sha256,
    )?;
    check_field(
        plugin_id,
        "manifest_sha256",
        &pin.manifest_sha256,
        &entry.manifest_sha256,
    )?;
    check_field(
        plugin_id,
        "interface_hash",
        &pin.interface_hash,
        &entry.interface_hash,
    )?;
    check_field(plugin_id, "layer", pin.layer.as_str(), entry.layer.as_str())?;
    check_field(
        plugin_id,
        "trust_class",
        pin.trust_class.as_str(),
        entry.trust_class.as_str(),
    )?;
    check_field(
        plugin_id,
        "state_schema",
        &pin.state_schema.to_string(),
        &entry.state_schema.to_string(),
    )?;
    if let Some(version) = &pin.version {
        check_field(plugin_id, "version", version, &entry.version)?;
    }
    if let Some(platform) = &pin.platform {
        check_field(plugin_id, "platform", platform, &entry.platform)?;
    }
    if !pin.requires.is_empty() {
        let expected = normalize_requirements(&pin.requires);
        let actual = normalize_requirements(&entry.requires);
        if expected != actual {
            return Err(RepoError::PinMismatch {
                plugin_id: plugin_id.to_string(),
                field: "requires",
                expected: join_requirements(&expected),
                actual: join_requirements(&actual),
            });
        }
    }
    Ok(())
}

fn normalize_requirements(values: &[Requirement]) -> Vec<Requirement> {
    let mut normalized = values.to_vec();
    normalized.sort_by(|left, right| {
        left.service_id
            .cmp(&right.service_id)
            .then(left.api_version.cmp(&right.api_version))
    });
    normalized
}

fn join_requirements(values: &[Requirement]) -> String {
    values
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

fn check_field(
    plugin_id: &str,
    field: &'static str,
    expected: &str,
    actual: &str,
) -> Result<(), RepoError> {
    if expected != actual {
        return Err(RepoError::PinMismatch {
            plugin_id: plugin_id.to_string(),
            field,
            expected: expected.to_string(),
            actual: actual.to_string(),
        });
    }
    Ok(())
}

struct EntryNotFoundCompat {
    plugin_id: String,
    revision: u64,
}

impl From<EntryNotFoundCompat> for RepoError {
    fn from(value: EntryNotFoundCompat) -> Self {
        RepoError::EntryNotFound {
            plugin_id: value.plugin_id,
            revision: value.revision,
        }
    }
}
