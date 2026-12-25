use clevis_repo::{
    set_data_dir_file, DataDirSource, GcRefs, GcRefsDocument, GcRequest, PinsDocument, Repo,
    RepoConfig, RepoConfigPaths, DEFAULT_GC_GRACE_MS, DEFAULT_RETAIN_REVISIONS, FORMAT_VERSION,
};
use serde_json::json;
use std::path::{Path, PathBuf};

const COMMON_FLAGS: &[&str] = &["--data-dir", "--config-root", "--config"];

#[derive(Debug, Default)]
struct RepoArgs {
    positionals: Vec<String>,
    data_dir: Option<PathBuf>,
    config_root: Option<PathBuf>,
    config_file: Option<PathBuf>,
    message: Option<String>,
    revision: Option<u64>,
    dry_run: bool,
    retain: Option<u64>,
    grace_ms: Option<u64>,
    refs: Option<PathBuf>,
    pins: Option<PathBuf>,
    pin_revisions: Vec<u64>,
    help: bool,
    seen: Vec<&'static str>,
}

impl RepoArgs {
    fn ensure_allowed(&self, allowed: &[&str]) -> Result<(), String> {
        for flag in &self.seen {
            if !allowed.contains(flag) {
                return Err(format!("option {flag} is not valid for this repo command"));
            }
        }
        Ok(())
    }
}

fn parse_repo_args(args: &[String]) -> Result<RepoArgs, String> {
    let mut parsed = RepoArgs::default();
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        let take_value = |flag: &str| -> Result<String, String> {
            let value = args
                .get(index + 1)
                .ok_or_else(|| format!("{flag} requires a value"))?
                .clone();
            Ok(value)
        };
        match arg {
            "--data-dir" => {
                parsed.data_dir = Some(PathBuf::from(take_value("--data-dir")?));
                parsed.seen.push("--data-dir");
                index += 2;
            }
            "--config-root" => {
                parsed.config_root = Some(PathBuf::from(take_value("--config-root")?));
                parsed.seen.push("--config-root");
                index += 2;
            }
            "--config" => {
                parsed.config_file = Some(PathBuf::from(take_value("--config")?));
                parsed.seen.push("--config");
                index += 2;
            }
            "--message" => {
                parsed.message = Some(take_value("--message")?);
                parsed.seen.push("--message");
                index += 2;
            }
            "--revision" => {
                let raw = take_value("--revision")?;
                parsed.revision = Some(
                    raw.parse()
                        .map_err(|_| format!("invalid --revision value: {raw}"))?,
                );
                parsed.seen.push("--revision");
                index += 2;
            }
            "--dry-run" => {
                parsed.dry_run = true;
                parsed.seen.push("--dry-run");
                index += 1;
            }
            "--retain" => {
                let raw = take_value("--retain")?;
                parsed.retain = Some(
                    raw.parse()
                        .map_err(|_| format!("invalid --retain value: {raw}"))?,
                );
                parsed.seen.push("--retain");
                index += 2;
            }
            "--grace-ms" => {
                let raw = take_value("--grace-ms")?;
                parsed.grace_ms = Some(
                    raw.parse()
                        .map_err(|_| format!("invalid --grace-ms value: {raw}"))?,
                );
                parsed.seen.push("--grace-ms");
                index += 2;
            }
            "--refs" => {
                parsed.refs = Some(PathBuf::from(take_value("--refs")?));
                parsed.seen.push("--refs");
                index += 2;
            }
            "--pins" => {
                parsed.pins = Some(PathBuf::from(take_value("--pins")?));
                parsed.seen.push("--pins");
                index += 2;
            }
            "--pin-revision" => {
                let raw = take_value("--pin-revision")?;
                parsed.pin_revisions.push(
                    raw.parse()
                        .map_err(|_| format!("invalid --pin-revision value: {raw}"))?,
                );
                parsed.seen.push("--pin-revision");
                index += 2;
            }
            "--help" | "-h" => {
                parsed.help = true;
                index += 1;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown repo option: {other}"));
            }
            other => {
                parsed.positionals.push(other.to_string());
                index += 1;
            }
        }
    }
    Ok(parsed)
}

fn print_repo_help() {
    println!("usage: clevis repo [options] <command> [args]");
    println!("options:");
    println!("  --config-root DIR   config root holding clevis.conf (Unix: $HOME/.clevis; Windows: %USERPROFILE%\\.clevis; also CLEVIS_HOME)");
    println!("  --config FILE       explicit clevis.conf path (legacy env alias: CLEVIS_CONFIG)");
    println!("  --data-dir DIR      explicit data_dir override (also CLEVIS_DATA_DIR; relative flag values normalize to absolute)");
    println!("config: <config-root>/clevis.conf records absolute 'data_dir <path>'; config root holds only this tiny bootstrap file.");
    println!("commands:");
    println!("  init                                  initialize <data_dir>/kernel/repo (genesis revision 0; creates data_dir and records first-time data_dir in config)");
    println!("  config show                           show config root/file and resolved data_dir");
    println!("  config set-data-dir DIR               write absolute 'data_dir DIR' into clevis.conf (relative DIR normalizes to absolute; small config only)");
    println!(
        "  import-legacy <plugin_dir> [--message TEXT]  import legacy plugin tree as revision 1"
    );
    println!("  publish <package_dir> [--message TEXT]       validate + publish an external ordinary package");
    println!("  import-path <package_dir> [--message TEXT]   external ordinary import (copy -> validate -> publish)");
    println!("  list [--revision N]                   print catalog revision entries");
    println!("  status                                print head/revision/package summary");
    println!("  show <plugin_id> [--revision N]       print a catalog entry and package location");
    println!("  diff <revA> [revB]                    print catalog diff (default revB=head)");
    println!("  rollback <rev> [--message TEXT]       create a new revision matching <rev>");
    println!("  gc [--dry-run] [--retain N (default 32)] [--grace-ms MS (default 86400000)] [--refs FILE] [--pins FILE] [--pin-revision REV]");
    println!("  resolve --pins FILE [--revision N]    resolve + verify pinned packages (vkernel json or pins document)");
    println!("  help                                  show this help");
}

fn load_config(args: &RepoArgs) -> Result<RepoConfig, String> {
    RepoConfig::load(args.config_root.as_deref(), args.config_file.as_deref())
        .map_err(|error| error.to_string())
}

fn resolve_data_dir(args: &RepoArgs) -> Result<(PathBuf, DataDirSource), String> {
    let config = load_config(args)?;
    config
        .resolve_data_dir(args.data_dir.as_deref())
        .map_err(|error| error.to_string())
}

fn open_repo(args: &RepoArgs) -> Result<(Repo, PathBuf, DataDirSource), String> {
    let (data_dir, source) = resolve_data_dir(args)?;
    let repo = Repo::open_data_dir(&data_dir).map_err(|error| error.to_string())?;
    Ok((repo, data_dir, source))
}

fn print_json<T: serde::Serialize>(value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    println!("{text}");
    Ok(())
}

fn load_pins_document(path: &Path) -> Result<PinsDocument, String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|error| format!("read pins file {}: {error}", path.display()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(format!(
            "pins path {} must be a regular file",
            path.display()
        ));
    }
    if meta.len() > 2 * 1024 * 1024 {
        return Err(format!("pins file {} is too large", path.display()));
    }
    let bytes = std::fs::read(path)
        .map_err(|error| format!("read pins file {}: {error}", path.display()))?;
    let document: PinsDocument = serde_json::from_slice(&bytes)
        .map_err(|error| format!("parse pins file {}: {error}", path.display()))?;
    document.validate(path).map_err(|error| error.to_string())?;
    Ok(document)
}

pub(crate) fn repo_command(args: &[String]) -> Result<(), String> {
    let parsed = parse_repo_args(args)?;
    if parsed.help {
        print_repo_help();
        return Ok(());
    }
    let Some(command) = parsed.positionals.first().cloned() else {
        return Err("repo requires a subcommand (run `clevis repo help`)".into());
    };
    let operands: Vec<String> = parsed.positionals.iter().skip(1).cloned().collect();
    match command.as_str() {
        "help" => {
            parsed.ensure_allowed(&[])?;
            print_repo_help();
            Ok(())
        }
        "init" => {
            parsed.ensure_allowed(COMMON_FLAGS)?;
            if !operands.is_empty() {
                return Err(format!("repo init takes no operands, got {}", operands[0]));
            }
            let config = load_config(&parsed)?;
            let (data_dir, _source) = config
                .resolve_data_dir(parsed.data_dir.as_deref())
                .map_err(|error| error.to_string())?;
            let repo = Repo::init_data_dir(&data_dir).map_err(|error| error.to_string())?;
            let config_exists = if config.data_dir.is_none() {
                // First-time selection: persist the tiny data_dir pointer so
                // later commands can locate the user's data root without
                // repeating --data-dir. Existing config selections are never
                // rewritten by a temporary --data-dir override.
                set_data_dir_file(&config.config_file, &config.config_root, &data_dir)
                    .map_err(|error| error.to_string())?;
                true
            } else {
                config.config_exists
            };
            let (head, _, sha) = repo.current().map_err(|error| error.to_string())?;
            let output = json!({
                "format_version": FORMAT_VERSION,
                "initialized": true,
                "data_dir": data_dir.to_string_lossy(),
                "repo_root": repo.root().to_string_lossy(),
                "config_root": config.config_root.to_string_lossy(),
                "config_file": config.config_file.to_string_lossy(),
                "config_exists": config_exists,
                "head_revision": head.revision,
                "head_revision_sha256": sha,
            });
            print_json(&output)
        }
        "config" => repo_config_command(&parsed, &operands),
        "import-legacy" => {
            parsed.ensure_allowed(&[COMMON_FLAGS, &["--message"]].concat())?;
            let plugin_dir = single_operand(&operands, "import-legacy <plugin_dir>")?;
            let (repo, _, _) = open_repo(&parsed)?;
            let outcome = repo
                .import_legacy(Path::new(&plugin_dir), parsed.message.clone())
                .map_err(|error| error.to_string())?;
            print_json(&outcome)
        }
        "publish" => {
            parsed.ensure_allowed(&[COMMON_FLAGS, &["--message"]].concat())?;
            let package_dir = single_operand(&operands, "publish <package_dir>")?;
            let (repo, _, _) = open_repo(&parsed)?;
            let outcome = repo
                .publish_external(Path::new(&package_dir), parsed.message.clone())
                .map_err(|error| error.to_string())?;
            print_json(&outcome)
        }
        "import-path" => {
            parsed.ensure_allowed(&[COMMON_FLAGS, &["--message"]].concat())?;
            let package_dir = single_operand(&operands, "import-path <package_dir>")?;
            let (repo, _, _) = open_repo(&parsed)?;
            let outcome = repo
                .import_path(Path::new(&package_dir), parsed.message.clone())
                .map_err(|error| error.to_string())?;
            print_json(&outcome)
        }
        "list" => {
            parsed.ensure_allowed(&[COMMON_FLAGS, &["--revision"]].concat())?;
            if !operands.is_empty() {
                return Err(format!("repo list takes no operands, got {}", operands[0]));
            }
            let (repo, _, _) = open_repo(&parsed)?;
            let catalog = repo
                .list_entries(parsed.revision)
                .map_err(|error| error.to_string())?;
            print_json(&catalog)
        }
        "status" => {
            parsed.ensure_allowed(COMMON_FLAGS)?;
            if !operands.is_empty() {
                return Err(format!(
                    "repo status takes no operands, got {}",
                    operands[0]
                ));
            }
            let (repo, _, _) = open_repo(&parsed)?;
            let status = repo.status().map_err(|error| error.to_string())?;
            print_json(&status)
        }
        "show" => {
            parsed.ensure_allowed(&[COMMON_FLAGS, &["--revision"]].concat())?;
            let plugin_id = single_operand(&operands, "show <plugin_id>")?;
            let (repo, _, _) = open_repo(&parsed)?;
            let detail = repo
                .show_entry(&plugin_id, parsed.revision)
                .map_err(|error| error.to_string())?;
            print_json(&detail)
        }
        "diff" => {
            parsed.ensure_allowed(COMMON_FLAGS)?;
            if operands.is_empty() || operands.len() > 2 {
                return Err("repo diff requires <revA> [revB]".into());
            }
            let from: u64 = operands[0]
                .parse()
                .map_err(|_| format!("invalid revision: {}", operands[0]))?;
            let to = match operands.get(1) {
                Some(raw) => Some(
                    raw.parse::<u64>()
                        .map_err(|_| format!("invalid revision: {raw}"))?,
                ),
                None => None,
            };
            let (repo, _, _) = open_repo(&parsed)?;
            let diff = repo.diff(from, to).map_err(|error| error.to_string())?;
            print_json(&diff)
        }
        "rollback" => {
            parsed.ensure_allowed(&[COMMON_FLAGS, &["--message"]].concat())?;
            let target_raw = single_operand(&operands, "rollback <rev>")?;
            let target: u64 = target_raw
                .parse()
                .map_err(|_| format!("invalid revision: {target_raw}"))?;
            let (repo, _, _) = open_repo(&parsed)?;
            let outcome = repo
                .rollback(target, parsed.message.clone())
                .map_err(|error| error.to_string())?;
            print_json(&outcome)
        }
        "gc" => {
            parsed.ensure_allowed(
                &[
                    COMMON_FLAGS,
                    &[
                        "--dry-run",
                        "--retain",
                        "--grace-ms",
                        "--refs",
                        "--pins",
                        "--pin-revision",
                    ],
                ]
                .concat(),
            )?;
            if !operands.is_empty() {
                return Err(format!("repo gc takes no operands, got {}", operands[0]));
            }
            let (repo, _, _) = open_repo(&parsed)?;
            let mut refs = match &parsed.refs {
                Some(path) => GcRefsDocument::read_file(path)
                    .map_err(|error| error.to_string())?
                    .into_refs(),
                None => GcRefs::default(),
            };
            if let Some(path) = &parsed.pins {
                let document = load_pins_document(path)?;
                for (plugin_id, pin) in document.pins {
                    refs.pinned_packages.insert(plugin_id, pin);
                }
            }
            for revision in &parsed.pin_revisions {
                refs.pinned_revisions.insert(*revision);
            }
            let request = GcRequest {
                dry_run: parsed.dry_run,
                retain_revisions: parsed.retain.unwrap_or(DEFAULT_RETAIN_REVISIONS),
                grace_ms: parsed.grace_ms.unwrap_or(DEFAULT_GC_GRACE_MS),
                refs,
            };
            let plan = repo.gc(request).map_err(|error| error.to_string())?;
            print_json(&plan)
        }
        "resolve" => {
            parsed.ensure_allowed(&[COMMON_FLAGS, &["--revision", "--pins"]].concat())?;
            if !operands.is_empty() {
                return Err(format!(
                    "repo resolve takes no operands, got {}",
                    operands[0]
                ));
            }
            let pins_path = parsed
                .pins
                .as_ref()
                .ok_or("repo resolve requires --pins FILE")?;
            let document = load_pins_document(pins_path)?;
            let (repo, _, _) = open_repo(&parsed)?;
            let revision = match parsed.revision {
                Some(revision) => revision,
                None => repo.head().map_err(|error| error.to_string())?.revision,
            };
            let resolved = repo
                .resolve_pins_with_selection(
                    revision,
                    &document.pins,
                    document.kernel_services.as_deref(),
                )
                .map_err(|error| error.to_string())?;
            print_json(&resolved)
        }
        other => Err(format!(
            "unknown repo command: {other} (run `clevis repo help`)"
        )),
    }
}

fn repo_config_command(parsed: &RepoArgs, operands: &[String]) -> Result<(), String> {
    let Some(action) = operands.first().map(String::as_str) else {
        return Err("repo config requires show|set-data-dir".into());
    };
    match action {
        "show" => {
            parsed.ensure_allowed(COMMON_FLAGS)?;
            if operands.len() > 1 {
                return Err("repo config show takes no operands".into());
            }
            let config = load_config(parsed)?;
            let view = config.view(parsed.data_dir.as_deref());
            print_json(&view)
        }
        "set-data-dir" => {
            parsed.ensure_allowed(&["--config-root", "--config"])?;
            if operands.len() != 2 {
                return Err("repo config set-data-dir requires <DIR>".into());
            }
            let paths = RepoConfigPaths::resolve(
                parsed.config_root.as_deref(),
                parsed.config_file.as_deref(),
            )
            .map_err(|error| error.to_string())?;
            let data_dir = PathBuf::from(&operands[1]);
            set_data_dir_file(&paths.config_file, &paths.config_root, &data_dir)
                .map_err(|error| error.to_string())?;
            let config = load_config(parsed)?;
            let view = config.view(None);
            print_json(&view)
        }
        other => Err(format!("unknown repo config command: {other}")),
    }
}

fn single_operand(operands: &[String], usage: &str) -> Result<String, String> {
    if operands.len() != 1 {
        return Err(format!("usage: clevis repo {usage}"));
    }
    Ok(operands[0].clone())
}
