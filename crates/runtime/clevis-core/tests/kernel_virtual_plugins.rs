use clevis_core::{KernelHarness, KernelOptions, VKernelSpec};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);
static FIXTURE_BUILD: OnceLock<PathBuf> = OnceLock::new();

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
        "clevis-kernel-virtual-{name}-{}-{}-{nanos}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    TempTree(path)
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("workspace root")
        .to_path_buf()
}

fn target_profile_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let release = exe
        .components()
        .any(|component| component.as_os_str() == "release");
    let target_root = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace_root().join("target"));
    target_root.join(if release { "release" } else { "debug" })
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

const FIXTURE_PACKAGES: &[(&str, &str)] = &[
    ("clevis-bridge-plugin", "clevis_bridge_plugin"),
    ("clevis-system-nexusdb", "clevis_system_nexusdb"),
    ("clevis-common-storage-data", "clevis_common_storage_data"),
    ("clevis-common-storage", "clevis_common_storage"),
    ("clevis-common-registry", "clevis_common_registry"),
    ("clevis-common-gateway", "clevis_common_gateway"),
    ("clevis-common-plugins-repo", "clevis_common_plugins_repo"),
    ("clevis-cli-control", "clevis_cli_control"),
    ("clevis-plugin-storage-demo", "clevis_plugin_storage_demo"),
    ("clevis-plugin-a", "clevis_plugin_a"),
    ("clevis-plugin-b", "clevis_plugin_b"),
    (
        "clevis-plugin-vkernel-fixture",
        "clevis_plugin_vkernel_fixture",
    ),
];

fn fixture_libs() -> PathBuf {
    FIXTURE_BUILD
        .get_or_init(|| {
            let target = target_profile_dir();
            let expected: Vec<String> = FIXTURE_PACKAGES
                .iter()
                .map(|(_, stem)| lib_file_name(stem))
                .collect();
            if !expected.iter().all(|name| target.join(name).is_file()) {
                let mut command =
                    Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
                command.current_dir(workspace_root()).arg("build");
                for (package, _) in FIXTURE_PACKAGES {
                    command.arg("-p").arg(package);
                }
                command.arg("--target-dir");
                command.arg(&target);
                if target.file_name().and_then(|name| name.to_str()) == Some("release") {
                    command.arg("--release");
                }
                let status = command.status().expect("build fixture libraries");
                assert!(status.success(), "building fixture libraries failed");
                for name in &expected {
                    assert!(
                        target.join(name).is_file(),
                        "missing fixture library {name} in {}",
                        target.display()
                    );
                }
            }
            target
        })
        .clone()
}

const FIXTURE_PLUGINS: &[(&str, &str, &str)] = &[
    (
        "sys/plugin-bridge",
        "plugins/sys/plugin-bridge/plugin.clevis",
        "clevis_bridge_plugin",
    ),
    (
        "sys/nexusdb",
        "plugins/sys/nexusdb/plugin.clevis",
        "clevis_system_nexusdb",
    ),
    (
        "common/storage-data",
        "plugins/common/storage-data/plugin.clevis",
        "clevis_common_storage_data",
    ),
    (
        "common/storage",
        "plugins/common/storage/plugin.clevis",
        "clevis_common_storage",
    ),
    (
        "common/registry",
        "plugins/common/registry/plugin.clevis",
        "clevis_common_registry",
    ),
    (
        "common/clevis-gateway",
        "plugins/common/clevis-gateway/plugin.clevis",
        "clevis_common_gateway",
    ),
    (
        "common/plugins-repo",
        "plugins/common/plugins-repo/plugin.clevis",
        "clevis_common_plugins_repo",
    ),
    (
        "sys/cli-control",
        "plugins/sys/cli-control/plugin.clevis",
        "clevis_cli_control",
    ),
    (
        "example/storage-demo",
        "plugins/example/storage-demo/plugin.clevis",
        "clevis_plugin_storage_demo",
    ),
    (
        "example/plugin-a",
        "plugins/example/plugin-a/plugin.clevis",
        "clevis_plugin_a",
    ),
    (
        "example/plugin-b",
        "plugins/example/plugin-b/plugin.clevis",
        "clevis_plugin_b",
    ),
    (
        "example/vkernel-fixture",
        "crates/runtime/clevis-plugin-vkernel-fixture/plugin.clevis",
        "clevis_plugin_vkernel_fixture",
    ),
];

fn install_fixture_plugins(root: &Path) {
    let libs = fixture_libs();
    for (rel, manifest_rel, stem) in FIXTURE_PLUGINS {
        let dir = root.join(rel);
        fs::create_dir_all(&dir).unwrap();
        let artifact_name = lib_file_name(stem);
        let source = fs::read_to_string(workspace_root().join(manifest_rel)).unwrap();
        let mut manifest = if source
            .lines()
            .any(|line| line.trim_start().starts_with("artifact "))
        {
            let mut lines: Vec<String> = source
                .lines()
                .map(|line| {
                    if line.trim_start().starts_with("artifact ") {
                        format!("artifact {artifact_name}")
                    } else {
                        line.to_string()
                    }
                })
                .collect();
            lines.push(String::new());
            lines.join("\n")
        } else if let Some(index) = source.find('\n') {
            let mut text = source.clone();
            text.insert_str(index + 1, &format!("artifact {artifact_name}\n"));
            text
        } else {
            source.clone()
        };
        if !manifest
            .lines()
            .any(|line| line.trim_start().starts_with("artifact "))
        {
            manifest = format!("{manifest}\nartifact {artifact_name}\n");
        }
        fs::write(dir.join("plugin.clevis"), manifest).unwrap();
        fs::copy(libs.join(&artifact_name), dir.join(&artifact_name)).unwrap();
    }
}

fn open_fixture(name: &str) -> (TempTree, KernelHarness) {
    let temp = temp_tree(name);
    let plugin_dir = temp.0.join("plugins");
    install_fixture_plugins(&plugin_dir);
    let harness = KernelHarness::init_profile_with_options(
        temp.0.join("config-root"),
        temp.0.join("data-dir"),
        KernelOptions::new().with_plugin_dir(plugin_dir),
    )
    .unwrap();
    (temp, harness)
}

fn bincode_req<T: Serialize>(value: &T) -> Vec<u8> {
    bincode::serialize(value).unwrap()
}

fn node_mut<'a>(
    tree: &'a clevis_rpc::VKernelPluginTreeResponse,
    id: &str,
) -> &'a clevis_rpc::VKernelPluginNode {
    tree.plugins
        .iter()
        .find(|node| node.id == id)
        .unwrap_or_else(|| panic!("plugin node {id} missing from tree: {tree:?}"))
}

fn assert_virtual_node(node: &clevis_rpc::VKernelPluginNode, origin: &str, backing: &str) {
    assert_eq!(node.origin, origin, "{node:?}");
    assert_eq!(node.backing, backing, "{node:?}");
    assert!(!node.pinned, "{node:?}");
}

#[derive(Serialize)]
struct StoragePutReq {
    path: String,
    key: String,
    payload: Vec<u8>,
}

#[derive(Serialize)]
struct StorageGetReq {
    path: String,
    key: String,
}

#[derive(Deserialize)]
struct StorageGetResp {
    found: bool,
    payload: Vec<u8>,
}

#[derive(Serialize)]
struct DemoStoreReq {
    key: String,
    value: String,
}

#[derive(Serialize)]
struct RecordPutReq {
    namespace: String,
    key: String,
    schema_version: u32,
    payload: Vec<u8>,
}

#[derive(Serialize)]
struct RecordGetReq {
    namespace: String,
    key: String,
}

#[derive(Deserialize)]
struct RecordGetResp {
    found: bool,
    schema_version: u32,
    payload: Vec<u8>,
}

#[derive(Serialize)]
struct RecordListReq {
    namespace: String,
    prefix: String,
}

#[derive(Deserialize)]
struct RecordListResp {
    keys: Vec<String>,
}

#[derive(Serialize)]
struct RecordDeleteReq {
    namespace: String,
    key: String,
}

#[derive(Serialize)]
struct KvSetReq {
    namespace: String,
    key: Vec<u8>,
    value: Vec<u8>,
}

#[derive(Serialize)]
struct KvGetReq {
    namespace: String,
    key: Vec<u8>,
}

#[derive(Deserialize)]
struct KvGetResp {
    found: bool,
    value: Vec<u8>,
}

#[derive(Serialize)]
struct KvListReq {
    namespace: String,
    prefix: Vec<u8>,
}

#[derive(Deserialize)]
struct KvListResp {
    keys: Vec<Vec<u8>>,
}

#[test]
fn virtual_plugins_auto_assemble_and_project_full_instance_views() {
    let (_temp, h) = open_fixture("auto-assemble");
    let alpha = h
        .create_vkernel(VKernelSpec::new("alpha").kernel_services(["nexusdb", "storage-data"]))
        .unwrap();

    // Virtual plugins are not persisted in the user selection or record pins.
    let info = h.vkernel_info(&alpha).unwrap();
    assert!(info.plugins.is_empty(), "{info:?}");
    assert!(info.pins.is_empty(), "{info:?}");
    let record: Value =
        serde_json::from_slice(&fs::read(h.profile().vkernel_file("alpha")).unwrap()).unwrap();
    assert_eq!(record["plugins"], json!([]));
    assert!(record["pins"].get("storage").is_none(), "{record}");
    assert!(record["pins"].get("nexusdb").is_none(), "{record}");
    assert!(record["pins"].get("registry").is_none(), "{record}");

    // Stopped tree already shows the complete auto-assembled plugin set.
    let stopped = h.kernel().plugin_tree(&alpha).unwrap();
    assert!(!stopped.running);
    assert_eq!(stopped.plugins.len(), 6, "{stopped:?}");
    let bridge = node_mut(&stopped, "plugin-bridge");
    assert_virtual_node(bridge, "bootstrap", "artifact");
    assert_eq!(bridge.mount, "/system/plugin-bridge");
    for (id, mount) in [
        ("storage", "/common/storage"),
        ("registry", "/common/registry"),
        ("clevis-gateway", "/common/clevis-gateway"),
    ] {
        let node = node_mut(&stopped, id);
        assert_virtual_node(node, "virtual", "artifact");
        assert_eq!(node.mount, mount, "{node:?}");
        assert_eq!(node.state, "selected", "{node:?}");
        assert_eq!(node.layer, "v-kernel", "{node:?}");
        assert_eq!(node.trust_class, "system", "{node:?}");
    }
    for (id, mount) in [
        ("nexusdb", "/system/nexusdb"),
        ("plugins-repo", "/common/plugins-repo"),
    ] {
        let node = node_mut(&stopped, id);
        assert_virtual_node(node, "virtual", "kernel");
        assert_eq!(node.mount, mount, "{node:?}");
        assert_eq!(node.state, "selected", "{node:?}");
        assert_eq!(node.trust_class, "system", "{node:?}");
    }

    h.start_vkernel(&alpha).unwrap();
    let info = h.vkernel_info(&alpha).unwrap();
    assert!(info.running);
    assert!(info.plugins.is_empty(), "{info:?}");
    let running = h.kernel().plugin_tree(&alpha).unwrap();
    assert!(running.running);
    assert_eq!(running.plugins.len(), 6, "{running:?}");
    for node in &running.plugins {
        assert_eq!(node.state, "loaded", "{node:?}");
    }
    assert_virtual_node(node_mut(&running, "storage"), "virtual", "artifact");
    assert_virtual_node(node_mut(&running, "nexusdb"), "virtual", "kernel");

    let client = h.client(&alpha).unwrap();
    // Full interface catalog is visible through the gateway, while host-only
    // nexusdb interfaces stay hidden and plugins-repo writes are split out.
    let discover = client
        .invoke("/common/clevis-gateway", "discover", b"{}")
        .unwrap();
    let discover: Value = serde_json::from_slice(&discover).unwrap();
    let paths: Vec<&str> = discover["services"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["path"].as_str().unwrap())
        .collect();
    for expected in [
        "/common/storage",
        "/common/registry",
        "/common/clevis-gateway",
        "/common/plugins-repo",
        "/system/nexusdb/service",
        "/system/nexusdb/record",
        "/system/nexusdb/kv",
    ] {
        assert!(
            paths.contains(&expected),
            "{expected} missing from {paths:?}"
        );
    }
    for hidden in [
        "/system/nexusdb/host",
        "/system/nexusdb/control",
        "/system/nexusdb/admin",
    ] {
        assert!(!paths.contains(&hidden), "{hidden} leaked into {paths:?}");
    }

    // Virtual system plugins inherit only grants between co-provisioned
    // virtual providers; ordinary plugins still require an explicit grant.
    assert!(client.allows("storage", "/system/nexusdb/record").unwrap());
    assert!(client.allows("registry", "/common/storage").unwrap());
    assert!(!client.allows("plugin-a", "/common/storage").unwrap());
    client.grant("plugin-a", "/common/storage").unwrap();
    assert!(client.allows("plugin-a", "/common/storage").unwrap());

    // Auto-provisioned storage works without installing anything manually.
    let put_ok = client
        .invoke(
            "/common/storage",
            "put",
            &bincode_req(&StoragePutReq {
                path: "/demo/auto".into(),
                key: "greeting".into(),
                payload: b"hello".to_vec(),
            }),
        )
        .unwrap();
    assert!(bincode::deserialize::<bool>(&put_ok).unwrap());
    let got = client
        .invoke(
            "/common/storage",
            "get",
            &bincode_req(&StorageGetReq {
                path: "/demo/auto".into(),
                key: "greeting".into(),
            }),
        )
        .unwrap();
    let got: StorageGetResp = bincode::deserialize(&got).unwrap();
    assert!(got.found);
    assert_eq!(got.payload, b"hello");
}

#[test]
fn virtual_nexusdb_typed_record_kv_and_service_are_isolated_per_vkernel() {
    let (_temp, h) = open_fixture("nexusdb-virtual");
    let alpha = h
        .create_vkernel(VKernelSpec::new("alpha").kernel_services(["nexusdb", "storage-data"]))
        .unwrap();
    let beta = h
        .create_vkernel(VKernelSpec::new("beta").kernel_services(["nexusdb", "storage-data"]))
        .unwrap();
    let ca = h.client(&alpha).unwrap();
    let cb = h.client(&beta).unwrap();
    ca.start().unwrap();
    cb.start().unwrap();

    // /system/nexusdb/service forwards to the per-v-kernel kernel service.
    let ping_a: Value =
        serde_json::from_slice(&ca.invoke("/system/nexusdb/service", "ping", b"").unwrap())
            .unwrap();
    let ping_b: Value =
        serde_json::from_slice(&cb.invoke("/system/nexusdb/service", "ping", b"").unwrap())
            .unwrap();
    assert_eq!(ping_a["vkernel"], "alpha", "{ping_a}");
    assert_eq!(ping_b["vkernel"], "beta", "{ping_b}");

    // Typed record interface writes through the kernel state plane, isolated
    // per v-kernel store binding.
    let put = |client: &clevis_core::VKernelClient, key: &str, payload: &[u8]| -> Vec<u8> {
        let request = client
            .invoke(
                "/system/nexusdb/record",
                "put",
                &bincode_req(&RecordPutReq {
                    namespace: "demo".into(),
                    key: key.into(),
                    schema_version: 3,
                    payload: payload.to_vec(),
                }),
            )
            .unwrap();
        assert!(bincode::deserialize::<bool>(&request).unwrap());
        request
    };
    put(&ca, "only-a", b"alpha-record");
    put(&cb, "only-b", b"beta-record");
    put(&ca, "shared", b"alpha-shared");
    put(&cb, "shared", b"beta-shared");

    let get = |client: &clevis_core::VKernelClient, key: &str| -> RecordGetResp {
        let bytes = client
            .invoke(
                "/system/nexusdb/record",
                "get",
                &bincode_req(&RecordGetReq {
                    namespace: "demo".into(),
                    key: key.into(),
                }),
            )
            .unwrap();
        bincode::deserialize(&bytes).unwrap()
    };
    let a = get(&ca, "shared");
    assert!(a.found);
    assert_eq!(a.schema_version, 3);
    assert_eq!(a.payload, b"alpha-shared");
    let b = get(&cb, "shared");
    assert!(b.found);
    assert_eq!(b.payload, b"beta-shared");
    assert!(!get(&ca, "only-b").found);
    assert!(!get(&cb, "only-a").found);

    let list_a: RecordListResp = bincode::deserialize(
        &ca.invoke(
            "/system/nexusdb/record",
            "list",
            &bincode_req(&RecordListReq {
                namespace: "demo".into(),
                prefix: "only-".into(),
            }),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(list_a.keys, vec!["only-a".to_string()]);
    let list_b: RecordListResp = bincode::deserialize(
        &cb.invoke(
            "/system/nexusdb/record",
            "list",
            &bincode_req(&RecordListReq {
                namespace: "demo".into(),
                prefix: "only-".into(),
            }),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(list_b.keys, vec!["only-b".to_string()]);

    let deleted = ca
        .invoke(
            "/system/nexusdb/record",
            "delete",
            &bincode_req(&RecordDeleteReq {
                namespace: "demo".into(),
                key: "shared".into(),
            }),
        )
        .unwrap();
    assert!(bincode::deserialize::<bool>(&deleted).unwrap());
    assert!(!get(&ca, "shared").found);
    assert!(get(&cb, "shared").found);

    // Raw namespaced KV interface is also isolated per v-kernel.
    let kv_set = |client: &clevis_core::VKernelClient, key: &[u8], value: &[u8]| {
        let bytes = client
            .invoke(
                "/system/nexusdb/kv",
                "set",
                &bincode_req(&KvSetReq {
                    namespace: "raw".into(),
                    key: key.to_vec(),
                    value: value.to_vec(),
                }),
            )
            .unwrap();
        assert!(bincode::deserialize::<bool>(&bytes).unwrap());
    };
    kv_set(&ca, b"token", b"alpha-kv");
    kv_set(&cb, b"token", b"beta-kv");
    let kv_get = |client: &clevis_core::VKernelClient, key: &[u8]| -> KvGetResp {
        bincode::deserialize(
            &client
                .invoke(
                    "/system/nexusdb/kv",
                    "get",
                    &bincode_req(&KvGetReq {
                        namespace: "raw".into(),
                        key: key.to_vec(),
                    }),
                )
                .unwrap(),
        )
        .unwrap()
    };
    let ka = kv_get(&ca, b"token");
    assert!(ka.found);
    assert_eq!(ka.value, b"alpha-kv");
    let kb = kv_get(&cb, b"token");
    assert_eq!(kb.value, b"beta-kv");
    let kv_list: KvListResp = bincode::deserialize(
        &ca.invoke(
            "/system/nexusdb/kv",
            "list",
            &bincode_req(&KvListReq {
                namespace: "raw".into(),
                prefix: Vec::new(),
            }),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(kv_list.keys, vec![b"token".to_vec()]);

    // Stopping and restarting the v-kernel rebuilds the same virtual set and
    // keeps per-v-kernel data/state persisted.
    ca.stop().unwrap();
    ca.start().unwrap();
    let restarted = h.kernel().plugin_tree(&alpha).unwrap();
    assert_eq!(restarted.plugins.len(), 6, "{restarted:?}");
    assert_eq!(node_mut(&restarted, "nexusdb").state, "loaded");
    assert!(get(&ca, "only-a").found);
    assert_eq!(kv_get(&ca, b"token").value, b"alpha-kv");
    assert_eq!(
        h.vkernel_info(&alpha).unwrap().plugins,
        Vec::<String>::new()
    );

    // /system/** stays outside the reach of ordinary plugin identities even
    // after an explicit grant.
    ca.grant("plugin-a", "/system/nexusdb/record").unwrap();
    let denied = ca
        .invoke_as(
            "plugin-a",
            "/system/nexusdb/record",
            "get",
            &bincode_req(&RecordGetReq {
                namespace: "demo".into(),
                key: "shared".into(),
            }),
        )
        .unwrap_err();
    assert!(
        matches!(denied, clevis_core::CoreError::PermissionDenied { .. }),
        "{denied:?}"
    );
}

#[test]
fn virtual_plugins_repo_exposes_read_only_view_and_rejects_admin_writes() {
    let (_temp, h) = open_fixture("plugins-repo-view");
    let alpha = h.create_vkernel(VKernelSpec::new("alpha")).unwrap();
    h.start_vkernel(&alpha).unwrap();
    let client = h.client(&alpha).unwrap();

    let status: Value = serde_json::from_slice(
        &client
            .invoke("/common/plugins-repo", "status", b"{}")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(status["format_version"], 1, "{status}");
    assert_eq!(status["storage_path"], "/common/plugins-repo", "{status}");
    assert_eq!(status["host_env"], false, "{status}");
    assert_eq!(status["repo_root"], "", "{status}");
    assert!(status["plugin_count"].as_u64().unwrap() >= 10, "{status}");
    assert_eq!(status["trust_counts"]["system"], 8, "{status}");
    assert_eq!(
        status["kernel_repository"]["initialized"], false,
        "{status}"
    );

    let list: Value = serde_json::from_slice(
        &client
            .invoke("/common/plugins-repo", "list", b"{}")
            .unwrap(),
    )
    .unwrap();
    let plugins = list["plugins"].as_array().unwrap();
    let storage = plugins
        .iter()
        .find(|plugin| plugin["plugin_id"] == "storage")
        .expect("storage catalog entry listed");
    assert_eq!(storage["layer"], "v-kernel", "{storage}");
    assert_eq!(storage["installed"], false, "{storage}");
    assert_eq!(storage["available"], true, "{storage}");

    let inspect: Value = serde_json::from_slice(
        &client
            .invoke("/common/plugins-repo", "inspect", br#"{"path":"storage"}"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(inspect["kind"], "plugin", "{inspect}");
    assert_eq!(inspect["plugin"]["plugin_id"], "storage", "{inspect}");

    let sources: Value = serde_json::from_slice(
        &client
            .invoke("/common/plugins-repo", "sources_list", b"{}")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(sources["sources"], json!([]), "{sources}");
    let remote: Value = serde_json::from_slice(
        &client
            .invoke(
                "/common/plugins-repo",
                "remote_list",
                br#"{"name":"origin"}"#,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(remote["source"], "origin", "{remote}");
    assert_eq!(remote["entries"], json!([]), "{remote}");

    let denied = client
        .invoke(
            "/common/plugins-repo",
            "set_enabled",
            br#"{"plugin_id":"storage","enabled":false}"#,
        )
        .unwrap_err();
    assert_eq!(denied.kernel_code(), Some("NOT_SUPPORTED"), "{denied:?}");
    let denied = client
        .invoke(
            "/common/plugins-repo-admin",
            "import_path",
            br#"{"path":"/tmp/plugin"}"#,
        )
        .unwrap_err();
    assert_eq!(denied.kernel_code(), Some("NOT_SUPPORTED"), "{denied:?}");

    let denied = client
        .invoke_as("plugin-a", "/common/plugins-repo", "status", b"{}")
        .unwrap_err();
    assert!(
        matches!(denied, clevis_core::CoreError::PermissionDenied { .. }),
        "{denied:?}"
    );
}

#[test]
fn virtual_plugin_lifecycle_is_protected_and_storage_demo_keeps_explicit_grants() {
    let (_temp, h) = open_fixture("protected");
    let alpha = h
        .create_vkernel(VKernelSpec::new("alpha").kernel_services(["nexusdb", "storage-data"]))
        .unwrap();
    for (plugin_id, code) in [
        ("storage", "PLUGIN_VIRTUAL_PROTECTED"),
        ("registry", "PLUGIN_VIRTUAL_PROTECTED"),
        ("clevis-gateway", "PLUGIN_VIRTUAL_PROTECTED"),
        ("plugin-bridge", "PLUGIN_BOOTSTRAPPED"),
        ("nexusdb", "LAYER_MISMATCH"),
        ("plugins-repo", "LAYER_MISMATCH"),
    ] {
        let error = h.install_plugin(&alpha, plugin_id).unwrap_err();
        assert_eq!(error.kernel_code(), Some(code), "{plugin_id}: {error:?}");
    }
    for (plugin_id, code) in [
        ("storage", "PLUGIN_VIRTUAL_PROTECTED"),
        ("nexusdb", "PLUGIN_VIRTUAL_PROTECTED"),
        ("plugin-bridge", "PLUGIN_BOOTSTRAPPED"),
    ] {
        let error = h.uninstall_plugin(&alpha, plugin_id).unwrap_err();
        assert_eq!(error.kernel_code(), Some(code), "{plugin_id}: {error:?}");
    }
    let info = h.vkernel_info(&alpha).unwrap();
    assert!(info.plugins.is_empty(), "{info:?}");
    assert!(info.pins.is_empty(), "{info:?}");

    // Historical explicit selection of a virtual artifact is taken over by the
    // virtual path: the tree shows it once, pinned, with virtual origin.
    let gamma = h
        .create_vkernel(
            VKernelSpec::new("gamma")
                .kernel_services(["nexusdb", "storage-data"])
                .plugins(["storage"]),
        )
        .unwrap();
    let info = h.vkernel_info(&gamma).unwrap();
    assert_eq!(info.plugins, vec!["storage".to_string()]);
    assert!(info.pins.contains_key("storage"));
    let stopped = h.kernel().plugin_tree(&gamma).unwrap();
    let storage_nodes: Vec<_> = stopped
        .plugins
        .iter()
        .filter(|node| node.id == "storage")
        .collect();
    assert_eq!(storage_nodes.len(), 1, "{stopped:?}");
    assert_eq!(storage_nodes[0].origin, "virtual");
    assert_eq!(storage_nodes[0].backing, "artifact");
    assert!(storage_nodes[0].pinned);
    assert!(!stopped
        .plugins
        .iter()
        .any(|node| node.id == "plugins-repo" && node.pinned));

    h.start_vkernel(&gamma).unwrap();
    let running = h.kernel().plugin_tree(&gamma).unwrap();
    let storage_nodes: Vec<_> = running
        .plugins
        .iter()
        .filter(|node| node.id == "storage")
        .collect();
    assert_eq!(storage_nodes.len(), 1, "{running:?}");
    assert_eq!(storage_nodes[0].state, "loaded");
    assert_eq!(storage_nodes[0].origin, "virtual");
    assert!(storage_nodes[0].pinned);
    let info = h.vkernel_info(&gamma).unwrap();
    assert_eq!(info.plugins, vec!["storage".to_string()]);
    let record: Value =
        serde_json::from_slice(&fs::read(h.profile().vkernel_file("gamma")).unwrap()).unwrap();
    assert_eq!(record["plugins"], json!(["storage"]));
    assert!(record["pins"].get("storage").is_some(), "{record}");
    assert!(record["pins"].get("nexusdb").is_none(), "{record}");
    assert!(record["pins"].get("plugins-repo").is_none(), "{record}");

    // storage-demo still requires an explicit grant for /common/storage even
    // though storage itself is now auto-provisioned.
    let demo = h
        .create_vkernel(
            VKernelSpec::new("demo")
                .kernel_services(["storage-data"])
                .plugins(["storage-demo"]),
        )
        .unwrap();
    h.start_vkernel(&demo).unwrap();
    let demo_client = h.client(&demo).unwrap();
    // nexusdb is not selected by this v-kernel, so there is no virtual
    // provider for storage's /system/nexusdb/record import to inherit.
    assert!(!demo_client
        .allows("storage", "/system/nexusdb/record")
        .unwrap());
    assert!(!demo_client
        .allows("storage-demo", "/common/storage")
        .unwrap());
    demo_client
        .grant("storage-demo", "/common/storage")
        .unwrap();
    assert!(demo_client
        .allows("storage-demo", "/common/storage")
        .unwrap());
    let stored = demo_client
        .invoke(
            "/demo/storage-demo",
            "store",
            &bincode_req(&DemoStoreReq {
                key: "demo-key".into(),
                value: "demo-value".into(),
            }),
        )
        .unwrap();
    assert!(!stored.is_empty());
    let got = demo_client
        .invoke(
            "/common/storage",
            "get",
            &bincode_req(&StorageGetReq {
                path: "/demo/storage-demo".into(),
                key: "demo-key".into(),
            }),
        )
        .unwrap();
    let got: StorageGetResp = bincode::deserialize(&got).unwrap();
    assert!(got.found);
    assert_eq!(got.payload, b"demo-value");
}

#[test]
fn kernel_snapshot_exposes_manifests_and_dependency_edges_for_restored_core_ui() {
    let (_temp, h) = open_fixture("compat-snapshot");
    let id = h
        .create_vkernel(VKernelSpec::new("default").kernel_services(["nexusdb", "storage-data"]))
        .unwrap();
    h.start_vkernel(&id).unwrap();
    let raw = clevis_core::kernel::control::handle_control(
        h.kernel(),
        None,
        "cli",
        "snapshot.current",
        br#"{"id":"default"}"#,
    )
    .unwrap();
    let snapshot: Value = serde_json::from_slice(&raw).unwrap();
    // Explicit payload id overrides the control target and returns the selected
    // instance with full manifests + resolved import dependencies.
    let plugins = snapshot["plugins"].as_array().expect("plugins array");
    let storage = plugins
        .iter()
        .find(|plugin| plugin["plugin_id"] == "storage")
        .expect("storage snapshot");
    assert!(storage["enabled"].as_bool().unwrap());
    assert!(storage["manifest"].is_object(), "{storage}");
    assert_eq!(
        storage["manifest"]["imports"][0]["path"],
        json!("/system/nexusdb/record")
    );
    let storage_import = storage["dependencies"]["imports"]
        .as_array()
        .unwrap()
        .iter()
        .find(|import| import["path"] == "/system/nexusdb/record")
        .expect("storage->nexusdb dependency");
    assert_eq!(storage_import["provider"]["plugin_id"], json!("nexusdb"));
    assert_eq!(storage_import["status"], json!("active"));
    let registry = plugins
        .iter()
        .find(|plugin| plugin["plugin_id"] == "registry")
        .expect("registry snapshot");
    let registry_import = registry["dependencies"]["imports"]
        .as_array()
        .unwrap()
        .iter()
        .find(|import| import["path"] == "/common/storage")
        .expect("registry->storage dependency");
    assert_eq!(registry_import["provider"]["plugin_id"], json!("storage"));
    // Virtual handler-backed plugins are present in the snapshot even though
    // they are not a v-kernel catalog layer entry.
    assert!(
        plugins
            .iter()
            .any(|plugin| plugin["plugin_id"] == "nexusdb" && plugin["enabled"] == true),
        "nexusdb missing from snapshot"
    );
}
