//! Standalone release packager: builds plugin bundles and native installers
//! directly from a staged plugin repository without starting a host process.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use clevis_common_cicd::installer::build_installer_archive;
use clevis_common_cicd::model::{ArtifactSelector, BuildInput, RepoInventory, RepoPlugin};
use clevis_common_cicd::resolve::{read_config_file, resolve_plan};
use clevis_manifest::Manifest;
use clevis_rpc::RpcError;

fn main() {
    if let Err(error) = run() {
        eprintln!("clevis-packager: {error}");
        std::process::exit(1);
    }
}

struct Args {
    input: BuildInput,
    repo_dir: PathBuf,
}

fn parse_args() -> Result<Args, String> {
    let mut workspace: Option<String> = None;
    let mut config: Option<String> = None;
    let mut profile: Option<String> = None;
    let mut artifacts: Vec<String> = Vec::new();
    let mut out_dir: Option<String> = None;
    let mut repo_dir: Option<PathBuf> = None;
    let mut overwrite = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut take = |flag: &str| -> Result<String, String> {
            args.next()
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        match arg.as_str() {
            "--workspace" => workspace = Some(take("--workspace")?),
            "--config" => config = Some(take("--config")?),
            "--profile" => profile = Some(take("--profile")?),
            "--artifacts" => {
                let raw = take("--artifacts")?;
                artifacts = raw
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "--out-dir" => out_dir = Some(take("--out-dir")?),
            "--repo" => repo_dir = Some(PathBuf::from(take("--repo")?)),
            "--overwrite" => overwrite = true,
            other => return Err(format!("unknown option: {other}")),
        }
    }
    let repo_dir = repo_dir.ok_or_else(|| "--repo <package-repo> is required".to_string())?;
    let input = BuildInput {
        workspace,
        config,
        profile,
        artifacts: if artifacts.is_empty() {
            None
        } else {
            Some(ArtifactSelector::Names(artifacts))
        },
        kinds: None,
        out_dir,
        overwrite: Some(overwrite),
        bin_dir: None,
    };
    Ok(Args { input, repo_dir })
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let workspace = clevis_common_cicd::resolve::resolve_workspace(&args.input)
        .map_err(|error| error.to_string())?;
    let config_path = clevis_common_cicd::resolve::resolve_config_path(&workspace, &args.input)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "cicd config file was not found".to_string())?;
    let config = read_config_file(&config_path).map_err(|error| error.to_string())?;
    let inventory = scan_repo(&args.repo_dir)?;
    let mut plan = resolve_plan(
        &args.input,
        &inventory,
        Some((config_path.as_path(), &config)),
    )
    .map_err(|error| error.to_string())?;
    plan.workspace = workspace.display().to_string();
    let out_dir = PathBuf::from(&plan.out_dir);
    fs::create_dir_all(&out_dir)
        .map_err(|error| format!("create {}: {error}", out_dir.display()))?;
    let repo_root = PathBuf::from(&inventory.repo_root);
    for artifact in &plan.artifacts {
        let out = PathBuf::from(&artifact.out);
        if out.exists() {
            if plan.overwrite {
                let _ = fs::remove_file(&out);
            } else {
                return Err(format!("artifact output already exists: {}", out.display()));
            }
        }
        let filename = out
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("artifact");
        let stage = out
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!(".partial-{}-{filename}", std::process::id()));
        let _ = fs::remove_file(&stage);
        let result = match artifact.kind.as_str() {
            "installer" => build_installer_archive(artifact, &repo_root, &stage),
            "plugin_bundle" => Err(RpcError::new(
                "UNSUPPORTED",
                "plugin_bundle artifacts are not built by clevis-packager yet",
            )),
            other => Err(RpcError::new(
                "BAD_REQUEST",
                format!("unsupported artifact kind {other}"),
            )),
        };
        if let Err(error) = result {
            let _ = fs::remove_file(&stage);
            return Err(format!("build {}: {error}", artifact.name));
        }
        fs::rename(&stage, &out).map_err(|error| format!("commit {}: {error}", out.display()))?;
        let size = fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
        let sha = clevis_trust::artifact_hash_hex(&out).map_err(|error| error.to_string())?;
        println!(
            "{}",
            serde_json::json!({
                "name": artifact.name,
                "kind": artifact.kind,
                "out": out.display().to_string(),
                "size_bytes": size,
                "sha256": sha,
            })
        );
    }
    Ok(())
}

fn scan_repo(repo_root: &Path) -> Result<RepoInventory, String> {
    let repo_root = fs::canonicalize(repo_root)
        .map_err(|error| format!("resolve repo {}: {error}", repo_root.display()))?;
    let mut plugin_dirs = Vec::new();
    collect_plugin_dirs(&repo_root, &repo_root, &mut plugin_dirs)?;
    plugin_dirs.sort();
    let mut plugins = Vec::new();
    for dir in plugin_dirs {
        let manifest_path = dir.join("plugin.clevis");
        let manifest = Manifest::load(&manifest_path)
            .map_err(|error| format!("load manifest {}: {error}", manifest_path.display()))?;
        let rel_path = dir
            .strip_prefix(&repo_root)
            .map_err(|error| error.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        let artifact_path = resolve_artifact(&dir, &manifest)?;
        let artifact = artifact_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let artifact_sha256 = clevis_trust::artifact_hash_hex(&artifact_path)
            .map_err(|error| format!("hash {}: {error}", artifact_path.display()))?;
        let category = rel_path.split('/').next().unwrap_or("").to_string();
        let trust_class = if category == "sys" || category == "common" {
            "system"
        } else {
            "ordinary"
        };
        let mount = manifest.plugin.mount.clone().unwrap_or_default();
        plugins.push(RepoPlugin {
            plugin_id: manifest.plugin.id.clone(),
            version: manifest.plugin.version.clone(),
            mount: mount.clone(),
            declared_mount: mount,
            backend: manifest.plugin.backend.clone(),
            artifact,
            artifact_sha256,
            category,
            rel_path,
            trust_class: trust_class.to_string(),
            description: manifest.plugin.description.clone(),
            interface_hash: String::new(),
            error: String::new(),
        });
    }
    let mut seen = HashMap::new();
    for plugin in &plugins {
        if let Some(prev) = seen.insert(plugin.plugin_id.clone(), plugin.rel_path.clone()) {
            return Err(format!(
                "duplicate plugin id {} in {} and {}",
                plugin.plugin_id, prev, plugin.rel_path
            ));
        }
    }
    Ok(RepoInventory {
        repo_root: repo_root.display().to_string(),
        repo_root_error: None,
        plugins,
    })
}

fn collect_plugin_dirs(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if dir.join("plugin.clevis").is_file() {
        out.push(dir.to_path_buf());
        return Ok(());
    }
    let entries =
        fs::read_dir(dir).map_err(|error| format!("read dir {}: {error}", dir.display()))?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "target" || name == "node_modules" {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            paths.push(path);
        }
    }
    paths.sort();
    for path in paths {
        collect_plugin_dirs(root, &path, out)?;
    }
    Ok(())
}

fn resolve_artifact(dir: &Path, manifest: &Manifest) -> Result<PathBuf, String> {
    if let Some(name) = &manifest.plugin.artifact {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
        return Err(format!(
            "plugin {} declared artifact {} is missing",
            manifest.plugin.id,
            candidate.display()
        ));
    }
    let mut found = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".so") || name.ends_with(".dylib") || name.ends_with(".dll") {
                found.push(path);
            }
        }
    }
    found.sort();
    if found.len() == 1 {
        Ok(found.remove(0))
    } else {
        Err(format!(
            "plugin {} has {} candidate libraries in {}",
            manifest.plugin.id,
            found.len(),
            dir.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "clevis-packager-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolves_windows_dll_without_lib_prefix() {
        let dir = temp_dir("win-dll");
        fs::write(
            dir.join("plugin.clevis"),
            "plugin ui-bridge 0.1.0\ndescription test\n",
        )
        .unwrap();
        fs::write(dir.join("clevis_ui_bridge.dll"), b"dll").unwrap();
        let manifest = Manifest::load(&dir.join("plugin.clevis")).unwrap();
        let resolved = resolve_artifact(&dir, &manifest).unwrap();
        assert_eq!(resolved.file_name().unwrap(), "clevis_ui_bridge.dll");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn resolves_prefixed_unix_library() {
        let dir = temp_dir("unix-so");
        fs::write(
            dir.join("plugin.clevis"),
            "plugin ui-bridge 0.1.0\ndescription test\n",
        )
        .unwrap();
        fs::write(dir.join("libclevis_ui_bridge.so"), b"so").unwrap();
        let manifest = Manifest::load(&dir.join("plugin.clevis")).unwrap();
        let resolved = resolve_artifact(&dir, &manifest).unwrap();
        assert_eq!(resolved.file_name().unwrap(), "libclevis_ui_bridge.so");
        let _ = fs::remove_dir_all(dir);
    }
}
