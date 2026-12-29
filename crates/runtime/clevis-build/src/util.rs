use super::*;

pub(super) fn detect_backend_name(
    source_dir: &Path,
    manifest: &Manifest,
) -> Result<String, String> {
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

pub(super) fn looks_like_git_source(source: &str) -> bool {
    source.starts_with("http://")
        || source.starts_with("https://")
        || source.starts_with("ssh://")
        || source.starts_with("git://")
        || source.starts_with("git@")
        || source.starts_with("file://")
        || source.ends_with(".git")
}

pub(super) fn run_clean(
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
        // Windows process, profile and toolchain discovery variables.
        "SystemRoot",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "USERNAME",
        "APPDATA",
        "LOCALAPPDATA",
        "HOMEDRIVE",
        "HOMEPATH",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMW6432",
        "NUMBER_OF_PROCESSORS",
        "PROCESSOR_ARCHITECTURE",
        "VCINSTALLDIR",
        "VSINSTALLDIR",
        "VCToolsInstallDir",
        "WindowsSdkDir",
        "INCLUDE",
        "LIB",
        "LIBPATH",
        "LLVM_PROFILE_FILE",
        "MSYSTEM",
        "MINGW_PREFIX",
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

pub(super) fn tool_version(program: &str, args: &[&str], cwd: &Path) -> String {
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

pub(super) fn resolve_tool(env_key: &str, default_name: &str) -> String {
    if let Ok(value) = std::env::var(env_key) {
        if !value.trim().is_empty() {
            return value;
        }
    }
    if let Some(found) = clevis_platform::paths::find_program(default_name) {
        return found.to_string_lossy().into_owned();
    }
    if cfg!(windows) && !default_name.contains('.') {
        format!("{default_name}.cmd")
    } else {
        default_name.to_string()
    }
}

pub(super) fn command_available(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

pub(super) fn parse_cargo_package_name(source_dir: &Path) -> Option<String> {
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

pub(super) fn source_tree_hash(root: &Path) -> String {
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

pub(super) fn collect_files(root: &Path, dir: &Path, out: &mut BTreeMap<String, PathBuf>) {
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

pub(super) fn find_lockfile_hash(source_dir: &Path, names: &[&str]) -> String {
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

pub(super) fn io_err(error: std::io::Error) -> BuildError {
    BuildError::Io(error.to_string())
}
