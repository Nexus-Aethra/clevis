use clevis_core::kernel::control::handle_control;
use clevis_core::{CoreError, Kernel, KernelOptions};
use clevis_repo::{profile, Repo};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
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
        "clevis-kernel-p6-{name}-{}-{}-{nanos}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    TempTree(path)
}

fn open_kernel(temp: &TempTree) -> (Arc<Kernel>, PathBuf) {
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let plugin_dir = temp.0.join("plugins");
    fs::create_dir_all(&plugin_dir).unwrap();
    install_bridge_into_plugin_dir(&plugin_dir);
    let profile = profile::init_profile(Some(&config_root), None, &data_dir).unwrap();
    Repo::init_data_dir(&data_dir).unwrap();
    let kernel = Kernel::open(
        profile,
        KernelOptions::new().with_plugin_dir(plugin_dir.clone()),
    )
    .unwrap();
    (kernel, plugin_dir)
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("workspace root")
        .to_path_buf()
}

fn lib_file_name(stem: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("{stem}.dll")
    } else if cfg!(target_os = "macos") {
        format!("lib{stem}.dylib")
    } else {
        format!("lib{stem}.so")
    }
}

fn plugin_libraries() -> (PathBuf, PathBuf) {
    static LIBS: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    LIBS.get_or_init(|| {
        let exe = std::env::current_exe().unwrap();
        let release = exe
            .components()
            .any(|component| component.as_os_str() == "release");
        let target_root = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| workspace_root().join("target"));
        let profile_dir = target_root.join(if release { "release" } else { "debug" });
        let fixture = profile_dir.join(lib_file_name("clevis_plugin_vkernel_fixture"));
        let bridge = profile_dir.join(lib_file_name("clevis_bridge_plugin"));
        if !fixture.is_file() || !bridge.is_file() {
            let mut command =
                Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
            command.current_dir(workspace_root());
            command
                .args([
                    "build",
                    "-p",
                    "clevis-plugin-vkernel-fixture",
                    "-p",
                    "clevis-bridge-plugin",
                    "--target-dir",
                ])
                .arg(&target_root);
            if release {
                command.arg("--release");
            }
            let status = command.status().expect("build plugin fixture libraries");
            assert!(status.success(), "building plugin fixture libraries failed");
            assert!(
                fixture.is_file(),
                "missing fixture library {}",
                fixture.display()
            );
            assert!(
                bridge.is_file(),
                "missing bridge library {}",
                bridge.display()
            );
        }
        (fixture, bridge)
    })
    .clone()
}

fn fixture_library() -> PathBuf {
    plugin_libraries().0
}

fn bridge_library() -> PathBuf {
    plugin_libraries().1
}

fn install_bridge_into_plugin_dir(plugin_dir: &Path) {
    let dir = plugin_dir.join("sys/plugin-bridge");
    fs::create_dir_all(&dir).unwrap();
    let source_manifest = workspace_root().join("plugins/sys/plugin-bridge/plugin.clevis");
    let artifact_name = lib_file_name("clevis_bridge_plugin");
    let mut manifest = fs::read_to_string(source_manifest).unwrap();
    if !manifest
        .lines()
        .any(|line| line.trim_start().starts_with("artifact "))
    {
        if let Some(index) = manifest.find('\n') {
            manifest.insert_str(index + 1, &format!("artifact {artifact_name}\n"));
        }
    }
    fs::write(dir.join("plugin.clevis"), manifest).unwrap();
    fs::copy(bridge_library(), dir.join(artifact_name)).unwrap();
}

fn fixture_bytes() -> Vec<u8> {
    fs::read(fixture_library()).expect("read fixture library")
}

fn write_fixture_package_dir(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    let artifact_name = lib_file_name("clevis_plugin_vkernel_fixture");
    let manifest_path =
        workspace_root().join("crates/runtime/clevis-plugin-vkernel-fixture/plugin.clevis");
    let manifest = fs::read_to_string(manifest_path).unwrap().replace(
        "artifact libclevis_plugin_vkernel_fixture.so",
        &format!("artifact {artifact_name}"),
    );
    fs::write(dir.join("plugin.clevis"), manifest).unwrap();
    fs::copy(fixture_library(), dir.join(artifact_name)).unwrap();
}

fn write_package(parent: &Path, name: &str, _id: &str, _version: &str) -> PathBuf {
    let dir = parent.join(name);
    write_fixture_package_dir(&dir);
    dir
}

fn write_package_with(
    parent: &Path,
    name: &str,
    id: &str,
    version: &str,
    layer_line: &str,
    extra: &str,
    artifact_bytes: &[u8],
    artifact: &str,
) -> PathBuf {
    let dir = parent.join(name);
    fs::create_dir_all(&dir).unwrap();
    let manifest = format!(
        "plugin {id} {version}\ndescription Test plugin {id} {version}\nmount /demo/{id}\n{layer_line}\nstate 1\nconcurrency 1\nbackend native\nbuild cargo\nartifact {artifact}\n{extra}\nprovide /demo/{id} 1 {{\n  description Test service {id}\n  rpc ping(bytes) -> bytes\n}}\n"
    );
    fs::write(dir.join("plugin.clevis"), manifest).unwrap();
    fs::write(dir.join(artifact), artifact_bytes).unwrap();
    dir
}

fn write_bad_package(parent: &Path, name: &str, id: &str, version: &str) -> PathBuf {
    write_package_with(
        parent,
        name,
        id,
        version,
        "layer v-kernel",
        "",
        b"not-a-real-library",
        &format!("lib{}.so", id.replace('-', "_")),
    )
}

fn find_file_recursive(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_file() && path.file_name().and_then(|value| value.to_str()) == Some(name) {
            return Some(path);
        }
        if path.is_dir() {
            if let Some(found) = find_file_recursive(&path, name) {
                return Some(found);
            }
        }
    }
    None
}

fn call_raw(kernel: &Arc<Kernel>, method: &str, payload: &Value) -> Result<Value, CoreError> {
    let bytes = serde_json::to_vec(payload).unwrap();
    let response = handle_control(kernel, None, "cli", method, &bytes)?;
    Ok(serde_json::from_slice(&response).unwrap())
}

fn error_code(error: CoreError) -> String {
    match error {
        CoreError::Kernel { code, .. } => code,
        CoreError::Load(_) => "LOAD_ERROR".into(),
        other => other.to_string(),
    }
}

#[test]
fn kernel_global_repo_load_and_instance_install_flow() {
    let temp = temp_tree("flow");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    let pkg = write_package(&temp.0, "pkg-demo", "vkernel-fixture", "0.1.0");

    let source = pkg.to_string_lossy().into_owned();
    let loaded = call_raw(
        &kernel,
        "kernel.plugin_load",
        &json!({"source": source, "message": "initial load"}),
    )
    .unwrap();
    assert_eq!(loaded["ok"], true, "{loaded}");
    assert_eq!(loaded["plugin_id"], "vkernel-fixture");
    assert_eq!(loaded["version"], "0.1.0");
    assert_eq!(loaded["layer"], "v-kernel");
    assert_eq!(loaded["revision"], 1);
    assert_eq!(loaded["unchanged"], false);
    assert_eq!(loaded["artifact_sha256"].as_str().unwrap().len(), 64);

    // Loading the identical package again is idempotent (no new revision).
    let again = call_raw(&kernel, "kernel.plugin_load", &json!({"source": source})).unwrap();
    assert_eq!(again["unchanged"], true, "{again}");
    assert_eq!(again["revision"], 1);

    let catalog = call_raw(&kernel, "kernel.plugins", &json!({})).unwrap();
    let ids: Vec<&str> = catalog["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|plugin| plugin["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"vkernel-fixture"), "{catalog}");

    let status = call_raw(&kernel, "kernel.repo_status", &json!({})).unwrap();
    assert_eq!(status["ok"], true, "{status}");
    assert_eq!(status["initialized"], true);
    assert_eq!(status["revision"], 1);
    assert_eq!(status["package_entries"], 1);
    assert!(status["library_cache"]["target"].is_string());
    assert_eq!(status["library_cache"]["opens"], 0);

    // Create an instance; the plugin is not installed implicitly.
    let created = call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "alpha", "kernel_services": []}),
    )
    .unwrap();
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(created["info"]["plugins"], json!([]));

    let installed = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "alpha", "plugin_id": "vkernel-fixture"}),
    )
    .unwrap();
    assert_eq!(installed["ok"], true, "{installed}");
    assert_eq!(installed["plugin_id"], "vkernel-fixture");
    assert_eq!(installed["info"]["plugins"], json!(["vkernel-fixture"]));
    let pin = &installed["info"]["pins"]["vkernel-fixture"];
    assert_eq!(pin["layer"], "v-kernel");
    assert_eq!(pin["artifact_sha256"], loaded["artifact_sha256"]);
    assert_eq!(pin["manifest_sha256"], loaded["manifest_sha256"]);

    // Re-install is idempotent.
    let repeat = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "alpha", "plugin_id": "vkernel-fixture"}),
    )
    .unwrap();
    assert_eq!(repeat["ok"], true, "{repeat}");
    assert_eq!(repeat["info"]["pins"]["vkernel-fixture"], *pin);

    // The installed selection is persisted in the v-kernel record.
    let record: Value =
        serde_json::from_slice(&fs::read(kernel.profile().vkernel_file("alpha")).unwrap()).unwrap();
    assert_eq!(record["plugins"], json!(["vkernel-fixture"]));
    assert_eq!(
        record["pins"]["vkernel-fixture"]["artifact_sha256"],
        pin["artifact_sha256"]
    );
    assert_eq!(record["repo_revision"], 1, "{record}");

    // The kernel-global plugin tree resolves mounts for the selected instance
    // and reports the stopped record selection.
    let tree = call_raw(&kernel, "vkernel.plugins", &json!({"vkernel": "alpha"})).unwrap();
    assert_eq!(tree["id"], "alpha", "{tree}");
    assert_eq!(tree["running"], false, "{tree}");
    assert_eq!(tree["phase"], "stopped", "{tree}");
    let tree_plugins = tree["plugins"].as_array().unwrap();
    // Stopped instances also report the kernel-bootstrapped plugin-bridge as
    // part of the auto-assembled virtual plugin set.
    assert_eq!(tree_plugins.len(), 2, "{tree}");
    let fixture = tree_plugins
        .iter()
        .find(|plugin| plugin["id"] == "vkernel-fixture")
        .expect("selected fixture present");
    assert_eq!(fixture["mount"], "/demo/vkernel");
    assert_eq!(fixture["layer"], "v-kernel");
    assert_eq!(fixture["state"], "selected");
    assert_eq!(fixture["pinned"], true);
    assert_eq!(fixture["origin"], "selected");
    assert_eq!(fixture["backing"], "artifact");
    let bridge = tree_plugins
        .iter()
        .find(|plugin| plugin["id"] == "plugin-bridge")
        .expect("bootstrap bridge present");
    assert_eq!(bridge["mount"], "/system/plugin-bridge");
    assert_eq!(bridge["state"], "selected");
    assert_eq!(bridge["pinned"], false);
    assert_eq!(bridge["origin"], "bootstrap");
    assert_eq!(bridge["backing"], "artifact");

    // Switching current lets target-less instance operations resolve it.
    call_raw(&kernel, "vkernel.switch", &json!({"id": "alpha"})).unwrap();
    let via_current_tree = call_raw(&kernel, "vkernel.plugins", &json!({})).unwrap();
    assert_eq!(via_current_tree["id"], "alpha", "{via_current_tree}");
    let via_current = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"plugin_id": "vkernel-fixture"}),
    )
    .unwrap();
    assert_eq!(via_current["ok"], true, "{via_current}");
    assert_eq!(via_current["vkernel"], "alpha");

    // Unknown plugin and uninstall errors are explicit.
    let missing = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "alpha", "plugin_id": "does-not-exist"}),
    )
    .unwrap_err();
    assert_eq!(error_code(missing), "PLUGIN_NOT_FOUND");

    let removed = call_raw(
        &kernel,
        "vkernel.uninstall",
        &json!({"vkernel": "alpha", "plugin_id": "vkernel-fixture"}),
    )
    .unwrap();
    assert_eq!(removed["ok"], true, "{removed}");
    assert_eq!(removed["info"]["plugins"], json!([]));
    assert!(removed["info"]["pins"].get("vkernel-fixture").is_none());
    let record: Value =
        serde_json::from_slice(&fs::read(kernel.profile().vkernel_file("alpha")).unwrap()).unwrap();
    assert!(record.get("repo_revision").is_none(), "{record}");

    let missing_uninstall = call_raw(
        &kernel,
        "vkernel.uninstall",
        &json!({"vkernel": "alpha", "plugin_id": "vkernel-fixture"}),
    )
    .unwrap_err();
    assert_eq!(error_code(missing_uninstall), "PLUGIN_NOT_INSTALLED");
}

#[test]
fn running_instance_install_failure_rolls_back_runtime_and_record() {
    let temp = temp_tree("running-rollback");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    let pkg = write_bad_package(&temp.0, "pkg-bad", "bad-artifact", "0.1.0");
    let loaded = call_raw(
        &kernel,
        "kernel.plugin_load",
        &json!({"source": pkg.to_string_lossy()}),
    )
    .unwrap();
    assert_eq!(loaded["ok"], true, "{loaded}");

    let created = call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "live", "kernel_services": []}),
    )
    .unwrap();
    assert_eq!(created["ok"], true, "{created}");
    call_raw(&kernel, "vkernel.start", &json!({"id": "live"})).unwrap();

    let error = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "live", "plugin_id": "bad-artifact"}),
    )
    .unwrap_err();
    assert_eq!(error_code(error), "LOAD_ERROR");

    let info = call_raw(&kernel, "vkernel.status", &json!({"id": "live"})).unwrap();
    assert_eq!(info["running"], true, "{info}");
    assert_eq!(info["plugins"], json!([]), "{info}");
    assert!(info["pins"].get("bad-artifact").is_none());
    let record: Value =
        serde_json::from_slice(&fs::read(kernel.profile().vkernel_file("live")).unwrap()).unwrap();
    assert_eq!(record["plugins"], json!([]));
    let tree = call_raw(&kernel, "vkernel.plugins", &json!({"id": "live"})).unwrap();
    assert_eq!(tree["id"], "live", "{tree}");
    assert_eq!(tree["running"], true, "{tree}");
    assert_eq!(tree["phase"], "running", "{tree}");
    let tree_plugins = tree["plugins"].as_array().unwrap();
    assert!(
        tree_plugins
            .iter()
            .any(|plugin| plugin["id"] == "plugin-bridge" && plugin["pinned"] == false),
        "{tree}"
    );
    assert!(
        !tree_plugins
            .iter()
            .any(|plugin| plugin["id"] == "bad-artifact"),
        "{tree}"
    );
}

#[test]
fn stopped_install_rejects_unloadable_artifact_without_persisting() {
    let temp = temp_tree("stopped-preflight");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    let pkg = write_bad_package(&temp.0, "pkg-bad-stopped", "bad-stopped", "0.1.0");
    let loaded = call_raw(
        &kernel,
        "kernel.plugin_load",
        &json!({"source": pkg.to_string_lossy()}),
    )
    .unwrap();
    assert_eq!(loaded["ok"], true, "{loaded}");
    call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "alpha", "kernel_services": []}),
    )
    .unwrap();
    let error = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "alpha", "plugin_id": "bad-stopped"}),
    )
    .unwrap_err();
    assert_eq!(error_code(error), "LOAD_ERROR");
    let info = call_raw(&kernel, "vkernel.status", &json!({"id": "alpha"})).unwrap();
    assert_eq!(info["plugins"], json!([]), "{info}");
    let record: Value =
        serde_json::from_slice(&fs::read(kernel.profile().vkernel_file("alpha")).unwrap()).unwrap();
    assert_eq!(record["plugins"], json!([]));
    assert!(record["pins"].get("bad-stopped").is_none());
}

#[test]
fn running_install_uninstall_restarts_instance_and_tree_reports_bootstrap_bridge() {
    let temp = temp_tree("running-success");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    let pkg = write_package(&temp.0, "pkg-demo", "vkernel-fixture", "0.1.0");
    call_raw(
        &kernel,
        "kernel.plugin_load",
        &json!({"source": pkg.to_string_lossy()}),
    )
    .unwrap();
    call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "live", "kernel_services": []}),
    )
    .unwrap();
    call_raw(&kernel, "vkernel.start", &json!({"id": "live"})).unwrap();

    let before = call_raw(&kernel, "vkernel.plugins", &json!({"id": "live"})).unwrap();
    assert_eq!(before["running"], true, "{before}");
    let before_plugins = before["plugins"].as_array().unwrap();
    let bridge = before_plugins
        .iter()
        .find(|plugin| plugin["id"] == "plugin-bridge")
        .expect("plugin-bridge loaded");
    assert_eq!(bridge["pinned"], false, "{bridge}");
    assert_eq!(bridge["mount"], "/system/plugin-bridge", "{bridge}");

    let installed = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "live", "plugin_id": "vkernel-fixture"}),
    )
    .unwrap();
    assert_eq!(installed["ok"], true, "{installed}");
    assert_eq!(installed["info"]["running"], true, "{installed}");
    assert_eq!(installed["info"]["plugins"], json!(["vkernel-fixture"]));
    let tree = call_raw(&kernel, "vkernel.plugins", &json!({"id": "live"})).unwrap();
    let ids: Vec<&str> = tree["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|plugin| plugin["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"plugin-bridge"), "{tree}");
    assert!(ids.contains(&"vkernel-fixture"), "{tree}");
    assert_eq!(
        tree["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|plugin| plugin["id"] == "vkernel-fixture")
            .unwrap()["state"],
        "loaded"
    );

    let uninstalled = call_raw(
        &kernel,
        "vkernel.uninstall",
        &json!({"vkernel": "live", "plugin_id": "vkernel-fixture"}),
    )
    .unwrap();
    assert_eq!(uninstalled["ok"], true, "{uninstalled}");
    assert_eq!(uninstalled["info"]["running"], true, "{uninstalled}");
    assert_eq!(uninstalled["info"]["plugins"], json!([]));
    let after = call_raw(&kernel, "vkernel.plugins", &json!({"id": "live"})).unwrap();
    let ids: Vec<&str> = after["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|plugin| plugin["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"plugin-bridge"), "{after}");
    assert!(!ids.contains(&"vkernel-fixture"), "{after}");

    let bridge_err = call_raw(
        &kernel,
        "vkernel.uninstall",
        &json!({"vkernel": "live", "plugin_id": "plugin-bridge"}),
    )
    .unwrap_err();
    assert_eq!(error_code(bridge_err), "PLUGIN_BOOTSTRAPPED");
}

#[test]
fn repository_and_install_errors_preserve_specific_codes() {
    let temp = temp_tree("errors");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "alpha", "kernel_services": []}),
    )
    .unwrap();

    let good = write_package(&temp.0, "pkg-good", "conflict-plugin", "0.1.0");
    call_raw(
        &kernel,
        "kernel.plugin_load",
        &json!({"source": good.to_string_lossy()}),
    )
    .unwrap();
    // Same id+version with different package bytes is a registry conflict.
    let changed = write_package(&temp.0, "pkg-good-changed", "conflict-plugin", "0.1.0");
    let changed_manifest = changed.join("plugin.clevis");
    let updated_manifest = fs::read_to_string(&changed_manifest).unwrap().replace(
        "v-kernel fixture plugin using host state and RPC for isolation tests",
        "Changed package description",
    );
    fs::write(&changed_manifest, updated_manifest).unwrap();
    let conflict = call_raw(
        &kernel,
        "kernel.plugin_load",
        &json!({"source": changed.to_string_lossy()}),
    )
    .unwrap_err();
    assert_eq!(error_code(conflict), "VERSION_CONFLICT");

    let need_service = write_package_with(
        &temp.0,
        "pkg-needs-service",
        "needs-service",
        "0.1.0",
        "layer v-kernel",
        "requires kernel missing-svc 1",
        &fixture_bytes(),
        "libclevis_plugin_vkernel_fixture.so",
    );
    let service_err = call_raw(
        &kernel,
        "kernel.plugin_load",
        &json!({"source": need_service.to_string_lossy()}),
    )
    .unwrap_err();
    assert_eq!(error_code(service_err), "KERNEL_SERVICE_UNAVAILABLE");

    // An initialized repository is authoritative: a plugin present only in
    // the direct plugin-dir catalog must not be installable.
    let catalog_only = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "alpha", "plugin_id": "plugin-bridge"}),
    )
    .unwrap_err();
    assert_eq!(error_code(catalog_only), "PLUGIN_NOT_FOUND");
    let missing_vk_bridge = call_raw(
        &kernel,
        "vkernel.uninstall",
        &json!({"vkernel": "missing", "plugin_id": "plugin-bridge"}),
    )
    .unwrap_err();
    assert_eq!(error_code(missing_vk_bridge), "VKERNEL_NOT_FOUND");

    // Corrupting the repository head surfaces KERNEL_REPO_CORRUPT (fail-closed,
    // no silent fallback to the direct catalog).
    let head_path = kernel.profile().repo_root().join(".clevis-repo/head.json");
    fs::write(&head_path, b"{not valid json").unwrap();
    let corrupt = call_raw(
        &kernel,
        "kernel.plugin_load",
        &json!({"source": good.to_string_lossy()}),
    )
    .unwrap_err();
    assert_eq!(error_code(corrupt), "KERNEL_REPO_CORRUPT");
}

#[test]
fn install_falls_back_to_catalog_when_repo_is_not_initialized() {
    let temp = temp_tree("catalog-fallback");
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let plugin_dir = temp.0.join("plugins");
    fs::create_dir_all(&plugin_dir).unwrap();
    let profile = profile::init_profile(Some(&config_root), None, &data_dir).unwrap();
    let pkg_dir = plugin_dir.join("catalog-demo");
    write_fixture_package_dir(&pkg_dir);
    let kernel = Kernel::open(profile, KernelOptions::new().with_plugin_dir(plugin_dir)).unwrap();
    call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "alpha", "kernel_services": []}),
    )
    .unwrap();
    let installed = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "alpha", "plugin_id": "vkernel-fixture"}),
    )
    .unwrap();
    assert_eq!(installed["ok"], true, "{installed}");
    assert_eq!(installed["info"]["plugins"], json!(["vkernel-fixture"]));
    // A kernel-layer plugin in the fallback catalog is rejected on install.
    let layer_dir = temp.0.join("kernel-layer-dir/nexusdb");
    fs::create_dir_all(&layer_dir).unwrap();
    fs::copy(
        workspace_root().join("plugins/sys/nexusdb/plugin.clevis"),
        layer_dir.join("plugin.clevis"),
    )
    .unwrap();
    fs::copy(
        fixture_library(),
        layer_dir.join("libclevis_system_nexusdb.so"),
    )
    .unwrap();
    kernel
        .register_plugin_dir(temp.0.join("kernel-layer-dir"))
        .unwrap();
    let layer_err = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "alpha", "plugin_id": "nexusdb"}),
    )
    .unwrap_err();
    assert_eq!(error_code(layer_err), "LAYER_MISMATCH");

    let status = call_raw(&kernel, "kernel.repo_status", &json!({})).unwrap();
    assert_eq!(status["initialized"], false, "{status}");
    assert_eq!(status["ok"], true, "{status}");
}

#[test]
fn removing_corrupted_plugin_clears_failed_state_for_stopped_instance() {
    let temp = temp_tree("failed-state-clear");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    let pkg = write_package(&temp.0, "pkg-demo", "vkernel-fixture", "0.1.0");
    call_raw(
        &kernel,
        "kernel.plugin_load",
        &json!({"source": pkg.to_string_lossy()}),
    )
    .unwrap();
    call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "alpha", "kernel_services": []}),
    )
    .unwrap();
    call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "alpha", "plugin_id": "vkernel-fixture"}),
    )
    .unwrap();
    // Corrupt the pinned package artifact on disk, then fail a start attempt.
    let packages = kernel
        .profile()
        .repo_root()
        .join(".clevis-packages/vkernel-fixture");
    let artifact = find_file_recursive(&packages, &lib_file_name("clevis_plugin_vkernel_fixture"))
        .expect("pinned artifact present");
    fs::write(&artifact, b"corrupted-artifact").unwrap();
    let _ = call_raw(&kernel, "vkernel.start", &json!({"id": "alpha"}))
        .expect_err("start must fail on corrupted pinned artifact");
    let failed = call_raw(&kernel, "vkernel.status", &json!({"id": "alpha"})).unwrap();
    assert_eq!(failed["running"], false, "{failed}");
    assert_eq!(failed["phase"], "failed", "{failed}");

    // Uninstalling the bad plugin passes stopped preflight (the updated
    // selection no longer contains it) and clears the stale failed state.
    let removed = call_raw(
        &kernel,
        "vkernel.uninstall",
        &json!({"vkernel": "alpha", "plugin_id": "vkernel-fixture"}),
    )
    .unwrap();
    assert_eq!(removed["ok"], true, "{removed}");
    assert_eq!(removed["info"]["plugins"], json!([]), "{removed}");
    assert_eq!(removed["info"]["phase"], "stopped", "{removed}");
    assert_eq!(removed["info"]["running"], false, "{removed}");
}
