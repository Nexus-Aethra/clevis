use super::*;

#[derive(Clone)]
struct IncomingPlugin {
    source_dir: PathBuf,
    descriptor: PluginDescriptor,
}

impl IncomingPlugin {
    fn id(&self) -> &str {
        &self.descriptor.info.plugin_id
    }

    fn version(&self) -> &str {
        &self.descriptor.info.version
    }

    fn mount(&self) -> &str {
        &self.descriptor.info.mount
    }

    fn artifact_sha256(&self) -> &str {
        &self.descriptor.info.artifact_sha256
    }
}

#[derive(Debug)]
pub(crate) struct ImportedPlugin {
    pub(crate) plugin_id: String,
    pub(crate) version: String,
    pub(crate) mount: String,
    pub(crate) dest_rel: String,
    pub(crate) dest: String,
    pub(crate) artifact_sha256: String,
    pub(crate) overwritten: bool,
    pub(crate) replaced: bool,
    pub(crate) unchanged: bool,
    pub(crate) trust_class: String,
}

#[derive(Debug)]
pub(crate) struct ImportReport {
    pub(crate) kind: &'static str,
    pub(crate) bundle_id: Option<String>,
    pub(crate) bundle_version: Option<String>,
    pub(crate) plugins: Vec<ImportedPlugin>,
}

pub(crate) fn import_directory(
    source: &Path,
    root: &Path,
    replace: bool,
    inventory: &[RepoEntry],
    metadata: &mut dyn FnMut(&[ImportedPlugin]) -> Result<(), RpcError>,
) -> Result<ImportReport, RpcError> {
    if !source.is_dir() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("import requires a plugin directory: {}", source.display()),
        ));
    }
    let has_plugin = source.join(PLUGIN_MANIFEST_FILE).is_file();
    let has_bundle = source.join(BUNDLE_MANIFEST_FILE).is_file();
    match (has_plugin, has_bundle) {
        (true, true) => Err(RpcError::new(
            "BAD_REQUEST",
            format!(
                "{} contains both {PLUGIN_MANIFEST_FILE} and {BUNDLE_MANIFEST_FILE}; refusing ambiguous package",
                source.display()
            ),
        )),
        (false, true) => import_bundle_directory(source, root, replace, inventory, metadata),
        (true, false) => import_single_directory(source, root, replace, inventory, metadata),
        (false, false) => Err(RpcError::new(
            "BAD_REQUEST",
            format!(
                "{} contains neither {PLUGIN_MANIFEST_FILE} nor {BUNDLE_MANIFEST_FILE}",
                source.display()
            ),
        )),
    }
}

pub(crate) fn import_verified_archive(
    source: &Path,
    kind: &str,
    root: &Path,
    replace: bool,
    inventory: &[RepoEntry],
    metadata: &mut dyn FnMut(&[ImportedPlugin]) -> Result<(), RpcError>,
) -> Result<ImportReport, RpcError> {
    match kind {
        KIND_PLUGIN => import_single_directory(source, root, replace, inventory, metadata),
        KIND_BUNDLE => import_bundle_directory(source, root, replace, inventory, metadata),
        other => Err(RpcError::new(
            "BAD_REQUEST",
            format!("unknown package kind: {other}"),
        )),
    }
}

fn import_single_directory(
    source: &Path,
    root: &Path,
    replace: bool,
    inventory: &[RepoEntry],
    metadata: &mut dyn FnMut(&[ImportedPlugin]) -> Result<(), RpcError>,
) -> Result<ImportReport, RpcError> {
    if !source.join(PLUGIN_MANIFEST_FILE).is_file() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{} is missing {PLUGIN_MANIFEST_FILE}", source.display()),
        ));
    }
    let descriptor = describe_plugin(source)?;
    let incoming = IncomingPlugin {
        source_dir: source.to_path_buf(),
        descriptor,
    };
    let plugins = import_batch(vec![incoming], root, replace, inventory, metadata)?;
    Ok(ImportReport {
        kind: KIND_PLUGIN,
        bundle_id: None,
        bundle_version: None,
        plugins,
    })
}

fn import_bundle_directory(
    source: &Path,
    root: &Path,
    replace: bool,
    inventory: &[RepoEntry],
    metadata: &mut dyn FnMut(&[ImportedPlugin]) -> Result<(), RpcError>,
) -> Result<ImportReport, RpcError> {
    let bundle_path = source.join(BUNDLE_MANIFEST_FILE);
    let resolved = clevis_manifest::resolve_bundle(&bundle_path)
        .map_err(|error| RpcError::new("BAD_REQUEST", error.to_string()))?;
    let mut incoming = Vec::new();
    for plugin in &resolved.plugins {
        let descriptor = describe_plugin(&plugin.dir)?;
        incoming.push(IncomingPlugin {
            source_dir: plugin.dir.clone(),
            descriptor,
        });
    }
    let plugins = import_batch(incoming, root, replace, inventory, metadata)?;
    Ok(ImportReport {
        kind: KIND_BUNDLE,
        bundle_id: Some(resolved.manifest.bundle.id),
        bundle_version: Some(resolved.manifest.bundle.version),
        plugins,
    })
}

enum ImportPlan {
    Unchanged(ImportedPlugin),
    Write {
        incoming: IncomingPlugin,
        dest: PathBuf,
        dest_rel: String,
        overwritten: bool,
    },
}

fn import_batch(
    incoming: Vec<IncomingPlugin>,
    root: &Path,
    replace: bool,
    inventory: &[RepoEntry],
    metadata: &mut dyn FnMut(&[ImportedPlugin]) -> Result<(), RpcError>,
) -> Result<Vec<ImportedPlugin>, RpcError> {
    if incoming.is_empty() {
        return Err(RpcError::new("BAD_REQUEST", "import contains no plugins"));
    }
    let mut seen_ids = HashSet::new();
    let mut seen_mounts = HashSet::new();
    for item in &incoming {
        let id = item.id();
        if !is_safe_component(id) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("plugin id {id} is not a safe directory name"),
            ));
        }
        if RESERVED_IDS.contains(&id) {
            return Err(RpcError::new(
                "FORBIDDEN",
                format!("plugin id {id} is reserved"),
            ));
        }
        if is_system_mount(item.mount()) {
            return Err(RpcError::new(
                "FORBIDDEN",
                format!(
                    "plugin {id} declares mount {}; /system and /common plugins cannot be imported",
                    item.mount()
                ),
            ));
        }
        if !seen_ids.insert(id.to_string()) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("duplicate plugin id in import: {id}"),
            ));
        }
        if !item.mount().is_empty() && !seen_mounts.insert(item.mount().to_string()) {
            return Err(RpcError::new(
                "CONFLICT",
                format!("duplicate mount {} in import", item.mount()),
            ));
        }
    }

    let mut existing_by_id: HashMap<&str, Vec<&RepoEntry>> = HashMap::new();
    for entry in inventory {
        existing_by_id
            .entry(entry.plugin_id.as_str())
            .or_default()
            .push(entry);
    }

    let mut plans = Vec::new();
    for item in incoming {
        let existing_entries = existing_by_id
            .get(item.id())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if existing_entries.len() > 1 {
            return Err(RpcError::new(
                "CONFLICT",
                format!(
                    "plugin {} appears multiple times in the repository",
                    item.id()
                ),
            ));
        }
        if let Some(existing) = existing_entries.first() {
            if existing.trust_class == "system" {
                return Err(RpcError::new(
                    "FORBIDDEN",
                    format!("system plugin {} cannot be replaced by import", item.id()),
                ));
            }
            let existing_dir = root.join(&existing.rel_path);
            if existing.rel_path.is_empty()
                || !is_within(root, &existing_dir)
                || !existing_dir.is_dir()
            {
                return Err(RpcError::new(
                    "STATE_CORRUPT",
                    format!(
                        "existing plugin {} path is invalid: {}",
                        item.id(),
                        existing.rel_path
                    ),
                ));
            }
            let same_version = existing.version == item.version();
            let identical = same_version && package_content_equal(&existing_dir, &item.descriptor);
            if identical {
                plans.push(ImportPlan::Unchanged(imported_from_existing(
                    existing,
                    &existing_dir,
                )));
                continue;
            }
            if !replace {
                let detail = if same_version {
                    format!(
                        "plugin {} {} already exists with different bytes at {}",
                        item.id(),
                        item.version(),
                        existing.rel_path
                    )
                } else {
                    format!(
                        "plugin {} version {} already exists at {} (incoming {})",
                        item.id(),
                        existing.version,
                        existing.rel_path,
                        item.version()
                    )
                };
                return Err(RpcError::new(
                    "CONFLICT",
                    format!(
                        "{detail}; import policy is reject (use overwrite=true or policy=replace)"
                    ),
                ));
            }
            if !item.mount().is_empty() {
                if let Some(owner) = inventory.iter().find(|entry| {
                    entry.plugin_id != item.id()
                        && !entry.mount.is_empty()
                        && entry.mount == item.mount()
                }) {
                    return Err(RpcError::new(
                        "CONFLICT",
                        format!(
                            "mount {} is already owned by {}",
                            item.mount(),
                            owner.plugin_id
                        ),
                    ));
                }
            }
            plans.push(ImportPlan::Write {
                dest: existing_dir,
                dest_rel: existing.rel_path.clone(),
                overwritten: true,
                incoming: item,
            });
        } else {
            if !item.mount().is_empty() {
                if let Some(owner) = inventory
                    .iter()
                    .find(|entry| !entry.mount.is_empty() && entry.mount == item.mount())
                {
                    return Err(RpcError::new(
                        "CONFLICT",
                        format!(
                            "mount {} is already owned by {}",
                            item.mount(),
                            owner.plugin_id
                        ),
                    ));
                }
            }
            let dest = root.join("external").join(item.id());
            if dest.exists() {
                return Err(RpcError::new(
                    "CONFLICT",
                    format!(
                        "destination {} already exists but plugin {} is not in inventory",
                        dest.display(),
                        item.id()
                    ),
                ));
            }
            plans.push(ImportPlan::Write {
                dest_rel: relative_path(root, &dest),
                dest,
                overwritten: false,
                incoming: item,
            });
        }
    }

    let nonce = nonce();
    let mut staged: Vec<(usize, PathBuf)> = Vec::new();
    for (index, plan) in plans.iter().enumerate() {
        let ImportPlan::Write { incoming, dest, .. } = plan else {
            continue;
        };
        let parent = dest.parent().ok_or_else(|| {
            RpcError::new(
                "BAD_REQUEST",
                format!("invalid destination {}", dest.display()),
            )
        })?;
        fs::create_dir_all(parent).map_err(|error| {
            cleanup_temps(&staged);
            RpcError::new("IO", format!("create {}: {error}", parent.display()))
        })?;
        let temp = parent.join(format!(".clevis-import-{nonce}-{index}"));
        if temp.exists() {
            cleanup_temps(&staged);
            return Err(RpcError::new(
                "CONFLICT",
                format!("staging path already exists: {}", temp.display()),
            ));
        }
        if let Err(error) = materialize_plugin(incoming, &temp) {
            let _ = fs::remove_dir_all(&temp);
            cleanup_temps(&staged);
            return Err(error);
        }
        staged.push((index, temp));
    }

    let mut committed: Vec<Committed> = Vec::new();
    for (position, (plan_index, temp)) in staged.iter().enumerate() {
        let ImportPlan::Write { dest, .. } = &plans[*plan_index] else {
            continue;
        };
        let parent = dest.parent().ok_or_else(|| {
            RpcError::new(
                "BAD_REQUEST",
                format!("invalid destination {}", dest.display()),
            )
        })?;
        let backup = if dest.exists() {
            let backup = parent.join(format!(".clevis-backup-{nonce}-{plan_index}"));
            if let Err(error) = fs::rename(dest, &backup) {
                let _ = rollback_committed(&committed);
                cleanup_temps(&staged[position..]);
                return Err(RpcError::new(
                    "IO",
                    format!("backup {}: {error}", dest.display()),
                ));
            }
            Some(backup)
        } else {
            None
        };
        if let Err(error) = fs::rename(temp, dest) {
            if let Some(backup) = backup {
                let _ = fs::rename(&backup, dest);
            }
            let _ = rollback_committed(&committed);
            cleanup_temps(&staged[position..]);
            return Err(RpcError::new(
                "IO",
                format!("commit {}: {error}", dest.display()),
            ));
        }
        committed.push(Committed {
            dest: dest.clone(),
            backup,
        });
    }
    let mut imported = Vec::new();
    for plan in plans {
        match plan {
            ImportPlan::Unchanged(plugin) => imported.push(plugin),
            ImportPlan::Write {
                incoming,
                dest,
                dest_rel,
                overwritten,
            } => imported.push(ImportedPlugin {
                plugin_id: incoming.id().to_string(),
                version: incoming.version().to_string(),
                mount: incoming.mount().to_string(),
                dest_rel,
                dest: dest.display().to_string(),
                artifact_sha256: incoming.artifact_sha256().to_string(),
                overwritten,
                replaced: overwritten,
                unchanged: false,
                trust_class: "ordinary".into(),
            }),
        }
    }
    if let Err(error) = metadata(&imported) {
        return match rollback_committed(&committed) {
            Ok(()) => Err(error),
            Err(rollback_error) => Err(RpcError::new(
                "ROLLBACK_FAILED",
                format!("metadata write failed: {error}; file rollback failed: {rollback_error}"),
            )),
        };
    }
    for item in &committed {
        if let Some(backup) = &item.backup {
            let _ = fs::remove_dir_all(backup);
        }
    }
    Ok(imported)
}

fn imported_from_existing(existing: &RepoEntry, existing_dir: &Path) -> ImportedPlugin {
    ImportedPlugin {
        plugin_id: existing.plugin_id.clone(),
        version: existing.version.clone(),
        mount: existing.mount.clone(),
        dest_rel: existing.rel_path.clone(),
        dest: existing_dir.display().to_string(),
        artifact_sha256: existing.artifact_sha256.clone(),
        overwritten: false,
        replaced: false,
        unchanged: true,
        trust_class: existing.trust_class.clone(),
    }
}

fn materialize_plugin(incoming: &IncomingPlugin, dest: &Path) -> Result<(), RpcError> {
    fs::create_dir(dest)
        .map_err(|error| RpcError::new("IO", format!("create {}: {error}", dest.display())))?;
    let descriptor = &incoming.descriptor;
    fs::write(dest.join(PLUGIN_MANIFEST_FILE), &descriptor.manifest_bytes)
        .map_err(|error| RpcError::new("IO", format!("write plugin.clevis: {error}")))?;
    let dest_lib = dest.join(&descriptor.artifact_name);
    fs::copy(&descriptor.library_path, &dest_lib).map_err(|error| {
        RpcError::new(
            "IO",
            format!(
                "copy library {} to {}: {error}",
                incoming.source_dir.display(),
                dest_lib.display()
            ),
        )
    })?;
    let copied_hash = artifact_hash_hex(&dest_lib)
        .map_err(|error| RpcError::new("IO", format!("hash imported artifact: {error}")))?;
    if copied_hash != incoming.artifact_sha256() {
        return Err(RpcError::new(
            "HASH_MISMATCH",
            format!(
                "imported artifact hash {copied_hash} does not match source {}",
                incoming.artifact_sha256()
            ),
        ));
    }
    if let Some(signature) = &descriptor.signature_bytes {
        let target = dest.join(format!("{}.sig", descriptor.artifact_name));
        fs::write(&target, signature)
            .map_err(|error| RpcError::new("IO", format!("write signature: {error}")))?;
    }
    if let Some(artifact_json) = &descriptor.artifact_json_bytes {
        fs::write(dest.join("artifact.json"), artifact_json)
            .map_err(|error| RpcError::new("IO", format!("write artifact.json: {error}")))?;
    }
    Ok(())
}

fn cleanup_temps(staged: &[(usize, PathBuf)]) {
    for (_, temp) in staged {
        let _ = fs::remove_dir_all(temp);
    }
}

struct Committed {
    dest: PathBuf,
    backup: Option<PathBuf>,
}

fn rollback_committed(committed: &[Committed]) -> Result<(), String> {
    let mut errors = Vec::new();
    for item in committed.iter().rev() {
        if item.dest.exists() {
            if let Err(error) = fs::remove_dir_all(&item.dest) {
                errors.push(format!("remove {}: {error}", item.dest.display()));
            }
        }
        if let Some(backup) = &item.backup {
            if let Err(error) = fs::rename(backup, &item.dest) {
                errors.push(format!(
                    "restore {} -> {}: {error}",
                    backup.display(),
                    item.dest.display()
                ));
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}
