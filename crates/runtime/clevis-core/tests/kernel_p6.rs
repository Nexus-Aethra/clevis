use clevis_core::kernel::control::handle_control;
use clevis_core::{CoreError, Kernel, KernelOptions};
use clevis_repo::{profile, Repo};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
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
    let profile = profile::init_profile(Some(&config_root), None, &data_dir).unwrap();
    Repo::init_data_dir(&data_dir).unwrap();
    let kernel = Kernel::open(
        profile,
        KernelOptions::new().with_plugin_dir(plugin_dir.clone()),
    )
    .unwrap();
    (kernel, plugin_dir)
}

fn write_package(parent: &Path, name: &str, id: &str, version: &str) -> PathBuf {
    let dir = parent.join(name);
    fs::create_dir_all(&dir).unwrap();
    let artifact = format!("lib{}.so", id.replace('-', "_"));
    let manifest = format!(
        "plugin {id} {version}\ndescription Test plugin {id} {version}\nmount /demo/{id}\nlayer v-kernel\nstate 1\nconcurrency 1\nbackend native\nbuild cargo\nartifact {artifact}\n\nprovide /demo/{id} 1 {{\n  description Test service {id}\n  rpc ping(bytes) -> bytes\n}}\n"
    );
    fs::write(dir.join("plugin.clevis"), manifest).unwrap();
    fs::write(dir.join(&artifact), b"not-a-real-library").unwrap();
    dir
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
    let pkg = write_package(&temp.0, "pkg-demo", "demo-vk", "0.2.0");

    let source = pkg.to_string_lossy().into_owned();
    let loaded = call_raw(
        &kernel,
        "kernel.plugin_load",
        &json!({"source": source, "message": "initial load"}),
    )
    .unwrap();
    assert_eq!(loaded["ok"], true, "{loaded}");
    assert_eq!(loaded["plugin_id"], "demo-vk");
    assert_eq!(loaded["version"], "0.2.0");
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
    assert!(ids.contains(&"demo-vk"), "{catalog}");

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
        &json!({"vkernel": "alpha", "plugin_id": "demo-vk"}),
    )
    .unwrap();
    assert_eq!(installed["ok"], true, "{installed}");
    assert_eq!(installed["plugin_id"], "demo-vk");
    assert_eq!(installed["info"]["plugins"], json!(["demo-vk"]));
    let pin = &installed["info"]["pins"]["demo-vk"];
    assert_eq!(pin["layer"], "v-kernel");
    assert_eq!(pin["artifact_sha256"], loaded["artifact_sha256"]);
    assert_eq!(pin["manifest_sha256"], loaded["manifest_sha256"]);

    // Re-install is idempotent.
    let repeat = call_raw(
        &kernel,
        "vkernel.install",
        &json!({"vkernel": "alpha", "plugin_id": "demo-vk"}),
    )
    .unwrap();
    assert_eq!(repeat["ok"], true, "{repeat}");
    assert_eq!(repeat["info"]["pins"]["demo-vk"], *pin);

    // The installed selection is persisted in the v-kernel record.
    let record: Value =
        serde_json::from_slice(&fs::read(kernel.profile().vkernel_file("alpha")).unwrap()).unwrap();
    assert_eq!(record["plugins"], json!(["demo-vk"]));
    assert_eq!(
        record["pins"]["demo-vk"]["artifact_sha256"],
        pin["artifact_sha256"]
    );

    // The kernel-global plugin tree resolves mounts for the selected instance
    // and reports the stopped record selection.
    let tree = call_raw(&kernel, "vkernel.plugins", &json!({"vkernel": "alpha"})).unwrap();
    assert_eq!(tree["id"], "alpha", "{tree}");
    assert_eq!(tree["running"], false, "{tree}");
    assert_eq!(tree["phase"], "stopped", "{tree}");
    let tree_plugins = tree["plugins"].as_array().unwrap();
    assert_eq!(tree_plugins.len(), 1, "{tree}");
    assert_eq!(tree_plugins[0]["id"], "demo-vk");
    assert_eq!(tree_plugins[0]["mount"], "/demo/demo-vk");
    assert_eq!(tree_plugins[0]["layer"], "v-kernel");
    assert_eq!(tree_plugins[0]["state"], "selected");
    assert_eq!(tree_plugins[0]["pinned"], true);

    // Switching current lets target-less instance operations resolve it.
    call_raw(&kernel, "vkernel.switch", &json!({"id": "alpha"})).unwrap();
    let via_current_tree = call_raw(&kernel, "vkernel.plugins", &json!({})).unwrap();
    assert_eq!(via_current_tree["id"], "alpha", "{via_current_tree}");
    let via_current =
        call_raw(&kernel, "vkernel.install", &json!({"plugin_id": "demo-vk"})).unwrap();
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
        &json!({"vkernel": "alpha", "plugin_id": "demo-vk"}),
    )
    .unwrap();
    assert_eq!(removed["ok"], true, "{removed}");
    assert_eq!(removed["info"]["plugins"], json!([]));
    assert!(removed["info"]["pins"].get("demo-vk").is_none());

    let missing_uninstall = call_raw(
        &kernel,
        "vkernel.uninstall",
        &json!({"vkernel": "alpha", "plugin_id": "demo-vk"}),
    )
    .unwrap_err();
    assert_eq!(error_code(missing_uninstall), "PLUGIN_NOT_INSTALLED");
}

#[test]
fn running_instance_install_failure_rolls_back_runtime_and_record() {
    let temp = temp_tree("running-rollback");
    let (kernel, _plugin_dir) = open_kernel(&temp);
    let pkg = write_package(&temp.0, "pkg-bad", "bad-artifact", "0.1.0");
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
    assert_eq!(tree["plugins"], json!([]), "{tree}");
}
