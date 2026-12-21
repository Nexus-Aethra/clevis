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

impl BuildBackend for CargoBackend {
    fn name(&self) -> &'static str {
        "cargo"
    }

    fn build(&self, context: &BuildContext<'_>) -> Result<RawArtifact, BuildError> {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let target_dir = context.out_dir.join(".build-cache").join("target");
        fs::create_dir_all(&target_dir).map_err(io_err)?;
        let manifest_path = context.source_dir.join("Cargo.toml");
        let args = vec![
            "build".to_string(),
            "--release".to_string(),
            "--manifest-path".to_string(),
            manifest_path.to_string_lossy().into_owned(),
        ];
        let output = run_clean(
            &cargo,
            &args,
            context.source_dir,
            &[(
                "CARGO_TARGET_DIR",
                target_dir.to_string_lossy().into_owned(),
            )],
        )?;
        if !output.status.success() {
            return Err(BuildError::Failed(format!(
                "cargo build failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let package_name = parse_cargo_package_name(context.source_dir).ok_or_else(|| {
            BuildError::Artifact("cannot read [package] name from Cargo.toml".into())
        })?;
        let expected = format!("lib{}.so", package_name.replace('-', "_"));
        let release = target_dir.join("release");
        let mut library = release.join(&expected);
        if !library.is_file() {
            if let Some(hint) = &context.manifest.plugin.artifact {
                let hinted = context.source_dir.join(hint);
                if hinted.is_file() {
                    library = hinted;
                } else if let Some(name) = Path::new(hint).file_name() {
                    let candidate = release.join(name);
                    if candidate.is_file() {
                        library = candidate;
                    }
                }
            }
        }
        if !library.is_file() {
            if let Ok(entries) = fs::read_dir(&release) {
                let candidates: Vec<PathBuf> = entries
                    .filter_map(|entry| entry.ok().map(|item| item.path()))
                    .filter(|path| {
                        path.is_file()
                            && path.extension().and_then(|ext| ext.to_str()) == Some("so")
                            && path
                                .file_name()
                                .and_then(|name| name.to_str())
                                .map(|name| name.starts_with("lib"))
                                .unwrap_or(false)
                    })
                    .collect();
                if candidates.len() == 1 {
                    library = candidates[0].clone();
                }
            }
        }
        if !library.is_file() {
            return Err(BuildError::Artifact(format!(
                "cargo artifact not found under {}",
                release.display()
            )));
        }
        let version = tool_version(&cargo, &["--version"], context.source_dir);
        Ok(RawArtifact {
            library_path: library,
            backend: "cargo",
            toolchain: version,
            build_command: format!("{cargo} {}", args.join(" ")),
            source_hash: source_tree_hash(context.source_dir),
            lockfile_hash: find_lockfile_hash(context.source_dir, &["Cargo.lock"]),
        })
    }
}

impl BuildBackend for NpmBackend {
    fn name(&self) -> &'static str {
        "npm"
    }

    fn build(&self, context: &BuildContext<'_>) -> Result<RawArtifact, BuildError> {
        let npm = std::env::var("NPM").unwrap_or_else(|_| "npm".into());
        let cache = context.out_dir.join(".build-cache").join("npm");
        fs::create_dir_all(&cache).map_err(io_err)?;
        let mut install_args = vec![
            "install".to_string(),
            "--no-audit".to_string(),
            "--no-fund".to_string(),
        ];
        if !context.allow_npm_scripts {
            install_args.push("--ignore-scripts".into());
        }
        let install = run_clean(
            &npm,
            &install_args,
            context.source_dir,
            &[("npm_config_cache", cache.to_string_lossy().into_owned())],
        )?;
        if !install.status.success() {
            return Err(BuildError::Failed(format!(
                "npm install failed: {}",
                String::from_utf8_lossy(&install.stderr).trim()
            )));
        }
        let build_args = vec![
            "run".to_string(),
            "build".to_string(),
            "--if-present".to_string(),
        ];
        let build = run_clean(
            &npm,
            &build_args,
            context.source_dir,
            &[("npm_config_cache", cache.to_string_lossy().into_owned())],
        )?;
        if !build.status.success() {
            return Err(BuildError::Failed(format!(
                "npm run build failed: {}",
                String::from_utf8_lossy(&build.stderr).trim()
            )));
        }
        let package_json = fs::read(context.source_dir.join("package.json"))
            .map_err(|e| BuildError::Artifact(format!("read package.json: {e}")))?;
        let value: serde_json::Value = serde_json::from_slice(&package_json)
            .map_err(|e| BuildError::Artifact(format!("parse package.json: {e}")))?;
        let mut hints: Vec<String> = Vec::new();
        if let Some(hint) = &context.manifest.plugin.artifact {
            hints.push(hint.clone());
        }
        if let Some(hint) = value
            .get("clevis")
            .and_then(|clevis| clevis.get("artifact"))
            .and_then(|item| item.as_str())
        {
            hints.push(hint.to_string());
        }
        let mut library = None;
        for hint in &hints {
            let candidate = context.source_dir.join(hint);
            if candidate.is_file() {
                library = Some(candidate);
                break;
            }
        }
        if library.is_none() {
            for dir in ["dist", "."] {
                let directory = context.source_dir.join(dir);
                if let Ok(entries) = fs::read_dir(&directory) {
                    let mut candidates: Vec<PathBuf> = entries
                        .filter_map(|entry| entry.ok().map(|item| item.path()))
                        .filter(|path| {
                            path.is_file()
                                && matches!(
                                    path.extension().and_then(|ext| ext.to_str()),
                                    Some("so") | Some("node")
                                )
                        })
                        .collect();
                    candidates.sort();
                    if candidates.len() == 1 {
                        library = candidates.into_iter().next();
                        break;
                    }
                }
            }
        }
        let library = library.ok_or_else(|| {
            BuildError::Artifact(
                "npm artifact not found; set manifest artifact or package.json clevis.artifact"
                    .into(),
            )
        })?;
        let version = tool_version(&npm, &["--version"], context.source_dir);
        Ok(RawArtifact {
            library_path: library,
            backend: "npm",
            toolchain: version,
            build_command: format!(
                "{npm} {} && {npm} {}",
                install_args.join(" "),
                build_args.join(" ")
            ),
            source_hash: source_tree_hash(context.source_dir),
            lockfile_hash: find_lockfile_hash(
                context.source_dir,
                &["package-lock.json", "pnpm-lock.yaml", "yarn.lock"],
            ),
        })
    }
}

impl BuildBackend for LocalBackend {
    fn name(&self) -> &'static str {
        "local"
    }

    fn build(&self, context: &BuildContext<'_>) -> Result<RawArtifact, BuildError> {
        let mut library = None;
        if let Some(hint) = &context.manifest.plugin.artifact {
            let candidate = context.source_dir.join(hint);
            if candidate.is_file() {
                library = Some(candidate);
            }
        }
        if library.is_none() {
            if let Ok(entries) = fs::read_dir(context.source_dir) {
                let mut candidates: Vec<PathBuf> = entries
                    .filter_map(|entry| entry.ok().map(|item| item.path()))
                    .filter(|path| {
                        path.is_file()
                            && path.extension().and_then(|ext| ext.to_str()) == Some("so")
                    })
                    .collect();
                candidates.sort();
                if candidates.len() == 1 {
                    library = candidates.into_iter().next();
                }
            }
        }
        let library = library.ok_or_else(|| {
            BuildError::Artifact(format!(
                "local artifact not found in {}",
                context.source_dir.display()
            ))
        })?;
        Ok(RawArtifact {
            library_path: library,
            backend: "local",
            toolchain: "local".into(),
            build_command: "local package collection".into(),
            source_hash: source_tree_hash(context.source_dir),
            lockfile_hash: find_lockfile_hash(
                context.source_dir,
                &["Cargo.lock", "package-lock.json"],
            ),
        })
    }
}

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

fn build_git(
    source: &str,
    request: &BuildRequest,
    backend_override: Option<&str>,
) -> Result<BuiltArtifact, String> {
    if backend_override == Some("git") {
        // Explicit git is handled here; nested backend choice comes from manifest.
    }
    fs::create_dir_all(&request.out_dir).map_err(|e| e.to_string())?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let work = request
        .out_dir
        .join(format!(".git-work-{}-{nonce}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    let clone = run_clean(
        "git",
        &[
            "clone".to_string(),
            "--no-checkout".to_string(),
            source.to_string(),
            work.to_string_lossy().into_owned(),
        ],
        &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        &[("GIT_TERMINAL_PROMPT", "0".into())],
    )
    .map_err(|e| format!("git clone {source}: {e}"))?;
    if !clone.status.success() {
        let _ = fs::remove_dir_all(&work);
        return Err(format!(
            "git clone {source} failed: {}",
            String::from_utf8_lossy(&clone.stderr).trim()
        ));
    }
    let rev = request.git_rev.clone().unwrap_or_else(|| "HEAD".into());
    let checkout = run_clean(
        "git",
        &[
            "-C".to_string(),
            work.to_string_lossy().into_owned(),
            "checkout".to_string(),
            "--detach".to_string(),
            rev.clone(),
        ],
        &work,
        &[("GIT_TERMINAL_PROMPT", "0".into())],
    );
    let checkout = match checkout {
        Ok(output) if output.status.success() => output,
        Ok(output) => {
            let _ = fs::remove_dir_all(&work);
            return Err(format!(
                "git checkout {rev} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Err(error) => {
            let _ = fs::remove_dir_all(&work);
            return Err(format!("git checkout {rev}: {error}"));
        }
    };
    let _ = checkout;
    let commit = tool_version(
        "git",
        &["-C", &work.to_string_lossy(), "rev-parse", "HEAD"],
        &work,
    );
    let manifest = match Manifest::load_dir(&work) {
        Ok(manifest) => manifest,
        Err(error) => {
            let _ = fs::remove_dir_all(&work);
            return Err(format!("load cloned manifest: {error}"));
        }
    };
    let inner_backend = match backend_override {
        Some("git") | None => None,
        Some(other) => Some(other),
    };
    let result = build_local(
        &work,
        &request.out_dir,
        &manifest,
        inner_backend,
        request.allow_npm_scripts,
        Some(GitProvenance {
            url: source.to_string(),
            commit: commit.clone(),
        }),
    );
    let _ = fs::remove_dir_all(&work);
    result
}

fn build_local(
    source_dir: &Path,
    out_dir: &Path,
    manifest: &Manifest,
    backend_override: Option<&str>,
    allow_npm_scripts: bool,
    git: Option<GitProvenance>,
) -> Result<BuiltArtifact, String> {
    let backend_name = match backend_override {
        Some(value) => value.to_string(),
        None => detect_backend_name(source_dir, manifest)?,
    };
    let context = BuildContext {
        source_dir,
        out_dir,
        manifest,
        allow_npm_scripts,
    };
    let raw = match backend_name.as_str() {
        "cargo" => CargoBackend.build(&context),
        "npm" => NpmBackend.build(&context),
        "local" => LocalBackend.build(&context),
        "git" => Err(BuildError::UnsupportedBackend(
            "nested git backend is not allowed".into(),
        )),
        other => Err(BuildError::UnsupportedBackend(other.into())),
    }
    .map_err(|e| e.to_string())?;
    finalize_artifact(&raw, manifest, source_dir, out_dir, git.as_ref())
}

fn detect_backend_name(source_dir: &Path, manifest: &Manifest) -> Result<String, String> {
    if let Some(backend) = &manifest.plugin.build_backend {
        return Ok(backend.clone());
    }
    if source_dir.join("Cargo.toml").is_file() {
        return Ok("cargo".into());
    }
    if source_dir.join("package.json").is_file() {
        return Ok("npm".into());
    }
    if source_dir.join("plugin.clevis").is_file() {
        return Ok("local".into());
    }
    Err(format!(
        "cannot detect build backend for {}; set manifest build backend or --backend",
        source_dir.display()
    ))
}

fn finalize_artifact(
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
        declared_mount: manifest.plugin.mount.clone(),
        mount: manifest.plugin.mount.clone(),
        interface_hash: manifest.interface_hash(),
        state_schema: manifest.plugin.state_schema,
        priority: manifest.plugin.priority,
        concurrency: manifest.plugin.concurrency,
        system: manifest
            .plugin
            .mount
            .as_deref()
            .map(|m| m.starts_with("/system"))
            .unwrap_or(false),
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
        target_triple: std::env::var("TARGET")
            .unwrap_or_else(|_| "x86_64-unknown-linux-gnu".into()),
        build_command: raw.build_command.clone(),
        git_url: git.map(|item| item.url.clone()),
        git_commit: git.map(|item| item.commit.clone()),
    };
    let manifest_path = package_dir.join("plugin.clevis");
    let library_path = package_dir.join(&library_name);
    if package_dir.exists() {
        let existing = fs::read_to_string(package_dir.join("artifact.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<ArtifactProvenance>(&text).ok());
        if existing
            .map(|item| item.artifact_hash == artifact_hash)
            .unwrap_or(false)
        {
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

fn signature_sources(library: &Path) -> Vec<PathBuf> {
    let mut paths = vec![clevis_trust::signature_path(library)];
    if let Ok(canonical) = fs::canonicalize(library) {
        let candidate = clevis_trust::signature_path(&canonical);
        if !paths.contains(&candidate) {
            paths.push(candidate);
        }
    }
    paths
}

fn looks_like_git_source(source: &str) -> bool {
    source.starts_with("http://")
        || source.starts_with("https://")
        || source.starts_with("ssh://")
        || source.starts_with("git://")
        || source.starts_with("git@")
        || source.starts_with("file://")
        || source.ends_with(".git")
}

fn run_clean(
    program: &str,
    args: &[String],
    cwd: &Path,
    extra_env: &[(&str, String)],
) -> Result<std::process::Output, BuildError> {
    let mut command = Command::new(program);
    command.args(args).current_dir(cwd).env_clear();
    for name in [
        "PATH",
        "HOME",
        "USER",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "RUSTC",
        "RUSTDOC",
        "RUSTFMT",
        "RUSTFLAGS",
        "TMPDIR",
    ] {
        if let Ok(value) = std::env::var(name) {
            command.env(name, value);
        }
    }
    command.env("GIT_CONFIG_NOSYSTEM", "1");
    for (key, value) in extra_env {
        command.env(key, value);
    }
    command
        .output()
        .map_err(|error| BuildError::Failed(format!("run {program}: {error}")))
}

fn tool_version(program: &str, args: &[&str], cwd: &Path) -> String {
    let args: Vec<String> = args.iter().map(|value| value.to_string()).collect();
    match run_clean(program, &args, cwd, &[]) {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if text.is_empty() {
                program.to_string()
            } else {
                text.lines().next().unwrap_or("").to_string()
            }
        }
        _ => program.to_string(),
    }
}

fn command_available(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn parse_cargo_package_name(source_dir: &Path) -> Option<String> {
    let text = fs::read_to_string(source_dir.join("Cargo.toml")).ok()?;
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package && line.starts_with("name") {
            if let Some((_, value)) = line.split_once('=') {
                return Some(value.trim().trim_matches('"').to_string());
            }
        }
    }
    None
}

fn source_tree_hash(root: &Path) -> String {
    let mut files = BTreeMap::new();
    collect_files(root, root, &mut files);
    let mut buffer = Vec::new();
    for (relative, path) in files {
        buffer.extend_from_slice(relative.as_bytes());
        if let Ok(bytes) = fs::read(&path) {
            buffer.extend_from_slice(&bytes);
        }
    }
    hex_encode(&sha256_bytes(&buffer))
}

fn collect_files(root: &Path, dir: &Path, out: &mut BTreeMap<String, PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if matches!(
                name.as_ref(),
                "target" | ".git" | "node_modules" | ".build-cache"
            ) {
                continue;
            }
            collect_files(root, &path, out);
        } else if let Ok(relative) = path.strip_prefix(root) {
            out.insert(relative.to_string_lossy().into_owned(), path);
        }
    }
}

fn find_lockfile_hash(source_dir: &Path, names: &[&str]) -> String {
    let mut current = Some(source_dir);
    for _ in 0..4 {
        let Some(dir) = current else {
            break;
        };
        for name in names {
            let path = dir.join(name);
            if path.is_file() {
                if let Ok(bytes) = fs::read(&path) {
                    return hex_encode(&sha256_bytes(&bytes));
                }
            }
        }
        current = dir.parent();
    }
    String::new()
}

fn io_err(error: std::io::Error) -> BuildError {
    BuildError::Io(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "clevis-build-test-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn detects_backends_and_rejects_unknown() {
        let dir = temp_dir("detect");
        fs::write(
            dir.join("plugin.clevis"),
            "plugin demo 0.1.0\nmount /demo\nprovide /demo 1 {\n  rpc ping(bytes) -> bytes\n}\n",
        )
        .unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let manifest = Manifest::load_dir(&dir).unwrap();
        assert_eq!(detect_backend_name(&dir, &manifest).unwrap(), "cargo");
        let request = BuildRequest {
            source: dir.to_string_lossy().into_owned(),
            out_dir: dir.join("out"),
            backend: Some("unknown".into()),
            git_rev: None,
            allow_npm_scripts: false,
        };
        assert!(build_plugin(&request)
            .unwrap_err()
            .contains("unsupported backend"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backend_list_covers_required_backends() {
        let names: Vec<String> = list_backends().into_iter().map(|item| item.name).collect();
        assert_eq!(names, vec!["cargo", "npm", "git", "local"]);
    }
}
