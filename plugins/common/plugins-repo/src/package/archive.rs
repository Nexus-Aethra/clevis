use super::*;

#[derive(Debug)]
struct TempPackageDir {
    path: PathBuf,
}

impl TempPackageDir {
    fn new() -> Result<Self, RpcError> {
        for _ in 0..8 {
            let path = std::env::temp_dir().join(format!("clevis-plugin-package-{}", nonce()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(RpcError::new(
                        "IO",
                        format!(
                            "create temporary import directory {}: {error}",
                            path.display()
                        ),
                    ));
                }
            }
        }
        Err(RpcError::new(
            "IO",
            "failed to allocate a unique temporary import directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempPackageDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn extract_archive(archive_path: &Path, dest: &Path) -> Result<(), RpcError> {
    let file = File::open(archive_path).map_err(|error| {
        RpcError::new(
            "IO",
            format!("open archive {}: {error}", archive_path.display()),
        )
    })?;
    let mut archive = ZipArchive::new(file).map_err(|error| {
        RpcError::new(
            "BAD_REQUEST",
            format!(
                "invalid plugin package archive {}: {error}",
                archive_path.display()
            ),
        )
    })?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("archive has too many entries ({})", archive.len()),
        ));
    }
    let mut seen_files = HashSet::new();
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|error| {
            RpcError::new(
                "BAD_REQUEST",
                format!("read archive entry {index}: {error}"),
            )
        })?;
        let raw_name = entry.name().to_string();
        if raw_name.contains('\\') || raw_name.contains('\0') || raw_name.contains(':') {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("unsafe archive entry path: {raw_name}"),
            ));
        }
        let Some(enclosed) = entry.enclosed_name().map(Path::to_path_buf) else {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("archive entry escapes destination: {raw_name}"),
            ));
        };
        if enclosed.as_os_str().is_empty() {
            continue;
        }
        if let Some(mode) = entry.unix_mode() {
            if mode & 0o170000 == 0o120000 {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!("archive contains a symlink entry: {raw_name}"),
                ));
            }
        }
        let target = dest.join(&enclosed);
        if entry.is_dir() {
            fs::create_dir_all(&target).map_err(|error| {
                RpcError::new("IO", format!("create {}: {error}", target.display()))
            })?;
            continue;
        }
        if !seen_files.insert(enclosed.clone()) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("archive contains duplicate entry: {raw_name}"),
            ));
        }
        file_count += 1;
        if file_count > MAX_COPY_FILES {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("archive exceeds {MAX_COPY_FILES} files"),
            ));
        }
        let declared = entry.size();
        total_bytes = total_bytes.saturating_add(declared);
        if total_bytes > MAX_COPY_BYTES {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("archive exceeds {MAX_COPY_BYTES} uncompressed bytes"),
            ));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                RpcError::new("IO", format!("create {}: {error}", parent.display()))
            })?;
        }
        let mut output = File::create(&target).map_err(|error| {
            RpcError::new("IO", format!("create {}: {error}", target.display()))
        })?;
        let mut written = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = entry.read(&mut buffer).map_err(|error| {
                RpcError::new(
                    "BAD_REQUEST",
                    format!("read archive entry {raw_name}: {error}"),
                )
            })?;
            if read == 0 {
                break;
            }
            written += read as u64;
            if written > declared || total_bytes.saturating_sub(declared) + written > MAX_COPY_BYTES
            {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!("archive entry {raw_name} exceeds its declared size or limits"),
                ));
            }
            output.write_all(&buffer[..read]).map_err(|error| {
                RpcError::new("IO", format!("write {}: {error}", target.display()))
            })?;
        }
        if written != declared {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("archive entry {raw_name} is truncated"),
            ));
        }
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) enum PackageKind {
    Plugin,
    Bundle,
}

#[derive(Debug)]
pub(crate) struct ExtractedArchive {
    _temp: TempPackageDir,
    path: PathBuf,
    kind: PackageKind,
}

impl ExtractedArchive {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn kind_name(&self) -> &'static str {
        match self.kind {
            PackageKind::Plugin => KIND_PLUGIN,
            PackageKind::Bundle => KIND_BUNDLE,
        }
    }
}

pub(crate) fn extract_and_verify_archive(
    archive_path: &Path,
) -> Result<ExtractedArchive, RpcError> {
    if !archive_path.is_file() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!(
                "plugin package archive not found: {}",
                archive_path.display()
            ),
        ));
    }
    let temp = TempPackageDir::new()?;
    extract_archive(archive_path, temp.path())?;
    let index_path = temp.path().join(PACKAGE_INDEX_FILE);
    let raw = fs::read(&index_path).map_err(|error| {
        RpcError::new(
            "BAD_REQUEST",
            format!("archive is missing {PACKAGE_INDEX_FILE}: {error}"),
        )
    })?;
    let index: PackageIndex = serde_json::from_slice(&raw).map_err(|error| {
        RpcError::new(
            "BAD_REQUEST",
            format!("invalid {PACKAGE_INDEX_FILE}: {error}"),
        )
    })?;
    if index.format_version != PACKAGE_FORMAT_VERSION {
        return Err(RpcError::new(
            "UNSUPPORTED",
            format!(
                "package format_version {} is not supported (expected {PACKAGE_FORMAT_VERSION})",
                index.format_version
            ),
        ));
    }
    if index.platform != "any" && index.platform != current_platform() {
        return Err(RpcError::new(
            "INCOMPATIBLE",
            format!(
                "package is built for {} but this host is {}",
                index.platform,
                current_platform()
            ),
        ));
    }
    if index.plugins.is_empty() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "package index lists no plugins",
        ));
    }
    let kind = match index.kind.as_str() {
        KIND_PLUGIN => {
            verify_single_package(temp.path(), &index)?;
            PackageKind::Plugin
        }
        KIND_BUNDLE => {
            verify_bundle_package(temp.path(), &index)?;
            PackageKind::Bundle
        }
        other => {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("unknown package kind: {other}"),
            ));
        }
    };
    let path = temp.path().to_path_buf();
    Ok(ExtractedArchive {
        _temp: temp,
        path,
        kind,
    })
}

pub(super) fn verify_single_package(dir: &Path, index: &PackageIndex) -> Result<(), RpcError> {
    if index.plugins.len() != 1 {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "plugin package must list exactly one plugin",
        ));
    }
    if !dir.join(PLUGIN_MANIFEST_FILE).is_file() || dir.join(BUNDLE_MANIFEST_FILE).exists() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "plugin package root must contain plugin.clevis and no bundle.clevis",
        ));
    }
    let descriptor = describe_plugin(dir)?;
    let mut allowed = HashSet::from([
        PACKAGE_INDEX_FILE.to_string(),
        PLUGIN_MANIFEST_FILE.to_string(),
        descriptor.artifact_name.clone(),
        format!("{}.sig", descriptor.artifact_name),
        "artifact.json".to_string(),
    ]);
    verify_root_entries(dir, &mut allowed)?;
    ensure_matches_index(&index.plugins[0], &descriptor.info)
}

fn verify_bundle_package(dir: &Path, index: &PackageIndex) -> Result<(), RpcError> {
    let Some(bundle) = &index.bundle else {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "bundle package index is missing bundle metadata",
        ));
    };
    if !dir.join(BUNDLE_MANIFEST_FILE).is_file() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "bundle package is missing bundle.clevis",
        ));
    }
    if dir.join(PLUGIN_MANIFEST_FILE).exists() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "bundle package root must not contain plugin.clevis",
        ));
    }
    let mut allowed = HashSet::from([
        PACKAGE_INDEX_FILE.to_string(),
        BUNDLE_MANIFEST_FILE.to_string(),
        "plugins".to_string(),
    ]);
    verify_root_entries(dir, &mut allowed)?;
    let resolved = clevis_manifest::resolve_bundle(&dir.join(BUNDLE_MANIFEST_FILE))
        .map_err(|error| RpcError::new("BAD_REQUEST", error.to_string()))?;
    if resolved.manifest.bundle.id != bundle.id
        || resolved.manifest.bundle.version != bundle.version
    {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "bundle manifest metadata does not match package index",
        ));
    }
    if resolved.plugins.len() != index.plugins.len() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "bundle manifest plugin count does not match package index",
        ));
    }
    let mut indexed: HashMap<&str, &PackagePlugin> = HashMap::new();
    for plugin in &index.plugins {
        if indexed.insert(plugin.plugin_id.as_str(), plugin).is_some() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("duplicate plugin {} in package index", plugin.plugin_id),
            ));
        }
    }
    let mut matched = HashSet::new();
    for entry in &resolved.plugins {
        let descriptor = describe_plugin(&entry.dir)?;
        let expected_path = format!("plugins/{}", descriptor.info.plugin_id);
        if entry.path != expected_path {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!(
                    "bundle plugin {} must live at {expected_path}, found {}",
                    descriptor.info.plugin_id, entry.path
                ),
            ));
        }
        let Some(expected) = indexed.get(descriptor.info.plugin_id.as_str()) else {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!(
                    "bundle plugin {} is not listed in package index",
                    descriptor.info.plugin_id
                ),
            ));
        };
        ensure_matches_index(expected, &descriptor.info)?;
        matched.insert(descriptor.info.plugin_id);
    }
    if matched.len() != indexed.len() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "package index lists plugins missing from bundle.clevis",
        ));
    }
    verify_plugins_directory(dir, &matched)?;
    Ok(())
}

fn verify_root_entries(dir: &Path, allowed: &HashSet<String>) -> Result<(), RpcError> {
    let entries = fs::read_dir(dir).map_err(|error| {
        RpcError::new(
            "IO",
            format!("read archive root {}: {error}", dir.display()),
        )
    })?;
    for entry in entries {
        let entry =
            entry.map_err(|error| RpcError::new("IO", format!("read archive entry: {error}")))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !allowed.contains(&name) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("unexpected entry in package root: {name}"),
            ));
        }
    }
    Ok(())
}

fn verify_plugins_directory(dir: &Path, expected_ids: &HashSet<String>) -> Result<(), RpcError> {
    let plugins_dir = dir.join("plugins");
    if !plugins_dir.is_dir() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "bundle package is missing plugins directory",
        ));
    }
    let entries = fs::read_dir(&plugins_dir).map_err(|error| {
        RpcError::new(
            "IO",
            format!(
                "read bundle plugins directory {}: {error}",
                plugins_dir.display()
            ),
        )
    })?;
    let mut seen = HashSet::new();
    for entry in entries {
        let entry = entry
            .map_err(|error| RpcError::new("IO", format!("read bundle plugins entry: {error}")))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !expected_ids.contains(&name) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("unexpected directory in bundle plugins: {name}"),
            ));
        }
        if !entry.path().is_dir() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("bundle plugin entry {name} is not a directory"),
            ));
        }
        seen.insert(name);
    }
    if seen != *expected_ids {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "bundle plugins directory does not match listed plugins",
        ));
    }
    Ok(())
}

fn ensure_matches_index(expected: &PackagePlugin, actual: &PackagePlugin) -> Result<(), RpcError> {
    if expected.plugin_id != actual.plugin_id
        || expected.version != actual.version
        || expected.mount != actual.mount
        || expected.artifact != actual.artifact
        || expected.interface_hash != actual.interface_hash
    {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!(
                "package index metadata for {} does not match plugin.clevis",
                actual.plugin_id
            ),
        ));
    }
    if expected.manifest_sha256 != actual.manifest_sha256
        || expected.artifact_sha256 != actual.artifact_sha256
        || expected.signature_sha256 != actual.signature_sha256
        || expected.artifact_json_sha256 != actual.artifact_json_sha256
    {
        return Err(RpcError::new(
            "HASH_MISMATCH",
            format!(
                "package content for {} does not match index hashes",
                actual.plugin_id
            ),
        ));
    }
    Ok(())
}
