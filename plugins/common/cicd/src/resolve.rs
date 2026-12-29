use crate::model::*;
use clevis_rpc::RpcError;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

pub fn parse_config(text: &str, source: &str) -> Result<CicdConfig, RpcError> {
    let config: CicdConfig = serde_json::from_str(text).map_err(|error| {
        RpcError::new(
            "BAD_REQUEST",
            format!("invalid cicd config {source}: {error}"),
        )
    })?;
    if config.format_version != CONFIG_FORMAT_VERSION {
        return Err(RpcError::new(
            "UNSUPPORTED",
            format!(
                "unsupported cicd config format_version {} in {source} (expected {CONFIG_FORMAT_VERSION})",
                config.format_version
            ),
        ));
    }
    Ok(config)
}

pub fn read_config_file(path: &Path) -> Result<CicdConfig, RpcError> {
    let metadata = fs::metadata(path).map_err(|error| {
        RpcError::new(
            "CONFIG_NOT_FOUND",
            format!("cannot read cicd config {}: {error}", path.display()),
        )
    })?;
    if !metadata.is_file() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("cicd config is not a regular file: {}", path.display()),
        ));
    }
    if metadata.len() > MAX_CONFIG_BYTES {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!(
                "cicd config {} exceeds {MAX_CONFIG_BYTES} bytes",
                path.display()
            ),
        ));
    }
    let text = fs::read_to_string(path).map_err(|error| {
        RpcError::new(
            "IO",
            format!("read cicd config {}: {error}", path.display()),
        )
    })?;
    parse_config(&text, &path.display().to_string())
}

pub fn resolve_workspace(input: &BuildInput) -> Result<PathBuf, RpcError> {
    let raw = input
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| env::var("CLEVIS_CICD_WORKSPACE").ok())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| ".".to_string());
    let path = resolve_path(
        &env::current_dir().map_err(|error| {
            RpcError::new("IO", format!("cannot determine current directory: {error}"))
        })?,
        &raw,
    )?;
    Ok(path)
}

pub fn resolve_config_path(
    workspace: &Path,
    input: &BuildInput,
) -> Result<Option<PathBuf>, RpcError> {
    if let Some(raw) = input
        .config
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        let path = resolve_path(workspace, raw)?;
        if !path.exists() {
            return Err(RpcError::new(
                "CONFIG_NOT_FOUND",
                format!("cicd config does not exist: {}", path.display()),
            ));
        }
        return Ok(Some(path));
    }
    if let Ok(raw) = env::var("CLEVIS_CICD_CONFIG") {
        let raw = raw.trim();
        if !raw.is_empty() {
            let path = resolve_path(workspace, raw)?;
            if !path.exists() {
                return Err(RpcError::new(
                    "CONFIG_NOT_FOUND",
                    format!(
                        "cicd config from CLEVIS_CICD_CONFIG does not exist: {}",
                        path.display()
                    ),
                ));
            }
            return Ok(Some(path));
        }
    }
    let default = workspace.join("cicd.json");
    if default.is_file() {
        return Ok(Some(default));
    }
    Ok(None)
}

pub fn resolve_path(base: &Path, raw: &str) -> Result<PathBuf, RpcError> {
    if raw.contains('\0') {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "path must not contain NUL bytes",
        ));
    }
    let path = Path::new(raw);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    };
    Ok(normalize_absolute(&joined).ok_or_else(|| {
        RpcError::new(
            "BAD_REQUEST",
            format!(
                "cannot normalize path relative to {}: {raw}",
                base.display()
            ),
        )
    })?)
}

fn normalize_absolute(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    if out.is_absolute() {
        Some(out)
    } else {
        None
    }
}

pub fn resolve_plan(
    input: &BuildInput,
    inventory: &RepoInventory,
    config_source: Option<(&Path, &CicdConfig)>,
) -> Result<BuildPlan, RpcError> {
    let workspace = resolve_workspace(input)?;
    let (config_path, profile_name, specs, profile_out_dir) = resolve_specs(input, config_source)?;
    let out_dir_raw = input
        .out_dir
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or(profile_out_dir)
        .unwrap_or_else(|| DEFAULT_OUT_DIR.to_string());
    let out_dir = resolve_path(&workspace, &out_dir_raw)?;
    let overwrite = input.overwrite.unwrap_or(false);

    let mut names = HashSet::new();
    let mut outs = HashSet::new();
    let mut artifacts = Vec::new();
    for spec in &specs {
        validate_spec_shape(spec)?;
        if !names.insert(spec.name.clone()) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("duplicate artifact name: {}", spec.name),
            ));
        }
        let planned = plan_artifact(spec, input, inventory, &workspace, &out_dir)?;
        if !outs.insert(planned.out.clone()) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("duplicate artifact output path: {}", planned.out),
            ));
        }
        artifacts.push(planned);
    }
    if artifacts.is_empty() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "no artifacts selected for build",
        ));
    }
    Ok(BuildPlan {
        ok: true,
        workspace: workspace.display().to_string(),
        out_dir: out_dir.display().to_string(),
        config_path: config_path.map(|path| path.display().to_string()),
        profile: profile_name,
        overwrite,
        artifacts,
    })
}

fn resolve_specs(
    input: &BuildInput,
    config_source: Option<(&Path, &CicdConfig)>,
) -> Result<
    (
        Option<PathBuf>,
        Option<String>,
        Vec<ArtifactSpec>,
        Option<String>,
    ),
    RpcError,
> {
    let kind_filter = validate_kind_filter(input)?;
    let (path, profile, mut specs, out_dir) = match &input.artifacts {
        Some(ArtifactSelector::Specs(specs)) => {
            if input.profile.is_some() {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    "inline artifact specs cannot be combined with profile; pass one or the other",
                ));
            }
            if kind_filter.is_some() {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    "kinds filter cannot be combined with inline artifact specs; specify kind on each inline spec",
                ));
            }
            return Ok((None, None, specs.clone(), None));
        }
        Some(ArtifactSelector::Names(names)) => {
            let profile = input
                .profile
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    RpcError::new("BAD_REQUEST", "artifact name filter requires profile")
                })?;
            let (path, config) = config_source.ok_or_else(|| {
                RpcError::new(
                    "CONFIG_NOT_FOUND",
                    "no cicd config selected; pass config or inline artifact specs",
                )
            })?;
            let profile_spec = config.profiles.get(profile).ok_or_else(|| {
                RpcError::new(
                    "NOT_FOUND",
                    format!(
                        "profile {profile} is not defined in {} (available: {})",
                        path.display(),
                        profile_names(&config.profiles)
                    ),
                )
            })?;
            if names.is_empty() {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    "artifact name filter must not be empty",
                ));
            }
            let mut requested = HashSet::new();
            for name in names {
                let trimmed = name.trim();
                if trimmed.is_empty() || trimmed != name {
                    return Err(RpcError::new(
                        "BAD_REQUEST",
                        "artifact names must be non-empty without surrounding whitespace",
                    ));
                }
                if !requested.insert(name.clone()) {
                    return Err(RpcError::new(
                        "BAD_REQUEST",
                        format!("duplicate requested artifact name: {name}"),
                    ));
                }
            }
            let specs = profile_spec
                .artifacts
                .iter()
                .filter(|spec| requested.contains(&spec.name))
                .cloned()
                .collect::<Vec<_>>();
            for name in &requested {
                if !specs.iter().any(|spec| &spec.name == name) {
                    return Err(RpcError::new(
                        "NOT_FOUND",
                        format!("profile {profile} has no artifact named {name}"),
                    ));
                }
            }
            (
                Some(path.to_path_buf()),
                Some(profile.to_string()),
                specs,
                profile_spec.out_dir.clone(),
            )
        }
        None => {
            let profile = input
                .profile
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    RpcError::new(
                        "BAD_REQUEST",
                        "build input requires profile or inline artifacts",
                    )
                })?;
            let (path, config) = config_source.ok_or_else(|| {
                RpcError::new(
                    "CONFIG_NOT_FOUND",
                    "no cicd config selected; pass config or inline artifact specs",
                )
            })?;
            let profile_spec = config.profiles.get(profile).ok_or_else(|| {
                RpcError::new(
                    "NOT_FOUND",
                    format!(
                        "profile {profile} is not defined in {} (available: {})",
                        path.display(),
                        profile_names(&config.profiles)
                    ),
                )
            })?;
            (
                Some(path.to_path_buf()),
                Some(profile.to_string()),
                profile_spec.artifacts.clone(),
                profile_spec.out_dir.clone(),
            )
        }
    };
    if let Some(kinds) = kind_filter {
        specs.retain(|spec| kinds.contains(&spec.kind));
    }
    if specs.is_empty() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "no artifacts selected for build",
        ));
    }
    Ok((path, profile, specs, out_dir))
}

fn validate_kind_filter(input: &BuildInput) -> Result<Option<HashSet<ArtifactKind>>, RpcError> {
    let Some(kinds) = &input.kinds else {
        return Ok(None);
    };
    if kinds.is_empty() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "kinds filter must not be empty",
        ));
    }
    let mut selected = HashSet::new();
    for kind in kinds {
        if !selected.insert(*kind) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("duplicate requested artifact kind: {}", kind.as_str()),
            ));
        }
    }
    Ok(Some(selected))
}

fn profile_names(profiles: &BTreeMap<String, ProfileSpec>) -> String {
    if profiles.is_empty() {
        "none".into()
    } else {
        profiles.keys().cloned().collect::<Vec<_>>().join(", ")
    }
}

fn validate_spec_shape(spec: &ArtifactSpec) -> Result<(), RpcError> {
    validate_component("artifact name", &spec.name)?;
    let version = spec.version.as_deref().unwrap_or(DEFAULT_VERSION);
    validate_version("artifact version", version)?;
    if spec.description.chars().any(char::is_control) {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!(
                "artifact {} description contains control characters",
                spec.name
            ),
        ));
    }
    match spec.kind {
        ArtifactKind::PluginBundle => {
            if spec.platform.is_some() || spec.format.is_some() {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!(
                        "plugin_bundle artifact {} does not accept platform or format",
                        spec.name
                    ),
                ));
            }
            if spec.bin_dir.is_some() || spec.binaries.is_some() || spec.install_scripts.is_some() {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!(
                        "plugin_bundle artifact {} does not accept installer binary options",
                        spec.name
                    ),
                ));
            }
            let bundle_id = spec.bundle_id.as_deref().unwrap_or(&spec.name);
            validate_component("bundle_id", bundle_id)
        }
        ArtifactKind::Installer => {
            if spec.platform.is_none() {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!(
                        "installer artifact {} requires platform (linux or windows)",
                        spec.name
                    ),
                ));
            }
            if spec.bundle_id.is_some() {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!("installer artifact {} does not accept bundle_id", spec.name),
                ));
            }
            if let Some(binaries) = &spec.binaries {
                if let Some(raw) = &binaries.clevis {
                    validate_relative_or_absolute_path("binaries.clevis", raw)?;
                }
                if let Some(raw) = &binaries.clevis_host {
                    validate_relative_or_absolute_path("binaries.clevis_host", raw)?;
                }
                if spec.bin_dir.is_some() {
                    return Err(RpcError::new(
                        "BAD_REQUEST",
                        format!(
                            "installer artifact {} cannot set both binaries and bin_dir",
                            spec.name
                        ),
                    ));
                }
            }
            Ok(())
        }
    }
}

fn validate_relative_or_absolute_path(label: &str, raw: &str) -> Result<(), RpcError> {
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{label} must be a non-empty path"),
        ));
    }
    Ok(())
}

fn plan_artifact(
    spec: &ArtifactSpec,
    input: &BuildInput,
    inventory: &RepoInventory,
    workspace: &Path,
    out_dir: &Path,
) -> Result<PlannedArtifact, RpcError> {
    let version = spec
        .version
        .clone()
        .unwrap_or_else(|| DEFAULT_VERSION.to_string());
    let plugins = select_plugins(spec, inventory)?;
    match spec.kind {
        ArtifactKind::PluginBundle => {
            let description = if spec.description.trim().is_empty() {
                "Clevis plugin bundle".to_string()
            } else {
                spec.description.clone()
            };
            if description.trim().is_empty() || description.chars().any(char::is_control) {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!("artifact {} description is invalid", spec.name),
                ));
            }
            let bundle_id = spec.bundle_id.clone().unwrap_or_else(|| spec.name.clone());
            let filename = format!("{}-{}.zip", spec.name, version);
            let out = out_dir.join(filename);
            Ok(PlannedArtifact {
                name: spec.name.clone(),
                kind: spec.kind.as_str().to_string(),
                description: description.clone(),
                out: out.display().to_string(),
                bundle: Some(BundlePlan {
                    bundle_id,
                    version,
                    description,
                }),
                installer: None,
                plugins,
            })
        }
        ArtifactKind::Installer => {
            let platform = spec.platform.ok_or_else(|| {
                RpcError::new(
                    "BAD_REQUEST",
                    format!("installer artifact {} requires platform", spec.name),
                )
            })?;
            let format = spec.format.unwrap_or_else(|| platform.default_format());
            if !format.platform_compatible(platform) {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!(
                        "installer artifact {} format {} is not supported for platform {}",
                        spec.name,
                        format.as_str(),
                        platform.as_str()
                    ),
                ));
            }
            if spec.install_scripts.is_some() && !format.is_portable() {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!(
                        "installer artifact {} install_scripts is only supported for zip and tar.gz formats",
                        spec.name
                    ),
                ));
            }
            validate_format_metadata(format, &spec.name, &version)?;
            let description = if spec.description.trim().is_empty() {
                "Clevis framework installer".to_string()
            } else {
                spec.description.clone()
            };
            let root_dir = format!("{}-{}-{}", spec.name, version, platform.as_str());
            if root_dir.len() > 128 {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    "installer artifact archive root name is too long",
                ));
            }
            let filename = installer_filename(format, &spec.name, &version, platform)?;
            let out = out_dir.join(filename);
            let (clevis_binary, clevis_host_binary, clevis_desktop_binary, resolved_bin_dir) =
                resolve_installer_binaries(spec, input, workspace, platform)?;
            let install_scripts = if format.is_portable() {
                spec.install_scripts.unwrap_or(true)
            } else {
                false
            };
            Ok(PlannedArtifact {
                name: spec.name.clone(),
                kind: spec.kind.as_str().to_string(),
                description,
                out: out.display().to_string(),
                bundle: None,
                installer: Some(InstallerPlan {
                    platform,
                    format,
                    version,
                    root_dir,
                    bin_dir: resolved_bin_dir.display().to_string(),
                    clevis_binary: clevis_binary.display().to_string(),
                    clevis_host_binary: clevis_host_binary.display().to_string(),
                    clevis_desktop_binary: clevis_desktop_binary
                        .map(|path| path.display().to_string()),
                    install_scripts,
                }),
                plugins,
            })
        }
    }
}

fn resolve_installer_binaries(
    spec: &ArtifactSpec,
    input: &BuildInput,
    workspace: &Path,
    platform: Platform,
) -> Result<(PathBuf, PathBuf, Option<PathBuf>, PathBuf), RpcError> {
    if let Some(binaries) = &spec.binaries {
        let clevis_raw = binaries.clevis.as_deref().ok_or_else(|| {
            RpcError::new(
                "BAD_REQUEST",
                format!(
                    "installer artifact {} binaries.clevis is required when binaries is set",
                    spec.name
                ),
            )
        })?;
        let host_raw = binaries.clevis_host.as_deref().ok_or_else(|| {
            RpcError::new(
                "BAD_REQUEST",
                format!(
                    "installer artifact {} binaries.clevis_host is required when binaries is set",
                    spec.name
                ),
            )
        })?;
        let clevis = resolve_path(workspace, clevis_raw)?;
        let host = resolve_path(workspace, host_raw)?;
        let desktop = match binaries.clevis_desktop.as_deref() {
            Some(raw) => Some(resolve_path(workspace, raw)?),
            None => default_desktop_binary(&clevis, platform),
        };
        let bin_dir = clevis
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| workspace.to_path_buf());
        return Ok((clevis, host, desktop, bin_dir));
    }
    let bin_dir_raw = spec
        .bin_dir
        .as_deref()
        .or(input.bin_dir.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_BIN_DIR);
    let bin_dir = resolve_path(workspace, bin_dir_raw)?;
    let (clevis_name, host_name) = platform.binary_names();
    let clevis = bin_dir.join(clevis_name);
    let host = bin_dir.join(host_name);
    let desktop = default_desktop_binary(&bin_dir, platform);
    Ok((clevis, host, desktop, bin_dir))
}

fn default_desktop_binary(bin_dir: &Path, platform: Platform) -> Option<PathBuf> {
    let candidate = bin_dir.join(platform.desktop_binary_name());
    candidate.is_file().then_some(candidate)
}

fn select_plugins(
    spec: &ArtifactSpec,
    inventory: &RepoInventory,
) -> Result<Vec<RepoPlugin>, RpcError> {
    let include_all = spec.include_all.unwrap_or(false);
    let explicit = spec.plugins.as_ref();
    if include_all && explicit.is_some() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!(
                "artifact {} cannot combine include_all and plugins",
                spec.name
            ),
        ));
    }
    if !include_all && explicit.map_or(true, |ids| ids.is_empty()) {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!(
                "artifact {} requires a non-empty plugins list or include_all=true",
                spec.name
            ),
        ));
    }
    let exclusions = spec.exclude_plugins.clone().unwrap_or_default();
    let mut exclude_set = HashSet::new();
    for id in &exclusions {
        let trimmed = id.trim();
        if trimmed.is_empty() || trimmed != id {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("artifact {} has an empty exclude_plugins entry", spec.name),
            ));
        }
        if !exclude_set.insert(id.clone()) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("artifact {} repeats exclude plugin {id}", spec.name),
            ));
        }
        if !inventory
            .plugins
            .iter()
            .any(|plugin| &plugin.plugin_id == id)
        {
            return Err(RpcError::new(
                "NOT_FOUND",
                format!("artifact {} excludes unknown plugin {id}", spec.name),
            ));
        }
    }

    let mut requested_ids: Vec<String> = Vec::new();
    if include_all {
        for plugin in &inventory.plugins {
            if !exclude_set.contains(&plugin.plugin_id) {
                requested_ids.push(plugin.plugin_id.clone());
            }
        }
    } else {
        let mut seen = HashSet::new();
        for id in explicit.into_iter().flatten() {
            let trimmed = id.trim();
            if trimmed.is_empty() || trimmed != id {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!("artifact {} has an empty plugins entry", spec.name),
                ));
            }
            if exclude_set.contains(id) {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!(
                        "artifact {} both includes and excludes plugin {id}",
                        spec.name
                    ),
                ));
            }
            if !seen.insert(id.clone()) {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!("artifact {} repeats plugin {id}", spec.name),
                ));
            }
            requested_ids.push(id.clone());
        }
    }
    if requested_ids.is_empty() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("artifact {} selects no plugins", spec.name),
        ));
    }

    let mut by_id: HashMap<&str, Vec<&RepoPlugin>> = HashMap::new();
    for plugin in &inventory.plugins {
        by_id
            .entry(plugin.plugin_id.as_str())
            .or_default()
            .push(plugin);
    }
    let mut selected = Vec::new();
    let mut mounts = HashSet::new();
    for id in &requested_ids {
        let Some(matches) = by_id.get(id.as_str()) else {
            return Err(RpcError::new(
                "NOT_FOUND",
                format!(
                    "artifact {} selects unknown plugin {id} (repository root: {})",
                    spec.name, inventory.repo_root
                ),
            ));
        };
        if matches.len() != 1 {
            return Err(RpcError::new(
                "STATE_CORRUPT",
                format!(
                    "artifact {} selects plugin {id}, which appears {} times in the repository",
                    spec.name,
                    matches.len()
                ),
            ));
        }
        let plugin = matches[0];
        if !plugin.error.trim().is_empty() {
            return Err(RpcError::new(
                "PLUGIN_INVALID",
                format!(
                    "artifact {} selects invalid plugin {}: {}",
                    spec.name, plugin.plugin_id, plugin.error
                ),
            ));
        }
        validate_relative_path("plugin rel_path", &plugin.rel_path)?;
        if !plugin.mount.trim().is_empty() && !mounts.insert(plugin.mount.clone()) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!(
                    "artifact {} selects multiple plugins for mount {}",
                    spec.name, plugin.mount
                ),
            ));
        }
        selected.push(plugin.clone());
    }
    Ok(selected)
}
