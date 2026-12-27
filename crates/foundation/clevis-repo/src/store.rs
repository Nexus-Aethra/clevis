use crate::error::RepoError;
use crate::manifest::RepoManifest;
use crate::model::{
    validate_layer_rules, Entry, EntrySource, Layer, PackageMeta, Requirement, TrustClass,
    PACKAGE_FORMAT_VERSION,
};
use crate::util::{
    ensure_directory, ensure_regular_file, is_protected_mount, is_reserved_external_id, now_ms,
    package_rel_path, read_limited, remove_dir_all_if_exists, sha256_hex_bytes, sha256_hex_file,
    unique_nonce, validate_artifact_name, validate_version_component, MAX_ARTIFACT_BYTES,
    MAX_MANIFEST_BYTES, MAX_META_BYTES, MAX_SIGNATURE_BYTES,
};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct PreparedPackage {
    pub entry: Entry,
    pub meta: PackageMeta,
    pub manifest_bytes: Vec<u8>,
    pub artifact_source: PathBuf,
    pub artifact_size: u64,
    pub signature: Option<(String, Vec<u8>)>,
    pub mount: Option<String>,
    pub repo_manifest: RepoManifest,
}

impl PreparedPackage {
    pub fn with_source(mut self, source: EntrySource) -> Self {
        self.entry.source = source;
        self.meta.source = source;
        self
    }

    pub fn meta_json(&self) -> Result<Vec<u8>, RepoError> {
        let mut bytes = serde_json::to_vec_pretty(&self.meta)
            .map_err(|error| RepoError::json("meta.json", error))?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

#[derive(Debug, Clone)]
pub struct VerifiedPackage {
    pub package_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub artifact_path: PathBuf,
    pub signature_path: Option<PathBuf>,
    pub manifest_size: u64,
    pub artifact_size: u64,
    pub meta: PackageMeta,
}

/// Validates a source plugin/package directory before any repository write.
/// `external` enables the stricter external-import rules: ordinary trust only,
/// reserved ids and /system, /common mounts rejected.
pub fn prepare_package(
    source_dir: &Path,
    trust_class: TrustClass,
    source: EntrySource,
    external: bool,
) -> Result<PreparedPackage, RepoError> {
    if external && trust_class != TrustClass::Ordinary {
        return Err(RepoError::trust(
            "external imports (import-path/publish) are restricted to trust_class=ordinary",
        ));
    }
    if external
        && !matches!(
            source,
            EntrySource::Publish | EntrySource::ImportPath | EntrySource::Remote
        )
    {
        return Err(RepoError::trust(
            "builtin imports cannot use the external import path",
        ));
    }
    if !source_dir.exists() {
        return Err(RepoError::corrupt(
            source_dir,
            "package directory does not exist",
        ));
    }
    if source_dir.is_file() {
        let name = source_dir
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if name.ends_with(".clevis") {
            return Err(RepoError::BundleImportUnsupported {
                path: source_dir.display().to_string(),
            });
        }
        return Err(RepoError::corrupt(
            source_dir,
            "package path must be a directory",
        ));
    }
    if !source_dir.is_dir() {
        return Err(RepoError::corrupt(
            source_dir,
            "package path is not a directory",
        ));
    }
    if source_dir.join("bundle.clevis").exists() {
        return Err(RepoError::BundleImportUnsupported {
            path: source_dir.display().to_string(),
        });
    }
    let manifest_path = source_dir.join("plugin.clevis");
    let manifest_meta = ensure_regular_file(&manifest_path, "plugin.clevis").map_err(|error| {
        RepoError::corrupt(
            &manifest_path,
            format!("plugin.clevis is missing or invalid: {error}"),
        )
    })?;
    if manifest_meta.len() > MAX_MANIFEST_BYTES {
        return Err(RepoError::ManifestTooLarge {
            path: manifest_path.display().to_string(),
            size: manifest_meta.len(),
            limit: MAX_MANIFEST_BYTES,
        });
    }
    let manifest_bytes =
        fs::read(&manifest_path).map_err(|error| RepoError::io(&manifest_path, error))?;
    let parsed = RepoManifest::parse_bytes(&manifest_path, &manifest_bytes)?;
    let plugin_id = parsed.plugin_id().to_string();
    let version = parsed.version().to_string();
    validate_version_component(&version)?;
    if external {
        if is_reserved_external_id(&plugin_id) {
            return Err(RepoError::ReservedPluginId { plugin_id });
        }
        if let Some(mount) = &parsed.mount {
            if is_protected_mount(mount) {
                return Err(RepoError::ProtectedMount {
                    plugin_id,
                    mount: mount.clone(),
                });
            }
        }
    }
    validate_layer_rules(
        trust_class,
        parsed.layer,
        parsed.api_min,
        parsed.api_max,
        parsed.capabilities,
        &parsed.requires,
    )?;
    let (artifact_name, artifact_source, artifact_size) = locate_artifact(source_dir, &parsed)?;
    validate_artifact_name(&artifact_name)?;
    if artifact_size == 0 {
        return Err(RepoError::ArtifactEmpty {
            path: artifact_source.display().to_string(),
        });
    }
    if artifact_size > MAX_ARTIFACT_BYTES {
        return Err(RepoError::ArtifactTooLarge {
            path: artifact_source.display().to_string(),
            size: artifact_size,
            limit: MAX_ARTIFACT_BYTES,
        });
    }
    let (artifact_sha256, hashed_size) = sha256_hex_file(&artifact_source)?;
    if hashed_size != artifact_size {
        return Err(RepoError::LengthMismatch {
            kind: "artifact",
            path: artifact_source.display().to_string(),
            expected: artifact_size,
            actual: hashed_size,
        });
    }
    let manifest_sha256 = sha256_hex_bytes(&manifest_bytes);
    let package = package_rel_path(&plugin_id, &version, &artifact_sha256);
    let entry = Entry {
        plugin_id: plugin_id.clone(),
        version: version.clone(),
        platform: parsed.platform.clone(),
        trust_class,
        layer: parsed.layer,
        requires: parsed.requires.clone(),
        package,
        artifact: artifact_name.clone(),
        artifact_sha256: artifact_sha256.clone(),
        manifest_sha256: manifest_sha256.clone(),
        interface_hash: parsed.interface_hash.clone(),
        state_schema: parsed.state_schema,
        api_min: parsed.api_min,
        api_max: parsed.api_max,
        capabilities: parsed.capabilities,
        source,
    };
    entry.validate()?;
    let signature = locate_signature(source_dir, &artifact_name)?;
    let meta = PackageMeta {
        format_version: PACKAGE_FORMAT_VERSION,
        plugin_id,
        version,
        platform: parsed.platform.clone(),
        trust_class,
        layer: parsed.layer,
        requires: parsed.requires.clone(),
        artifact: artifact_name,
        artifact_sha256,
        artifact_size,
        manifest_sha256,
        manifest_size: manifest_bytes.len() as u64,
        interface_hash: parsed.interface_hash.clone(),
        state_schema: parsed.state_schema,
        api_min: parsed.api_min,
        api_max: parsed.api_max,
        capabilities: parsed.capabilities,
        source,
        created_at_ms: now_ms(),
    };
    Ok(PreparedPackage {
        entry,
        meta,
        manifest_bytes,
        artifact_source,
        artifact_size,
        signature,
        mount: parsed.mount.clone(),
        repo_manifest: parsed,
    })
}

fn locate_artifact(
    source_dir: &Path,
    parsed: &RepoManifest,
) -> Result<(String, PathBuf, u64), RepoError> {
    if let Some(declared) = &parsed.declared_artifact {
        validate_artifact_name(declared)?;
        let path = source_dir.join(declared);
        let meta =
            ensure_regular_file(&path, "artifact").map_err(|_| RepoError::ArtifactMissing {
                message: format!(
                    "declared artifact {declared:?} not found as a regular file in {}",
                    source_dir.display()
                ),
            })?;
        return Ok((declared.clone(), path, meta.len()));
    }
    let mut candidates = Vec::new();
    let mut dirs = vec![source_dir.to_path_buf()];
    let lib_dir = source_dir.join("lib");
    if lib_dir.is_dir() {
        dirs.push(lib_dir);
    }
    for dir in &dirs {
        let entries = fs::read_dir(dir).map_err(|error| RepoError::io(dir, error))?;
        for entry in entries {
            let entry = entry.map_err(|error| RepoError::io(dir, error))?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("so") {
                let meta = ensure_regular_file(&path, "artifact").map_err(|error| {
                    RepoError::corrupt(&path, format!("invalid artifact file: {error}"))
                })?;
                candidates.push((path, meta.len()));
            }
        }
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0));
    match candidates.len() {
        0 => Err(RepoError::ArtifactMissing {
            message: format!(
                "no .so artifact found in {} (and plugin.clevis has no artifact declaration)",
                source_dir.display()
            ),
        }),
        1 => {
            let (path, size) = candidates.remove(0);
            let name = path
                .file_name()
                .and_then(|value| value.to_str())
                .ok_or_else(|| RepoError::ArtifactMissing {
                    message: format!("artifact path {} has no valid filename", path.display()),
                })?
                .to_string();
            Ok((name, path, size))
        }
        count => Err(RepoError::ArtifactAmbiguous {
            message: format!(
                "expected exactly one .so artifact in {}, found {count}",
                source_dir.display()
            ),
        }),
    }
}

fn locate_signature(
    source_dir: &Path,
    artifact_name: &str,
) -> Result<Option<(String, Vec<u8>)>, RepoError> {
    let sig_name = format!("{artifact_name}.sig");
    let path = source_dir.join(&sig_name);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(RepoError::io(&path, error)),
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(RepoError::corrupt(
                    &path,
                    "signature must be a regular file",
                ));
            }
            if meta.len() > MAX_SIGNATURE_BYTES {
                return Err(RepoError::corrupt(
                    &path,
                    format!(
                        "signature size {} exceeds limit {}",
                        meta.len(),
                        MAX_SIGNATURE_BYTES
                    ),
                ));
            }
            let bytes = fs::read(&path).map_err(|error| RepoError::io(&path, error))?;
            Ok(Some((sig_name, bytes)))
        }
    }
}

fn ensure_real_dir_created(path: &Path, kind: &str) -> Result<(), RepoError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(RepoError::corrupt(
                    path,
                    format!("{kind} must be a real directory (symlinks are rejected)"),
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path).map_err(|error| RepoError::io(path, error))?;
            let meta = fs::symlink_metadata(path).map_err(|error| RepoError::io(path, error))?;
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(RepoError::corrupt(
                    path,
                    format!("{kind} must be a real directory"),
                ));
            }
        }
        Err(error) => return Err(RepoError::io(path, error)),
    }
    Ok(())
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), RepoError> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|error| RepoError::io(path, error))?;
    file.write_all(bytes)
        .map_err(|error| RepoError::io(path, error))?;
    file.sync_all()
        .map_err(|error| RepoError::io(path, error))?;
    Ok(())
}

fn copy_file_synced(source: &Path, destination: &Path) -> Result<u64, RepoError> {
    let mut input = File::open(source).map_err(|error| RepoError::io(source, error))?;
    let mut output = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(destination)
        .map_err(|error| RepoError::io(destination, error))?;
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = input
            .read(&mut buffer)
            .map_err(|error| RepoError::io(source, error))?;
        if read == 0 {
            break;
        }
        output
            .write_all(&buffer[..read])
            .map_err(|error| RepoError::io(destination, error))?;
        total = total.saturating_add(read as u64);
    }
    output
        .sync_all()
        .map_err(|error| RepoError::io(destination, error))?;
    Ok(total)
}

pub fn write_package(root: &Path, prepared: &PreparedPackage) -> Result<PathBuf, RepoError> {
    let store_root = root.join(".clevis-packages");
    ensure_real_dir_created(&store_root, "package store root")?;
    let plugin_dir = store_root.join(&prepared.entry.plugin_id);
    ensure_real_dir_created(&plugin_dir, "package plugin directory")?;
    let package_rel = &prepared.entry.package;
    let final_dir = root.join(package_rel);
    if final_dir.exists() {
        verify_package(root, &prepared.entry).map_err(|error| RepoError::PackageConflict {
            path: final_dir.display().to_string(),
            detail: format!(
                "immutable package directory already exists and does not match candidate: {error}"
            ),
        })?;
        return Ok(final_dir);
    }
    let staging = plugin_dir.join(format!(
        ".tmp-{}-{}-{}",
        prepared.entry.version,
        prepared.entry.artifact_hash12(),
        unique_nonce()
    ));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir(&staging).map_err(|error| RepoError::io(&staging, error))?;
    let outcome = (|| -> Result<(), RepoError> {
        write_new_file(&staging.join("plugin.clevis"), &prepared.manifest_bytes)?;
        let staged_artifact = staging.join(&prepared.entry.artifact);
        let copied = copy_file_synced(&prepared.artifact_source, &staged_artifact)?;
        if copied != prepared.artifact_size {
            return Err(RepoError::LengthMismatch {
                kind: "artifact",
                path: staged_artifact.display().to_string(),
                expected: prepared.artifact_size,
                actual: copied,
            });
        }
        let (staged_hash, staged_size) = sha256_hex_file(&staged_artifact)?;
        if staged_hash != prepared.entry.artifact_sha256 {
            return Err(RepoError::HashMismatch {
                kind: "artifact",
                path: staged_artifact.display().to_string(),
                expected: prepared.entry.artifact_sha256.clone(),
                actual: staged_hash,
            });
        }
        if staged_size != prepared.artifact_size {
            return Err(RepoError::LengthMismatch {
                kind: "artifact",
                path: staged_artifact.display().to_string(),
                expected: prepared.artifact_size,
                actual: staged_size,
            });
        }
        let meta_bytes = prepared.meta_json()?;
        let meta_path = staging.join("meta.json");
        write_new_file(&meta_path, &meta_bytes)?;
        if let Some((name, bytes)) = &prepared.signature {
            validate_artifact_name(name)?;
            write_new_file(&staging.join(name), bytes)?;
        }
        crate::util::fsync_dir(&staging)?;
        if final_dir.exists() {
            verify_package(root, &prepared.entry).map_err(|error| RepoError::PackageConflict {
                path: final_dir.display().to_string(),
                detail: format!(
                    "immutable package appeared while staging and does not match: {error}"
                ),
            })?;
            return Ok(());
        }
        fs::rename(&staging, &final_dir).map_err(|error| RepoError::io(&final_dir, error))?;
        crate::util::fsync_dir(&plugin_dir)?;
        crate::util::fsync_dir(&store_root)?;
        Ok(())
    })();
    if outcome.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    outcome?;
    if !final_dir.is_dir() {
        return Ok(final_dir);
    }
    Ok(final_dir)
}

pub fn verify_package(root: &Path, entry: &Entry) -> Result<VerifiedPackage, RepoError> {
    entry.validate()?;
    let expected_rel = package_rel_path(&entry.plugin_id, &entry.version, &entry.artifact_sha256);
    if entry.package != expected_rel {
        return Err(RepoError::package_corrupt(
            root.join(&expected_rel),
            format!(
                "entry package path {:?} does not match expected {expected_rel:?}",
                entry.package
            ),
        ));
    }
    let store_root = root.join(".clevis-packages");
    if !store_root.exists() {
        return Err(RepoError::PackageMissing {
            path: root.join(&expected_rel).display().to_string(),
        });
    }
    ensure_directory(&store_root, "package store root")?;
    let plugin_dir = store_root.join(&entry.plugin_id);
    if !plugin_dir.exists() {
        return Err(RepoError::PackageMissing {
            path: root.join(&expected_rel).display().to_string(),
        });
    }
    ensure_directory(&plugin_dir, "package plugin directory")?;
    let package_dir = root.join(&expected_rel);
    if !package_dir.exists() {
        return Err(RepoError::PackageMissing {
            path: package_dir.display().to_string(),
        });
    }
    ensure_directory(&package_dir, "package directory")?;
    let meta_path = package_dir.join("meta.json");
    let meta_bytes = read_limited(&meta_path, MAX_META_BYTES, "package meta").map_err(|error| {
        if matches!(error, RepoError::Corrupt { .. }) && !meta_path.exists() {
            RepoError::package_corrupt(&package_dir, "meta.json is missing")
        } else {
            error
        }
    })?;
    let meta: PackageMeta =
        serde_json::from_slice(&meta_bytes).map_err(|error| RepoError::json(&meta_path, error))?;
    meta.validate(&meta_path)
        .map_err(|error| RepoError::package_corrupt(&package_dir, error.to_string()))?;
    compare_meta_to_entry(&package_dir, &meta, entry)?;

    let manifest_path = package_dir.join("plugin.clevis");
    if !manifest_path.exists() {
        return Err(RepoError::package_corrupt(
            &package_dir,
            "plugin.clevis is missing",
        ));
    }
    let manifest_bytes = read_limited(&manifest_path, MAX_MANIFEST_BYTES, "manifest")
        .map_err(|error| RepoError::package_corrupt(&package_dir, error.to_string()))?;
    if manifest_bytes.len() as u64 != meta.manifest_size {
        return Err(RepoError::LengthMismatch {
            kind: "manifest",
            path: manifest_path.display().to_string(),
            expected: meta.manifest_size,
            actual: manifest_bytes.len() as u64,
        });
    }
    let manifest_sha = sha256_hex_bytes(&manifest_bytes);
    if manifest_sha != entry.manifest_sha256 {
        return Err(RepoError::HashMismatch {
            kind: "manifest",
            path: manifest_path.display().to_string(),
            expected: entry.manifest_sha256.clone(),
            actual: manifest_sha,
        });
    }
    let parsed = RepoManifest::parse_bytes(&manifest_path, &manifest_bytes)?;
    compare_parsed_manifest(&package_dir, &parsed, entry)?;

    validate_artifact_name(&entry.artifact)?;
    let artifact_path = package_dir.join(&entry.artifact);
    if !artifact_path.exists() {
        return Err(RepoError::package_corrupt(
            &package_dir,
            format!("artifact {} is missing", entry.artifact),
        ));
    }
    let artifact_meta = ensure_regular_file(&artifact_path, "artifact")
        .map_err(|error| RepoError::package_corrupt(&package_dir, error.to_string()))?;
    if artifact_meta.len() != meta.artifact_size {
        return Err(RepoError::LengthMismatch {
            kind: "artifact",
            path: artifact_path.display().to_string(),
            expected: meta.artifact_size,
            actual: artifact_meta.len(),
        });
    }
    if artifact_meta.len() == 0 {
        return Err(RepoError::ArtifactEmpty {
            path: artifact_path.display().to_string(),
        });
    }
    if artifact_meta.len() > MAX_ARTIFACT_BYTES {
        return Err(RepoError::ArtifactTooLarge {
            path: artifact_path.display().to_string(),
            size: artifact_meta.len(),
            limit: MAX_ARTIFACT_BYTES,
        });
    }
    let (artifact_sha, artifact_size) = sha256_hex_file(&artifact_path)?;
    if artifact_size != meta.artifact_size {
        return Err(RepoError::LengthMismatch {
            kind: "artifact",
            path: artifact_path.display().to_string(),
            expected: meta.artifact_size,
            actual: artifact_size,
        });
    }
    if artifact_sha != entry.artifact_sha256 {
        return Err(RepoError::HashMismatch {
            kind: "artifact",
            path: artifact_path.display().to_string(),
            expected: entry.artifact_sha256.clone(),
            actual: artifact_sha,
        });
    }
    let sig_path = package_dir.join(format!("{}.sig", entry.artifact));
    let signature_path = match fs::symlink_metadata(&sig_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(RepoError::io(&sig_path, error)),
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(RepoError::package_corrupt(
                    &sig_path,
                    "signature must be a regular file",
                ));
            }
            if meta.len() > MAX_SIGNATURE_BYTES {
                return Err(RepoError::package_corrupt(
                    &sig_path,
                    "signature exceeds size limit",
                ));
            }
            Some(sig_path)
        }
    };
    Ok(VerifiedPackage {
        package_dir,
        manifest_path,
        artifact_path,
        signature_path,
        manifest_size: meta.manifest_size,
        artifact_size: meta.artifact_size,
        meta,
    })
}

fn sorted_requires(values: &[Requirement]) -> Vec<Requirement> {
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| {
        left.service_id
            .cmp(&right.service_id)
            .then(left.api_version.cmp(&right.api_version))
    });
    sorted
}

fn compare_meta_to_entry(
    package_dir: &Path,
    meta: &PackageMeta,
    entry: &Entry,
) -> Result<(), RepoError> {
    let mut mismatches = Vec::new();
    if meta.plugin_id != entry.plugin_id {
        mismatches.push("plugin_id");
    }
    if meta.version != entry.version {
        mismatches.push("version");
    }
    if meta.platform != entry.platform {
        mismatches.push("platform");
    }
    if meta.trust_class != entry.trust_class {
        mismatches.push("trust_class");
    }
    if meta.layer != entry.layer {
        mismatches.push("layer");
    }
    if sorted_requires(&meta.requires) != sorted_requires(&entry.requires) {
        mismatches.push("requires");
    }
    if meta.artifact != entry.artifact {
        mismatches.push("artifact");
    }
    if meta.artifact_sha256 != entry.artifact_sha256 {
        mismatches.push("artifact_sha256");
    }
    if meta.manifest_sha256 != entry.manifest_sha256 {
        mismatches.push("manifest_sha256");
    }
    if meta.interface_hash != entry.interface_hash {
        mismatches.push("interface_hash");
    }
    if meta.state_schema != entry.state_schema {
        mismatches.push("state_schema");
    }
    if meta.api_min != entry.api_min || meta.api_max != entry.api_max {
        mismatches.push("api range");
    }
    if meta.capabilities != entry.capabilities {
        mismatches.push("capabilities");
    }
    if meta.source != entry.source {
        mismatches.push("source");
    }
    if !mismatches.is_empty() {
        return Err(RepoError::package_corrupt(
            package_dir,
            format!(
                "meta.json does not match revision entry fields: {}",
                mismatches.join(", ")
            ),
        ));
    }
    if meta.artifact_size == 0 || meta.artifact_size > MAX_ARTIFACT_BYTES {
        return Err(RepoError::package_corrupt(
            package_dir,
            format!("meta artifact_size {} is out of range", meta.artifact_size),
        ));
    }
    if meta.manifest_size == 0 || meta.manifest_size > MAX_MANIFEST_BYTES {
        return Err(RepoError::package_corrupt(
            package_dir,
            format!("meta manifest_size {} is out of range", meta.manifest_size),
        ));
    }
    Ok(())
}

fn compare_parsed_manifest(
    package_dir: &Path,
    parsed: &RepoManifest,
    entry: &Entry,
) -> Result<(), RepoError> {
    let mut mismatches = Vec::new();
    if parsed.plugin_id() != entry.plugin_id {
        mismatches.push("plugin_id");
    }
    if parsed.version() != entry.version {
        mismatches.push("version");
    }
    if parsed.layer != entry.layer {
        mismatches.push("layer");
    }
    if parsed.requires != sorted_requires(&entry.requires) {
        mismatches.push("requires");
    }
    if parsed.platform != entry.platform {
        mismatches.push("platform");
    }
    if parsed.api_min != entry.api_min || parsed.api_max != entry.api_max {
        mismatches.push("api range");
    }
    if parsed.capabilities != entry.capabilities {
        mismatches.push("capabilities");
    }
    if parsed.interface_hash != entry.interface_hash {
        mismatches.push("interface_hash");
    }
    if parsed.state_schema != entry.state_schema {
        mismatches.push("state_schema");
    }
    if let Some(declared) = &parsed.declared_artifact {
        if declared != &entry.artifact {
            mismatches.push("artifact declaration");
        }
    }
    if !mismatches.is_empty() {
        return Err(RepoError::package_corrupt(
            package_dir,
            format!(
                "plugin.clevis does not match revision entry fields: {}",
                mismatches.join(", ")
            ),
        ));
    }
    validate_layer_rules(
        entry.trust_class,
        entry.layer,
        entry.api_min,
        entry.api_max,
        entry.capabilities,
        &entry.requires,
    )?;
    Ok(())
}

pub fn package_index_on_disk(root: &Path) -> BTreeMap<String, PackageMeta> {
    let mut index = BTreeMap::new();
    let store_root = root.join(".clevis-packages");
    let Ok(plugin_dirs) = fs::read_dir(&store_root) else {
        return index;
    };
    for plugin_entry in plugin_dirs.flatten() {
        let plugin_path = plugin_entry.path();
        if !plugin_path.is_dir() {
            continue;
        }
        let Some(plugin_id) = plugin_entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if plugin_id.starts_with('.') {
            continue;
        }
        let Ok(package_dirs) = fs::read_dir(&plugin_path) else {
            continue;
        };
        for package_entry in package_dirs.flatten() {
            let package_path = package_entry.path();
            if !package_path.is_dir() {
                continue;
            }
            let Some(dir_name) = package_entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if dir_name.starts_with('.') {
                continue;
            }
            let rel = format!(".clevis-packages/{plugin_id}/{dir_name}");
            let meta_path = package_path.join("meta.json");
            if let Ok(bytes) = read_limited(&meta_path, MAX_META_BYTES, "package meta") {
                if let Ok(meta) = serde_json::from_slice::<PackageMeta>(&bytes) {
                    if meta.plugin_id == plugin_id {
                        index.insert(rel, meta);
                    }
                }
            } else {
                // Keep a placeholder entry so callers know the directory exists
                // even if its metadata is corrupt or missing.
                let placeholder = PackageMeta {
                    format_version: PACKAGE_FORMAT_VERSION,
                    plugin_id: plugin_id.clone(),
                    version: String::new(),
                    platform: String::new(),
                    trust_class: TrustClass::Ordinary,
                    layer: Layer::VKernel,
                    requires: Vec::new(),
                    artifact: String::new(),
                    artifact_sha256: String::new(),
                    artifact_size: 0,
                    manifest_sha256: String::new(),
                    manifest_size: 0,
                    interface_hash: String::new(),
                    state_schema: 0,
                    api_min: 0,
                    api_max: 0,
                    capabilities: 0,
                    source: EntrySource::Publish,
                    created_at_ms: 0,
                };
                index.insert(rel, placeholder);
            }
        }
    }
    index
}

pub fn cleanup_empty_plugin_dir(root: &Path, plugin_id: &str) {
    let plugin_dir = root.join(".clevis-packages").join(plugin_id);
    if let Ok(mut entries) = fs::read_dir(&plugin_dir) {
        if entries.next().is_none() {
            let _ = fs::remove_dir(&plugin_dir);
        }
    }
}

pub fn package_dir_age_ms(path: &Path, now_ms: u64) -> u64 {
    let mtime = fs::symlink_metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    now_ms.saturating_sub(mtime)
}

pub fn remove_package_dir(path: &Path) -> Result<(), RepoError> {
    remove_dir_all_if_exists(path)
}
