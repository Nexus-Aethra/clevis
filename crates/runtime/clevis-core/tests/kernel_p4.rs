use clevis_core::{CoreError, KernelHarness, KernelOptions, VKernelSpec};
use clevis_kernel_api::{ColumnSpec, KernelDataOp, KernelDataRequest, VKernelId};
use clevis_repo::profile;
use clevis_repo::Repo;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);
static PLUGIN_BUILD: OnceLock<PathBuf> = OnceLock::new();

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
        "clevis-kernel-p4-{name}-{}-{}-{nanos}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    TempTree(path)
}

fn vk(id: &str) -> VKernelId {
    VKernelId::parse(id).unwrap()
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
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace_root().join("target"));
    target_dir.join(if release { "release" } else { "debug" })
}

struct PluginFixture {
    root: PathBuf,
}

const PLUGIN_BUILD_PACKAGES: &[&str] = &[
    "clevis-system-nexusdb",
    "clevis-common-storage-data",
    "clevis-common-storage",
    "clevis-plugin-storage-demo",
    "clevis-plugin-a",
    "clevis-plugin-b",
    "clevis-plugin-vkernel-fixture",
    "clevis-cli-control",
    "clevis-common-plugins-repo",
    "clevis-plugin-p4-upgrade-fixture",
];

fn plugin_libs() -> PathBuf {
    PLUGIN_BUILD
        .get_or_init(|| {
            let target = target_profile_dir();
            let expected = [
                "libclevis_system_nexusdb.so",
                "libclevis_common_storage_data.so",
                "libclevis_common_storage.so",
                "libclevis_plugin_storage_demo.so",
                "libclevis_plugin_a.so",
                "libclevis_plugin_b.so",
                "libclevis_plugin_vkernel_fixture.so",
                "libclevis_cli_control.so",
                "libclevis_common_plugins_repo.so",
                "libclevis_plugin_p4_upgrade_fixture.so",
            ];
            let release = target.file_name().and_then(|name| name.to_str()) == Some("release");
            if !expected.iter().all(|name| target.join(name).is_file()) {
                let mut command =
                    Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
                command.current_dir(workspace_root()).arg("build");
                for package in PLUGIN_BUILD_PACKAGES {
                    command.arg("-p").arg(package);
                }
                command.arg("--target-dir");
                let target_root = target.parent().unwrap_or(&target);
                command.arg(target_root);
                if release {
                    command.arg("--release");
                }
                let status = command.status().expect("build plugin fixture libraries");
                assert!(status.success(), "building plugin fixture libraries failed");
                for name in expected {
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

fn plugin_fixture(name: &str) -> (TempTree, PluginFixture) {
    let temp = temp_tree(name);
    let root = temp.0.join("plugins");
    let libs = plugin_libs();
    let entries = [
        (
            "sys/nexusdb",
            "plugins/sys/nexusdb/plugin.clevis",
            "libclevis_system_nexusdb.so",
        ),
        (
            "common/storage-data",
            "plugins/common/storage-data/plugin.clevis",
            "libclevis_common_storage_data.so",
        ),
        (
            "common/storage",
            "plugins/common/storage/plugin.clevis",
            "libclevis_common_storage.so",
        ),
        (
            "common/plugins-repo",
            "plugins/common/plugins-repo/plugin.clevis",
            "libclevis_common_plugins_repo.so",
        ),
        (
            "sys/cli-control",
            "plugins/sys/cli-control/plugin.clevis",
            "libclevis_cli_control.so",
        ),
        (
            "example/storage-demo",
            "plugins/example/storage-demo/plugin.clevis",
            "libclevis_plugin_storage_demo.so",
        ),
        (
            "example/plugin-a",
            "plugins/example/plugin-a/plugin.clevis",
            "libclevis_plugin_a.so",
        ),
        (
            "example/plugin-b",
            "plugins/example/plugin-b/plugin.clevis",
            "libclevis_plugin_b.so",
        ),
        (
            "example/vkernel-fixture",
            "crates/runtime/clevis-plugin-vkernel-fixture/plugin.clevis",
            "libclevis_plugin_vkernel_fixture.so",
        ),
    ];
    for (rel, manifest_rel, lib_name) in entries {
        let dir = root.join(rel);
        fs::create_dir_all(&dir).unwrap();
        fs::copy(
            workspace_root().join(manifest_rel),
            dir.join("plugin.clevis"),
        )
        .unwrap();
        fs::copy(libs.join(lib_name), dir.join(lib_name)).unwrap();
    }
    let _ = libs;
    (temp, PluginFixture { root })
}

fn column(name: &str, ty: &str) -> ColumnSpec {
    ColumnSpec {
        name: name.into(),
        logical_type: ty.into(),
        nullable: false,
        indexed: true,
    }
}

fn open_with_plugins(config_root: &Path, data_dir: &Path, plugin_dir: &Path) -> KernelHarness {
    KernelHarness::init_profile_with_options(
        config_root,
        data_dir,
        KernelOptions::new().with_plugin_dir(plugin_dir),
    )
    .unwrap()
}

fn meta_hash(h: &KernelHarness, _id: &VKernelId) -> BTreeMap<String, String> {
    let mut hashes = h.metadata_snapshot_hashes().unwrap();
    // Mapping changes legitimately with schema declarations/migrations; these
    // tests assert kernel meta + v-kernel record remain untouched by data ops.
    hashes.remove("mapping");
    hashes.remove("grants");
    hashes.insert(
        "clevis.conf".into(),
        clevis_trust::hex_encode(
            &clevis_trust::sha256_file(&h.config_root().join("clevis.conf")).unwrap(),
        ),
    );
    hashes
}

fn bincode_req<T: Serialize>(value: &T) -> Vec<u8> {
    bincode::serialize(value).unwrap()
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
struct StorageDeleteReq {
    path: String,
    key: String,
}

#[derive(Serialize)]
struct StorageListReq {
    path: String,
    prefix: String,
}

#[derive(Deserialize)]
struct StorageListResp {
    keys: Vec<String>,
}

#[test]
fn kernel_public_services_register_call_isolate_and_pin() {
    let (_temp, fixture) = plugin_fixture("services");
    let config_root = _temp.0.join("config-root");
    let data_dir = _temp.0.join("data-dir");
    let h = open_with_plugins(&config_root, &data_dir, &fixture.root);
    let statuses = h.kernel_services_status().unwrap();
    let nexus = statuses.iter().find(|s| s.id == "nexusdb").unwrap();
    assert!(nexus.enabled && nexus.available, "{nexus:?}");
    let storage_data = statuses.iter().find(|s| s.id == "storage-data").unwrap();
    assert!(
        storage_data.enabled && storage_data.available,
        "{storage_data:?}"
    );
    let kernel_json: Value = h.kernel_meta_json().unwrap();
    assert_eq!(kernel_json["base_revision"], 1);
    assert!(kernel_json["service_pins"]["nexusdb"].is_object());
    assert!(kernel_json["service_pins"]["storage-data"].is_object());

    // kernel-public plugins are never selectable as v-kernel plugins
    for unavailable in ["nexusdb", "storage-data", "cli-control", "plugins-repo"] {
        let error = h
            .create_vkernel(VKernelSpec::new("bad").plugins([unavailable]))
            .unwrap_err();
        assert_eq!(
            error.kernel_code(),
            Some("LAYER_MISMATCH"),
            "{unavailable}: {error}"
        );
    }

    let alpha = h
        .create_vkernel(
            VKernelSpec::new("alpha")
                .kernel_services(["nexusdb", "storage-data"])
                .plugins(["storage", "storage-demo", "plugin-a", "vkernel-fixture"]),
        )
        .unwrap();
    let beta = h
        .create_vkernel(
            VKernelSpec::new("beta")
                .kernel_services(["nexusdb", "storage-data"])
                .plugins(["storage", "storage-demo", "plugin-a", "vkernel-fixture"]),
        )
        .unwrap();
    let ca = h.client(&alpha).unwrap();
    let cb = h.client(&beta).unwrap();
    let cols = vec![column("id", "bytes"), column("value", "bytes")];
    ca.declare_table("default", "items", 1, cols.clone())
        .unwrap();
    cb.declare_table("default", "items", 1, cols).unwrap();
    ca.start().unwrap();
    cb.start().unwrap();

    let opens_before = h.library_cache().open_count();
    // nexusdb service context is isolated per v-kernel
    let ping_a = ca.kernel_service_call("nexusdb", "ping", b"").unwrap();
    let ping_b = cb.kernel_service_call("nexusdb", "ping", b"").unwrap();
    let ping_a: Value = serde_json::from_slice(&ping_a).unwrap();
    let ping_b: Value = serde_json::from_slice(&ping_b).unwrap();
    assert_eq!(ping_a["vkernel"], "alpha");
    assert_eq!(ping_b["vkernel"], "beta");
    assert_eq!(ping_a["service"], "nexusdb");
    assert_eq!(h.library_cache().open_count(), opens_before);

    let put = ca
        .kernel_service_call(
            "nexusdb",
            "record_put",
            json!({"table": "items", "key": "k", "value": "alpha-via-service"})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&put).unwrap()["ok"], true);
    cb.kernel_service_call(
        "nexusdb",
        "record_put",
        json!({"table": "items", "key": "k", "value": "beta-via-service"})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let get_a: Value = serde_json::from_slice(
        &ca.kernel_service_call(
            "nexusdb",
            "record_get",
            json!({"table": "items", "key": "k"}).to_string().as_bytes(),
        )
        .unwrap(),
    )
    .unwrap();
    let get_b: Value = serde_json::from_slice(
        &cb.kernel_service_call(
            "nexusdb",
            "record_get",
            json!({"table": "items", "key": "k"}).to_string().as_bytes(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(get_a["value"], "alpha-via-service");
    assert_eq!(get_b["value"], "beta-via-service");
    assert_eq!(
        ca.data_table_get("default", "items", b"k").unwrap(),
        Some(b"alpha-via-service".to_vec())
    );
    assert_eq!(
        cb.data_table_get("default", "items", b"k").unwrap(),
        Some(b"beta-via-service".to_vec())
    );

    // storage-data kernel-public service and storage v-kernel facade
    let ns = ca
        .kernel_service_call("storage-data", "resolve_namespace", b"/demo/a_b")
        .unwrap();
    assert_eq!(ns, b"path__2fdemo_2fa_5fb");
    let sd_ping: Value =
        serde_json::from_slice(&ca.kernel_service_call("storage-data", "ping", b"").unwrap())
            .unwrap();
    assert_eq!(sd_ping["vkernel"], "alpha");

    let put_payload = bincode_req(&StoragePutReq {
        path: "/demo/storage-demo".into(),
        key: "greeting".into(),
        payload: b"hello-from-facade".to_vec(),
    });
    let ok_bytes = ca
        .invoke_as("cli", "/common/storage", "put", &put_payload)
        .unwrap();
    assert!(bincode::deserialize::<bool>(&ok_bytes).unwrap());
    let beta_ok = cb
        .invoke_as("cli", "/common/storage", "put", &put_payload)
        .unwrap();
    assert!(bincode::deserialize::<bool>(&beta_ok).unwrap());
    let get_payload = bincode_req(&StorageGetReq {
        path: "/demo/storage-demo".into(),
        key: "greeting".into(),
    });
    let resp_a: StorageGetResp = bincode::deserialize(
        &ca.invoke_as("cli", "/common/storage", "get", &get_payload)
            .unwrap(),
    )
    .unwrap();
    assert!(resp_a.found);
    assert_eq!(resp_a.payload, b"hello-from-facade");
    cb.grant("storage-demo", "/common/storage").unwrap();
    let sb_demo = cb
        .invoke("/demo/storage-demo", "store", &{
            #[derive(Serialize)]
            struct StoreReq {
                key: String,
                value: String,
            }
            bincode_req(&StoreReq {
                key: "demo-key".into(),
                value: "beta-demo-value".into(),
            })
        })
        .unwrap();
    assert!(!sb_demo.is_empty());
    // storage-demo reached /common/storage through the kernel path mapper
    let verify_b: StorageGetResp = bincode::deserialize(
        &cb.invoke_as(
            "cli",
            "/common/storage",
            "get",
            &bincode_req(&StorageGetReq {
                path: "/demo/storage-demo".into(),
                key: "demo-key".into(),
            }),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(verify_b.found);
    assert_eq!(verify_b.payload, b"beta-demo-value");
    let list_a: StorageListResp = bincode::deserialize(
        &ca.invoke_as(
            "cli",
            "/common/storage",
            "list",
            &bincode_req(&StorageListReq {
                path: "/demo/storage-demo".into(),
                prefix: "".into(),
            }),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(list_a.keys, vec!["greeting".to_string()]);
    // Mount scoping: storage-demo cannot use another plugin's path.
    ca.grant("storage-demo", "/common/storage").unwrap();
    let error = ca
        .invoke_as(
            "storage-demo",
            "/common/storage",
            "get",
            &bincode_req(&StorageGetReq {
                path: "/demo/other".into(),
                key: "greeting".into(),
            }),
        )
        .unwrap_err();
    assert_eq!(error.kernel_code(), Some("PERMISSION_DENIED"), "{error:?}");
    assert_eq!(
        ca.invoke_as("storage-demo", "/common/storage", "get", &get_payload)
            .unwrap()
            .is_empty(),
        false
    );
    let _ = ca
        .invoke_as(
            "cli",
            "/common/storage",
            "delete",
            &bincode_req(&StorageDeleteReq {
                path: "/demo/storage-demo".into(),
                key: "greeting".into(),
            }),
        )
        .unwrap();

    // Clear error distinction: unselected service vs unsupported method.
    let gamma = h
        .create_vkernel(VKernelSpec::new("gamma").kernel_services(Vec::<String>::new()))
        .unwrap();
    let cg = h.client(&gamma).unwrap();
    let error = cg.kernel_service_call("nexusdb", "ping", b"").unwrap_err();
    assert!(
        matches!(error, CoreError::PermissionDenied { .. }),
        "{error:?}"
    );
    let error = ca
        .kernel_service_call("nexusdb", "no_such_method", b"")
        .unwrap_err();
    assert_eq!(
        error.kernel_code(),
        Some("KERNEL_SERVICE_METHOD_UNSUPPORTED")
    );
    // v-kernel fixture plugin call routes to the real service now
    let legacy = ca
        .invoke("/demo/vkernel", "kernel_service_call", b"hello")
        .unwrap();
    assert!(String::from_utf8_lossy(&legacy).contains("\"service\":\"nexusdb\""));
    // service audit recorded caller + real vkernel
    let audit = h.audit_entries().unwrap();
    assert!(audit.iter().any(|entry| {
        entry.vkernel == "alpha"
            && entry.op == "kernel.service_call"
            && entry.outcome == "ok"
            && entry.actor == "cli"
    }));
    assert!(audit.iter().any(|entry| {
        entry.vkernel == "beta" && entry.op == "table.put" && entry.actor == "cli"
    }));

    // Shared LibraryCache: same service artifacts loaded once for both vkernels
    assert_eq!(h.library_cache().open_count(), opens_before);

    // Pin control + failure isolation on reopen with a modified artifact.
    let alpha_store = h
        .inspect_binding(&alpha, "default", "items")
        .unwrap()
        .store_uid;
    drop(cg);
    drop(ca);
    drop(cb);
    drop(h);
    let nexus_lib = fixture.root.join("sys/nexusdb/libclevis_system_nexusdb.so");
    let mut bytes = fs::read(&nexus_lib).unwrap();
    bytes.extend_from_slice(b"tampered");
    fs::write(&nexus_lib, bytes).unwrap();
    let reopened = KernelHarness::open_profile_with_options(
        &config_root,
        KernelOptions::new().with_plugin_dir(&fixture.root),
    )
    .unwrap();
    let statuses = reopened.kernel_services_status().unwrap();
    let nexus = statuses.iter().find(|s| s.id == "nexusdb").unwrap();
    assert!(!nexus.available, "{nexus:?}");
    assert!(nexus
        .error
        .as_deref()
        .unwrap_or("")
        .contains("PIN_MISMATCH"));
    let storage_data = statuses.iter().find(|s| s.id == "storage-data").unwrap();
    assert!(
        storage_data.available,
        "service failure is isolated: {storage_data:?}"
    );
    let info = reopened.vkernel_info(&alpha).unwrap();
    assert_eq!(
        info.plugins,
        vec!["storage", "storage-demo", "plugin-a", "vkernel-fixture"]
    );
    // The pinned nexusdb artifact remains the original in kernel control metadata
    let stored: Value = reopened.kernel_meta_json().unwrap();
    assert_ne!(
        stored["service_pins"]["nexusdb"]["artifact_sha256"],
        Value::Null
    );
    assert!(data_dir
        .join("stores")
        .join(alpha_store)
        .join("db/store.db")
        .is_file());

    // Missing kernel-public artifact is a clear unavailable error, not a crash
    let (_temp2, fixture2) = plugin_fixture("services-missing");
    fs::remove_dir_all(fixture2.root.join("common/storage-data")).unwrap();
    let h2 = open_with_plugins(
        &_temp2.0.join("config-root"),
        &_temp2.0.join("data-dir"),
        &fixture2.root,
    );
    let statuses = h2.kernel_services_status().unwrap();
    let storage_data = statuses.iter().find(|s| s.id == "storage-data").unwrap();
    assert!(!storage_data.available);
    let error = h2
        .create_vkernel(
            VKernelSpec::new("alpha")
                .kernel_services(["nexusdb", "storage-data"])
                .plugins(["storage"]),
        )
        .unwrap_err();
    assert_eq!(
        error.kernel_code(),
        Some("KERNEL_SERVICE_UNAVAILABLE"),
        "{error}"
    );
    let alpha = h2
        .create_vkernel(
            VKernelSpec::new("alpha")
                .kernel_services(["nexusdb", "storage-data"])
                .plugins(["plugin-a"]),
        )
        .unwrap();
    let client = h2.client(&alpha).unwrap();
    let error = client
        .kernel_service_call("storage-data", "ping", b"")
        .unwrap_err();
    assert_eq!(
        error.kernel_code(),
        Some("KERNEL_SERVICE_UNAVAILABLE"),
        "{error}"
    );
    drop(client);
    drop(h2);

    // API version requirement against the pinned kernel service version is checked.
    let (_temp3, fixture3) = plugin_fixture("services-api-version");
    let storage_manifest = fixture3.root.join("common/storage/plugin.clevis");
    let text = fs::read_to_string(&storage_manifest).unwrap();
    assert!(text.contains("requires kernel storage-data 1"));
    fs::write(
        &storage_manifest,
        text.replace(
            "requires kernel storage-data 1",
            "requires kernel storage-data 2",
        ),
    )
    .unwrap();
    let h3 = open_with_plugins(
        &_temp3.0.join("config-root"),
        &_temp3.0.join("data-dir"),
        &fixture3.root,
    );
    let error = h3
        .create_vkernel(
            VKernelSpec::new("alpha")
                .kernel_services(["nexusdb", "storage-data"])
                .plugins(["storage"]),
        )
        .unwrap_err();
    assert_eq!(
        error.kernel_code(),
        Some("KERNEL_SERVICE_UNAVAILABLE"),
        "{error}"
    );
    assert!(error.to_string().contains("API version"), "{error}");
}

#[test]
fn transactions_schema_migration_rollback_and_mapping_corruption() {
    let temp = temp_tree("tx-schema");
    let config_root = temp.0.join("config-root");
    let data_dir = temp.0.join("data-dir");
    let h = KernelHarness::init_profile(&config_root, &data_dir).unwrap();
    let alpha = h.create_vkernel(VKernelSpec::new("alpha")).unwrap();
    let beta = h.create_vkernel(VKernelSpec::new("beta")).unwrap();
    let ca = h.client(&alpha).unwrap();
    let cb = h.client(&beta).unwrap();
    let cols = vec![column("id", "bytes")];
    ca.declare_table("default", "items", 1, cols.clone())
        .unwrap();
    ca.declare_table("default", "audit", 1, cols.clone())
        .unwrap();
    cb.declare_table("default", "items", 1, cols).unwrap();
    ca.data_table_put("default", "items", b"base", b"alpha-base")
        .unwrap();
    cb.data_table_put("default", "items", b"base", b"beta-base")
        .unwrap();

    // Multi-table transaction abort leaves no partial rows.
    let tx = ca.tx_begin().unwrap();
    ca.data_table_put("default", "items", b"tx-a", b"1")
        .unwrap();
    ca.data_table_put("default", "audit", b"tx-b", b"2")
        .unwrap();
    assert_eq!(
        ca.data_table_get("default", "items", b"tx-a").unwrap(),
        Some(b"1".to_vec()),
        "transaction sees its own writes"
    );
    let conflict = ca.tx_begin().unwrap_err();
    assert_eq!(conflict.kernel_code(), Some("DATA_TX_CONFLICT"));
    ca.tx_abort(tx).unwrap();
    assert_eq!(
        ca.data_table_get("default", "items", b"tx-a").unwrap(),
        None
    );
    assert_eq!(
        ca.data_table_get("default", "audit", b"tx-b").unwrap(),
        None
    );

    let tx = ca.tx_begin().unwrap();
    ca.data_table_put("default", "items", b"tx-a", b"1")
        .unwrap();
    ca.data_table_put("default", "audit", b"tx-b", b"2")
        .unwrap();
    ca.tx_commit(tx).unwrap();
    assert_eq!(
        ca.data_table_get("default", "items", b"tx-a").unwrap(),
        Some(b"1".to_vec())
    );
    assert_eq!(
        ca.data_table_get("default", "audit", b"tx-b").unwrap(),
        Some(b"2".to_vec())
    );
    // Cross-store isolation: beta sees neither key nor tx state.
    assert_eq!(
        cb.data_table_get("default", "items", b"tx-a").unwrap(),
        None
    );
    let bad_commit = ca.tx_commit(99999).unwrap_err();
    assert_eq!(bad_commit.kernel_code(), Some("DATA_TX_CONFLICT"));

    // Config/state are physical store rows; control JSON hashes stay fixed.
    ca.data_state_set("plugin-a", b"state-key", b"alpha-state-value")
        .unwrap();
    cb.data_state_set("plugin-a", b"state-key", b"beta-state-value")
        .unwrap();
    ca.config_set("plugin-a", b"alpha-config-value").unwrap();
    cb.config_set("plugin-a", b"beta-config-value").unwrap();
    let binding = h.inspect_binding(&alpha, "kernel", "_config").unwrap();
    assert!(data_dir
        .join("stores")
        .join(&binding.store_uid)
        .join("db/store.db")
        .is_file());
    assert_eq!(
        ca.config_get("plugin-a").unwrap(),
        Some(b"alpha-config-value".to_vec())
    );
    assert_eq!(
        cb.config_get("plugin-a").unwrap(),
        Some(b"beta-config-value".to_vec())
    );
    assert_eq!(
        ca.data_state_get("plugin-a", b"state-key").unwrap(),
        Some(b"alpha-state-value".to_vec())
    );
    assert_eq!(
        cb.data_state_get("plugin-a", b"state-key").unwrap(),
        Some(b"beta-state-value".to_vec())
    );

    // Schema migration failure rolls back data, schema and mapping version.
    ca.data_table_put("default", "items", b"m-a", b"one")
        .unwrap();
    ca.data_table_put("default", "items", b"m-b", b"two")
        .unwrap();
    h.register_schema_migration("default", "items", 1, 2, |key, value| {
        if key == b"m-b" {
            return Err("injected migration failure".into());
        }
        let mut next = value.to_vec();
        next.extend_from_slice(b":v2");
        Ok(Some((key.to_vec(), next)))
    })
    .unwrap();
    let meta_before = meta_hash(&h, &alpha);
    let error = ca.migrate_table("default", "items", 1, 2).unwrap_err();
    assert_eq!(error.kernel_code(), Some("DATA_ENGINE"), "{error}");
    assert!(error.to_string().contains("injected migration failure"));
    assert_eq!(
        ca.data_table_get("default", "items", b"m-a").unwrap(),
        Some(b"one".to_vec())
    );
    assert_eq!(
        h.inspect_binding(&alpha, "default", "items")
            .unwrap()
            .schema_version,
        1
    );
    assert_eq!(meta_before, meta_hash(&h, &alpha));
    // Same version declaration is idempotent; different version needs migrate.
    ca.declare_table("default", "items", 1, vec![column("id", "bytes")])
        .unwrap();
    let error = ca
        .declare_table("default", "items", 2, vec![column("id", "bytes")])
        .unwrap_err();
    assert_eq!(error.kernel_code(), Some("DATA_SCHEMA_MISMATCH"));

    h.register_schema_migration("default", "items", 1, 2, |key, value| {
        let mut next = value.to_vec();
        next.extend_from_slice(b":v2");
        Ok(Some((key.to_vec(), next)))
    })
    .unwrap();
    ca.migrate_table("default", "items", 1, 2).unwrap();
    assert_eq!(
        ca.data_table_get("default", "items", b"m-a").unwrap(),
        Some(b"one:v2".to_vec())
    );
    assert_eq!(
        h.inspect_binding(&alpha, "default", "items")
            .unwrap()
            .schema_version,
        2
    );
    let error = ca.migrate_table("default", "items", 2, 1).unwrap_err();
    assert_eq!(error.kernel_code(), Some("DATA_SCHEMA_MISMATCH"));
    assert!(error.to_string().contains("downgrade"));
    ca.data_table_put_with_schema("default", "items", b"m-c", 2, b"three")
        .unwrap();
    let error = ca
        .data_table_put_with_schema("default", "items", b"m-d", 1, b"old")
        .unwrap_err();
    assert_eq!(error.kernel_code(), Some("DATA_SCHEMA_MISMATCH"));

    // Config/state updates never changed control JSON.
    assert_eq!(meta_before, meta_hash(&h, &alpha));
    drop(ca);
    drop(cb);
    drop(h);

    // Restart restores transactions, config/state and migrated schema.
    let reopened = KernelHarness::open_profile(&config_root).unwrap();
    let alpha = vk("alpha");
    let ca = reopened.client(&alpha).unwrap();
    assert_eq!(
        ca.data_table_get("default", "items", b"tx-a").unwrap(),
        Some(b"1:v2".to_vec())
    );
    assert_eq!(
        ca.data_table_get("default", "items", b"m-a").unwrap(),
        Some(b"one:v2".to_vec())
    );
    assert_eq!(
        reopened
            .inspect_binding(&alpha, "default", "items")
            .unwrap()
            .schema_version,
        2
    );
    assert_eq!(
        ca.config_get("plugin-a").unwrap(),
        Some(b"alpha-config-value".to_vec())
    );
    assert_eq!(
        ca.data_state_get("plugin-a", b"state-key").unwrap(),
        Some(b"alpha-state-value".to_vec())
    );
    assert!(reopened.vkernel_config_delete(&alpha, "plugin-a").unwrap());
    assert_eq!(
        reopened.vkernel_config_get(&alpha, "plugin-a").unwrap(),
        None
    );
    ca.config_set("plugin-a", b"after-delete").unwrap();
    assert_eq!(
        ca.config_get("plugin-a").unwrap(),
        Some(b"after-delete".to_vec())
    );
    drop(ca);
    drop(reopened);

    // Mapping corruption is detected fail-closed (no silent reset).
    let raw_mapping = KernelHarness::read_control_raw_for_test(&data_dir, "mapping", b"registry")
        .unwrap()
        .expect("control-store mapping row");
    let mut mapping: Value = serde_json::from_slice(&raw_mapping).unwrap();
    mapping["logical_table_bindings"][0]["schema_version"] = json!(999);
    KernelHarness::write_control_raw_for_test(
        &data_dir,
        "mapping",
        b"registry",
        &serde_json::to_vec_pretty(&mapping).unwrap(),
    )
    .unwrap();
    let error = KernelHarness::open_profile(&config_root).unwrap_err();
    assert_eq!(
        error.kernel_code(),
        Some("KERNEL_MAPPING_CORRUPT"),
        "{error}"
    );
    // Invalid JSON also fails closed.
    KernelHarness::write_control_raw_for_test(&data_dir, "mapping", b"registry", b"{not-json")
        .unwrap();
    let error = KernelHarness::open_profile(&config_root).unwrap_err();
    assert_eq!(
        error.kernel_code(),
        Some("KERNEL_MAPPING_CORRUPT"),
        "{error}"
    );
}

#[test]
fn dual_vkernel_disk_store_backup_restore_delete_and_data_gc() {
    let temp = temp_tree("disk");
    let config_root = temp.0.join("config-root");
    let data_dir = temp.0.join("data-dir");
    let h = KernelHarness::init_profile(&config_root, &data_dir).unwrap();
    let alpha = h.create_vkernel(VKernelSpec::new("alpha")).unwrap();
    let beta = h.create_vkernel(VKernelSpec::new("beta")).unwrap();
    let ca = h.client(&alpha).unwrap();
    let cb = h.client(&beta).unwrap();
    let cols = vec![column("id", "bytes")];
    ca.declare_table("default", "items", 1, cols.clone())
        .unwrap();
    cb.declare_table("default", "items", 1, cols).unwrap();
    ca.data_table_put("default", "items", b"same-key", b"alpha-row")
        .unwrap();
    cb.data_table_put("default", "items", b"same-key", b"beta-row")
        .unwrap();
    ca.data_path_put("/demo/storage-demo", "path-key", b"alpha-path")
        .unwrap();
    cb.data_path_put("/demo/storage-demo", "path-key", b"beta-path")
        .unwrap();
    ca.data_state_set("vkernel-fixture", b"s", b"alpha-state")
        .unwrap();
    cb.data_state_set("vkernel-fixture", b"s", b"beta-state")
        .unwrap();
    ca.config_set("vkernel-fixture", b"alpha-config").unwrap();
    cb.config_set("vkernel-fixture", b"beta-config").unwrap();
    ca.data_call(KernelDataRequest::new(
        1,
        KernelDataOp::BlobPut {
            key: "logo".into(),
            bytes: b"alpha-blob".to_vec(),
        },
    ))
    .unwrap();
    cb.data_call(KernelDataRequest::new(
        2,
        KernelDataOp::BlobPut {
            key: "logo".into(),
            bytes: b"beta-blob".to_vec(),
        },
    ))
    .unwrap();
    let ba = h.inspect_binding(&alpha, "default", "items").unwrap();
    let bb = h.inspect_binding(&beta, "default", "items").unwrap();
    assert_ne!(ba.store_uid, bb.store_uid);
    assert_ne!(ba.physical_table, bb.physical_table);
    let control_texts = vec![
        (
            "kernel control store".to_string(),
            h.metadata_snapshot_text().unwrap(),
        ),
        (
            config_root.join("clevis.conf").display().to_string(),
            fs::read_to_string(config_root.join("clevis.conf")).unwrap(),
        ),
    ];
    for (name, text) in &control_texts {
        for marker in [
            "alpha-row",
            "beta-row",
            "alpha-path",
            "beta-path",
            "alpha-state",
            "beta-state",
            "alpha-config",
            "beta-config",
            "alpha-blob",
            "beta-blob",
        ] {
            assert!(!text.contains(marker), "{name} leaked {marker}");
        }
    }
    let alpha_dir = data_dir.join("stores").join(&ba.store_uid).join("db");
    let beta_dir = data_dir.join("stores").join(&bb.store_uid).join("db");
    let mut alpha_bytes = fs::read(alpha_dir.join("store.db")).unwrap();
    alpha_bytes.extend(fs::read(alpha_dir.join("store.wal")).unwrap());
    let mut beta_bytes = fs::read(beta_dir.join("store.db")).unwrap();
    beta_bytes.extend(fs::read(beta_dir.join("store.wal")).unwrap());
    assert!(alpha_bytes
        .windows(b"alpha-row".len())
        .any(|w| w == b"alpha-row"));
    assert!(!alpha_bytes
        .windows(b"beta-row".len())
        .any(|w| w == b"beta-row"));
    assert!(beta_bytes
        .windows(b"beta-row".len())
        .any(|w| w == b"beta-row"));
    // Same path in separate v-kernels maps to different physical tables
    let mapping: Value = h.mapping_json().unwrap();
    let paths = mapping["path_namespaces"].as_array().unwrap();
    assert_eq!(paths.len(), 2);
    assert_ne!(paths[0]["physical_table"], paths[1]["physical_table"]);

    // Restart preserves both isolated datasets.
    drop(ca);
    drop(cb);
    drop(h);
    let h = KernelHarness::open_profile(&config_root).unwrap();
    let ca = h.client(&alpha).unwrap();
    let cb = h.client(&beta).unwrap();
    assert_eq!(
        ca.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"alpha-row".to_vec())
    );
    assert_eq!(
        cb.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"beta-row".to_vec())
    );
    assert_eq!(
        ca.config_get("vkernel-fixture").unwrap(),
        Some(b"alpha-config".to_vec())
    );
    assert_eq!(
        ca.data_state_get("vkernel-fixture", b"s").unwrap(),
        Some(b"alpha-state".to_vec())
    );

    // Backup requires stopped vkernel; restore brings back old data/config/state/blob.
    ca.start().unwrap();
    let error = h.backup_vkernel(&alpha).unwrap_err();
    assert_eq!(error.kernel_code(), Some("VKERNEL_RUNNING"));
    ca.stop().unwrap();
    let backup = h.backup_vkernel(&alpha).unwrap();
    assert!(backup.backup_path.is_dir());
    assert!(backup.bytes > 0);
    // mutate alpha after backup
    ca.data_table_put("default", "items", b"same-key", b"alpha-mutated")
        .unwrap();
    ca.config_set("vkernel-fixture", b"alpha-config-mutated")
        .unwrap();
    ca.data_state_set("vkernel-fixture", b"s", b"alpha-state-mutated")
        .unwrap();
    cb.data_table_put("default", "items", b"only-beta", b"beta-extra")
        .unwrap();

    // corrupt backup copy fails verification and leaves live data intact
    let corrupt = temp.0.join("backup-corrupt");
    copy_dir(&backup.backup_path, &corrupt);
    let snap = corrupt.join("db/store.db");
    let mut bytes = fs::read(&snap).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x55;
    fs::write(&snap, bytes).unwrap();
    let error = h.restore_vkernel(&alpha, &corrupt).unwrap_err();
    assert!(
        matches!(
            error.kernel_code(),
            Some("DATA_STORE_CORRUPT") | Some("BACKUP_CORRUPT")
        ),
        "{error}"
    );
    assert_eq!(
        ca.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"alpha-mutated".to_vec())
    );
    // valid backup restores alpha only
    h.restore_vkernel(&alpha, &backup.backup_path).unwrap();
    assert_eq!(
        ca.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"alpha-row".to_vec())
    );
    assert_eq!(
        ca.config_get("vkernel-fixture").unwrap(),
        Some(b"alpha-config".to_vec())
    );
    assert_eq!(
        ca.data_state_get("vkernel-fixture", b"s").unwrap(),
        Some(b"alpha-state".to_vec())
    );
    let blob = ca
        .data_call(KernelDataRequest::new(
            3,
            KernelDataOp::BlobGet { key: "logo".into() },
        ))
        .unwrap();
    assert_eq!(blob.payload.as_deref(), Some(b"alpha-blob".as_slice()));
    assert_eq!(
        cb.data_table_get("default", "items", b"only-beta").unwrap(),
        Some(b"beta-extra".to_vec())
    );

    // Corrupt alpha store on disk; reopening degrades only alpha while beta works.
    drop(ca);
    drop(cb);
    drop(h);
    let snap = alpha_dir.join("store.db");
    let mut bytes = fs::read(&snap).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    fs::write(&snap, bytes).unwrap();
    let h = KernelHarness::open_profile(&config_root).unwrap();
    let ca = h.client(&alpha).unwrap();
    let cb = h.client(&beta).unwrap();
    let error = ca
        .data_table_get("default", "items", b"same-key")
        .unwrap_err();
    assert_eq!(error.kernel_code(), Some("DATA_ENGINE"), "{error}");
    assert!(!format!("{error}").contains("alpha-row"));
    let degraded = h.data_degraded_state().unwrap();
    assert!(degraded.contains_key("alpha"), "{degraded:?}");
    let info = h.vkernel_info(&alpha).unwrap();
    assert_eq!(info.phase, "degraded");
    assert!(info.last_error.is_some());
    assert_eq!(
        cb.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"beta-row".to_vec())
    );
    // restore repairs degraded alpha and clears state
    h.restore_vkernel(&alpha, &backup.backup_path).unwrap();
    assert!(!h.data_degraded_state().unwrap().contains_key("alpha"));
    assert_eq!(
        ca.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"alpha-row".to_vec())
    );

    // Soft delete retains tombstoned store; data GC grace > 0 keeps it; grace 0 removes only alpha.
    drop(ca);
    drop(cb);
    let beta_dir = data_dir.join("stores").join(&bb.store_uid);
    let alpha_store_dir = data_dir.join("stores").join(&ba.store_uid);
    h.delete_vkernel(&alpha, false).unwrap();
    assert!(alpha_store_dir.is_dir(), "soft delete keeps opaque store");
    let dry = h.gc_data(true, 0).unwrap();
    assert!(dry.removed_stores.contains(&ba.store_uid), "{dry:?}");
    assert!(!dry.removed_stores.contains(&bb.store_uid));
    assert!(alpha_store_dir.is_dir(), "dry run does not delete");
    let skipped = h.gc_data(false, 3600_000).unwrap();
    assert!(skipped.skipped_grace_stores.contains(&ba.store_uid));
    assert!(alpha_store_dir.is_dir());
    let blobs_before = fs::read_dir(data_dir.join("blobs"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    let plan = h.gc_data(false, 0).unwrap();
    assert!(plan.removed_stores.contains(&ba.store_uid));
    assert!(!plan.removed_stores.contains(&bb.store_uid));
    assert!(
        !plan.removed_blobs.is_empty(),
        "alpha blob tombstone collected"
    );
    assert!(!alpha_store_dir.exists());
    assert!(beta_dir.is_dir());
    let blobs_after = fs::read_dir(data_dir.join("blobs"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(
        blobs_after,
        blobs_before.saturating_sub(plan.removed_blobs.len())
    );
    // beta store content still works after GC
    let cb = h.client(&beta).unwrap();
    assert_eq!(
        cb.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"beta-row".to_vec())
    );

    // Purge delete beta closes and removes its store/blobs; others untouched.
    let gamma = h.create_vkernel(VKernelSpec::new("gamma")).unwrap();
    let cg = h.client(&gamma).unwrap();
    cg.declare_table("default", "items", 1, vec![column("id", "bytes")])
        .unwrap();
    cg.data_table_put("default", "items", b"g", b"gamma-row")
        .unwrap();
    let bg = h.inspect_binding(&gamma, "default", "items").unwrap();
    drop(cb);
    h.delete_vkernel(&beta, true).unwrap();
    assert!(!beta_dir.exists());
    assert!(data_dir
        .join("stores")
        .join(&bg.store_uid)
        .join("db/store.db")
        .is_file());
    assert_eq!(
        cg.data_table_get("default", "items", b"g").unwrap(),
        Some(b"gamma-row".to_vec())
    );

    // Migrate data_dir carrying physical stores; opening the migrated profile reads data.
    drop(h);
    drop(cg);
    let new_data = temp.0.join("migrated-data");
    let outcome = profile::migrate_profile(Some(&config_root), None, &new_data).unwrap();
    assert!(outcome.old_data_dir_retained);
    assert!(temp.0.join("data-dir").is_dir());
    assert!(new_data
        .join("stores")
        .join(&bg.store_uid)
        .join("db/store.db")
        .is_file());
    let migrated = KernelHarness::open_profile(&config_root).unwrap();
    assert_eq!(migrated.data_dir(), new_data.as_path());
    let cg = migrated.client(&gamma).unwrap();
    assert_eq!(
        cg.data_table_get("default", "items", b"g").unwrap(),
        Some(b"gamma-row".to_vec())
    );
}

fn copy_dir(source: &Path, dest: &Path) {
    fs::create_dir_all(dest).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let target = dest.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &target);
        } else {
            fs::copy(&path, &target).unwrap();
        }
    }
}

#[test]
fn repo_pins_upgrade_rollback_and_gc_independence() {
    let temp = temp_tree("repo");
    let config_root = temp.0.join("config-root");
    let data_dir = temp.0.join("data-dir");
    profile::init_profile(Some(&config_root), None, &data_dir).unwrap();
    Repo::init_data_dir(&data_dir).unwrap();
    let libs = plugin_libs();
    let packages = temp.0.join("packages");
    let pkg_a_v1 = write_package_from_manifest(
        &packages.join("a-v1"),
        &workspace_root().join("plugins/example/plugin-a/plugin.clevis"),
        &libs.join("libclevis_plugin_a.so"),
    );
    let pkg_b_v1 = write_package_from_manifest(
        &packages.join("b-v1"),
        &workspace_root().join("plugins/example/plugin-b/plugin.clevis"),
        &libs.join("libclevis_plugin_b.so"),
    );
    let rev1 = Repo::open_data_dir(&data_dir).unwrap();
    rev1.publish_external(&pkg_a_v1, Some("a v1".into()))
        .unwrap();
    rev1.publish_external(&pkg_b_v1, Some("b v1".into()))
        .unwrap();
    let rev1_head = rev1.head().unwrap().revision;
    assert!(rev1_head >= 1);

    let h =
        KernelHarness::init_profile_with_options(&config_root, &data_dir, KernelOptions::default())
            .unwrap();
    // profile init already opened layout; repository already exists in data_dir.
    let alpha = h
        .create_vkernel(VKernelSpec::new("alpha").plugins(["plugin-a", "plugin-b"]))
        .unwrap();
    let beta = h
        .create_vkernel(VKernelSpec::new("beta").plugins(["plugin-a", "plugin-b"]))
        .unwrap();
    let ca = h.client(&alpha).unwrap();
    let cb = h.client(&beta).unwrap();
    ca.start().unwrap();
    cb.start().unwrap();
    assert_eq!(ca.invoke("/demo/a", "ping", b"x").unwrap(), b"pong A");
    assert_eq!(cb.invoke("/demo/a", "ping", b"y").unwrap(), b"pong A");
    let info_alpha_before = info_pins(&h, &alpha, "plugin-a");
    let info_beta_before = info_pins(&h, &beta, "plugin-a");
    assert_eq!(info_alpha_before, info_beta_before);
    assert_eq!(
        h.kernel().vkernel_info(&alpha).unwrap().kernel_services,
        Vec::<String>::new()
    );
    ca.stop().unwrap();
    cb.stop().unwrap();

    // publish revision 2 with a different plugin-a build (version + artifact bytes)
    let pkg_a_v2 = write_package_from_manifest(
        &packages.join("a-v2"),
        &workspace_root().join("crates/runtime/clevis-plugin-p4-upgrade-fixture/plugin.clevis"),
        &libs.join("libclevis_plugin_p4_upgrade_fixture.so"),
    );
    let repo_writer = Repo::open_data_dir(&data_dir).unwrap();
    let published = repo_writer
        .publish_external(&pkg_a_v2, Some("a v2".into()))
        .unwrap();
    let rev2 = published.revision;
    assert!(rev2 > rev1_head);

    // upgrading beta does not affect alpha pins
    let upgraded = h.upgrade_vkernel(&beta, Some(rev2), None).unwrap();
    assert_eq!(upgraded.plugins, vec!["plugin-a", "plugin-b"]);
    let pins_alpha_after = info_pins(&h, &alpha, "plugin-a");
    let pins_beta_after = info_pins(&h, &beta, "plugin-a");
    assert_eq!(pins_alpha_after, info_alpha_before);
    assert_ne!(pins_beta_after, info_beta_before);
    // both pinned generations load/run independently from the shared repo
    ca.start().unwrap();
    cb.start().unwrap();
    assert_eq!(ca.invoke("/demo/a", "ping", b"a").unwrap(), b"pong A");
    assert_eq!(cb.invoke("/demo/a", "ping", b"b").unwrap(), b"pong A v2");
    // upgrade while running is refused; rollback while running is refused
    let error = h.upgrade_vkernel(&beta, Some(rev1_head), None).unwrap_err();
    assert_eq!(error.kernel_code(), Some("VKERNEL_RUNNING"));
    let error = h.rollback_vkernel(&beta).unwrap_err();
    assert_eq!(error.kernel_code(), Some("VKERNEL_RUNNING"));
    ca.stop().unwrap();
    cb.stop().unwrap();

    // Publish an unreferenced revision 3 package; kernel GC must keep pinned revisions/packages.
    let extra_pkg = write_simple_package(
        &packages.join("extra-v1"),
        "extra-plugin",
        "0.1.0",
        b"extra",
    );
    let repo_writer = Repo::open_data_dir(&data_dir).unwrap();
    let published_extra = repo_writer
        .publish_external(&extra_pkg, Some("extra unreferenced".into()))
        .unwrap();
    let rev3 = published_extra.revision;
    assert!(rev3 > rev2);
    let extra_dir = data_dir
        .join("kernel/repo")
        .join(&published_extra.entry.package);
    assert!(extra_dir.is_dir());
    // Move head past the extra revision (linear rollback) so only the pinned
    // revisions keep their packages protected.
    let rolled_repo = repo_writer
        .rollback(rev2, Some("drop extra".into()))
        .unwrap();
    assert!(rolled_repo.revision > rev3);
    let dry = h.gc_repo(true, 1, 0).unwrap();
    assert!(dry.dry_run);
    let executed = h.gc_repo(false, 1, 0).unwrap();
    assert!(executed.executed);
    // Both pinned plugin-a generations and plugin-b remain on disk.
    let a_pkgs: Vec<String> = data_dir
        .join("kernel/repo/.clevis-packages/plugin-a")
        .read_dir()
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(a_pkgs.len() >= 2, "pinned generations kept: {a_pkgs:?}");
    assert!(data_dir
        .join("kernel/repo/.clevis-packages/plugin-b")
        .read_dir()
        .unwrap()
        .next()
        .is_some());
    // The unpinned extra package/revision may be collected with grace 0.
    assert!(!extra_dir.exists(), "unpinned extra package was collected");
    // alpha/beta still start and run after GC (loads pinned packages)
    ca.start().unwrap();
    cb.start().unwrap();
    assert_eq!(ca.invoke("/demo/a", "ping", b"a").unwrap(), b"pong A");
    assert_eq!(cb.invoke("/demo/a", "ping", b"b").unwrap(), b"pong A v2");
    ca.stop().unwrap();
    cb.stop().unwrap();

    // rollback beta restores previous pins; alpha untouched
    let rolled = h.rollback_vkernel(&beta).unwrap();
    assert_eq!(rolled.plugins, vec!["plugin-a", "plugin-b"]);
    let pins_beta_rolled = info_pins(&h, &beta, "plugin-a");
    assert_eq!(pins_beta_rolled, info_beta_before);
    assert_eq!(info_pins(&h, &alpha, "plugin-a"), info_alpha_before);
    cb.start().unwrap();
    assert_eq!(cb.invoke("/demo/a", "ping", b"z").unwrap(), b"pong A");
    cb.stop().unwrap();
    let error = h.rollback_vkernel(&beta).unwrap_err();
    assert_eq!(error.kernel_code(), Some("NO_ROLLBACK_POINT"));
}

fn info_pins(h: &KernelHarness, id: &VKernelId, plugin: &str) -> clevis_rpc::VKernelPinSummary {
    h.kernel()
        .vkernel_info(id)
        .unwrap()
        .pins
        .get(plugin)
        .cloned()
        .unwrap()
}

fn write_package_from_manifest(parent: &Path, manifest_source: &Path, library: &Path) -> PathBuf {
    fs::create_dir_all(parent).unwrap();
    let text = fs::read_to_string(manifest_source).unwrap();
    fs::write(parent.join("plugin.clevis"), &text).unwrap();
    let target_name = text
        .lines()
        .find_map(|line| line.strip_prefix("artifact "))
        .map(str::trim)
        .map(str::to_string)
        .unwrap_or_else(|| library.file_name().unwrap().to_string_lossy().into_owned());
    fs::copy(library, parent.join(target_name)).unwrap();
    parent.to_path_buf()
}

fn write_simple_package(parent: &Path, id: &str, version: &str, artifact: &[u8]) -> PathBuf {
    fs::create_dir_all(parent).unwrap();
    let manifest = format!(
        "plugin {id} {version}\ndescription extra repo package\nmount /demo/{id}\nstate 1\nconcurrency 1\nbackend native\nbuild cargo\nartifact lib{id}.so\n\nprovide /demo/{id} 1 {{\n  description extra\n  rpc ping(bytes) -> bytes\n}}\n"
    );
    fs::write(parent.join("plugin.clevis"), manifest).unwrap();
    fs::write(parent.join(format!("lib{id}.so")), artifact).unwrap();
    parent.to_path_buf()
}
