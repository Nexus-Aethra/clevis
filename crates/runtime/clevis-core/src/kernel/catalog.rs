use clevis_manifest::Manifest;
use clevis_repo::Repo;
use clevis_trust::{artifact_hash_hex, hex_encode, sha256_file};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::meta::VKernelPin;
use crate::CoreError;

#[derive(Debug, Clone)]
pub(crate) struct CatalogEntry {
    pub plugin_id: String,
    pub layer: clevis_manifest::Layer,
    pub trust_class: String,
    pub manifest: Manifest,
    pub manifest_sha256: String,
    pub artifact_sha256: Option<String>,
    pub library_path: Option<PathBuf>,
}

impl CatalogEntry {
    pub fn pin(&self) -> Result<VKernelPin, CoreError> {
        let artifact_sha256 = self.artifact_sha256.clone().ok_or_else(|| {
            CoreError::kernel(
                "ARTIFACT_MISSING",
                format!(
                    "artifact for plugin {} is not available in the kernel plugin catalog",
                    self.plugin_id
                ),
            )
        })?;
        Ok(VKernelPin {
            layer: self.layer.as_str().to_string(),
            artifact_sha256,
            manifest_sha256: self.manifest_sha256.clone(),
            interface_hash: format!("{:016x}", self.manifest.interface_hash()),
            state_schema: self.manifest.plugin.state_schema,
            trust_class: self.trust_class.clone(),
        })
    }

    pub fn library_path(&self) -> Result<&Path, CoreError> {
        self.library_path.as_deref().ok_or_else(|| {
            CoreError::kernel(
                "ARTIFACT_MISSING",
                format!("artifact for plugin {} is missing", self.plugin_id),
            )
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct PluginCatalog {
    pub entries: BTreeMap<String, CatalogEntry>,
}

impl PluginCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load(
        profile: &clevis_repo::profile::Profile,
        extra_dirs: &[PathBuf],
    ) -> Result<Self, CoreError> {
        let mut catalog = Self::new();
        for dir in extra_dirs {
            catalog.add_plugin_dir(profile, dir)?;
        }
        catalog.add_repo(profile)?;
        Ok(catalog)
    }

    pub fn get(&self, plugin_id: &str) -> Option<&CatalogEntry> {
        self.entries.get(plugin_id)
    }

    pub fn register_plugin_dir(
        &mut self,
        profile: &clevis_repo::profile::Profile,
        dir: &Path,
    ) -> Result<(), CoreError> {
        self.add_plugin_dir(profile, dir)
    }

    fn insert_entry(&mut self, entry: CatalogEntry, allow_replace: bool) -> Result<(), CoreError> {
        if let Some(existing) = self.entries.get(&entry.plugin_id) {
            let same = existing.manifest_sha256 == entry.manifest_sha256
                && existing.artifact_sha256 == entry.artifact_sha256
                && existing.layer == entry.layer;
            if same {
                return Ok(());
            }
            if !allow_replace {
                return Err(CoreError::kernel(
                    "PLUGIN_CATALOG_CONFLICT",
                    format!(
                        "plugin id {} appears in the kernel plugin catalog with conflicting artifacts",
                        entry.plugin_id
                    ),
                ));
            }
        }
        self.entries.insert(entry.plugin_id.clone(), entry);
        Ok(())
    }

    pub fn add_plugin_dir(
        &mut self,
        _profile: &clevis_repo::profile::Profile,
        root: &Path,
    ) -> Result<(), CoreError> {
        if !root.is_dir() {
            return Err(CoreError::kernel(
                "PLUGIN_SOURCE_NOT_FOUND",
                format!("plugin source directory {} not found", root.display()),
            ));
        }
        let mut players = Vec::new();
        collect_plugin_dirs(root, root, &mut players)?;
        players.sort();
        for (dir, rel_trust_system) in players {
            let entry = build_entry_from_dir(&dir, rel_trust_system)?;
            self.insert_entry(entry, false)?;
        }
        Ok(())
    }

    pub fn add_repo(&mut self, profile: &clevis_repo::profile::Profile) -> Result<(), CoreError> {
        let repo = match Repo::open_data_dir(&profile.data_dir) {
            Ok(repo) => repo,
            Err(clevis_repo::RepoError::NotInitialized { .. }) => return Ok(()),
            Err(error) => {
                return Err(CoreError::kernel(
                    "KERNEL_REPO_CORRUPT",
                    format!("open kernel repository: {error}"),
                ))
            }
        };
        let head = repo.head().map_err(|error| {
            CoreError::kernel(
                "KERNEL_REPO_CORRUPT",
                format!("read repository head: {error}"),
            )
        })?;
        let catalog = repo.list_entries(Some(head.revision)).map_err(|error| {
            CoreError::kernel(
                "KERNEL_REPO_CORRUPT",
                format!("list repository entries: {error}"),
            )
        })?;
        for entry in catalog.entries {
            let verified = repo.verify_package(&entry).map_err(|error| {
                CoreError::kernel(
                    "PIN_MISMATCH",
                    format!(
                        "repository package for plugin {} failed verification: {error}",
                        entry.plugin_id
                    ),
                )
            })?;
            let manifest = Manifest::load(&verified.manifest_path).map_err(|error| {
                CoreError::kernel(
                    "MANIFEST_INVALID",
                    format!(
                        "load repository manifest {}: {error}",
                        verified.manifest_path.display()
                    ),
                )
            })?;
            if manifest.plugin.id != entry.plugin_id {
                return Err(CoreError::kernel(
                    "PIN_MISMATCH",
                    format!(
                        "repository manifest id {} does not match entry {}",
                        manifest.plugin.id, entry.plugin_id
                    ),
                ));
            }
            let artifact_sha256 =
                Some(artifact_hash_hex(&verified.artifact_path).map_err(|error| {
                    CoreError::kernel(
                        "PIN_MISMATCH",
                        format!("hash repository artifact for {}: {error}", entry.plugin_id),
                    )
                })?);
            let entry_value = CatalogEntry {
                plugin_id: entry.plugin_id.clone(),
                layer: manifest.plugin.layer,
                trust_class: entry.trust_class.as_str().to_string(),
                manifest_sha256: entry.manifest_sha256.clone(),
                artifact_sha256,
                library_path: Some(verified.artifact_path),
                manifest,
            };
            self.insert_entry(entry_value, true)?;
        }
        Ok(())
    }
}

fn collect_plugin_dirs(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(PathBuf, bool)>,
) -> Result<(), CoreError> {
    if dir.join(clevis_manifest::PLUGIN_MANIFEST_FILE).is_file() {
        let rel = dir.strip_prefix(root).unwrap_or(dir);
        let system = rel
            .components()
            .next()
            .and_then(|component| {
                let name = component.as_os_str().to_string_lossy();
                (name == "sys" || name == "common").then_some(())
            })
            .is_some();
        out.push((dir.to_path_buf(), system));
        return Ok(());
    }
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|error| {
            CoreError::kernel(
                "PLUGIN_SOURCE_NOT_FOUND",
                format!("read plugin source {}: {error}", dir.display()),
            )
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| {
            CoreError::kernel(
                "PLUGIN_SOURCE_NOT_FOUND",
                format!("read plugin source entry in {}: {error}", dir.display()),
            )
        })?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "target" || name == "node_modules" {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            collect_plugin_dirs(root, &path, out)?;
        }
    }
    Ok(())
}

fn build_entry_from_dir(dir: &Path, system: bool) -> Result<CatalogEntry, CoreError> {
    let manifest_path = dir.join(clevis_manifest::PLUGIN_MANIFEST_FILE);
    let manifest = Manifest::load(&manifest_path).map_err(|error| {
        CoreError::kernel(
            "MANIFEST_INVALID",
            format!("load manifest {}: {error}", manifest_path.display()),
        )
    })?;
    let manifest_sha256 = sha256_file(&manifest_path)
        .map(|digest| hex_encode(&digest))
        .map_err(|error| {
            CoreError::kernel(
                "MANIFEST_INVALID",
                format!("hash manifest {}: {error}", manifest_path.display()),
            )
        })?;
    let library_path = resolve_artifact_path(dir, &manifest);
    let artifact_sha256 = match &library_path {
        Some(path) => Some(artifact_hash_hex(path).map_err(|error| {
            CoreError::kernel(
                "ARTIFACT_MISSING",
                format!("hash artifact {}: {error}", path.display()),
            )
        })?),
        None => None,
    };
    Ok(CatalogEntry {
        plugin_id: manifest.plugin.id.clone(),
        layer: manifest.plugin.layer,
        trust_class: if system { "system" } else { "ordinary" }.to_string(),
        manifest_sha256,
        artifact_sha256,
        library_path,
        manifest,
    })
}

fn resolve_artifact_path(dir: &Path, manifest: &Manifest) -> Option<PathBuf> {
    if let Some(name) = &manifest.plugin.artifact {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        return None;
    }
    let mut found = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("lib")
                && (name.ends_with(".so") || name.ends_with(".dylib") || name.ends_with(".dll"))
            {
                found.push(path);
            }
        }
    }
    found.sort();
    if found.len() == 1 {
        found.pop()
    } else {
        None
    }
}
