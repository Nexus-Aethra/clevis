#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;
pub mod installer;
pub mod model;
pub mod native_installer;
pub mod resolve;

use crate::model::*;
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{RpcError, RpcRequest};
use clevis_trust::artifact_hash_hex;
use rpc::imports::common_plugins_repo::Client as RepoClient;
use rpc::provides::common_cicd;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub struct CicdPlugin {
    host: HostContext,
}

export_plugin!(CicdPlugin, "cicd", "0.1.0");

impl Plugin for CicdPlugin {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self { host })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        let service = request.service.as_str();
        if service != common_cicd::PATH {
            return Err(RpcError::new(
                "NOT_FOUND",
                format!("unknown service {service}"),
            ));
        }
        match request.method.as_str() {
            common_cicd::STATUS => self.status(),
            common_cicd::PROFILES => {
                let input = parse_input(&request.payload)?;
                self.profiles(&input)
            }
            common_cicd::PLAN => {
                let input = parse_input(&request.payload)?;
                self.plan(&input)
            }
            common_cicd::BUILD => {
                let input = parse_input(&request.payload)?;
                self.build(&input)
            }
            other => Err(RpcError::new(
                "NOT_FOUND",
                format!("unknown cicd method {other}"),
            )),
        }
    }
}

fn parse_input(payload: &[u8]) -> Result<BuildInput, RpcError> {
    if payload.is_empty() {
        return Ok(BuildInput::default());
    }
    serde_json::from_slice(payload)
        .map_err(|error| RpcError::new("BAD_REQUEST", format!("invalid JSON payload: {error}")))
}

fn encode(value: Value) -> Result<Vec<u8>, RpcError> {
    serde_json::to_vec(&value).map_err(|error| RpcError::new("ENCODE", error.to_string()))
}

struct ResolvedRequest {
    workspace: PathBuf,
    config_path: Option<PathBuf>,
    inventory: RepoInventory,
    plan: BuildPlan,
}

impl CicdPlugin {
    fn repo_list(&self) -> Result<RepoInventory, RpcError> {
        let reply = RepoClient::new(&self.host).list(b"{}".to_vec())?;
        let inventory: RepoInventory = serde_json::from_slice(&reply).map_err(|error| {
            RpcError::new(
                "STATE_CORRUPT",
                format!("plugins-repo list returned invalid JSON: {error}"),
            )
        })?;
        if inventory.repo_root.trim().is_empty() {
            let detail = inventory
                .repo_root_error
                .as_deref()
                .unwrap_or("plugins-repo did not report a repository root");
            return Err(RpcError::new("REPO_UNAVAILABLE", detail.to_string()));
        }
        Ok(inventory)
    }

    fn resolve_request(&self, input: &BuildInput) -> Result<ResolvedRequest, RpcError> {
        let workspace = resolve::resolve_workspace(input)?;
        let needs_config = !matches!(input.artifacts, Some(ArtifactSelector::Specs(_)));
        let (config_path, config) = if needs_config {
            match resolve::resolve_config_path(&workspace, input)? {
                Some(path) => {
                    let config = resolve::read_config_file(&path)?;
                    (Some(path), Some(config))
                }
                None => (None, None),
            }
        } else {
            (None, None)
        };
        let inventory = self.repo_list()?;
        let config_ref = match (&config_path, &config) {
            (Some(path), Some(config)) => Some((path.as_path(), config)),
            _ => None,
        };
        let plan = resolve::resolve_plan(input, &inventory, config_ref)?;
        Ok(ResolvedRequest {
            workspace,
            config_path,
            inventory,
            plan,
        })
    }

    fn status(&self) -> Result<Vec<u8>, RpcError> {
        encode(json!({
            "ok": true,
            "plugin_id": PLUGIN_ID,
            "version": env!("CARGO_PKG_VERSION"),
            "service": common_cicd::PATH,
            "description": rpc::PLUGIN_DESCRIPTION,
            "artifact_kinds": ["plugin_bundle", "installer"],
            "installer_platforms": ["linux", "windows"],
            "installer_formats": ["zip", "tar.gz", "deb", "rpm", "exe"],
            "portable_installer_formats": ["zip", "tar.gz"],
            "native_installer_formats": ["deb", "rpm", "exe"],
            "default_config": "cicd.json",
            "default_out_dir": DEFAULT_OUT_DIR,
            "default_bin_dir": DEFAULT_BIN_DIR,
            "config_format_version": CONFIG_FORMAT_VERSION,
            "methods": ["status", "profiles", "plan", "build"],
            "overwrite_default": false,
        }))
    }

    fn profiles(&self, input: &BuildInput) -> Result<Vec<u8>, RpcError> {
        let workspace = resolve::resolve_workspace(input)?;
        let Some(path) = resolve::resolve_config_path(&workspace, input)? else {
            return encode(json!({
                "ok": true,
                "workspace": workspace.display().to_string(),
                "config_path": Value::Null,
                "config_found": false,
                "profiles": [],
            }));
        };
        let config = resolve::read_config_file(&path)?;
        let profiles = config
            .profiles
            .iter()
            .map(|(name, profile)| {
                let artifacts = profile
                    .artifacts
                    .iter()
                    .map(|spec| {
                        json!({
                            "name": spec.name,
                            "kind": spec.kind.as_str(),
                            "description": spec.description,
                            "version": spec.version.as_deref().unwrap_or(DEFAULT_VERSION),
                            "plugins": spec.plugins,
                            "include_all": spec.include_all.unwrap_or(false),
                            "exclude_plugins": spec.exclude_plugins.clone().unwrap_or_default(),
                            "platform": spec.platform.map(Platform::as_str),
                            "format": spec.format.map(InstallerFormat::as_str),
                        })
                    })
                    .collect::<Vec<_>>();
                json!({
                    "id": name,
                    "description": profile.description,
                    "out_dir": profile.out_dir.as_deref().unwrap_or(DEFAULT_OUT_DIR),
                    "artifacts": artifacts,
                })
            })
            .collect::<Vec<_>>();
        encode(json!({
            "ok": true,
            "workspace": workspace.display().to_string(),
            "config_path": path.display().to_string(),
            "config_found": true,
            "profiles": profiles,
        }))
    }

    fn plan(&self, input: &BuildInput) -> Result<Vec<u8>, RpcError> {
        let resolved = self.resolve_request(input)?;
        encode(serde_json::to_value(&resolved.plan).map_err(encode_error)?)
    }

    fn build(&self, input: &BuildInput) -> Result<Vec<u8>, RpcError> {
        let resolved = self.resolve_request(input)?;
        let out_dir = PathBuf::from(&resolved.plan.out_dir);
        if out_dir.exists() && !out_dir.is_dir() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("out_dir is not a directory: {}", out_dir.display()),
            ));
        }
        for artifact in &resolved.plan.artifacts {
            let out = Path::new(&artifact.out);
            if let Ok(metadata) = fs::symlink_metadata(out) {
                if metadata.is_dir() {
                    return Err(RpcError::new(
                        "BAD_REQUEST",
                        format!("artifact output path is a directory: {}", out.display()),
                    ));
                }
                if !resolved.plan.overwrite {
                    return Err(RpcError::new(
                        "CONFLICT",
                        format!(
                            "artifact output already exists: {} (pass overwrite=true)",
                            out.display()
                        ),
                    ));
                }
            }
        }
        fs::create_dir_all(&out_dir).map_err(|error| {
            RpcError::new("IO", format!("create {}: {error}", out_dir.display()))
        })?;
        let staging = create_staging_dir(&out_dir)?;
        let mut response = self.stage_and_commit(&resolved, &staging)?;
        if let Some(object) = response.as_object_mut() {
            object.insert("ok".into(), json!(true));
        }
        encode(response)
    }

    fn stage_and_commit(
        &self,
        resolved: &ResolvedRequest,
        staging: &Path,
    ) -> Result<Value, RpcError> {
        let repo_root = PathBuf::from(&resolved.inventory.repo_root);
        let staged = match self.stage_artifacts(resolved, &repo_root, staging) {
            Ok(staged) => staged,
            Err(error) => {
                cleanup_staging(staging);
                return Err(error);
            }
        };
        let backup_dir = staging.join("backup");
        if let Err(error) = fs::create_dir_all(&backup_dir) {
            cleanup_staging(staging);
            return Err(RpcError::new(
                "IO",
                format!("create {}: {error}", backup_dir.display()),
            ));
        }
        let mut committed: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
        for (index, item) in staged.iter().enumerate() {
            let backup = if item.final_path.exists() {
                if !resolved.plan.overwrite {
                    let rollback_errors = rollback_committed(&committed);
                    return Err(commit_error(
                        "CONFLICT",
                        format!(
                            "artifact output already exists: {} (pass overwrite=true)",
                            item.final_path.display()
                        ),
                        rollback_errors,
                        staging,
                    ));
                }
                let backup_path = backup_dir.join(format!("{index:02}-backup"));
                if let Err(error) = fs::rename(&item.final_path, &backup_path) {
                    let rollback_errors = rollback_committed(&committed);
                    return Err(commit_error(
                        "IO",
                        format!(
                            "backup existing artifact {}: {error}",
                            item.final_path.display()
                        ),
                        rollback_errors,
                        staging,
                    ));
                }
                Some(backup_path)
            } else {
                None
            };
            if let Err(error) = fs::rename(&item.staged_path, &item.final_path) {
                let mut rollback_errors = Vec::new();
                if let Some(backup_path) = &backup {
                    if let Err(restore_error) = fs::rename(backup_path, &item.final_path) {
                        rollback_errors.push(format!(
                            "restore current artifact {}: {restore_error}",
                            item.final_path.display()
                        ));
                    }
                }
                rollback_errors.extend(rollback_committed(&committed));
                return Err(commit_error(
                    "IO",
                    format!("commit artifact {}: {error}", item.final_path.display()),
                    rollback_errors,
                    staging,
                ));
            }
            committed.push((item.final_path.clone(), backup));
        }

        cleanup_staging(staging);

        let mut artifact_values = Vec::new();
        for (artifact, item) in resolved.plan.artifacts.iter().zip(staged.iter()) {
            let mut value = serde_json::to_value(artifact).map_err(encode_error)?;
            if let Some(object) = value.as_object_mut() {
                object.insert("size_bytes".into(), json!(item.size_bytes));
                object.insert("sha256".into(), json!(item.sha256));
            }
            artifact_values.push(value);
        }
        Ok(json!({
            "ok": true,
            "workspace": resolved.workspace.display().to_string(),
            "out_dir": resolved.plan.out_dir,
            "config_path": resolved.config_path.as_ref().map(|p| p.display().to_string()),
            "profile": resolved.plan.profile,
            "overwrite": resolved.plan.overwrite,
            "artifacts": artifact_values,
        }))
    }

    fn stage_artifacts(
        &self,
        resolved: &ResolvedRequest,
        repo_root: &Path,
        staging: &Path,
    ) -> Result<Vec<StagedArtifact>, RpcError> {
        let mut staged = Vec::new();
        for (index, artifact) in resolved.plan.artifacts.iter().enumerate() {
            let final_path = PathBuf::from(&artifact.out);
            let filename = final_path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| {
                    RpcError::new(
                        "BAD_REQUEST",
                        format!("artifact {} has invalid output path", artifact.name),
                    )
                })?;
            let staged_path = staging.join(format!("{index:02}-{filename}"));
            let result_sha256 = match artifact.kind.as_str() {
                "plugin_bundle" => {
                    let bundle = artifact.bundle.as_ref().ok_or_else(|| {
                        RpcError::new("INTERNAL", "plugin_bundle plan is missing bundle metadata")
                    })?;
                    let plugin_ids = artifact
                        .plugins
                        .iter()
                        .map(|plugin| plugin.plugin_id.clone())
                        .collect::<Vec<_>>();
                    let payload = json!({
                        "plugin_ids": plugin_ids,
                        "out": staged_path.display().to_string(),
                        "name": bundle.bundle_id,
                        "version": bundle.version,
                        "description": bundle.description,
                        "overwrite": false,
                    });
                    RepoClient::new(&self.host)
                        .export_bundle(serde_json::to_vec(&payload).map_err(encode_error)?)?;
                    ensure_staged_file(&staged_path, &artifact.name)?;
                    artifact_hash_hex(&staged_path)
                        .map_err(|error| RpcError::new("IO", format!("hash bundle: {error}")))?
                }
                "installer" => {
                    installer::build_installer_archive(artifact, &repo_root, &staged_path)?;
                    ensure_staged_file(&staged_path, &artifact.name)?;
                    artifact_hash_hex(&staged_path)
                        .map_err(|error| RpcError::new("IO", format!("hash installer: {error}")))?
                }
                other => {
                    return Err(RpcError::new(
                        "INTERNAL",
                        format!("unsupported planned artifact kind {other}"),
                    ))
                }
            };
            let size_bytes = fs::metadata(&staged_path)
                .map_err(|error| {
                    RpcError::new("IO", format!("stat {}: {error}", staged_path.display()))
                })?
                .len();
            staged.push(StagedArtifact {
                final_path,
                staged_path,
                sha256: result_sha256,
                size_bytes,
            });
        }
        Ok(staged)
    }
}

struct StagedArtifact {
    final_path: PathBuf,
    staged_path: PathBuf,
    sha256: String,
    size_bytes: u64,
}

fn cleanup_staging(staging: &Path) {
    let _ = fs::remove_dir_all(staging);
}

fn rollback_committed(committed: &[(PathBuf, Option<PathBuf>)]) -> Vec<String> {
    let mut errors = Vec::new();
    for (final_path, backup) in committed.iter().rev() {
        if let Err(error) = fs::remove_file(final_path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                errors.push(format!("remove {}: {error}", final_path.display()));
            }
        }
        if let Some(backup_path) = backup {
            if let Err(error) = fs::rename(backup_path, final_path) {
                errors.push(format!(
                    "restore {} -> {}: {error}",
                    backup_path.display(),
                    final_path.display()
                ));
            }
        }
    }
    errors
}

fn commit_error(
    code: &str,
    message: String,
    rollback_errors: Vec<String>,
    staging: &Path,
) -> RpcError {
    if rollback_errors.is_empty() {
        cleanup_staging(staging);
        RpcError::new(code, message)
    } else {
        RpcError::new(
            "ROLLBACK_FAILED",
            format!(
                "{message}; rollback failed: {}; backups preserved in {}",
                rollback_errors.join("; "),
                staging.display()
            ),
        )
    }
}

fn ensure_staged_file(path: &Path, artifact_name: &str) -> Result<(), RpcError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        RpcError::new(
            "IO",
            format!("artifact {artifact_name} was not created: {error}"),
        )
    })?;
    if !metadata.file_type().is_file() {
        return Err(RpcError::new(
            "IO",
            format!("artifact {artifact_name} output is not a file"),
        ));
    }
    Ok(())
}

fn create_staging_dir(out_dir: &Path) -> Result<PathBuf, RpcError> {
    let base = format!(".cicd-staging-{}-{}", std::process::id(), nonce());
    for attempt in 0..100u32 {
        let path = out_dir.join(format!("{base}-{attempt}"));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(RpcError::new(
                    "IO",
                    format!("create staging directory {}: {error}", path.display()),
                ))
            }
        }
    }
    Err(RpcError::new(
        "IO",
        "failed to allocate a unique staging directory",
    ))
}

fn nonce() -> u128 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    nanos ^ ((std::process::id() as u128) << 32)
}

fn encode_error(error: serde_json::Error) -> RpcError {
    RpcError::new("ENCODE", error.to_string())
}

#[cfg(test)]
mod resolve_tests;
#[cfg(test)]
mod tests;
