use clevis_core::kernel::control::handle_control;
use clevis_core::{KernelHarness, VKernelId};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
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
        "clevis-kernel-p5-{name}-{}-{nanos}-{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    TempTree(path)
}

fn write_plugin(root: &Path, rel: &str, manifest: &str, artifact: &str, bytes: &[u8]) {
    let dir = root.join(rel);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plugin.clevis"), manifest).unwrap();
    fs::write(dir.join(artifact), bytes).unwrap();
}

fn fixture_plugins(root: &Path) {
    write_plugin(
        root,
        "vk/demo",
        "plugin demo-vk 0.2.0\ndescription V-kernel selectable plugin\nlayer v-kernel\nmount /demo/demo-vk\nstate 1\nconcurrency 1\n",
        "libdemo_vk.so",
        b"dummy-vk-artifact",
    );
    write_plugin(
        root,
        "public/nexusdb",
        "plugin nexusdb 0.1.0\ndescription kernel public data engine\nlayer kernel-public\nstate 1\nconcurrency 1\nprovide /system/nexusdb 1 {\n  description NexusDB\n  rpc status(bytes) -> bytes\n}\n",
        "libclevis_system_nexusdb.so",
        b"dummy-public-artifact",
    );
    write_plugin(
        root,
        "internal/cli-control",
        "plugin cli-control 0.1.0\ndescription kernel internal control\nlayer kernel-internal\nmount /system/cli-control\nprovide /system/cli-control 1 {\n  description internal\n  rpc status(bytes) -> bytes\n}\n",
        "libclevis_cli_control.so",
        b"dummy-internal-artifact",
    );
}

fn call(
    kernel: &std::sync::Arc<clevis_core::Kernel>,
    method: &str,
    payload: &Value,
) -> Result<Value, clevis_core::CoreError> {
    let bytes = if payload.is_null() {
        Vec::new()
    } else {
        serde_json::to_vec(payload).unwrap()
    };
    let response = handle_control(kernel, None, "cli", method, &bytes)?;
    Ok(serde_json::from_slice(&response).unwrap())
}

#[test]
fn control_plugins_lists_only_vkernel_layer_and_hides_internal_plugins() {
    let temp = temp_tree("plugins");
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let plugin_dir = temp.0.join("plugins");
    fixture_plugins(&plugin_dir);
    let harness =
        KernelHarness::init_profile_with_plugin_dir(&config_root, &data_dir, &plugin_dir).unwrap();

    let output = call(harness.kernel(), "kernel.plugins", &serde_json::json!({})).unwrap();
    assert_eq!(output["format_version"], 1);
    let plugins = output["plugins"].as_array().unwrap();
    assert_eq!(plugins.len(), 1, "{output}");
    assert_eq!(plugins[0]["id"], "demo-vk");
    assert_eq!(plugins[0]["version"], "0.2.0");
    assert_eq!(plugins[0]["available"], true);
    let serialized = serde_json::to_string(&output).unwrap();
    assert!(!serialized.contains("cli-control"));
    assert!(!serialized.contains("nexusdb"));
    assert!(!serialized.contains("kernel-internal"));
    assert!(!serialized.contains("kernel-public"));
    assert!(!serialized.contains("store_uid"));
    assert!(!serialized.contains("artifact_sha256"));
}

#[test]
fn control_data_dir_show_and_markers_and_validated_migrate_refusal() {
    let temp = temp_tree("data-dir");
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let plugin_dir = temp.0.join("plugins");
    fixture_plugins(&plugin_dir);
    let harness =
        KernelHarness::init_profile_with_plugin_dir(&config_root, &data_dir, &plugin_dir).unwrap();

    let shown = call(harness.kernel(), "data_dir.show", &serde_json::json!({})).unwrap();
    assert_eq!(shown["data_dir"], data_dir.to_string_lossy().as_ref());
    assert_eq!(shown["root_kind"], "clevis-data");
    assert_eq!(shown["format_version"], 1);
    let serialized = serde_json::to_string(&shown).unwrap();
    assert!(!serialized.contains("store_uid"));
    assert!(!serialized.contains("/stores/"));
    assert!(!serialized.contains("mapping.json"));

    let same = call(
        harness.kernel(),
        "data_dir.migrate",
        &serde_json::json!({"new_data_dir": data_dir.to_string_lossy()}),
    )
    .unwrap_err();
    assert_eq!(same.kernel_code(), Some("DATA_DIR_SAME_AS_CURRENT"));

    let overlap = call(
        harness.kernel(),
        "data_dir.migrate",
        &serde_json::json!({"new_data_dir": data_dir.join("nested").to_string_lossy()}),
    )
    .unwrap_err();
    assert_eq!(overlap.kernel_code(), Some("DATA_DIR_OVERLAPS_CURRENT"));

    let inside = call(
        harness.kernel(),
        "data_dir.migrate",
        &serde_json::json!({"new_data_dir": config_root.join("inside").to_string_lossy()}),
    )
    .unwrap_err();
    assert_eq!(inside.kernel_code(), Some("DATA_DIR_INSIDE_CONFIG_ROOT"));

    let missing = call(harness.kernel(), "data_dir.migrate", &serde_json::json!({})).unwrap_err();
    assert_eq!(missing.kernel_code(), Some("BAD_REQUEST"));

    let target = temp.0.join("migrated-data");
    let busy = call(
        harness.kernel(),
        "data_dir.migrate",
        &serde_json::json!({"new_data_dir": target.to_string_lossy()}),
    )
    .unwrap_err();
    assert_eq!(busy.kernel_code(), Some("DATA_DIR_CHANGE_REQUIRES_STOP"));
    assert!(!target.exists(), "refused migration must not create target");
    let config_text = fs::read_to_string(config_root.join("clevis.conf")).unwrap();
    assert!(config_text.contains(&data_dir.to_string_lossy().to_string()));
    assert!(!config_text.contains(&target.to_string_lossy().to_string()));
}

#[test]
fn control_vkernel_mutations_persist_across_kernel_reopen() {
    let temp = temp_tree("persist");
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let plugin_dir = temp.0.join("plugins");
    fixture_plugins(&plugin_dir);
    {
        let harness = KernelHarness::init_profile_with_plugin_dir(
            &config_root,
            &data_dir,
            &plugin_dir.clone(),
        )
        .unwrap();
        let created = call(
            harness.kernel(),
            "vkernel.create",
            &serde_json::json!({"id": "beta", "display_name": "Beta Work", "plugins": ["demo-vk"]}),
        )
        .unwrap();
        assert_eq!(created["ok"], true);
        assert_eq!(created["vkernel"], "beta");
        let enabled = call(
            harness.kernel(),
            "vkernel.disable",
            &serde_json::json!({"id": "beta"}),
        )
        .unwrap();
        assert_eq!(enabled["ok"], true);
        let switched = call(
            harness.kernel(),
            "vkernel.switch",
            &serde_json::json!({"id": "beta"}),
        )
        .unwrap();
        assert_eq!(switched["current"], "beta");
        let list = call(
            harness.kernel(),
            "vkernel.start",
            &serde_json::json!({"id": "beta"}),
        )
        .unwrap_err();
        assert_eq!(list.kernel_code(), Some("VKERNEL_DISABLED"));
        let started = call(
            harness.kernel(),
            "vkernel.enable",
            &serde_json::json!({"id": "beta"}),
        )
        .unwrap();
        assert_eq!(started["ok"], true);
        let list = call(harness.kernel(), "vkernel.list", &serde_json::json!({})).unwrap();
        assert_eq!(list["current"], "beta");
        let beta = &list["vkernels"][0];
        assert_eq!(beta["id"], "beta");
        assert_eq!(beta["display_name"], "Beta Work");
        assert_eq!(beta["enabled"], true);
        assert_eq!(beta["phase"], "stopped");
        assert_eq!(beta["plugins"], serde_json::json!(["demo-vk"]));
        let text = serde_json::to_string(&list).unwrap();
        assert!(!text.contains("store_uid"));
        assert!(!text.contains("/stores/"));
        let _ = VKernelId::parse("beta").unwrap();
    }
    let reopened = KernelHarness::open_profile_with_plugin_dir(&config_root, &plugin_dir).unwrap();
    let list = call(reopened.kernel(), "vkernel.list", &serde_json::json!({})).unwrap();
    assert_eq!(list["current"], "beta");
    assert_eq!(list["vkernels"][0]["display_name"], "Beta Work");
    assert_eq!(list["vkernels"][0]["enabled"], true);
    assert_eq!(
        list["vkernels"][0]["plugins"],
        serde_json::json!(["demo-vk"])
    );
}

#[test]
fn control_repo_catalog_and_snapshot_current_expose_mount_paths() {
    let temp = temp_tree("repo-catalog");
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let plugin_dir = temp.0.join("plugins");
    fixture_plugins(&plugin_dir);
    let harness =
        KernelHarness::init_profile_with_plugin_dir(&config_root, &data_dir, &plugin_dir).unwrap();

    let output = call(
        harness.kernel(),
        "kernel.repo_catalog",
        &serde_json::json!({}),
    )
    .unwrap();
    let plugins = output["plugins"].as_array().unwrap();
    assert!(plugins.len() >= 2, "{output}");
    let demo = plugins
        .iter()
        .find(|entry| entry["id"] == "demo-vk")
        .expect("demo-vk in repo catalog");
    assert_eq!(demo["mount"], "/demo/demo-vk");
    assert_eq!(demo["layer"], "v-kernel");
    let nexus = plugins
        .iter()
        .find(|entry| entry["id"] == "nexusdb")
        .expect("kernel-public nexusdb visible in repo catalog");
    assert_eq!(nexus["mount"], "/nexusdb");
    assert_eq!(nexus["layer"], "kernel-public");
    let serialized = serde_json::to_string(&output).unwrap();
    let cli_control = plugins
        .iter()
        .find(|entry| entry["id"] == "cli-control")
        .expect("repo catalog lists repository packages with layer label");
    assert_eq!(cli_control["layer"], "kernel-internal");
    assert!(!serialized.contains("artifact_sha256"));
    assert!(!serialized.contains("store_uid"));

    let snap = call(harness.kernel(), "snapshot.current", &serde_json::json!({})).unwrap();
    let snap_plugins = snap["plugins"].as_array().unwrap();
    assert!(!snap_plugins.is_empty(), "{snap}");
    for plugin in snap_plugins {
        let path = plugin["path"].as_str().unwrap_or("");
        assert!(path.starts_with('/'), "path must be mount path, got {path}");
        assert!(
            !path.ends_with(".so") && !path.ends_with(".dll"),
            "physical lib path leaked: {path}"
        );
    }
}
