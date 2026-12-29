//! Portable plugin package archives for the runtime plugin repository.
//!
//! A package archive is a ZIP file containing `clevis-package.json` plus either
//! a single plugin (`plugin.clevis` + native artifact + optional signature /
//! artifact metadata) or a bundle (`bundle.clevis` + `plugins/<id>/...`).
//! Import validates archive paths, size limits, platform, hashes and plugin
//! identities before touching the repository. Same id+version with identical
//! bytes is idempotent; differing bytes require an explicit replace policy.

use clevis_manifest::{BundleManifest, Manifest, BUNDLE_MANIFEST_FILE, PLUGIN_MANIFEST_FILE};
use clevis_rpc::RpcError;
use clevis_trust::{artifact_hash_hex, hex_encode, sha256_bytes};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use zip::write::FileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::{
    current_platform, find_single_library, is_safe_component, is_system_mount, is_within,
    relative_path, RepoEntry, MAX_COPY_BYTES, MAX_COPY_FILES, RESERVED_IDS,
};

mod archive;
mod import;
#[cfg(test)]
mod tests;

pub(crate) use archive::extract_and_verify_archive;
pub(crate) use import::{import_directory, import_verified_archive, ImportReport, ImportedPlugin};

const PACKAGE_INDEX_FILE: &str = "clevis-package.json";
const PACKAGE_FORMAT_VERSION: u32 = 1;
const KIND_PLUGIN: &str = "plugin";
const KIND_BUNDLE: &str = "bundle";
const MAX_ARCHIVE_ENTRIES: usize = 1024;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct PackageIndex {
    format_version: u32,
    kind: String,
    platform: String,
    #[serde(default)]
    bundle: Option<BundleRef>,
    plugins: Vec<PackagePlugin>,
    created_at_ms: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct BundleRef {
    id: String,
    version: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct PackagePlugin {
    plugin_id: String,
    version: String,
    mount: String,
    artifact: String,
    artifact_sha256: String,
    manifest_sha256: String,
    interface_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signature_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    artifact_json_sha256: Option<String>,
}

#[derive(Clone)]
struct PluginDescriptor {
    manifest_bytes: Vec<u8>,
    library_path: PathBuf,
    artifact_name: String,
    signature_bytes: Option<Vec<u8>>,
    artifact_json_bytes: Option<Vec<u8>>,
    info: PackagePlugin,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn nonce() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}-{seq}", std::process::id())
}

fn describe_plugin(dir: &Path) -> Result<PluginDescriptor, RpcError> {
    if !dir.is_dir() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("plugin directory does not exist: {}", dir.display()),
        ));
    }
    let manifest_path = dir.join(PLUGIN_MANIFEST_FILE);
    let manifest_bytes = fs::read(&manifest_path).map_err(|error| {
        RpcError::new(
            "BAD_REQUEST",
            format!("read {}: {error}", manifest_path.display()),
        )
    })?;
    let manifest = Manifest::load(&manifest_path).map_err(|error| {
        RpcError::new(
            "BAD_REQUEST",
            format!("load {}: {error}", manifest_path.display()),
        )
    })?;
    let plugin_id = manifest.plugin.id.clone();
    if !is_safe_component(&plugin_id) {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("plugin id {plugin_id} is not a safe package component"),
        ));
    }
    let library = find_single_library(dir)
        .map_err(|error| RpcError::new("BAD_REQUEST", format!("{}: {error}", dir.display())))?;
    let artifact_name = library
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| RpcError::new("BAD_REQUEST", "plugin library has no file name"))?;
    let artifact_sha256 = artifact_hash_hex(&library)
        .map_err(|error| RpcError::new("IO", format!("hash {}: {error}", library.display())))?;
    let manifest_sha256 = hex_encode(&sha256_bytes(&manifest_bytes));
    let signature = dir.join(format!("{artifact_name}.sig"));
    let signature_bytes = if signature.is_file() {
        Some(fs::read(&signature).map_err(|error| {
            RpcError::new(
                "BAD_REQUEST",
                format!("read {}: {error}", signature.display()),
            )
        })?)
    } else {
        None
    };
    let artifact_json = dir.join("artifact.json");
    let artifact_json_bytes = if artifact_json.is_file() {
        Some(fs::read(&artifact_json).map_err(|error| {
            RpcError::new(
                "BAD_REQUEST",
                format!("read {}: {error}", artifact_json.display()),
            )
        })?)
    } else {
        None
    };
    let signature_sha256 = signature_bytes
        .as_ref()
        .map(|bytes| hex_encode(&sha256_bytes(bytes)));
    let artifact_json_sha256 = artifact_json_bytes
        .as_ref()
        .map(|bytes| hex_encode(&sha256_bytes(bytes)));
    let info = PackagePlugin {
        plugin_id,
        version: manifest.plugin.version.clone(),
        mount: manifest.plugin.mount.clone().unwrap_or_default(),
        artifact: artifact_name.clone(),
        artifact_sha256,
        manifest_sha256,
        interface_hash: format!("{:016x}", manifest.interface_hash()),
        signature_sha256,
        artifact_json_sha256,
    };
    Ok(PluginDescriptor {
        manifest_bytes,
        library_path: library,
        artifact_name,
        signature_bytes,
        artifact_json_bytes,
        info,
    })
}

fn package_content_equal(existing_dir: &Path, incoming: &PluginDescriptor) -> bool {
    let Ok(existing) = describe_plugin(existing_dir) else {
        return false;
    };
    if existing.manifest_bytes != incoming.manifest_bytes
        || existing.info != incoming.info
        || existing.artifact_name != incoming.artifact_name
        || existing.library_path.file_name() != incoming.library_path.file_name()
        || !files_equal(&existing.library_path, &incoming.library_path)
    {
        return false;
    }
    if existing.artifact_json_bytes != incoming.artifact_json_bytes
        || existing.signature_bytes != incoming.signature_bytes
    {
        return false;
    }
    true
}

fn files_equal(left: &Path, right: &Path) -> bool {
    let Ok(left_meta) = fs::metadata(left) else {
        return false;
    };
    let Ok(right_meta) = fs::metadata(right) else {
        return false;
    };
    if left_meta.len() != right_meta.len() {
        return false;
    }
    let (Ok(mut left_file), Ok(mut right_file)) = (File::open(left), File::open(right)) else {
        return false;
    };
    let mut left_buf = [0u8; 64 * 1024];
    let mut right_buf = [0u8; 64 * 1024];
    loop {
        let Ok(left_read) = left_file.read(&mut left_buf) else {
            return false;
        };
        let Ok(right_read) = right_file.read(&mut right_buf) else {
            return false;
        };
        if left_read != right_read {
            return false;
        }
        if left_read == 0 {
            return true;
        }
        if left_buf[..left_read] != right_buf[..right_read] {
            return false;
        }
    }
}

fn zip_file_options(mode: u32) -> FileOptions {
    FileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(mode)
}

fn add_zip_bytes(
    zip: &mut ZipWriter<File>,
    name: &str,
    bytes: &[u8],
    mode: u32,
) -> Result<(), RpcError> {
    zip.start_file(name, zip_file_options(mode))
        .map_err(|error| RpcError::new("IO", format!("start zip entry {name}: {error}")))?;
    zip.write_all(bytes)
        .map_err(|error| RpcError::new("IO", format!("write zip entry {name}: {error}")))
}

fn add_zip_path(
    zip: &mut ZipWriter<File>,
    name: &str,
    path: &Path,
    mode: u32,
) -> Result<(), RpcError> {
    let size = fs::metadata(path)
        .map_err(|error| RpcError::new("IO", format!("stat {}: {error}", path.display())))?
        .len();
    if size > MAX_COPY_BYTES {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("file {} exceeds package limit", path.display()),
        ));
    }
    let bytes = fs::read(path)
        .map_err(|error| RpcError::new("IO", format!("read {}: {error}", path.display())))?;
    add_zip_bytes(zip, name, &bytes, mode)
}

fn write_plugin_tree(
    zip: &mut ZipWriter<File>,
    prefix: &str,
    descriptor: &PluginDescriptor,
) -> Result<(), RpcError> {
    add_zip_bytes(
        zip,
        &format!("{prefix}{PLUGIN_MANIFEST_FILE}"),
        &descriptor.manifest_bytes,
        0o644,
    )?;
    add_zip_path(
        zip,
        &format!("{prefix}{}", descriptor.artifact_name),
        &descriptor.library_path,
        0o755,
    )?;
    if let Some(signature) = &descriptor.signature_bytes {
        add_zip_bytes(
            zip,
            &format!("{prefix}{}.sig", descriptor.artifact_name),
            signature,
            0o644,
        )?;
    }
    if let Some(artifact_json) = &descriptor.artifact_json_bytes {
        add_zip_bytes(zip, &format!("{prefix}artifact.json"), artifact_json, 0o644)?;
    }
    Ok(())
}

fn write_archive(
    out: &Path,
    overwrite: bool,
    build: impl FnOnce(&mut ZipWriter<File>) -> Result<(), RpcError>,
) -> Result<(u64, String), RpcError> {
    if out.is_dir() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("export path is a directory: {}", out.display()),
        ));
    }
    if out.exists() && !overwrite {
        return Err(RpcError::new(
            "CONFLICT",
            format!(
                "export path already exists: {} (pass overwrite=true)",
                out.display()
            ),
        ));
    }
    let parent = out
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|error| RpcError::new("IO", format!("create {}: {error}", parent.display())))?;
    let temp = parent.join(format!(".clevis-export-{}.tmp", nonce()));
    let file = File::create(&temp)
        .map_err(|error| RpcError::new("IO", format!("create {}: {error}", temp.display())))?;
    let mut zip = ZipWriter::new(file);
    if let Err(error) = build(&mut zip) {
        drop(zip);
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    let file = match zip.finish() {
        Ok(file) => file,
        Err(error) => {
            let _ = fs::remove_file(&temp);
            return Err(RpcError::new("IO", format!("finish archive: {error}")));
        }
    };
    let _ = file.sync_all();
    drop(file);
    if let Err(error) = fs::rename(&temp, out) {
        let _ = fs::remove_file(&temp);
        return Err(RpcError::new(
            "IO",
            format!("rename archive to {}: {error}", out.display()),
        ));
    }
    let size = fs::metadata(out)
        .map(|meta| meta.len())
        .map_err(|error| RpcError::new("IO", format!("stat {}: {error}", out.display())))?;
    let sha256 = artifact_hash_hex(out)
        .map_err(|error| RpcError::new("IO", format!("hash {}: {error}", out.display())))?;
    Ok((size, sha256))
}

pub(crate) fn export_plugin_archive(
    dir: &Path,
    out: &Path,
    overwrite: bool,
) -> Result<Value, RpcError> {
    let descriptor = describe_plugin(dir)?;
    let index = PackageIndex {
        format_version: PACKAGE_FORMAT_VERSION,
        kind: KIND_PLUGIN.into(),
        platform: current_platform(),
        bundle: None,
        plugins: vec![descriptor.info.clone()],
        created_at_ms: now_ms(),
    };
    let index_bytes = serde_json::to_vec_pretty(&index)
        .map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
    let (size_bytes, sha256) = write_archive(out, overwrite, |zip| {
        add_zip_bytes(zip, PACKAGE_INDEX_FILE, &index_bytes, 0o644)?;
        write_plugin_tree(zip, "", &descriptor)?;
        Ok(())
    })?;
    Ok(json!({
        "ok": true,
        "kind": KIND_PLUGIN,
        "out": out.display().to_string(),
        "size_bytes": size_bytes,
        "sha256": sha256,
        "platform": index.platform,
        "plugin": plugin_json(&descriptor.info),
    }))
}

pub(crate) fn export_bundle_archive(
    plugins: &[(String, PathBuf)],
    out: &Path,
    bundle_id: &str,
    bundle_version: &str,
    description: &str,
    overwrite: bool,
) -> Result<Value, RpcError> {
    if !is_safe_component(bundle_id) {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("bundle id {bundle_id} is not a safe component"),
        ));
    }
    if bundle_version.trim().is_empty() || bundle_version.chars().any(char::is_whitespace) {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "bundle version must be non-empty and contain no whitespace",
        ));
    }
    if description.trim().is_empty() || description.chars().any(char::is_control) {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "bundle description must be non-empty and contain no control characters",
        ));
    }
    if plugins.is_empty() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "export_bundle requires at least one plugin_id",
        ));
    }
    let mut seen_ids = HashSet::new();
    let mut seen_mounts = HashSet::new();
    let mut descriptors = Vec::new();
    for (expected_id, dir) in plugins {
        if !seen_ids.insert(expected_id.clone()) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("duplicate plugin_id in bundle: {expected_id}"),
            ));
        }
        let descriptor = describe_plugin(dir)?;
        if descriptor.info.plugin_id != *expected_id {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!(
                    "plugin directory {} declares id {}, expected {expected_id}",
                    dir.display(),
                    descriptor.info.plugin_id
                ),
            ));
        }
        if !descriptor.info.mount.is_empty() && !seen_mounts.insert(descriptor.info.mount.clone()) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("duplicate mount in bundle: {}", descriptor.info.mount),
            ));
        }
        descriptors.push((dir.clone(), descriptor));
    }
    let listed = descriptors
        .iter()
        .map(|(_, descriptor)| format!("  plugins/{}", descriptor.info.plugin_id))
        .collect::<Vec<_>>()
        .join("\n");
    let bundle_text = format!(
        "bundle {bundle_id} {bundle_version}\ndescription {description}\n\nplugins {{\n{listed}\n}}\n"
    );
    BundleManifest::parse(&bundle_text).map_err(|error| {
        RpcError::new("BAD_REQUEST", format!("invalid bundle metadata: {error}"))
    })?;
    let index = PackageIndex {
        format_version: PACKAGE_FORMAT_VERSION,
        kind: KIND_BUNDLE.into(),
        platform: current_platform(),
        bundle: Some(BundleRef {
            id: bundle_id.to_string(),
            version: bundle_version.to_string(),
        }),
        plugins: descriptors
            .iter()
            .map(|(_, descriptor)| descriptor.info.clone())
            .collect(),
        created_at_ms: now_ms(),
    };
    let index_bytes = serde_json::to_vec_pretty(&index)
        .map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
    let (size_bytes, sha256) = write_archive(out, overwrite, |zip| {
        add_zip_bytes(zip, PACKAGE_INDEX_FILE, &index_bytes, 0o644)?;
        add_zip_bytes(zip, BUNDLE_MANIFEST_FILE, bundle_text.as_bytes(), 0o644)?;
        for (_, descriptor) in &descriptors {
            let prefix = format!("plugins/{}/", descriptor.info.plugin_id);
            write_plugin_tree(zip, &prefix, descriptor)?;
        }
        Ok(())
    })?;
    Ok(json!({
        "ok": true,
        "kind": KIND_BUNDLE,
        "out": out.display().to_string(),
        "size_bytes": size_bytes,
        "sha256": sha256,
        "platform": index.platform,
        "bundle": {"id": bundle_id, "version": bundle_version},
        "plugins": index.plugins.iter().map(plugin_json).collect::<Vec<_>>(),
    }))
}

fn plugin_json(plugin: &PackagePlugin) -> Value {
    json!({
        "plugin_id": plugin.plugin_id,
        "version": plugin.version,
        "mount": plugin.mount,
        "artifact": plugin.artifact,
        "artifact_sha256": plugin.artifact_sha256,
        "manifest_sha256": plugin.manifest_sha256,
        "interface_hash": plugin.interface_hash,
        "signature_sha256": plugin.signature_sha256,
        "artifact_json_sha256": plugin.artifact_json_sha256,
    })
}
