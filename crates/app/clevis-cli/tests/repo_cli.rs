use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

struct TempTree(PathBuf);

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp_tree(name: &str) -> TempTree {
    let counter = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "clevis-repo-cli-{name}-{}-{counter}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    TempTree(path)
}

fn run_with_env(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_clevis"));
    command
        .args(args)
        .env_remove("CLEVIS_CONFIG")
        .env_remove("CLEVIS_CONFIG_ROOT")
        .env_remove("CLEVIS_HOME")
        .env_remove("CLEVIS_DATA_DIR");
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run clevis binary")
}

fn run(args: &[&str]) -> Output {
    run_with_env(args, &[])
}

fn run_in_dir_with_env(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_clevis"));
    command
        .current_dir(dir)
        .args(args)
        .env_remove("CLEVIS_CONFIG")
        .env_remove("CLEVIS_CONFIG_ROOT")
        .env_remove("CLEVIS_HOME")
        .env_remove("CLEVIS_DATA_DIR");
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run clevis binary")
}

fn success_json(output: Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success(),
        "command failed with {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    serde_json::from_str(&stdout).unwrap_or_else(|error| {
        panic!("stdout is not JSON: {error}\nstdout: {stdout}\nstderr: {stderr}")
    })
}

fn expect_failure(output: Output, needle: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(
        output.status.code(),
        Some(1),
        "expected exit code 1\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stderr.starts_with("error:"),
        "stderr should start with error: {stderr}"
    );
    assert!(
        stderr.contains(needle),
        "stderr should contain {needle:?}: {stderr}"
    );
}

fn list_relative_files(root: &Path) -> Vec<String> {
    fn visit(root: &Path, current: &Path, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                visit(root, &path, out);
            } else {
                out.push(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    let mut out = Vec::new();
    visit(root, root, &mut out);
    out.sort();
    out
}

fn write_package(parent: &Path, dir_name: &str, id: &str, version: &str, bytes: &[u8]) -> PathBuf {
    let dir = parent.join(dir_name);
    fs::create_dir_all(&dir).unwrap();
    let artifact = format!("lib{}.so", id.replace('-', "_"));
    let manifest = format!(
        "plugin {id} {version}\ndescription CLI test plugin {id}\nmount /demo/{id}\nstate 1\nconcurrency 1\nbackend native\nbuild cargo\nartifact {artifact}\n\nprovide /test/svc/{id} 1 {{\n  description Test service {id}\n  rpc ping(bytes) -> bytes\n}}\n"
    );
    fs::write(dir.join("plugin.clevis"), manifest).unwrap();
    fs::write(dir.join(&artifact), bytes).unwrap();
    dir
}

const REAL_PLUGIN_REL_DIRS: &[&str] = &[
    "plugins/common/storage",
    "plugins/common/storage-data",
    "plugins/common/registry",
    "plugins/common/clevis-gateway",
    "plugins/sys/cli-control",
    "plugins/sys/nexusdb",
    "plugins/ui/ui-bridge",
    "plugins/ui/ui-demo",
    "plugins/ui/render/r-gpui",
    "plugins/example/plugin-a",
    "plugins/example/plugin-b",
    "plugins/example/storage-demo",
    "plugins/example/gateway-client",
];

fn build_real_legacy_fixture(root: &Path) {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let mut count = 0;
    for rel in REAL_PLUGIN_REL_DIRS {
        let source = repo_root.join(rel).join("plugin.clevis");
        let manifest = fs::read(&source).unwrap_or_else(|error| {
            panic!("read real manifest {}: {error}", source.display());
        });
        let text = String::from_utf8(manifest.clone()).unwrap();
        let mut id = String::new();
        let mut version = String::new();
        let mut declared_artifact: Option<String> = None;
        for line in text.lines() {
            let stripped = line.split('#').next().unwrap_or("").trim();
            let tokens: Vec<&str> = stripped.split_whitespace().collect();
            match tokens.as_slice() {
                ["plugin", pid, ver] => {
                    id = (*pid).to_string();
                    version = (*ver).to_string();
                }
                ["artifact", name] => declared_artifact = Some((*name).to_string()),
                _ => {}
            }
        }
        let artifact =
            declared_artifact.unwrap_or_else(|| format!("libfixture_{}.so", id.replace('-', "_")));
        let target = root.join(rel.strip_prefix("plugins/").unwrap());
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("plugin.clevis"), manifest).unwrap();
        fs::write(
            target.join(artifact),
            format!("cli-legacy-artifact-{id}-{version}"),
        )
        .unwrap();
        count += 1;
    }
    assert_eq!(count, 13);
}

#[test]
fn cli_repo_dual_root_flow_and_resolve_gc() {
    let temp = temp_tree("flow");
    let base = &temp.0;
    let config_root = base.join("config-root");
    let data_dir = base.join("chosen-data-dir");
    let legacy = base.join("legacy-plugins");
    build_real_legacy_fixture(&legacy);

    let config_root_str = config_root.to_string_lossy().into_owned();
    let data_dir_str = data_dir.to_string_lossy().into_owned();
    let legacy_str = legacy.to_string_lossy().into_owned();

    // 1) Config root stays tiny: only clevis.conf is written there.
    let view = success_json(run(&[
        "repo",
        "config",
        "set-data-dir",
        &data_dir_str,
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(view["configured_data_dir"], data_dir_str);
    assert_eq!(view["config_exists"], true);
    assert_eq!(list_relative_files(&config_root), vec!["clevis.conf"]);
    let config_text = fs::read_to_string(config_root.join("clevis.conf")).unwrap();
    assert_eq!(config_text.trim(), format!("data_dir {data_dir_str}"));
    assert!(config_text.len() < 512);
    assert!(
        !data_dir.exists(),
        "config set-data-dir must not create data dir"
    );

    let show = success_json(run(&[
        "repo",
        "config",
        "show",
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(show["format_version"], 1);
    assert_eq!(
        show["config_file"],
        config_root.join("clevis.conf").to_string_lossy().as_ref()
    );
    assert_eq!(show["effective_data_dir"], data_dir_str);
    assert_eq!(show["data_dir_source"], "config");

    // 2) init uses config data_dir; all repo files live under data_dir.
    let init = success_json(run(&["repo", "init", "--config-root", &config_root_str]));
    assert_eq!(init["initialized"], true);
    assert_eq!(init["head_revision"], 0);
    assert_eq!(init["data_dir"], data_dir_str);
    let repo_root = data_dir.join("kernel/repo");
    assert!(repo_root.join(".clevis-repo/format.json").is_file());
    assert!(repo_root.join(".clevis-repo/head.json").is_file());
    assert!(repo_root
        .join(".clevis-repo/revisions/000000.json")
        .is_file());
    assert_eq!(list_relative_files(&config_root), vec!["clevis.conf"]);

    // 3) import-legacy writes revision 1 with all 12 real main plugins into data_dir.
    let imported = success_json(run(&[
        "repo",
        "import-legacy",
        &legacy_str,
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(imported["revision"], 1);
    assert_eq!(imported["entries"].as_array().unwrap().len(), 13);
    assert!(repo_root
        .join(".clevis-repo/revisions/000001.json")
        .is_file());
    assert!(repo_root.join(".clevis-packages/plugin-a").is_dir());
    assert_eq!(list_relative_files(&config_root), vec!["clevis.conf"]);
    // Only kernel/repo under data_dir; no config root smell inside data_dir.
    assert!(!data_dir.join(".clevis-repo").exists());
    assert!(!data_dir.join("clevis.conf").exists());

    let list = success_json(run(&["repo", "list", "--config-root", &config_root_str]));
    assert_eq!(list["revision"], 1);
    assert_eq!(list["entries"].as_array().unwrap().len(), 13);
    let empty_list = success_json(run(&[
        "repo",
        "list",
        "--revision",
        "0",
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(empty_list["entries"].as_array().unwrap().len(), 0);
    let status = success_json(run(&["repo", "status", "--config-root", &config_root_str]));
    assert_eq!(status["head_revision"], 1);
    assert_eq!(status["packages_on_disk"], 13);
    assert_eq!(status["missing_head_packages"].as_array().unwrap().len(), 0);
    let show_entry = success_json(run(&[
        "repo",
        "show",
        "plugin-a",
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(show_entry["entry"]["plugin_id"], "plugin-a");
    assert_eq!(show_entry["entry"]["trust_class"], "ordinary");
    assert!(show_entry["package_path"]
        .as_str()
        .unwrap()
        .starts_with(&repo_root.to_string_lossy().into_owned()));
    let diff = success_json(run(&[
        "repo",
        "diff",
        "0",
        "1",
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(diff["added"].as_array().unwrap().len(), 13);
    assert_eq!(diff["changed"].as_array().unwrap().len(), 0);

    // 4) publish + import-path produce new revisions with distinct sources.
    let packages = base.join("packages");
    let extra_pkg = write_package(&packages, "extra", "extra-plugin", "0.1.0", b"extra-binary");
    let published = success_json(run(&[
        "repo",
        "publish",
        &extra_pkg.to_string_lossy(),
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(published["revision"], 2);
    assert_eq!(published["entry"]["source"], "publish");
    let extra_entry = published["entry"].clone();
    let imported_pkg = write_package(
        &packages,
        "imported",
        "imported-plugin",
        "0.1.0",
        b"imported-binary",
    );
    let imported_cli = success_json(run(&[
        "repo",
        "import-path",
        &imported_pkg.to_string_lossy(),
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(imported_cli["revision"], 3);
    assert_eq!(imported_cli["entry"]["source"], "import-path");

    // Idempotent publish returns unchanged at head revision 4? No: head is 3 now.
    let repeated = success_json(run(&[
        "repo",
        "publish",
        &extra_pkg.to_string_lossy(),
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(repeated["unchanged"], true);
    assert_eq!(repeated["head_changed"], false);
    assert_eq!(repeated["revision"], 3);

    // Conflict (same id/version, different artifact) exits 1 clearly.
    let conflict_pkg = write_package(
        &packages,
        "extra-conflict",
        "extra-plugin",
        "0.1.0",
        b"different-binary",
    );
    expect_failure(
        run(&[
            "repo",
            "publish",
            &conflict_pkg.to_string_lossy(),
            "--config-root",
            &config_root_str,
        ]),
        "version conflict",
    );

    // 5) rollback creates new linear revision and leaves old revision content intact.
    let rev1_before = fs::read(repo_root.join(".clevis-repo/revisions/000001.json")).unwrap();
    let rolled = success_json(run(&[
        "repo",
        "rollback",
        "1",
        "--message",
        "cli rollback",
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(rolled["revision"], 4);
    assert_eq!(rolled["parent"], 3);
    assert_eq!(rolled["target_revision"], 1);
    assert_eq!(rolled["entries"], 13);
    assert_eq!(
        fs::read(repo_root.join(".clevis-repo/revisions/000001.json")).unwrap(),
        rev1_before
    );

    // 6) resolve with a pins document built from revision 1 entries.
    let entry_plugin_a = list["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["plugin_id"] == "plugin-a")
        .unwrap();
    let pins_file = base.join("pins.json");
    fs::write(
        &pins_file,
        serde_json::to_vec_pretty(&json!({
            "format_version": 1,
            "pins": {
                "plugin-a": {
                    "layer": entry_plugin_a["layer"],
                    "version": entry_plugin_a["version"],
                    "platform": entry_plugin_a["platform"],
                    "artifact_sha256": entry_plugin_a["artifact_sha256"],
                    "manifest_sha256": entry_plugin_a["manifest_sha256"],
                    "interface_hash": entry_plugin_a["interface_hash"],
                    "state_schema": entry_plugin_a["state_schema"],
                    "trust_class": entry_plugin_a["trust_class"]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let resolved = success_json(run(&[
        "repo",
        "resolve",
        "--pins",
        &pins_file.to_string_lossy(),
        "--revision",
        "1",
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(resolved["revision"], 1);
    let resolved_pkg = &resolved["packages"]["plugin-a"];
    assert_eq!(resolved_pkg["entry"]["plugin_id"], "plugin-a");
    let artifact_path = PathBuf::from(resolved_pkg["artifact_path"].as_str().unwrap());
    assert!(artifact_path.starts_with(&repo_root));
    assert!(artifact_path.is_file());

    // Extra package published in revision 2 is protected when pinned for GC.
    let extra_pins_file = base.join("extra-pins.json");
    fs::write(
        &extra_pins_file,
        serde_json::to_vec_pretty(&json!({
            "format_version": 1,
            "pins": {
                "extra-plugin": {
                    "layer": extra_entry["layer"],
                    "version": extra_entry["version"],
                    "platform": extra_entry["platform"],
                    "artifact_sha256": extra_entry["artifact_sha256"],
                    "manifest_sha256": extra_entry["manifest_sha256"],
                    "interface_hash": extra_entry["interface_hash"],
                    "state_schema": extra_entry["state_schema"],
                    "trust_class": extra_entry["trust_class"]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let extra_package_rel = extra_entry["package"].as_str().unwrap().to_string();

    let gc_plan = success_json(run(&[
        "repo",
        "gc",
        "--dry-run",
        "--retain",
        "1",
        "--grace-ms",
        "0",
        "--pin-revision",
        "1",
        "--pins",
        &extra_pins_file.to_string_lossy(),
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(gc_plan["dry_run"], true);
    assert_eq!(gc_plan["executed"], false);
    assert_eq!(gc_plan["head_revision"], 4);
    let protected_revisions = gc_plan["protected_revisions"].as_array().unwrap();
    assert!(protected_revisions.contains(&json!(1)));
    assert!(protected_revisions.contains(&json!(4)));
    let protected_packages = gc_plan["protected_packages"].as_array().unwrap();
    assert!(
        protected_packages.contains(&json!(extra_package_rel)),
        "pinned extra package should be protected: {protected_packages:?}"
    );
    let retire_packages = gc_plan["retire_packages"].as_array().unwrap();
    assert!(!retire_packages.contains(&json!(extra_package_rel)));
    let retire_revisions = gc_plan["retire_revisions"].as_array().unwrap();
    assert!(retire_revisions.contains(&json!(0)));
    assert!(retire_revisions.contains(&json!(2)));
    assert!(retire_revisions.contains(&json!(3)));
    assert!(repo_root.join(&extra_package_rel).is_dir());

    // --refs file also protects referenced revisions.
    let refs_file = base.join("refs.json");
    fs::write(
        &refs_file,
        serde_json::to_vec_pretty(&json!({
            "format_version": 1,
            "pinned_revisions": [2]
        }))
        .unwrap(),
    )
    .unwrap();
    let gc_refs = success_json(run(&[
        "repo",
        "gc",
        "--dry-run",
        "--retain",
        "1",
        "--grace-ms",
        "0",
        "--refs",
        &refs_file.to_string_lossy(),
        "--config-root",
        &config_root_str,
    ]));
    assert!(gc_refs["protected_revisions"]
        .as_array()
        .unwrap()
        .contains(&json!(2)));
    assert!(!gc_refs["retire_revisions"]
        .as_array()
        .unwrap()
        .contains(&json!(2)));

    // 7) Tampered package fail-closed through resolve CLI.
    let mut artifact_bytes = fs::read(&artifact_path).unwrap();
    artifact_bytes[0] ^= 0xff;
    fs::write(&artifact_path, &artifact_bytes).unwrap();
    expect_failure(
        run(&[
            "repo",
            "resolve",
            "--pins",
            &pins_file.to_string_lossy(),
            "--revision",
            "1",
            "--config-root",
            &config_root_str,
        ]),
        "hash mismatch",
    );
    // Config root still contains only the small clevis.conf after all operations.
    assert_eq!(list_relative_files(&config_root), vec!["clevis.conf"]);
}

#[test]
fn cli_repo_explicit_data_dir_override_and_default_config_root() {
    let temp = temp_tree("override");
    let base = &temp.0;
    let config_root = base.join("config-root");
    let data_one = base.join("data-one");
    let data_two = base.join("data-two");
    let config_root_str = config_root.to_string_lossy().into_owned();
    let data_one_str = data_one.to_string_lossy().into_owned();
    let data_two_str = data_two.to_string_lossy().into_owned();

    success_json(run(&[
        "repo",
        "config",
        "set-data-dir",
        &data_one_str,
        "--config-root",
        &config_root_str,
    ]));
    let init = success_json(run(&[
        "repo",
        "init",
        "--data-dir",
        &data_two_str,
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(init["data_dir"], data_two_str);
    assert!(data_two
        .join("kernel/repo/.clevis-repo/format.json")
        .is_file());
    assert!(!data_one.exists());
    // Explicit --data-dir does not rewrite the config file.
    let config_text = fs::read_to_string(config_root.join("clevis.conf")).unwrap();
    assert!(config_text.contains(&format!("data_dir {data_one_str}")));
    assert_eq!(list_relative_files(&config_root), vec!["clevis.conf"]);

    // Without override the config points at the missing data_one directory -> clear error.
    expect_failure(
        run(&["repo", "list", "--config-root", &config_root_str]),
        "data directory does not exist",
    );

    // Default config root is $HOME/.clevis on Unix (with clevis.conf at its root).
    let home = base.join("home");
    fs::create_dir_all(&home).unwrap();
    let home_str = home.to_string_lossy().into_owned();
    let show = success_json(run_with_env(
        &["repo", "config", "show"],
        &[("HOME", &home_str)],
    ));
    assert_eq!(
        show["config_root"],
        home.join(".clevis").to_string_lossy().as_ref()
    );
    assert_eq!(
        show["config_file"],
        home.join(".clevis/clevis.conf").to_string_lossy().as_ref()
    );
    let data_three = base.join("data-three");
    let data_three_str = data_three.to_string_lossy().into_owned();
    let wrote = success_json(run_with_env(
        &["repo", "config", "set-data-dir", &data_three_str],
        &[("HOME", &home_str)],
    ));
    assert_eq!(wrote["configured_data_dir"], data_three_str);
    assert_eq!(
        list_relative_files(&home.join(".clevis")),
        vec!["clevis.conf"]
    );
    assert!(!data_three.exists());
}

#[test]
fn cli_repo_init_records_first_time_data_dir_selection() {
    let temp = temp_tree("record");
    let base = &temp.0;
    let config_root = base.join("fresh-config-root");
    let data_dir = base.join("fresh-data");
    let config_root_str = config_root.to_string_lossy().into_owned();
    let data_dir_str = data_dir.to_string_lossy().into_owned();
    let init = success_json(run(&[
        "repo",
        "init",
        "--data-dir",
        &data_dir_str,
        "--config-root",
        &config_root_str,
    ]));
    assert_eq!(init["data_dir"], data_dir_str);
    assert_eq!(init["config_exists"], true);
    assert_eq!(list_relative_files(&config_root), vec!["clevis.conf"]);
    let config_text = fs::read_to_string(config_root.join("clevis.conf")).unwrap();
    assert_eq!(config_text.trim(), format!("data_dir {data_dir_str}"));
    assert!(data_dir
        .join("kernel/repo/.clevis-repo/format.json")
        .is_file());
    // Subsequent commands find the recorded data_dir without --data-dir.
    let status = success_json(run(&["repo", "status", "--config-root", &config_root_str]));
    assert_eq!(status["head_revision"], 0);
    assert_eq!(list_relative_files(&config_root), vec!["clevis.conf"]);
}

#[test]
fn cli_repo_clear_errors_and_help() {
    let temp = temp_tree("errors");
    let base = &temp.0;
    let config_root = base.join("config-root");
    let config_root_str = config_root.to_string_lossy().into_owned();

    // Missing data_dir in config.
    expect_failure(
        run(&["repo", "list", "--config-root", &config_root_str]),
        "data_dir is not configured",
    );

    // data_dir inside config root rejected before writing anything.
    let inside = config_root.join("inside-data");
    expect_failure(
        run(&[
            "repo",
            "config",
            "set-data-dir",
            &inside.to_string_lossy(),
            "--config-root",
            &config_root_str,
        ]),
        "outside the config root",
    );
    assert!(!config_root.exists());

    // data_dir exists as a file.
    let file_data = base.join("file-data");
    fs::write(&file_data, "not a dir").unwrap();
    expect_failure(
        run(&[
            "repo",
            "init",
            "--data-dir",
            &file_data.to_string_lossy(),
            "--config-root",
            &config_root_str,
        ]),
        "not a directory",
    );

    // data_dir parent is a file.
    let blocker = base.join("blocker");
    fs::write(&blocker, "file").unwrap();
    let blocked_data = blocker.join("child");
    expect_failure(
        run(&[
            "repo",
            "init",
            "--data-dir",
            &blocked_data.to_string_lossy(),
            "--config-root",
            &config_root_str,
        ]),
        "create data_dir failed",
    );

    // Existing data_dir without initialized repo.
    let empty_data = base.join("empty-data");
    fs::create_dir_all(&empty_data).unwrap();
    fs::write(
        config_root.join("clevis.conf"),
        format!("data_dir {}\n", empty_data.display()),
    )
    .unwrap_or_else(|_| {
        fs::create_dir_all(&config_root).unwrap();
        fs::write(
            config_root.join("clevis.conf"),
            format!("data_dir {}\n", empty_data.display()),
        )
        .unwrap()
    });
    expect_failure(
        run(&["repo", "status", "--config-root", &config_root_str]),
        "not initialized",
    );
    assert_eq!(list_relative_files(&config_root), vec!["clevis.conf"]);

    // Unknown command/option and missing pins file.
    expect_failure(run(&["repo", "bogus"]), "unknown repo command");
    expect_failure(
        run(&["repo", "list", "--bogus-flag"]),
        "unknown repo option",
    );
    expect_failure(
        run(&["repo", "resolve", "--config-root", &config_root_str]),
        "requires --pins",
    );

    // Valid help paths.
    for args in [vec!["repo", "help"], vec!["repo", "--help"], vec!["--help"]] {
        let output = run(&args);
        assert!(output.status.success(), "help failed for {args:?}");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        if args == vec!["--help"] {
            assert!(stdout.contains("clevis repo"));
        } else {
            assert!(stdout.contains("--config-root"));
            assert!(stdout.contains("data_dir"));
            assert!(stdout.contains("USERPROFILE"));
            assert!(!stdout.contains("APPDATA"));
        }
    }
}

#[test]
fn cli_repo_relative_data_dir_rejected_and_cli_paths_normalized() {
    let temp = temp_tree("relative");
    let base = &temp.0;
    let cwd = base.join("cwd");
    fs::create_dir_all(&cwd).unwrap();

    // config set-data-dir relative -> normalized absolute and written absolute.
    let cfg1 = base.join("cfg1");
    let cfg1_str = cfg1.to_string_lossy().into_owned();
    let set = success_json(run_in_dir_with_env(
        &cwd,
        &[
            "repo",
            "config",
            "set-data-dir",
            "relative-data",
            "--config-root",
            &cfg1_str,
        ],
        &[],
    ));
    let expected1 = cwd.join("relative-data");
    assert_eq!(
        set["configured_data_dir"],
        expected1.to_string_lossy().as_ref()
    );
    let text = fs::read_to_string(cfg1.join("clevis.conf")).unwrap();
    assert!(text.contains(&format!("data_dir {}", expected1.display())));
    assert!(!text.contains("data_dir relative-data"));
    assert!(!expected1.exists());

    // init --data-dir relative -> normalized absolute, repo created there, config records absolute.
    let cfg2 = base.join("cfg2");
    let cfg2_str = cfg2.to_string_lossy().into_owned();
    let init = success_json(run_in_dir_with_env(
        &cwd,
        &[
            "repo",
            "init",
            "--data-dir",
            "data-two",
            "--config-root",
            &cfg2_str,
        ],
        &[],
    ));
    let expected2 = cwd.join("data-two");
    assert_eq!(init["data_dir"], expected2.to_string_lossy().as_ref());
    assert_eq!(init["config_exists"], true);
    assert!(expected2
        .join("kernel/repo/.clevis-repo/format.json")
        .is_file());
    let text2 = fs::read_to_string(cfg2.join("clevis.conf")).unwrap();
    assert!(text2.contains(&format!("data_dir {}", expected2.display())));
    assert_eq!(list_relative_files(&cfg2), vec!["clevis.conf"]);

    // Relative config data_dir fails closed on show/init.
    let cfg3 = base.join("cfg3");
    fs::create_dir_all(&cfg3).unwrap();
    fs::write(cfg3.join("clevis.conf"), "data_dir ../relative-store\n").unwrap();
    let cfg3_str = cfg3.to_string_lossy().into_owned();
    for args in [
        vec!["repo", "config", "show", "--config-root", cfg3_str.as_str()],
        vec!["repo", "init", "--config-root", cfg3_str.as_str()],
    ] {
        expect_failure(run(&args), "DATA_DIR_NOT_ABSOLUTE");
    }
    assert_eq!(list_relative_files(&cfg3), vec!["clevis.conf"]);

    // $VAR expansion resulting in a relative path is rejected; absolute is accepted.
    let cfg4 = base.join("cfg4");
    fs::create_dir_all(&cfg4).unwrap();
    fs::write(cfg4.join("clevis.conf"), "data_dir $REL_DATA\n").unwrap();
    let cfg4_str = cfg4.to_string_lossy().into_owned();
    expect_failure(
        run_with_env(
            &["repo", "config", "show", "--config-root", &cfg4_str],
            &[("REL_DATA", "still-relative")],
        ),
        "DATA_DIR_NOT_ABSOLUTE",
    );
    let abs_env_data = base.join("env-data");
    let abs_env_data_str = abs_env_data.to_string_lossy().into_owned();
    let show = success_json(run_with_env(
        &["repo", "config", "show", "--config-root", &cfg4_str],
        &[("REL_DATA", &abs_env_data_str)],
    ));
    assert_eq!(show["effective_data_dir"], abs_env_data_str);
    assert_eq!(list_relative_files(&cfg4), vec!["clevis.conf"]);

    // Relative CLEVIS_DATA_DIR is rejected on resolution.
    let cfg5 = base.join("cfg5");
    let cfg5_str = cfg5.to_string_lossy().into_owned();
    expect_failure(
        run_with_env(
            &["repo", "init", "--config-root", &cfg5_str],
            &[("CLEVIS_DATA_DIR", "relative-env-data")],
        ),
        "DATA_DIR_NOT_ABSOLUTE",
    );

    // Windows absolute data_dir in clevis.conf validates independent of Unix path semantics.
    let cfg_win = base.join("cfg-win");
    fs::create_dir_all(&cfg_win).unwrap();
    fs::write(
        cfg_win.join("clevis.conf"),
        concat!(r#"data_dir "D:\ClevisData""#, "\n"),
    )
    .unwrap();
    let cfg_win_str = cfg_win.to_string_lossy().into_owned();
    let show_win = success_json(run(&[
        "repo",
        "config",
        "show",
        "--config-root",
        &cfg_win_str,
    ]));
    assert_eq!(show_win["configured_data_dir"], r"D:\ClevisData");
    assert_eq!(show_win["effective_data_dir"], r"D:\ClevisData");
    assert_eq!(show_win["data_dir_source"], "config");
    assert_eq!(list_relative_files(&cfg_win), vec!["clevis.conf"]);
}

#[cfg(not(windows))]
#[test]
fn cli_repo_default_config_root_without_home_fails_clearly() {
    let output = run_with_env(&["repo", "config", "show"], &[("HOME", "")]);
    expect_failure(output, "HOME is not set");
}

#[test]
fn cli_repo_clevis_home_env_selects_config_root() {
    let temp = temp_tree("clevis-home");
    let base = &temp.0;
    let env_root = base.join("env-config-root");
    fs::create_dir_all(&env_root).unwrap();
    let data_dir = base.join("env-data-dir");
    fs::write(
        env_root.join("clevis.conf"),
        format!("data_dir {}\n", data_dir.display()),
    )
    .unwrap();
    let env_root_str = env_root.to_string_lossy().into_owned();
    let show = success_json(run_with_env(
        &["repo", "config", "show"],
        &[("CLEVIS_HOME", &env_root_str)],
    ));
    assert_eq!(show["config_root"], env_root_str);
    assert_eq!(
        show["config_file"],
        env_root.join("clevis.conf").to_string_lossy().as_ref()
    );
    assert_eq!(
        show["effective_data_dir"],
        data_dir.to_string_lossy().as_ref()
    );
    // Explicit --config-root wins over CLEVIS_HOME.
    let explicit_root = base.join("explicit-config-root");
    fs::create_dir_all(&explicit_root).unwrap();
    let explicit_data = base.join("explicit-data");
    fs::write(
        explicit_root.join("clevis.conf"),
        format!("data_dir {}\n", explicit_data.display()),
    )
    .unwrap();
    let explicit_str = explicit_root.to_string_lossy().into_owned();
    let show2 = success_json(run_with_env(
        &["repo", "config", "show", "--config-root", &explicit_str],
        &[("CLEVIS_HOME", &env_root_str)],
    ));
    assert_eq!(show2["config_root"], explicit_str);
    assert_eq!(
        show2["config_file"],
        explicit_root.join("clevis.conf").to_string_lossy().as_ref()
    );
}
