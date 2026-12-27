use serde_json::Value;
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
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "clevis-profile-cli-{name}-{}-{}-{nanos}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    TempTree(path)
}

fn run(args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_clevis"));
    command
        .args(args)
        .env_remove("CLEVIS_CONFIG")
        .env_remove("CLEVIS_CONFIG_ROOT")
        .env_remove("CLEVIS_HOME")
        .env_remove("CLEVIS_DATA_DIR");
    command.output().expect("run clevis")
}

fn success_json(output: Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success(),
        "command failed {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status.code()
    );
    serde_json::from_str(&stdout).unwrap_or_else(|error| {
        panic!("stdout is not JSON: {error}\nstdout: {stdout}\nstderr: {stderr}")
    })
}

fn failure_stderr(output: Output, needle: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(
        output.status.code(),
        Some(1),
        "expected exit 1\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stderr.contains(needle),
        "expected stderr to contain {needle:?}: {stderr}"
    );
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn init_show_and_fail_closed_modes() {
    let temp = temp_tree("init");
    let config_root = temp.0.join("config-root");
    let data_dir = temp.0.join("user-data");
    let config_root_s = config_root.to_string_lossy().into_owned();
    let data_dir_s = data_dir.to_string_lossy().into_owned();

    let output = run(&[
        "init",
        "--config-root",
        &config_root_s,
        "--data-dir",
        &data_dir_s,
    ]);
    let value = success_json(output);
    assert_eq!(value["initialized"], true);
    assert_eq!(value["data_dir"], data_dir_s);
    assert_eq!(entries(&config_root), vec!["clevis.conf".to_string()]);
    assert!(data_dir.join("kernel/format.json").is_file());
    assert!(data_dir.join("run").is_dir());

    let output = run(&["data-dir", "show", "--config-root", &config_root_s]);
    let shown = success_json(output);
    assert_eq!(shown["data_dir"], data_dir_s);
    assert_eq!(shown["root_kind"], "clevis-data");
    assert!(shown["control_socket"]
        .as_str()
        .unwrap()
        .ends_with("run/clevis-host.sock"));

    failure_stderr(run(&["init"]), "--data-dir");
    failure_stderr(
        run(&[
            "init",
            "--config-root",
            &config_root_s,
            "--data-dir",
            config_root.join("inside").to_string_lossy().as_ref(),
        ]),
        "DATA_DIR_INSIDE_CONFIG_ROOT",
    );

    let missing = temp.0.join("missing-config");
    fs::create_dir_all(&missing).unwrap();
    failure_stderr(
        run(&[
            "data-dir",
            "show",
            "--config-root",
            missing.to_string_lossy().as_ref(),
        ]),
        "DATA_DIR_REQUIRED",
    );

    let relative = temp.0.join("relative-config");
    fs::create_dir_all(&relative).unwrap();
    fs::write(relative.join("clevis.conf"), "data_dir relative/data\n").unwrap();
    failure_stderr(
        run(&[
            "data-dir",
            "show",
            "--config-root",
            relative.to_string_lossy().as_ref(),
        ]),
        "DATA_DIR_NOT_ABSOLUTE",
    );

    let uninitialized_config = temp.0.join("uninit-config");
    let uninit_data = temp.0.join("uninit-data");
    fs::create_dir_all(&uninitialized_config).unwrap();
    fs::create_dir_all(&uninit_data).unwrap();
    fs::write(
        uninitialized_config.join("clevis.conf"),
        format!("data_dir {}\n", uninit_data.display()),
    )
    .unwrap();
    failure_stderr(
        run(&[
            "data-dir",
            "show",
            "--config-root",
            uninitialized_config.to_string_lossy().as_ref(),
        ]),
        "DATA_DIR_NOT_INITIALIZED",
    );
}

#[test]
fn data_dir_migrate_cli_copies_verifies_switches_and_retains_old() {
    let temp = temp_tree("migrate");
    let config_root = temp.0.join("config-root");
    let old_data = temp.0.join("old-data");
    let new_data = temp.0.join("new-data");
    let config_root_s = config_root.to_string_lossy().into_owned();
    success_json(run(&[
        "init",
        "--config-root",
        &config_root_s,
        "--data-dir",
        old_data.to_string_lossy().as_ref(),
    ]));
    fs::write(old_data.join("kernel/marker.txt"), b"migration-marker").unwrap();
    fs::create_dir_all(old_data.join("stores/store-00000001/db")).unwrap();
    fs::write(
        old_data.join("stores/store-00000001/db/store.db"),
        b"opaque-row",
    )
    .unwrap();

    let output = run(&[
        "data-dir",
        "migrate",
        new_data.to_string_lossy().as_ref(),
        "--config-root",
        &config_root_s,
    ]);
    let outcome = success_json(output);
    assert_eq!(outcome["old_data_dir_retained"], true);
    assert_eq!(outcome["new_data_dir"], new_data.to_string_lossy().as_ref());
    assert!(outcome["files_copied"].as_u64().unwrap() >= 2);
    assert_eq!(
        fs::read(new_data.join("stores/store-00000001/db/store.db")).unwrap(),
        b"opaque-row"
    );
    assert_eq!(
        fs::read(old_data.join("stores/store-00000001/db/store.db")).unwrap(),
        b"opaque-row"
    );
    assert_eq!(entries(&config_root), vec!["clevis.conf".to_string()]);
    let shown = success_json(run(&["data-dir", "show", "--config-root", &config_root_s]));
    assert_eq!(shown["data_dir"], new_data.to_string_lossy().as_ref());

    // Non-empty target refused without changing config.
    let occupied = temp.0.join("occupied");
    fs::create_dir_all(&occupied).unwrap();
    fs::write(occupied.join("junk"), b"x").unwrap();
    failure_stderr(
        run(&[
            "data-dir",
            "migrate",
            occupied.to_string_lossy().as_ref(),
            "--config-root",
            &config_root_s,
        ]),
        "DATA_DIR_NOT_EMPTY",
    );
    let shown = success_json(run(&["data-dir", "show", "--config-root", &config_root_s]));
    assert_eq!(shown["data_dir"], new_data.to_string_lossy().as_ref());
}
