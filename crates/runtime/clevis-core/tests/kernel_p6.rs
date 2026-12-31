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
    let record: Value = kernel.vkernel_record_json("alpha").unwrap();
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
    let record: Value = kernel.vkernel_record_json("alpha").unwrap();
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
    let record: Value = kernel.vkernel_record_json("live").unwrap();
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
    let record: Value = kernel.vkernel_record_json("alpha").unwrap();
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

/// Install the v-kernel fixture from the plugin-directory catalog before the
/// global repository exists, then let `mutate_catalog` change the staged
/// catalog directory, initialize the repository and reopen the kernel. This
/// mirrors an in-place upgrade where a bundled plugin (installed from the
/// plugin directory, never loaded into the repository) changes on disk.
fn reopen_catalog_installed_instance_with_repo(
    temp: &TempTree,
    mutate_catalog: impl FnOnce(&Path),
) -> (Arc<Kernel>, clevis_kernel_api::VKernelId, String) {
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let plugin_dir = temp.0.join("plugins");
    fs::create_dir_all(&plugin_dir).unwrap();
    install_bridge_into_plugin_dir(&plugin_dir);
    let catalog_pkg = plugin_dir.join("catalog-demo");
    write_fixture_package_dir(&catalog_pkg);
    let profile = profile::init_profile(Some(&config_root), None, &data_dir).unwrap();
    let old_pin = {
        let kernel = Kernel::open(
            profile,
            KernelOptions::new().with_plugin_dir(plugin_dir.clone()),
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
        kernel.vkernel_record_json("alpha").unwrap()["pins"]["vkernel-fixture"]["artifact_sha256"]
            .as_str()
            .unwrap()
            .to_string()
    };
    mutate_catalog(&catalog_pkg);
    Repo::init_data_dir(&data_dir).unwrap();
    let profile = profile::open_profile(Some(&config_root), None).unwrap();
    let kernel = Kernel::open(profile, KernelOptions::new().with_plugin_dir(plugin_dir)).unwrap();
    let id = clevis_kernel_api::VKernelId::parse("alpha").unwrap();
    (kernel, id, old_pin)
}

#[test]
fn upgrade_rebind_refreshes_pins_for_catalog_only_plugins() {
    let temp = temp_tree("rebind-catalog-only");
    let (kernel, id, old_pin) = reopen_catalog_installed_instance_with_repo(&temp, |pkg| {
        let artifact = pkg.join(lib_file_name("clevis_plugin_vkernel_fixture"));
        let mut bytes = fs::read(&artifact).unwrap();
        bytes.extend(std::iter::repeat(0u8).take(128));
        fs::write(&artifact, bytes).unwrap();
    });
    let first_error = kernel.start_vkernel(&id).unwrap_err();
    assert_eq!(first_error.kernel_code(), Some("PIN_MISMATCH"));

    let info = kernel.rebind_catalog_pins_for_upgrade(&id).unwrap();
    assert_eq!(info.plugins, vec!["vkernel-fixture".to_string()]);
    assert_ne!(info.pins["vkernel-fixture"].artifact_sha256, old_pin);
    let record = kernel.vkernel_record_json("alpha").unwrap();
    assert!(record["repo_revision"].is_null(), "{record}");

    kernel.start_vkernel(&id).unwrap();
    assert!(kernel.vkernel_info(&id).unwrap().running);
    kernel.stop_vkernel(&id).unwrap();
}

#[test]
fn upgrade_rebind_propagates_repository_integrity_errors() {
    let temp = temp_tree("rebind-repo-corrupt");
    let (kernel, id, old_pin) = reopen_catalog_installed_instance_with_repo(&temp, |_| {});
    let head_path = kernel.profile().repo_root().join(".clevis-repo/head.json");
    fs::write(&head_path, b"{not valid json").unwrap();

    let error = kernel.rebind_catalog_pins_for_upgrade(&id).unwrap_err();
    assert_eq!(error_code(error), "KERNEL_REPO_CORRUPT");
    let record = kernel.vkernel_record_json("alpha").unwrap();
    assert_eq!(record["plugins"], json!(["vkernel-fixture"]));
    assert_eq!(
        record["pins"]["vkernel-fixture"]["artifact_sha256"],
        json!(old_pin)
    );
}

#[test]
fn upgrade_rebind_preserves_selection_and_pin_when_plugin_is_unresolvable() {
    let temp = temp_tree("rebind-preserve");
    let (kernel, id, old_pin) = reopen_catalog_installed_instance_with_repo(&temp, |pkg| {
        fs::remove_dir_all(pkg).unwrap();
    });
    let info = kernel.rebind_catalog_pins_for_upgrade(&id).unwrap();
    assert_eq!(info.plugins, vec!["vkernel-fixture".to_string()]);
    assert_eq!(info.pins["vkernel-fixture"].artifact_sha256, old_pin);

    // The next start still reports the real problem instead of the plugin
    // having silently disappeared.
    let error = kernel.start_vkernel(&id).unwrap_err();
    assert!(error.kernel_code().is_some(), "{error}");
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

fn built_library(package: &str, stem: &str) -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let release = exe
        .components()
        .any(|component| component.as_os_str() == "release");
    let target_root = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace_root().join("target"));
    let profile_dir = target_root.join(if release { "release" } else { "debug" });
    let path = profile_dir.join(lib_file_name(stem));
    if !path.is_file() {
        let mut command = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
        command.current_dir(workspace_root());
        command
            .args(["build", "-p", package, "--target-dir"])
            .arg(&target_root);
        if release {
            command.arg("--release");
        }
        let status = command.status().expect("build plugin fixture library");
        assert!(status.success(), "building {package} failed");
    }
    assert!(path.is_file(), "missing built library {}", path.display());
    path
}

fn write_manifest_package(
    parent: &Path,
    name: &str,
    manifest_rel: &str,
    library: &Path,
    default_artifact: &str,
) -> PathBuf {
    let dir = parent.join(name);
    fs::create_dir_all(&dir).unwrap();
    let manifest = fs::read_to_string(workspace_root().join(manifest_rel)).unwrap();
    let artifact = manifest
        .lines()
        .find_map(|line| line.trim().strip_prefix("artifact ").map(str::trim))
        .map(str::to_string)
        .unwrap_or_else(|| default_artifact.to_string());
    fs::write(dir.join("plugin.clevis"), manifest).unwrap();
    fs::copy(library, dir.join(&artifact)).unwrap();
    dir
}

#[test]
fn hot_install_and_uninstall_reconcile_without_stopping_running_instance() {
    let temp = temp_tree("hot-reconcile");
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

    let before = kernel.audit_entries().unwrap().len();
    let installed = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "live", "plugin_id": "vkernel-fixture"}),
    )
    .unwrap();
    assert_eq!(installed["ok"], true, "{installed}");
    assert_eq!(installed["info"]["running"], true, "{installed}");
    assert_eq!(installed["info"]["plugins"], json!(["vkernel-fixture"]));
    let entries = kernel.audit_entries().unwrap();
    let events = &entries[before..];
    assert!(
        events
            .iter()
            .any(|event| event.op == "vkernel.plugin_install" && event.outcome == "ok"),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.op == "vkernel.stop" || event.op == "vkernel.start"),
        "hot install must not stop/start the instance: {events:?}"
    );
    let id = clevis_kernel_api::VKernelId::parse("live").unwrap();
    let response = kernel
        .invoke_vkernel_rpc(
            &id,
            "cli",
            clevis_rpc::RpcRequest {
                version: clevis_rpc::RPC_VERSION,
                id: 1,
                service: "/demo/vkernel".into(),
                method: "ping".into(),
                payload: b"hi".to_vec(),
            },
        )
        .unwrap();
    assert_eq!(response.payload, b"vkernel-fixture pong: hi");

    let before_uninstall = kernel.audit_entries().unwrap().len();
    let uninstalled = call_raw(
        &kernel,
        "vkernel.uninstall",
        &json!({"vkernel": "live", "plugin_id": "vkernel-fixture"}),
    )
    .unwrap();
    assert_eq!(uninstalled["ok"], true, "{uninstalled}");
    assert_eq!(uninstalled["info"]["running"], true, "{uninstalled}");
    assert_eq!(uninstalled["info"]["plugins"], json!([]));
    let entries = kernel.audit_entries().unwrap();
    let events = &entries[before_uninstall..];
    assert!(
        events
            .iter()
            .any(|event| event.op == "vkernel.plugin_uninstall" && event.outcome == "ok"),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.op == "vkernel.stop" || event.op == "vkernel.start"),
        "hot uninstall must not stop/start the instance: {events:?}"
    );
    let tree = call_raw(&kernel, "vkernel.plugins", &json!({"id": "live"})).unwrap();
    let ids: Vec<&str> = tree["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|plugin| plugin["id"].as_str().unwrap())
        .collect();
    assert!(!ids.contains(&"vkernel-fixture"), "{tree}");
    assert!(ids.contains(&"plugin-bridge"), "{tree}");
}

#[test]
fn hot_reinstall_new_pin_reloads_plugin_generation_without_stopping() {
    let temp = temp_tree("hot-replace");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    let lib_b = built_library("clevis-plugin-b", "clevis_plugin_b");
    let lib_a = built_library("clevis-plugin-a", "clevis_plugin_a");
    let lib_a_v2 = built_library(
        "clevis-plugin-p4-upgrade-fixture",
        "clevis_plugin_p4_upgrade_fixture",
    );
    let pkg_b = write_manifest_package(
        &temp.0,
        "pkg-b",
        "plugins/example/plugin-b/plugin.clevis",
        &lib_b,
        "libclevis_plugin_b.so",
    );
    let pkg_a = write_manifest_package(
        &temp.0,
        "pkg-a-v1",
        "plugins/example/plugin-a/plugin.clevis",
        &lib_a,
        "libclevis_plugin_a.so",
    );
    for pkg in [&pkg_b, &pkg_a] {
        let loaded = call_raw(
            &kernel,
            "kernel.plugin_load",
            &json!({"source": pkg.to_string_lossy()}),
        )
        .unwrap();
        assert_eq!(loaded["ok"], true, "{loaded}");
    }
    call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "live", "kernel_services": [], "plugins": ["plugin-a", "plugin-b"]}),
    )
    .unwrap();
    call_raw(&kernel, "vkernel.start", &json!({"id": "live"})).unwrap();
    let id = clevis_kernel_api::VKernelId::parse("live").unwrap();
    let ping = |payload: &[u8]| {
        kernel
            .invoke_vkernel_rpc(
                &id,
                "cli",
                clevis_rpc::RpcRequest {
                    version: clevis_rpc::RPC_VERSION,
                    id: 1,
                    service: "/demo/a".into(),
                    method: "ping".into(),
                    payload: payload.to_vec(),
                },
            )
            .unwrap()
            .payload
    };
    assert_eq!(ping(b"a"), b"pong A");

    let pkg_a_v2 = write_manifest_package(
        &temp.0,
        "pkg-a-v2",
        "crates/runtime/clevis-plugin-p4-upgrade-fixture/plugin.clevis",
        &lib_a_v2,
        "libclevis_plugin_p4_upgrade_fixture.so",
    );
    let loaded = call_raw(
        &kernel,
        "kernel.plugin_load",
        &json!({"source": pkg_a_v2.to_string_lossy()}),
    )
    .unwrap();
    assert_eq!(loaded["ok"], true, "{loaded}");

    let before = kernel.audit_entries().unwrap().len();
    let installed = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "live", "plugin_id": "plugin-a"}),
    )
    .unwrap();
    assert_eq!(installed["ok"], true, "{installed}");
    assert_eq!(installed["info"]["running"], true, "{installed}");
    let entries = kernel.audit_entries().unwrap();
    let events = &entries[before..];
    assert!(
        events
            .iter()
            .any(|event| event.op == "vkernel.plugin_install" && event.outcome == "ok"),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.op == "vkernel.stop" || event.op == "vkernel.start"),
        "hot reinstall must not stop/start the instance: {events:?}"
    );
    assert_eq!(ping(b"b"), b"pong A v2");
}

#[test]
fn upgrade_and_rollback_use_controller_pin_pipeline() {
    let temp = temp_tree("upgrade-rollback");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    let lib_b = built_library("clevis-plugin-b", "clevis_plugin_b");
    let lib_a = built_library("clevis-plugin-a", "clevis_plugin_a");
    let lib_a_v2 = built_library(
        "clevis-plugin-p4-upgrade-fixture",
        "clevis_plugin_p4_upgrade_fixture",
    );
    let pkg_b = write_manifest_package(
        &temp.0,
        "pkg-b",
        "plugins/example/plugin-b/plugin.clevis",
        &lib_b,
        "libclevis_plugin_b.so",
    );
    let pkg_a = write_manifest_package(
        &temp.0,
        "pkg-a-v1",
        "plugins/example/plugin-a/plugin.clevis",
        &lib_a,
        "libclevis_plugin_a.so",
    );
    for pkg in [&pkg_b, &pkg_a] {
        let loaded = call_raw(
            &kernel,
            "kernel.plugin_load",
            &json!({"source": pkg.to_string_lossy()}),
        )
        .unwrap();
        assert_eq!(loaded["ok"], true, "{loaded}");
    }
    call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "beta", "kernel_services": [], "plugins": ["plugin-a", "plugin-b"]}),
    )
    .unwrap();
    let id = clevis_kernel_api::VKernelId::parse("beta").unwrap();
    let ping = || {
        kernel
            .invoke_vkernel_rpc(
                &id,
                "cli",
                clevis_rpc::RpcRequest {
                    version: clevis_rpc::RPC_VERSION,
                    id: 1,
                    service: "/demo/a".into(),
                    method: "ping".into(),
                    payload: b"x".to_vec(),
                },
            )
            .unwrap()
            .payload
    };
    kernel.start_vkernel(&id).unwrap();
    assert_eq!(ping(), b"pong A");
    kernel.stop_vkernel(&id).unwrap();

    let pkg_a_v2 = write_manifest_package(
        &temp.0,
        "pkg-a-v2",
        "crates/runtime/clevis-plugin-p4-upgrade-fixture/plugin.clevis",
        &lib_a_v2,
        "libclevis_plugin_p4_upgrade_fixture.so",
    );
    let loaded = call_raw(
        &kernel,
        "kernel.plugin_load",
        &json!({"source": pkg_a_v2.to_string_lossy()}),
    )
    .unwrap();
    let rev = loaded["revision"].as_u64().unwrap();
    let upgraded = call_raw(
        &kernel,
        "vkernel.upgrade",
        &json!({"id": "beta", "revision": rev}),
    )
    .unwrap();
    assert_eq!(upgraded["ok"], true, "{upgraded}");
    kernel.start_vkernel(&id).unwrap();
    assert_eq!(ping(), b"pong A v2");
    kernel.stop_vkernel(&id).unwrap();
    let rolled = call_raw(&kernel, "vkernel.rollback", &json!({"id": "beta"})).unwrap();
    assert_eq!(rolled["ok"], true, "{rolled}");
    kernel.start_vkernel(&id).unwrap();
    assert_eq!(ping(), b"pong A");
    kernel.stop_vkernel(&id).unwrap();
}
#[test]
fn hot_install_routes_to_worker_group_and_fails_closed_without_worker() {
    let temp = temp_tree("hot-remote");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    // Fixture package mounted at /demo/remote; the execution policy below
    // routes exactly this path to a bridge worker group.
    let pkg = write_package_with(
        &temp.0,
        "pkg-remote",
        "remote",
        "0.1.0",
        "layer v-kernel",
        "",
        &fixture_bytes(),
        &lib_file_name("clevis_plugin_vkernel_fixture"),
    );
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
    // plugin-bridge is bootstrapped into every running instance; grant the
    // control service to the cli role and route /demo/remote to group g1.
    call_raw(
        &kernel,
        "vkernel.grant",
        &json!({"vkernel": "live", "plugin_id": "cli", "service": "/system/plugin-bridge/control"}),
    )
    .unwrap();
    let id = clevis_kernel_api::VKernelId::parse("live").unwrap();
    let set_policy = clevis_rpc::RpcRequest {
        version: clevis_rpc::RPC_VERSION,
        id: 7,
        service: "/system/plugin-bridge/control".into(),
        method: "set_policy".into(),
        payload: serde_json::to_vec(&json!({
            "path": "/demo/remote",
            "target": "group:g1"
        }))
        .unwrap(),
    };
    let response = kernel.invoke_vkernel_rpc(&id, "cli", set_policy).unwrap();
    assert!(
        response.ok,
        "{}",
        String::from_utf8_lossy(&response.payload)
    );

    // Hot install resolves the execution target through the bridge and
    // attempts a worker load. No plugin-process host is available inside this
    // test binary, so the bridge fails closed after its worker ready timeout;
    // the install must leave the running instance, the plugin set and the
    // record untouched, and must not stop/start the instance.
    let before = kernel.audit_entries().unwrap().len();
    let error = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "live", "plugin_id": "remote"}),
    )
    .unwrap_err();
    let message = error.to_string().to_lowercase();
    assert!(
        message.contains("worker") || message.contains("bridge"),
        "unexpected install error: {error}"
    );
    let tree = call_raw(&kernel, "vkernel.plugins", &json!({"id": "live"})).unwrap();
    assert_eq!(tree["running"], true, "{tree}");
    let ids: Vec<&str> = tree["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|plugin| plugin["id"].as_str().unwrap())
        .collect();
    assert!(
        !ids.contains(&"remote"),
        "failed remote install must not persist the plugin: {tree}"
    );
    assert!(ids.contains(&"plugin-bridge"), "{tree}");
    let entries = kernel.audit_entries().unwrap();
    let events = &entries[before..];
    assert!(
        events
            .iter()
            .any(|event| event.op == "vkernel.plugin_install" && event.outcome != "ok"),
        "audit must record the failed install: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.op == "vkernel.stop" || event.op == "vkernel.start"),
        "failed remote load must not stop the running instance: {events:?}"
    );
}

#[test]
fn scope_policy_apply_persists_attributes_honours_dry_run_and_prune() {
    let temp = temp_tree("apply-scope");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "live", "kernel_services": []}),
    )
    .unwrap();
    let yaml = "apiVersion: clevis/v1
kind: ScopePolicy
metadata:
  name: ui-isolated
  vkernel: live
spec:
  scope: /ui/render
  execution: worker-group:ui
  default_grants:
    - /demo/a
";
    let applied = call_raw(
        &kernel,
        "kernel.apply",
        &json!({"yaml": yaml, "dryRun": false}),
    )
    .unwrap();
    assert_eq!(applied["dry_run"], false, "{applied}");
    assert_eq!(applied["unchanged"], 0, "{applied}");
    assert_eq!(applied["applied"][0]["kind"], "ScopePolicy", "{applied}");
    assert_eq!(applied["applied"][0]["action"], "applied", "{applied}");

    let policy = call_raw(
        &kernel,
        "kernel.scope_get",
        &json!({"vkernel": "live", "scope": "/ui/render"}),
    )
    .unwrap();
    assert_eq!(policy["policy"]["scope"], "/ui/render", "{policy}");
    assert_eq!(policy["policy"]["execution"], "worker-group:ui", "{policy}");
    assert_eq!(
        policy["policy"]["default_grants"],
        json!(["/demo/a"]),
        "{policy}"
    );

    // Re-applying the identical manifest is a no-op.
    let again = call_raw(&kernel, "kernel.apply", &json!({"yaml": yaml})).unwrap();
    assert_eq!(again["unchanged"], 1, "{again}");
    assert_eq!(again["applied"], json!([]), "{again}");

    // dryRun plans the change without persisting it.
    let changed = yaml.replace("worker-group:ui", "local");
    let planned = call_raw(
        &kernel,
        "kernel.apply",
        &json!({"yaml": changed, "dryRun": true}),
    )
    .unwrap();
    assert_eq!(planned["dry_run"], true, "{planned}");
    let policy = call_raw(
        &kernel,
        "kernel.scope_get",
        &json!({"vkernel": "live", "scope": "/ui/render"}),
    )
    .unwrap();
    assert_eq!(
        policy["policy"]["execution"], "worker-group:ui",
        "dryRun must not persist: {policy}"
    );

    // prune removes applied scope records missing from the new manifest.
    let other = "apiVersion: clevis/v1
kind: ScopePolicy
metadata:
  name: other-scope
  vkernel: live
spec:
  scope: /demo/other
  execution: local
";
    let pruned = call_raw(
        &kernel,
        "kernel.apply",
        &json!({"yaml": other, "prune": true}),
    )
    .unwrap();
    assert_eq!(pruned["pruned"][0]["name"], "ui-isolated", "{pruned}");
    let list = call_raw(&kernel, "kernel.scope_list", &json!({"vkernel": "live"})).unwrap();
    let names: Vec<&str> = list["policies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|policy| policy["scope"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["/demo/other"], "{list}");

    // Delete kind removes the scope policy and its applied record.
    let delete = "apiVersion: clevis/v1
kind: Delete
metadata:
  name: other-scope
  vkernel: live
spec:
  target_kind: ScopePolicy
";
    let deleted = call_raw(&kernel, "kernel.apply", &json!({"yaml": delete})).unwrap();
    assert_eq!(deleted["applied"][0]["action"], "deleted", "{deleted}");
    let list = call_raw(&kernel, "kernel.scope_list", &json!({"vkernel": "live"})).unwrap();
    assert_eq!(list["policies"], json!([]), "{list}");
}

#[test]
fn scope_set_updates_bridge_execution_policy_of_running_instance() {
    let temp = temp_tree("scope-trigger");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "live", "kernel_services": []}),
    )
    .unwrap();
    call_raw(&kernel, "vkernel.start", &json!({"id": "live"})).unwrap();
    call_raw(
        &kernel,
        "vkernel.grant",
        &json!({"vkernel": "live", "plugin_id": "cli", "service": "/system/plugin-bridge/control"}),
    )
    .unwrap();
    // Attribute write on a running instance triggers the reconcile: the
    // bridge execution policy must show the new rule immediately.
    call_raw(
        &kernel,
        "kernel.scope_set",
        &json!({"vkernel": "live", "scope": "/demo/remote", "execution": "worker-group:g1"}),
    )
    .unwrap();
    let id = clevis_kernel_api::VKernelId::parse("live").unwrap();
    let get_policy = clevis_rpc::RpcRequest {
        version: clevis_rpc::RPC_VERSION,
        id: 9,
        service: "/system/plugin-bridge/control".into(),
        method: "get_policy".into(),
        payload: b"{}".to_vec(),
    };
    let response = kernel.invoke_vkernel_rpc(&id, "cli", get_policy).unwrap();
    assert!(
        response.ok,
        "{}",
        String::from_utf8_lossy(&response.payload)
    );
    let policy: Value = serde_json::from_slice(&response.payload).unwrap();
    assert_eq!(
        policy["path_rules"]["/demo/remote"], "group:g1",
        "scope attribute must reach the bridge policy: {policy}"
    );
    // Removing the attribute triggers a reconcile back to local default.
    call_raw(
        &kernel,
        "kernel.scope_remove",
        &json!({"vkernel": "live", "scope": "/demo/remote"}),
    )
    .unwrap();
    let get_policy = clevis_rpc::RpcRequest {
        version: clevis_rpc::RPC_VERSION,
        id: 10,
        service: "/system/plugin-bridge/control".into(),
        method: "get_policy".into(),
        payload: b"{}".to_vec(),
    };
    let response = kernel.invoke_vkernel_rpc(&id, "cli", get_policy).unwrap();
    assert!(response.ok);
    let policy: Value = serde_json::from_slice(&response.payload).unwrap();
    assert_eq!(
        policy["path_rules"].get("/demo/remote"),
        None,
        "removed scope attribute must clear the bridge rule: {policy}"
    );
}

#[test]
fn apply_prune_is_scoped_to_target_vkernel_and_manifest_namespaces() {
    let temp = temp_tree("apply-prune-scope");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    for id in ["alpha", "beta"] {
        call_raw(
            &kernel,
            "vkernel.create",
            &json!({"id": id, "kernel_services": []}),
        )
        .unwrap();
    }
    let alpha_manifest = "apiVersion: clevis/v1
kind: ScopePolicy
metadata:
  name: alpha-one
  vkernel: alpha
spec:
  scope: /demo/alpha
  execution: local
";
    let beta_manifest = "apiVersion: clevis/v1
kind: ScopePolicy
metadata:
  name: beta-one
  vkernel: beta
  namespace: team-b
spec:
  scope: /demo/beta
  execution: local
";
    call_raw(&kernel, "kernel.apply", &json!({"yaml": alpha_manifest})).unwrap();
    call_raw(&kernel, "kernel.apply", &json!({"yaml": beta_manifest})).unwrap();
    // Pruning alpha must not trip over beta's applied rows and must leave
    // beta's records and its non-manifest namespace untouched.
    let replacement = "apiVersion: clevis/v1
kind: ScopePolicy
metadata:
  name: alpha-two
  vkernel: alpha
spec:
  scope: /demo/alpha-2
  execution: local
";
    let pruned = call_raw(
        &kernel,
        "kernel.apply",
        &json!({"yaml": replacement, "prune": true}),
    )
    .unwrap();
    assert_eq!(pruned["pruned"][0]["name"], "alpha-one", "{pruned}");
    let alpha_scopes =
        call_raw(&kernel, "kernel.scope_list", &json!({"vkernel": "alpha"})).unwrap();
    assert_eq!(
        alpha_scopes["policies"][0]["scope"], "/demo/alpha-2",
        "{alpha_scopes}"
    );
    let beta_scopes = call_raw(&kernel, "kernel.scope_list", &json!({"vkernel": "beta"})).unwrap();
    assert_eq!(
        beta_scopes["policies"][0]["scope"], "/demo/beta",
        "prune must not touch other namespaces/vkernels: {beta_scopes}"
    );
}

#[test]
fn apply_converges_after_out_of_band_scope_remove_and_scope_set_patches() {
    let temp = temp_tree("apply-converge");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "live", "kernel_services": []}),
    )
    .unwrap();
    let manifest = "apiVersion: clevis/v1
kind: ScopePolicy
metadata:
  name: patch-policy
  vkernel: live
spec:
  scope: /demo/patch
  default_grants:
    - /demo/a
";
    call_raw(&kernel, "kernel.apply", &json!({"yaml": manifest})).unwrap();
    // scope_set patches only the provided attribute and keeps the rest.
    call_raw(
        &kernel,
        "kernel.scope_set",
        &json!({"vkernel": "live", "scope": "/demo/patch", "execution": "worker-group:g1"}),
    )
    .unwrap();
    let policy = call_raw(
        &kernel,
        "kernel.scope_get",
        &json!({"vkernel": "live", "scope": "/demo/patch"}),
    )
    .unwrap();
    assert_eq!(policy["policy"]["execution"], "worker-group:g1", "{policy}");
    assert_eq!(
        policy["policy"]["default_grants"],
        json!(["/demo/a"]),
        "scope_set must preserve attributes it was not given: {policy}"
    );
    // Out-of-band removal invalidates the applied record: re-applying the
    // manifest must recreate the policy instead of reporting unchanged.
    call_raw(
        &kernel,
        "kernel.scope_remove",
        &json!({"vkernel": "live", "scope": "/demo/patch"}),
    )
    .unwrap();
    let again = call_raw(&kernel, "kernel.apply", &json!({"yaml": manifest})).unwrap();
    assert_eq!(again["unchanged"], 0, "{again}");
    assert_eq!(again["applied"][0]["action"], "applied", "{again}");
    let policy = call_raw(
        &kernel,
        "kernel.scope_get",
        &json!({"vkernel": "live", "scope": "/demo/patch"}),
    )
    .unwrap();
    assert_eq!(policy["policy"]["scope"], "/demo/patch", "{policy}");
}

#[test]
fn scope_required_trust_rejects_ordinary_entries_and_default_grants_authorize_plugin() {
    let temp = temp_tree("scope-attr");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    let fixture_pkg = write_package(&temp.0, "pkg-fixture", "vkernel-fixture", "0.1.0");
    let probe_pkg = write_manifest_package(
        &temp.0,
        "pkg-probe",
        "plugins/example/plugin-bridge-probe/plugin.clevis",
        &built_library("clevis-plugin-bridge-probe", "clevis_plugin_bridge_probe"),
        "libclevis_plugin_bridge_probe.so",
    );
    let plugin_a_pkg = write_manifest_package(
        &temp.0,
        "pkg-a",
        "plugins/example/plugin-a/plugin.clevis",
        &built_library("clevis-plugin-a", "clevis_plugin_a"),
        "libclevis_plugin_a.so",
    );
    for pkg in [&fixture_pkg, &probe_pkg, &plugin_a_pkg] {
        call_raw(
            &kernel,
            "kernel.plugin_load",
            &json!({"source": pkg.to_string_lossy()}),
        )
        .unwrap();
    }
    call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "live", "kernel_services": []}),
    )
    .unwrap();
    call_raw(&kernel, "vkernel.start", &json!({"id": "live"})).unwrap();

    // required_trust=system rejects an ordinary entry before anything loads.
    call_raw(
        &kernel,
        "kernel.scope_set",
        &json!({"vkernel": "live", "scope": "/demo/vkernel", "required_trust": "system"}),
    )
    .unwrap();
    let denied = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "live", "plugin_id": "vkernel-fixture"}),
    )
    .unwrap_err();
    assert_eq!(error_code(denied), "SCOPE_TRUST_DENIED");
    call_raw(
        &kernel,
        "kernel.scope_remove",
        &json!({"vkernel": "live", "scope": "/demo/vkernel"}),
    )
    .unwrap();

    // Install the caller/callee pair first: the probe imports /demo/a but is
    // not granted it until a default_grants scope covers it.
    call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "live", "plugin_id": "plugin-a"}),
    )
    .unwrap();
    call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "live", "plugin_id": "plugin-bridge-probe"}),
    )
    .unwrap();
    let id = clevis_kernel_api::VKernelId::parse("live").unwrap();
    let ping_a = || clevis_rpc::RpcRequest {
        version: clevis_rpc::RPC_VERSION,
        id: 11,
        service: "/demo/a".into(),
        method: "ping".into(),
        payload: b"hi".to_vec(),
    };
    let refused = kernel.invoke_vkernel_rpc(&id, "plugin-bridge-probe", ping_a());
    assert!(
        match refused {
            Ok(response) => !response.ok,
            Err(_) => true,
        },
        "probe must not reach /demo/a without a default grant"
    );
    // default_grants set on a running instance takes effect immediately and
    // removing the attribute revokes the live grant again.
    call_raw(
        &kernel,
        "kernel.scope_set",
        &json!({
            "vkernel": "live",
            "scope": "/demo/probe",
            "default_grants": ["/demo/a"]
        }),
    )
    .unwrap();
    let response = kernel
        .invoke_vkernel_rpc(&id, "plugin-bridge-probe", ping_a())
        .unwrap();
    assert!(
        response.ok,
        "default_grants should authorize plugin-bridge-probe to call /demo/a: {}",
        String::from_utf8_lossy(&response.payload)
    );
    assert!(
        String::from_utf8_lossy(&response.payload).contains("pong A"),
        "unexpected payload: {}",
        String::from_utf8_lossy(&response.payload)
    );
    call_raw(
        &kernel,
        "kernel.scope_remove",
        &json!({"vkernel": "live", "scope": "/demo/probe"}),
    )
    .unwrap();
    let revoked = kernel.invoke_vkernel_rpc(&id, "plugin-bridge-probe", ping_a());
    assert!(
        match revoked {
            Ok(response) => !response.ok,
            Err(_) => true,
        },
        "removing the scope must revoke the live default grant"
    );
}

#[test]
fn apply_plugin_kind_installs_and_uninstalls_declaratively() {
    let temp = temp_tree("apply-plugin");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    let pkg = write_package(&temp.0, "pkg-decl", "vkernel-fixture", "0.1.0");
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
    let install = "apiVersion: clevis/v1
kind: Plugin
metadata:
  name: fixture-on
  vkernel: live
spec:
  plugin_id: vkernel-fixture
";
    let applied = call_raw(&kernel, "kernel.apply", &json!({"yaml": install})).unwrap();
    assert_eq!(applied["applied"][0]["kind"], "Plugin", "{applied}");
    assert_eq!(applied["applied"][0]["action"], "installed", "{applied}");
    let tree = call_raw(&kernel, "vkernel.plugins", &json!({"id": "live"})).unwrap();
    let ids: Vec<&str> = tree["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|plugin| plugin["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"vkernel-fixture"), "{tree}");
    let again = call_raw(&kernel, "kernel.apply", &json!({"yaml": install})).unwrap();
    assert_eq!(again["unchanged"], 1, "{again}");
    assert_eq!(again["applied"], json!([]), "{again}");
    let uninstall = "apiVersion: clevis/v1
kind: Plugin
metadata:
  name: fixture-off
  vkernel: live
spec:
  plugin_id: vkernel-fixture
  action: uninstall
";
    let removed = call_raw(&kernel, "kernel.apply", &json!({"yaml": uninstall})).unwrap();
    assert_eq!(removed["applied"][0]["action"], "uninstalled", "{removed}");
    let tree = call_raw(&kernel, "vkernel.plugins", &json!({"id": "live"})).unwrap();
    let ids: Vec<&str> = tree["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|plugin| plugin["id"].as_str().unwrap())
        .collect();
    assert!(!ids.contains(&"vkernel-fixture"), "{tree}");
}

#[test]
fn apply_plugin_preflight_rejects_trust_conflict_without_persisting_scope() {
    let temp = temp_tree("apply-preflight");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    let probe_pkg = write_manifest_package(
        &temp.0,
        "pkg-probe",
        "plugins/example/plugin-bridge-probe/plugin.clevis",
        &built_library("clevis-plugin-bridge-probe", "clevis_plugin_bridge_probe"),
        "libclevis_plugin_bridge_probe.so",
    );
    call_raw(
        &kernel,
        "kernel.plugin_load",
        &json!({"source": probe_pkg.to_string_lossy()}),
    )
    .unwrap();
    call_raw(
        &kernel,
        "vkernel.create",
        &json!({"id": "live", "kernel_services": []}),
    )
    .unwrap();
    let manifest = "apiVersion: clevis/v1
kind: ScopePolicy
metadata:
  name: probe-system
  vkernel: live
spec:
  scope: /demo/probe
  required_trust: system
---
apiVersion: clevis/v1
kind: Plugin
metadata:
  name: probe-on
  vkernel: live
spec:
  plugin_id: plugin-bridge-probe
";
    let error = call_raw(&kernel, "kernel.apply", &json!({"yaml": manifest})).unwrap_err();
    assert_eq!(error_code(error), "SCOPE_TRUST_DENIED");
    // The rejected plugin preflight must leave the scope attribute unwritten.
    let list = call_raw(&kernel, "kernel.scope_list", &json!({"vkernel": "live"})).unwrap();
    assert_eq!(
        list["policies"],
        json!([]),
        "failed plugin preflight must not persist scope mutations: {list}"
    );
    let tree = call_raw(&kernel, "vkernel.plugins", &json!({"id": "live"})).unwrap();
    let ids: Vec<&str> = tree["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|plugin| plugin["id"].as_str().unwrap())
        .collect();
    assert!(!ids.contains(&"plugin-bridge-probe"), "{tree}");
}
