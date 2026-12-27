use super::util::*;
use super::*;

pub(super) fn finalize_artifact(
    raw: &RawArtifact,
    manifest: &Manifest,
    source_dir: &Path,
    out_dir: &Path,
    git: Option<&GitProvenance>,
) -> Result<BuiltArtifact, String> {
    let library_name = raw
        .library_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("artifact library has no filename")?
        .to_string();
    let artifact_hash = clevis_trust::artifact_hash_hex(&raw.library_path)
        .map_err(|e| format!("hash artifact: {e}"))?;
    // Validate descriptor against the manifest before publishing.
    let spec = PluginSpec {
        id: manifest.plugin.id.clone(),
        version: manifest.plugin.version.clone(),
        services: manifest.service_paths(),
        logical_services: manifest.service_paths(),
        imports: manifest
            .imports
            .iter()
            .map(|import| import.path.clone())
            .collect(),
        interfaces: Vec::new(),
        declared_mount: manifest.plugin.mount.clone(),
        mount: manifest.plugin.mount.clone(),
        interface_hash: manifest.interface_hash(),
        state_schema: manifest.plugin.state_schema,
        priority: manifest.plugin.priority,
        concurrency: manifest.plugin.concurrency,
        system: manifest.plugin.layer != clevis_manifest::Layer::VKernel
            || manifest
                .plugin
                .mount
                .as_deref()
                .map(|m| m.starts_with("/system"))
                .unwrap_or(false),
        layer: manifest.plugin.layer,
        backend: manifest.plugin.backend.clone(),
        reloadable: true,
        persist_config: true,
        migrate_from_schema: None,
    };
    inspect_library(&raw.library_path, Some(&spec))
        .map_err(|e| format!("artifact validation failed: {e}"))?;
    let short_hash: String = artifact_hash.chars().take(12).collect();
    let package_dir = out_dir
        .join(&manifest.plugin.id)
        .join(format!("{}-{short_hash}", manifest.plugin.version));
    let provenance = ArtifactProvenance {
        schema: 1,
        plugin_id: manifest.plugin.id.clone(),
        version: manifest.plugin.version.clone(),
        artifact_hash: artifact_hash.clone(),
        interface_hash: format!("{:016x}", manifest.interface_hash()),
        state_schema: manifest.plugin.state_schema,
        backend: raw.backend.to_string(),
        source_hash: git
            .map(|item| item.commit.clone())
            .unwrap_or_else(|| raw.source_hash.clone()),
        lockfile_hash: raw.lockfile_hash.clone(),
        toolchain: raw.toolchain.clone(),
        target_triple: clevis_platform::paths::host_target_triple(),
        build_command: raw.build_command.clone(),
        git_url: git.map(|item| item.url.clone()),
        git_commit: git.map(|item| item.commit.clone()),
        description: manifest.plugin.description.clone(),
        interfaces: artifact_interfaces(manifest),
    };
    let manifest_path = package_dir.join("plugin.clevis");
    let library_path = package_dir.join(&library_name);
    if package_dir.exists() {
        let existing = fs::read_to_string(package_dir.join("artifact.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<ArtifactProvenance>(&text).ok());
        if existing
            .as_ref()
            .map(|item| item.artifact_hash == artifact_hash)
            .unwrap_or(false)
        {
            // Descriptions do not change the artifact hash, so a cache hit must
            // still refresh the metadata that was baked into the package.
            let target = package_dir.join("artifact.json");
            let encoded = serde_json::to_vec_pretty(&provenance).map_err(|e| e.to_string())?;
            let stale = fs::read(&target)
                .map(|current| current != encoded)
                .unwrap_or(true);
            if stale {
                fs::write(&target, &encoded).map_err(|e| e.to_string())?;
            }
            // The manifest itself is copied into the package, so refresh it too
            // when only the descriptions changed.
            let stored_manifest = package_dir.join("plugin.clevis");
            let source_manifest =
                fs::read(source_dir.join("plugin.clevis")).map_err(|e| e.to_string())?;
            let stale_manifest = fs::read(&stored_manifest)
                .map(|current| current != source_manifest)
                .unwrap_or(true);
            if stale_manifest {
                fs::write(&stored_manifest, &source_manifest).map_err(|e| e.to_string())?;
            }
            return Ok(BuiltArtifact {
                plugin_id: manifest.plugin.id.clone(),
                version: manifest.plugin.version.clone(),
                artifact_dir: package_dir,
                library_path,
                manifest_path,
                artifact_hash,
                interface_hash: manifest.interface_hash(),
                backend: raw.backend.to_string(),
                provenance,
            });
        }
        return Err(format!(
            "immutable artifact directory already exists with different content: {}",
            package_dir.display()
        ));
    }
    let parent = package_dir.parent().ok_or("artifact path has no parent")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp = parent.join(format!(".tmp-{}-{nonce}", std::process::id()));
    let _ = fs::remove_dir_all(&temp);
    fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
    let publish = (|| -> Result<(), BuildError> {
        fs::copy(source_dir.join("plugin.clevis"), temp.join("plugin.clevis")).map_err(io_err)?;
        fs::copy(&raw.library_path, temp.join(&library_name)).map_err(io_err)?;
        for sig in signature_sources(&raw.library_path) {
            if sig.is_file() {
                fs::copy(&sig, temp.join(format!("{library_name}.sig"))).map_err(io_err)?;
                break;
            }
        }
        let provenance_json = serde_json::to_vec_pretty(&provenance)
            .map_err(|e| BuildError::Artifact(e.to_string()))?;
        fs::write(temp.join("artifact.json"), provenance_json).map_err(io_err)?;
        fs::rename(&temp, &package_dir).map_err(io_err)?;
        Ok(())
    })();
    if let Err(error) = publish {
        let _ = fs::remove_dir_all(&temp);
        return Err(error.to_string());
    }
    Ok(BuiltArtifact {
        plugin_id: manifest.plugin.id.clone(),
        version: manifest.plugin.version.clone(),
        artifact_dir: package_dir,
        library_path,
        manifest_path,
        artifact_hash,
        interface_hash: manifest.interface_hash(),
        backend: raw.backend.to_string(),
        provenance,
    })
}

pub(super) fn signature_sources(library: &Path) -> Vec<PathBuf> {
    let mut paths = vec![clevis_trust::signature_path(library)];
    if let Ok(canonical) = fs::canonicalize(library) {
        let canonical = clevis_platform::fs::strip_verbatim_prefix(&canonical);
        let candidate = clevis_trust::signature_path(&canonical);
        if !paths.contains(&candidate) {
            paths.push(candidate);
        }
    }
    paths
}

pub(super) fn artifact_interfaces(manifest: &Manifest) -> Vec<ArtifactInterface> {
    let mut interfaces = Vec::new();
    for provide in &manifest.provides {
        interfaces.push(ArtifactInterface {
            path: provide.path.clone(),
            version: provide.version,
            direction: "provide".into(),
            description: provide.description.clone(),
        });
    }
    for import in &manifest.imports {
        interfaces.push(ArtifactInterface {
            path: import.path.clone(),
            version: import.version,
            direction: "import".into(),
            description: import.description.clone(),
        });
    }
    interfaces
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifact_interfaces_embed_import_and_provide_descriptions() {
        let manifest = Manifest::parse(
            "plugin demo 1.0.0\ndescription Demo plugin\n\nimport /up 1 {\n  description Upstream ping\n  ping\n}\n\nprovide /demo 1 {\n  description Demo interface\n  rpc call(bytes) -> bytes\n}\n",
        )
        .unwrap();
        let interfaces = artifact_interfaces(&manifest);
        assert_eq!(interfaces.len(), 2);
        assert_eq!(interfaces[0].path, "/demo");
        assert_eq!(interfaces[0].direction, "provide");
        assert_eq!(interfaces[0].description, "Demo interface");
        assert_eq!(interfaces[1].path, "/up");
        assert_eq!(interfaces[1].direction, "import");
        assert_eq!(interfaces[1].description, "Upstream ping");
    }
}
