use clevis_core::{inspect_library, PluginSpec};
use clevis_manifest::Manifest;
use clevis_trust::{hex_encode, sha256_bytes};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BuildError {
    #[error("io error: {0}")]
    Io(String),
    #[error("manifest error: {0}")]
    Manifest(String),
    #[error("build failed: {0}")]
    Failed(String),
    #[error("unsupported backend: {0}")]
    UnsupportedBackend(String),
    #[error("artifact error: {0}")]
    Artifact(String),
}

#[derive(Debug, Clone)]
pub struct BuildRequest {
    pub source: String,
    pub out_dir: PathBuf,
    pub backend: Option<String>,
    pub git_rev: Option<String>,
    pub allow_npm_scripts: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactProvenance {
    pub schema: u32,
    pub plugin_id: String,
    pub version: String,
    pub artifact_hash: String,
    pub interface_hash: String,
    pub state_schema: u32,
    pub backend: String,
    pub source_hash: String,
    pub lockfile_hash: String,
    pub toolchain: String,
    pub target_triple: String,
    pub build_command: String,
    #[serde(default)]
    pub git_url: Option<String>,
    #[serde(default)]
    pub git_commit: Option<String>,
    /// Plugin description embedded at build time from the manifest.
    #[serde(default)]
    pub description: String,
    /// Interface descriptions embedded at build time from the manifest.
    #[serde(default)]
    pub interfaces: Vec<ArtifactInterface>,
}

/// Interface metadata baked into a built artifact so integrators can see what
/// a plugin provides and imports without re-reading the manifest.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactInterface {
    pub path: String,
    pub version: u32,
    pub direction: String,
    pub description: String,
}

#[derive(Debug, Clone)]
pub struct BuiltArtifact {
    pub plugin_id: String,
    pub version: String,
    pub artifact_dir: PathBuf,
    pub library_path: PathBuf,
    pub manifest_path: PathBuf,
    pub artifact_hash: String,
    pub interface_hash: u64,
    pub backend: String,
    pub provenance: ArtifactProvenance,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendInfo {
    pub name: String,
    pub available: bool,
    pub description: String,
}

#[derive(Debug, Clone)]
struct GitProvenance {
    url: String,
    commit: String,
}

pub struct BuildContext<'a> {
    source_dir: &'a Path,
    out_dir: &'a Path,
    manifest: &'a Manifest,
    allow_npm_scripts: bool,
}

pub struct RawArtifact {
    library_path: PathBuf,
    backend: &'static str,
    toolchain: String,
    build_command: String,
    source_hash: String,
    lockfile_hash: String,
}

pub trait BuildBackend {
    fn name(&self) -> &'static str;
    fn build(&self, context: &BuildContext<'_>) -> Result<RawArtifact, BuildError>;
}

pub struct CargoBackend;
pub struct NpmBackend;
pub struct LocalBackend;

mod backends;
mod finalize;
mod git;
mod local;
#[cfg(test)]
mod tests;
mod util;

use git::build_git;
use local::build_local;
use util::{command_available, looks_like_git_source};

pub fn list_backends() -> Vec<BackendInfo> {
    vec![
        BackendInfo {
            name: "cargo".into(),
            available: command_available(
                &std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()),
            ),
            description: "Build Rust cdylib packages via cargo build --release".into(),
        },
        BackendInfo {
            name: "npm".into(),
            available: command_available(&std::env::var("NPM").unwrap_or_else(|_| "npm".into())),
            description: "Build Node/native addon packages with scripts disabled during install"
                .into(),
        },
        BackendInfo {
            name: "git".into(),
            available: command_available("git"),
            description: "Clone a fixed commit/tag and delegate to its ecosystem backend".into(),
        },
        BackendInfo {
            name: "local".into(),
            available: true,
            description: "Collect a prebuilt plugin package directory".into(),
        },
    ]
}

pub fn build_plugin(request: &BuildRequest) -> Result<BuiltArtifact, String> {
    let source = request.source.trim();
    if source.is_empty() {
        return Err("build source is empty".into());
    }
    let out_dir = if request.out_dir.is_absolute() {
        request.out_dir.clone()
    } else {
        std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(&request.out_dir)
    };
    fs::create_dir_all(&out_dir).map_err(|e| format!("create {}: {e}", out_dir.display()))?;
    let normalized = BuildRequest {
        source: request.source.clone(),
        out_dir,
        backend: request.backend.clone(),
        git_rev: request.git_rev.clone(),
        allow_npm_scripts: request.allow_npm_scripts,
    };
    let backend_override = normalized
        .backend
        .as_deref()
        .map(|value| value.to_lowercase());
    if let Some(name) = &backend_override {
        if !matches!(name.as_str(), "cargo" | "npm" | "git" | "local") {
            return Err(format!("unsupported backend: {name}"));
        }
    }
    let use_git = backend_override.as_deref() == Some("git")
        || normalized.git_rev.is_some()
        || looks_like_git_source(source);
    if use_git {
        return build_git(source, &normalized, backend_override.as_deref());
    }
    let source_dir = PathBuf::from(source);
    if !source_dir.is_dir() {
        return Err(format!("build source directory not found: {source}"));
    }
    let source_dir = fs::canonicalize(&source_dir)
        .map_err(|e| format!("canonicalize {}: {e}", source_dir.display()))?;
    let manifest = Manifest::load_dir(&source_dir)
        .map_err(|e| format!("load {}: {e}", source_dir.join("plugin.clevis").display()))?;
    build_local(
        &source_dir,
        &normalized.out_dir,
        &manifest,
        backend_override.as_deref(),
        normalized.allow_npm_scripts,
        None,
    )
}
