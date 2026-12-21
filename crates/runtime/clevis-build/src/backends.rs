use super::util::*;
use super::*;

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
