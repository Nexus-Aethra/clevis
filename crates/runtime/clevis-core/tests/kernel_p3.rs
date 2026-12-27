use clevis_core::kernel::context::CallOrigin;
use clevis_core::{
    CoreError, KernelHarness, KernelOptions, VKernelClient, VKernelHandle, VKernelSpec,
};
use clevis_kernel_api::{ColumnSpec, KernelDataOp, KernelDataRequest, VKernelId};
use clevis_repo::profile;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);
static FIXTURE_SO: OnceLock<PathBuf> = OnceLock::new();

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
        "clevis-kernel-p3-{name}-{}-{}-{nanos}",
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

fn column(name: &str, ty: &str) -> ColumnSpec {
    ColumnSpec {
        name: name.into(),
        logical_type: ty.into(),
        nullable: false,
        indexed: true,
    }
}

fn fixture_so() -> PathBuf {
    FIXTURE_SO
        .get_or_init(|| {
            let exe = std::env::current_exe().unwrap();
            let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(3)
                .expect("workspace root")
                .to_path_buf();
            let target_dir = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| workspace_root.join("target"));
            let release = exe
                .components()
                .any(|component| component.as_os_str() == "release");
            let profile_dir = target_dir.join(if release { "release" } else { "debug" });
            let candidate = profile_dir.join("libclevis_plugin_vkernel_fixture.so");
            if candidate.is_file() {
                return candidate;
            }
            let mut command =
                Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
            command
                .current_dir(&workspace_root)
                .arg("build")
                .arg("-p")
                .arg("clevis-plugin-vkernel-fixture")
                .arg("--target-dir")
                .arg(&target_dir);
            if release {
                command.arg("--release");
            }
            let status = command.status().expect("build legacy v9 fixture");
            assert!(status.success(), "building v-kernel fixture failed");
            assert!(
                candidate.is_file(),
                "fixture .so not found at {}",
                candidate.display()
            );
            candidate
        })
        .clone()
}

fn fixture_plugin_dir(temp: &TempTree) -> PathBuf {
    let plugins = temp.0.join("plugin-source");
    let dir = plugins.join("vkernel-fixture");
    fs::create_dir_all(&dir).unwrap();
    let manifest_source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../clevis-plugin-vkernel-fixture/plugin.clevis");
    fs::copy(&manifest_source, dir.join("plugin.clevis")).unwrap();
    fs::copy(
        fixture_so(),
        dir.join("libclevis_plugin_vkernel_fixture.so"),
    )
    .unwrap();
    plugins
}

fn walk<F: FnMut(&Path, &fs::Metadata)>(root: &Path, visit: &mut F) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).unwrap();
        visit(&path, &meta);
        if meta.is_dir() {
            walk(&path, visit);
        }
    }
}

fn only_config_file(config_root: &Path) {
    let mut names: Vec<String> = fs::read_dir(config_root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec!["clevis.conf".to_string()],
        "config root entries"
    );
}

fn dirs_named_vk_or_dot_clevis(data_dir: &Path) {
    let mut bad = Vec::new();
    walk(data_dir, &mut |path, meta| {
        if meta.is_dir() {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if matches!(name.as_str(), "alpha" | "beta" | "gamma" | ".clevis") {
                bad.push(path.to_path_buf());
            }
        }
    });
    assert!(bad.is_empty(), "unexpected v-kernel/.clevis dirs: {bad:?}");
}

fn read_store_file(data_dir: &Path, store_uid: &str) -> Vec<u8> {
    // Durable rows live in the crash-safe WAL between snapshot checkpoints.
    let dir = data_dir.join("stores").join(store_uid).join("db");
    let mut bytes = fs::read(dir.join("store.db")).unwrap();
    if let Ok(wal) = fs::read(dir.join("store.wal")) {
        bytes.extend_from_slice(&wal);
    }
    bytes
}

fn metadata_text(h: &KernelHarness, id: &VKernelId) -> String {
    let mut text = String::new();
    let mut paths = h.meta_json_paths(id);
    paths.push(h.profile().mapping_file());
    for path in paths {
        text.push_str(&fs::read_to_string(&path).unwrap());
        text.push('\n');
    }
    text.push_str(&fs::read_to_string(h.config_root().join("clevis.conf")).unwrap());
    text
}

#[test]
fn kernel_harness_profile_boundary_and_lock() {
    let temp = temp_tree("profile");
    let config_root = temp.0.join("config-root");
    let data_dir = temp.0.join("user-data");
    let h = KernelHarness::init_profile(&config_root, &data_dir).unwrap();
    only_config_file(&config_root);
    assert!(data_dir.join("kernel/format.json").is_file());
    assert!(data_dir.join("kernel/kernel.json").is_file());
    assert!(data_dir.join("kernel/meta/mapping.json").is_file());
    assert!(h.list_vkernels().unwrap().is_empty());
    assert_eq!(h.current_vkernel(), "default");
    let error = KernelHarness::open_profile(&config_root).unwrap_err();
    assert_eq!(error.kernel_code(), Some("KERNEL_BUSY"));
    let _ = KernelOptions::new();
    drop(h);
    let reopened = KernelHarness::open_profile(&config_root).unwrap();
    assert_eq!(reopened.data_dir(), data_dir);
    only_config_file(&config_root);

    let bad_config = temp.0.join("bad-config");
    fs::create_dir_all(&bad_config).unwrap();
    let error = profile::open_profile(Some(&bad_config), None).unwrap_err();
    assert_eq!(error.code(), "DATA_DIR_REQUIRED");
    let error =
        profile::init_profile(Some(&bad_config), None, &bad_config.join("nested")).unwrap_err();
    assert_eq!(error.code(), "DATA_DIR_INSIDE_CONFIG_ROOT");
    let other_root = temp.0.join("other-root");
    fs::create_dir_all(&other_root).unwrap();
    fs::write(other_root.join("clevis.conf"), "data_dir relative/path\n").unwrap();
    let error = profile::open_profile(Some(&other_root), None).unwrap_err();
    assert_eq!(error.code(), "DATA_DIR_NOT_ABSOLUTE");
}

#[test]
fn data_isolation_mapping_persistence_and_lifecycle() {
    let temp = temp_tree("isolation");
    let config_root = temp.0.join("config-root");
    let data_dir = temp.0.join("user-data");
    let h = KernelHarness::init_profile(&config_root, &data_dir).unwrap();
    let alpha = h
        .create_vkernel(
            VKernelSpec::new("alpha")
                .display_name("Alpha")
                .kernel_services(["nexusdb", "storage-data"]),
        )
        .unwrap();
    let beta = h
        .create_vkernel(
            VKernelSpec::new("beta")
                .display_name("Beta")
                .kernel_services(["nexusdb", "storage-data"]),
        )
        .unwrap();
    assert_eq!(alpha.as_str(), "alpha");
    assert_eq!(beta.as_str(), "beta");
    let error = h.create_vkernel(VKernelSpec::new("alpha")).unwrap_err();
    assert_eq!(error.kernel_code(), Some("VKERNEL_EXISTS"));
    let ca = h.client(&alpha).unwrap();
    let cb = h.client(&beta).unwrap();
    let cols = vec![column("id", "bytes"), column("value", "bytes")];
    ca.declare_table("default", "items", 1, cols.clone())
        .unwrap();
    cb.declare_table("default", "items", 1, cols).unwrap();
    let ba = h.inspect_binding(&alpha, "default", "items").unwrap();
    let bb = h.inspect_binding(&beta, "default", "items").unwrap();
    assert_ne!(ba.store_uid, bb.store_uid);
    assert_ne!(ba.physical_table, bb.physical_table);
    assert_eq!(
        ba.store_uid,
        h.inspect_binding(&alpha, "kernel", "_config")
            .unwrap()
            .store_uid
    );
    assert!(data_dir
        .join("stores")
        .join(&ba.store_uid)
        .join("db/store.db")
        .is_file());

    ca.data_path_put("/demo/storage-demo", "k", b"alpha-path")
        .unwrap();
    cb.data_path_put("/demo/storage-demo", "k", b"beta-path")
        .unwrap();
    let meta_before = h.meta_json_hashes(&alpha).unwrap();
    let mapping_before = fs::read(h.profile().mapping_file()).unwrap();
    let config_before = fs::read_to_string(config_root.join("clevis.conf")).unwrap();

    ca.data_table_put("default", "items", b"same-key", b"alpha-row")
        .unwrap();
    cb.data_table_put("default", "items", b"same-key", b"beta-row")
        .unwrap();
    assert_eq!(
        ca.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"alpha-row".to_vec())
    );
    assert_eq!(
        cb.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"beta-row".to_vec())
    );
    ca.data_state_set("plugin-a", b"kv", b"alpha-state")
        .unwrap();
    cb.data_state_set("plugin-a", b"kv", b"beta-state").unwrap();
    assert_eq!(
        ca.data_state_get("plugin-a", b"kv").unwrap(),
        Some(b"alpha-state".to_vec())
    );
    assert_eq!(
        cb.data_state_get("plugin-a", b"kv").unwrap(),
        Some(b"beta-state".to_vec())
    );
    assert_eq!(ca.data_state_get("plugin-a", b"missing").unwrap(), None);
    ca.config_set("ui-demo", b"alpha-config-value").unwrap();
    cb.config_set("ui-demo", b"beta-config-value").unwrap();
    assert_eq!(
        ca.config_get("ui-demo").unwrap(),
        Some(b"alpha-config-value".to_vec())
    );
    assert_eq!(
        cb.config_get("ui-demo").unwrap(),
        Some(b"beta-config-value".to_vec())
    );
    assert_eq!(
        ca.data_path_get("/demo/storage-demo", "k").unwrap(),
        Some(b"alpha-path".to_vec())
    );
    assert_eq!(
        cb.data_path_get("/demo/storage-demo", "k").unwrap(),
        Some(b"beta-path".to_vec())
    );
    assert_eq!(
        ca.data_path_list("/demo/storage-demo", "k").unwrap(),
        vec!["k".to_string()]
    );

    assert_eq!(meta_before, h.meta_json_hashes(&alpha).unwrap());
    assert_eq!(
        mapping_before,
        fs::read(h.profile().mapping_file()).unwrap()
    );
    assert_eq!(
        config_before,
        fs::read_to_string(config_root.join("clevis.conf")).unwrap()
    );
    let meta_text = metadata_text(&h, &alpha);
    for marker in [
        "alpha-row",
        "beta-row",
        "alpha-state",
        "beta-state",
        "alpha-config-value",
        "beta-config-value",
        "alpha-path",
        "beta-path",
    ] {
        assert!(!meta_text.contains(marker), "metadata leaked {marker}");
    }
    let alpha_store = read_store_file(&data_dir, &ba.store_uid);
    let beta_store = read_store_file(&data_dir, &bb.store_uid);
    for marker in [
        b"alpha-row".as_slice(),
        b"alpha-state",
        b"alpha-config-value",
    ] {
        assert!(
            alpha_store.windows(marker.len()).any(|w| w == marker),
            "alpha store missing marker"
        );
    }
    for marker in [b"beta-row".as_slice(), b"beta-state", b"beta-config-value"] {
        assert!(
            beta_store.windows(marker.len()).any(|w| w == marker),
            "beta store missing marker"
        );
    }
    assert!(!alpha_store
        .windows(b"beta-row".len())
        .any(|w| w == b"beta-row"));
    let mapping_value: Value =
        serde_json::from_slice(&fs::read(h.profile().mapping_file()).unwrap()).unwrap();
    let paths = mapping_value["path_namespaces"].as_array().unwrap();
    assert_eq!(paths.len(), 2);
    assert_ne!(paths[0]["physical_table"], paths[1]["physical_table"]);
    assert_ne!(paths[0]["store_uid"], paths[1]["store_uid"]);
    // Convenience table_put without prior schema declare auto-declares a mapping.
    ca.data_table_put("default", "auto_items", b"auto-key", b"auto-value")
        .unwrap();
    assert_eq!(
        ca.data_table_get("default", "auto_items", b"auto-key")
            .unwrap(),
        Some(b"auto-value".to_vec())
    );
    let auto_binding = h.inspect_binding(&alpha, "default", "auto_items").unwrap();
    assert_eq!(auto_binding.store_uid, ba.store_uid);
    assert_ne!(auto_binding.physical_table, ba.physical_table);
    let auto_meta = metadata_text(&h, &alpha);
    assert!(!auto_meta.contains("auto-value"));
    dirs_named_vk_or_dot_clevis(&data_dir);
    only_config_file(&config_root);

    ca.start().unwrap();
    cb.start().unwrap();
    ca.stop().unwrap();
    assert_eq!(
        cb.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"beta-row".to_vec())
    );
    ca.start().unwrap();
    assert_eq!(
        ca.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"alpha-row".to_vec())
    );
    ca.stop().unwrap();
    cb.stop().unwrap();

    drop(ca);
    drop(cb);
    drop(h);
    let h = KernelHarness::open_profile(&config_root).unwrap();
    let ca = h.client(&alpha).unwrap();
    let cb = h.client(&beta).unwrap();
    assert_eq!(
        h.inspect_binding(&alpha, "default", "items").unwrap(),
        ba.clone()
    );
    assert_eq!(
        ca.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"alpha-row".to_vec())
    );
    assert_eq!(
        cb.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"beta-row".to_vec())
    );
    assert_eq!(
        ca.config_get("ui-demo").unwrap(),
        Some(b"alpha-config-value".to_vec())
    );

    h.set_vkernel_enabled(&alpha, false).unwrap();
    assert_eq!(
        ca.start().unwrap_err().kernel_code(),
        Some("VKERNEL_DISABLED")
    );
    h.set_vkernel_enabled(&alpha, true).unwrap();
    ca.start().unwrap();
    ca.stop().unwrap();
    let gamma = h
        .create_vkernel(VKernelSpec::new("gamma").kernel_services(["nexusdb"]))
        .unwrap();
    h.switch_current(&beta).unwrap();
    assert_eq!(h.current_vkernel(), "beta");
    let infos = h.list_vkernels().unwrap();
    assert!(infos.iter().any(|info| info.id == "beta" && info.current));
    let error = h.delete_vkernel(&beta, false).unwrap_err();
    assert_eq!(error.kernel_code(), Some("VKERNEL_CURRENT_REQUIRES_SWITCH"));
    h.delete_vkernel(&alpha, false).unwrap();
    assert!(data_dir
        .join("stores")
        .join(&ba.store_uid)
        .join("db/store.db")
        .is_file());
    h.switch_current(&gamma).unwrap();
    h.delete_vkernel(&beta, true).unwrap();
    assert!(!data_dir.join("stores").join(&bb.store_uid).exists());
    assert!(data_dir
        .join("stores")
        .join(&ba.store_uid)
        .join("db/store.db")
        .is_file());
    assert!(!h.profile().vkernel_file("alpha").exists());
    assert!(!h.profile().vkernel_file("beta").exists());
    let remaining: Vec<String> = h
        .list_vkernels()
        .unwrap()
        .into_iter()
        .map(|info| info.id)
        .collect();
    assert_eq!(remaining, vec!["gamma".to_string()]);
}

#[test]
fn forged_identity_strict_rejection_legacy_tolerance_and_audit() {
    let temp = temp_tree("forged");
    let config_root = temp.0.join("config-root");
    let data_dir = temp.0.join("user-data");
    let h = KernelHarness::init_profile(&config_root, &data_dir).unwrap();
    let alpha = h
        .create_vkernel(VKernelSpec::new("alpha").kernel_services(["nexusdb", "storage-data"]))
        .unwrap();
    let beta = h
        .create_vkernel(VKernelSpec::new("beta").kernel_services(["nexusdb", "storage-data"]))
        .unwrap();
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

    let valid = KernelDataRequest::new(
        7,
        KernelDataOp::TableGet {
            namespace: None,
            table: "items".into(),
            key: b"same-key".to_vec(),
        },
    );
    let mut forged: Value = serde_json::to_value(&valid).unwrap();
    forged["vkernel_id"] = serde_json::json!("beta");
    forged["store_uid"] = serde_json::json!("store-00000001");
    let seq_before = h
        .audit_entries()
        .unwrap()
        .last()
        .map(|e| e.seq)
        .unwrap_or(0);
    let response = ca.data_call_json(&forged.to_string()).unwrap();
    assert!(!response.ok);
    assert_eq!(
        response.error.as_ref().unwrap().code.as_str(),
        "DATA_VALIDATION"
    );
    assert_eq!(
        ca.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"alpha-row".to_vec())
    );
    assert_eq!(
        cb.data_table_get("default", "items", b"same-key").unwrap(),
        Some(b"beta-row".to_vec())
    );
    let audit = h.audit_entries().unwrap();
    let validation = audit
        .iter()
        .filter(|entry| entry.seq > seq_before)
        .find(|entry| entry.outcome == "DATA_VALIDATION")
        .expect("validation audit");
    assert_eq!(validation.vkernel, "alpha");
    assert_eq!(validation.op, "data.json_validate");

    let response = ca
        .data_call_json(&serde_json::to_string(&valid).unwrap())
        .unwrap();
    assert!(response.ok);
    assert_eq!(response.payload.as_deref(), Some(b"alpha-row".as_slice()));

    let seq_before = h
        .audit_entries()
        .unwrap()
        .last()
        .map(|e| e.seq)
        .unwrap_or(0);
    ca.data_table_put_with_extra_fields(
        "default",
        "items",
        b"forged-key",
        b"alpha-forged",
        r#"{"vkernel_id":"beta","store_uid":"store-deadbeef","physical_table":"t_forged","physical_path":"/tmp/x"}"#,
    )
    .unwrap();
    assert_eq!(
        ca.data_table_get("default", "items", b"forged-key")
            .unwrap(),
        Some(b"alpha-forged".to_vec())
    );
    assert_eq!(
        cb.data_table_get("default", "items", b"forged-key")
            .unwrap(),
        None
    );
    let audit = h.audit_entries().unwrap();
    let entries: Vec<_> = audit
        .iter()
        .filter(|entry| entry.seq > seq_before)
        .collect();
    assert!(entries.iter().any(|entry| entry.vkernel == "alpha"
        && entry.op == "table.put"
        && entry.outcome == "ok"
        && entry.detail.contains("ignored_extra_fields")));
    assert!(!entries
        .iter()
        .any(|entry| entry.vkernel == "beta" && entry.op == "table.put"));

    ca.legacy_state_set_with_extra_fields(
        "plugin-a",
        b"forged-state",
        b"alpha-forged-state",
        r#"{"vkernel_id":"beta","store_uid":"store-deadbeef"}"#,
    )
    .unwrap();
    assert_eq!(
        ca.data_state_get("plugin-a", b"forged-state").unwrap(),
        Some(b"alpha-forged-state".to_vec())
    );
    assert_eq!(
        cb.data_state_get("plugin-a", b"forged-state").unwrap(),
        None
    );

    let forged_handle = VKernelHandle {
        vkernel_id: beta.clone(),
        token: ca.handle().token.clone(),
    };
    assert_eq!(
        h.kernel()
            .validate_handle(&forged_handle)
            .unwrap_err()
            .kernel_code(),
        Some("VKERNEL_HANDLE_INVALID")
    );
    let request = clevis_rpc::RpcRequest {
        version: clevis_rpc::RPC_VERSION,
        id: 1,
        service: "/demo/vkernel".into(),
        method: "ping".into(),
        payload: b"x".to_vec(),
    };
    let error = h
        .kernel()
        .invoke_with_handle(&forged_handle, "cli", request)
        .unwrap_err();
    assert_eq!(error.kernel_code(), Some("VKERNEL_HANDLE_INVALID"));
    let error = h
        .kernel()
        .data_call_with_handle(&forged_handle, "cli", valid.clone())
        .unwrap_err();
    assert_eq!(error.kernel_code(), Some("VKERNEL_HANDLE_INVALID"));
    h.kernel().validate_handle(ca.handle()).unwrap();
    h.kernel().validate_handle(cb.handle()).unwrap();

    let error = ca
        .kernel_service_call("nexusdb", "kv-get", b"x")
        .unwrap_err();
    assert_eq!(error.kernel_code(), Some("KERNEL_SERVICE_UNAVAILABLE"));
    assert!(error.to_string().contains("unavailable"));
    let gamma = h
        .create_vkernel(VKernelSpec::new("gamma").kernel_services(Vec::<String>::new()))
        .unwrap();
    let cg = h.client(&gamma).unwrap();
    let error = cg
        .kernel_service_call("nexusdb", "kv-get", b"x")
        .unwrap_err();
    assert!(
        matches!(error, CoreError::PermissionDenied { .. }),
        "got {error:?}"
    );
}

#[test]
fn schema_validation_and_errors() {
    let temp = temp_tree("schema");
    let config_root = temp.0.join("config-root");
    let data_dir = temp.0.join("user-data");
    let h = KernelHarness::init_profile(&config_root, &data_dir).unwrap();
    let alpha = h
        .create_vkernel(VKernelSpec::new("alpha").kernel_services(["nexusdb"]))
        .unwrap();
    let ca = h.client(&alpha).unwrap();
    let error = ca.data_table_get("default", "items", b"k").unwrap_err();
    assert_eq!(error.kernel_code(), Some("DATA_TABLE_NOT_MAPPED"));
    let unmapped = ca
        .data_call(KernelDataRequest::new(
            99,
            KernelDataOp::TablePut {
                namespace: None,
                table: "items".into(),
                key: b"k".to_vec(),
                schema_version: 1,
                value: b"v".to_vec(),
            },
        ))
        .unwrap();
    assert!(!unmapped.ok);
    assert_eq!(
        unmapped.error.unwrap().code.as_str(),
        "DATA_TABLE_NOT_MAPPED"
    );
    let cols = vec![column("id", "bytes")];
    ca.declare_table("default", "items", 1, cols.clone())
        .unwrap();
    ca.declare_table("default", "items", 1, cols.clone())
        .unwrap();
    let error = ca
        .declare_table("default", "items", 2, cols.clone())
        .unwrap_err();
    assert_eq!(error.kernel_code(), Some("DATA_SCHEMA_MISMATCH"));
    let error = ca
        .data_table_put_with_schema("default", "items", b"k", 2, b"v")
        .unwrap_err();
    assert_eq!(error.kernel_code(), Some("DATA_SCHEMA_MISMATCH"));
    ca.data_table_put("default", "items", b"k", b"v1").unwrap();
    let request = KernelDataRequest::new(
        1,
        KernelDataOp::SchemaMigrate {
            namespace: None,
            table: "items".into(),
            from_version: 1,
            to_version: 2,
        },
    );
    let response = ca.data_call(request).unwrap();
    assert!(response.ok, "{response:?}");
    assert_eq!(
        h.inspect_binding(&alpha, "default", "items")
            .unwrap()
            .schema_version,
        2
    );
    ca.data_table_put_with_schema("default", "items", b"k2", 2, b"v2")
        .unwrap();
    assert_eq!(
        ca.data_table_get("default", "items", b"k").unwrap(),
        Some(b"v1".to_vec())
    );
    for (from, to) in [(2, 1), (1, 3)] {
        let response = ca
            .data_call(KernelDataRequest::new(
                2,
                KernelDataOp::SchemaMigrate {
                    namespace: None,
                    table: "items".into(),
                    from_version: from,
                    to_version: to,
                },
            ))
            .unwrap();
        assert!(!response.ok);
        assert_eq!(
            response.error.unwrap().code.as_str(),
            "DATA_SCHEMA_MISMATCH"
        );
    }
    let response = ca
        .declare_table("kernel", "secret", 1, Vec::new())
        .unwrap_err();
    assert_eq!(response.kernel_code(), Some("DATA_VALIDATION"));
    let response = ca
        .data_call(KernelDataRequest::new(
            3,
            KernelDataOp::SchemaDeclare {
                namespace: None,
                table: "_config".into(),
                schema_version: 1,
                columns: Vec::new(),
            },
        ))
        .unwrap();
    assert!(!response.ok);
    assert_eq!(response.error.unwrap().code.as_str(), "DATA_VALIDATION");
    let tx_id = ca.tx_begin().unwrap();
    ca.data_table_put_with_schema("default", "items", b"tx-key", 2, b"tx-value")
        .unwrap();
    assert_eq!(
        ca.data_table_get("default", "items", b"tx-key").unwrap(),
        Some(b"tx-value".to_vec())
    );
    ca.tx_abort(tx_id).unwrap();
    assert_eq!(
        ca.data_table_get("default", "items", b"tx-key").unwrap(),
        None
    );
    assert!(ca.data_table_delete("default", "items", b"k2").unwrap());
    assert!(!ca.data_table_delete("default", "items", b"k2").unwrap());
    assert_eq!(
        ca.data_table_list("default", "items", b"", 0).unwrap(),
        vec![b"k".to_vec()]
    );
    let beta = h
        .create_vkernel(VKernelSpec::new("beta").kernel_services(["nexusdb"]))
        .unwrap();
    let cb = h.client(&beta).unwrap();
    let response = ca
        .data_call(KernelDataRequest::new(
            5,
            KernelDataOp::BlobPut {
                key: "logo".into(),
                bytes: b"alpha-blob".to_vec(),
            },
        ))
        .unwrap();
    assert!(response.ok);
    let response = ca
        .data_call(KernelDataRequest::new(
            6,
            KernelDataOp::BlobGet { key: "logo".into() },
        ))
        .unwrap();
    assert!(response.ok);
    assert_eq!(response.payload.as_deref(), Some(b"alpha-blob".as_slice()));
    let response = cb
        .data_call(KernelDataRequest::new(
            7,
            KernelDataOp::BlobGet { key: "logo".into() },
        ))
        .unwrap();
    assert!(!response.ok);
    assert_eq!(response.error.unwrap().code.as_str(), "DATA_NOT_FOUND");
    let _ = CallOrigin::HostApi;
    let _ = vk("xy");
}

#[test]
fn vkernel_fixture_plugin_state_config_rpc_mount_and_permissions() {
    let temp = temp_tree("legacy-plugin");
    let config_root = temp.0.join("config-root");
    let data_dir = temp.0.join("user-data");
    let plugin_dir = fixture_plugin_dir(&temp);
    let h =
        KernelHarness::init_profile_with_plugin_dir(&config_root, &data_dir, &plugin_dir).unwrap();
    let alpha = h
        .create_vkernel(
            VKernelSpec::new("alpha")
                .kernel_services(["nexusdb", "storage-data"])
                .plugins(["vkernel-fixture"]),
        )
        .unwrap();
    let beta = h
        .create_vkernel(
            VKernelSpec::new("beta")
                .kernel_services(["nexusdb", "storage-data"])
                .plugins(["vkernel-fixture"]),
        )
        .unwrap();
    let ca = h.client(&alpha).unwrap();
    let cb = h.client(&beta).unwrap();
    let cols = vec![column("id", "bytes")];
    ca.declare_table("default", "items", 1, cols.clone())
        .unwrap();
    cb.declare_table("default", "items", 1, cols).unwrap();

    let meta_before = h.meta_json_hashes(&alpha).unwrap();
    let meta_before_beta = h.meta_json_hashes(&beta).unwrap();
    // Unique sentinel key: it must never be a substring of the plugin id,
    // mount or staging path (the v-kernel fixture id is `vkernel-fixture`),
    // otherwise the metadata leak check below would false-positive on the
    // legitimate identity recorded in metadata.
    let config_value = br#"{"cfg_sentinel":true}"#;
    ca.config_set("vkernel-fixture", config_value).unwrap();
    assert_eq!(meta_before, h.meta_json_hashes(&alpha).unwrap());
    let store_uid = h
        .inspect_binding(&alpha, "kernel", "_config")
        .unwrap()
        .store_uid;
    let store = read_store_file(&data_dir, &store_uid);
    assert!(store
        .windows(br#""cfg_sentinel":true"#.len())
        .any(|w| w == br#""cfg_sentinel":true"#));

    ca.start().unwrap();
    cb.start().unwrap();
    assert_eq!(meta_before, h.meta_json_hashes(&alpha).unwrap());
    assert!(ca.status().unwrap().running);
    assert!(cb.status().unwrap().running);
    assert_eq!(
        ca.invoke("/demo/vkernel", "ping", b"hi").unwrap(),
        b"vkernel-fixture pong: hi"
    );
    assert_eq!(
        cb.invoke("/demo/vkernel", "ping", b"yo").unwrap(),
        b"vkernel-fixture pong: yo"
    );
    assert_eq!(ca.invoke("/demo/vkernel", "whoami", b"").unwrap(), b"alpha");
    assert_eq!(cb.invoke("/demo/vkernel", "whoami", b"").unwrap(), b"beta");
    assert_eq!(
        ca.invoke("/demo/vkernel", "boot_config", b"").unwrap(),
        config_value.to_vec()
    );
    assert_eq!(
        cb.invoke("/demo/vkernel", "boot_config", b"").unwrap(),
        b"{}"
    );

    assert_eq!(
        ca.invoke("/demo/vkernel", "remember", b"alpha-remember")
            .unwrap(),
        b"ok"
    );
    assert_eq!(
        cb.invoke("/demo/vkernel", "remember", b"beta-remember")
            .unwrap(),
        b"ok"
    );
    assert_eq!(
        ca.invoke("/demo/vkernel", "recall", b"").unwrap(),
        b"alpha-remember"
    );
    assert_eq!(
        cb.invoke("/demo/vkernel", "recall", b"").unwrap(),
        b"beta-remember"
    );
    assert_eq!(meta_before, h.meta_json_hashes(&alpha).unwrap());
    assert_eq!(meta_before_beta, h.meta_json_hashes(&beta).unwrap());

    assert_eq!(
        ca.invoke("/demo/vkernel", "data_put", b"plugin-alpha-row")
            .unwrap(),
        b"ok"
    );
    assert_eq!(
        cb.invoke("/demo/vkernel", "data_put", b"plugin-beta-row")
            .unwrap(),
        b"ok"
    );
    assert_eq!(
        ca.data_table_get("default", "items", b"plugin-key")
            .unwrap(),
        Some(b"plugin-alpha-row".to_vec())
    );
    assert_eq!(
        cb.data_table_get("default", "items", b"plugin-key")
            .unwrap(),
        Some(b"plugin-beta-row".to_vec())
    );
    assert_eq!(
        ca.invoke("/demo/vkernel", "data_get", b"").unwrap(),
        b"plugin-alpha-row"
    );
    assert_eq!(
        cb.invoke("/demo/vkernel", "data_get", b"").unwrap(),
        b"plugin-beta-row"
    );

    assert_eq!(
        ca.invoke(
            "/demo/vkernel",
            "data_path_put",
            b"/demo/vkernel/inside|k|alpha-path-value"
        )
        .unwrap(),
        b"ok"
    );
    let error = ca
        .invoke("/demo/vkernel", "data_path_put", b"/outside/path|k|v")
        .unwrap_err();
    assert_eq!(error.kernel_code(), Some("DATA_ACCESS_DENIED"));
    assert_eq!(
        ca.data_path_get("/demo/vkernel/inside", "k").unwrap(),
        Some(b"alpha-path-value".to_vec())
    );
    assert_eq!(cb.data_path_get("/demo/vkernel/inside", "k").unwrap(), None);
    let meta_after_path = h.meta_json_hashes(&alpha).unwrap();
    assert_eq!(
        h.library_cache().open_count(),
        1,
        "shared LibraryCache opens once across v-kernels"
    );
    assert_eq!(h.library_cache().live_entries(), 1);

    let error = ca
        .invoke("/demo/vkernel", "kernel_service_call", b"x")
        .unwrap_err();
    assert_eq!(error.kernel_code(), Some("UNAVAILABLE"));

    assert_eq!(
        ca.invoke("/demo/vkernel", "caller_id", b"").unwrap(),
        b"cli"
    );
    assert_eq!(
        ca.invoke("/demo/vkernel", "caller_mount", b"").unwrap(),
        b""
    );
    let error = cb
        .invoke_as("other", "/demo/vkernel", "ping", b"denied")
        .unwrap_err();
    assert!(
        matches!(error, CoreError::PermissionDenied { .. }),
        "{error:?}"
    );
    ca.grant("other", "/demo/vkernel").unwrap();
    assert_eq!(
        ca.invoke_as("other", "/demo/vkernel", "ping", b"allowed")
            .unwrap(),
        b"vkernel-fixture pong: allowed"
    );
    let error = cb
        .invoke_as("other", "/demo/vkernel", "ping", b"denied")
        .unwrap_err();
    assert!(
        matches!(error, CoreError::PermissionDenied { .. }),
        "{error:?}"
    );
    ca.revoke("other", "/demo/vkernel").unwrap();
    let error = ca
        .invoke_as("other", "/demo/vkernel", "ping", b"denied")
        .unwrap_err();
    assert!(
        matches!(error, CoreError::PermissionDenied { .. }),
        "{error:?}"
    );
    ca.grant("vkernel-fixture", "/demo/vkernel").unwrap();
    assert_eq!(
        ca.invoke_as("vkernel-fixture", "/demo/vkernel", "caller_mount", b"")
            .unwrap(),
        b"/demo/vkernel"
    );
    let error = cb
        .invoke_as("vkernel-fixture", "/demo/vkernel", "caller_mount", b"")
        .unwrap_err();
    assert!(
        matches!(error, CoreError::PermissionDenied { .. }),
        "{error:?}"
    );

    ca.stop().unwrap();
    assert_eq!(
        h.library_cache().open_count(),
        1,
        "restart reuses shared library entry"
    );
    assert_eq!(h.library_cache().live_entries(), 1);
    assert_eq!(
        cb.invoke("/demo/vkernel", "recall", b"").unwrap(),
        b"beta-remember"
    );
    ca.config_set("vkernel-fixture", br#"{"cfg_sentinel":false}"#)
        .unwrap();
    ca.start().unwrap();
    assert_eq!(h.library_cache().open_count(), 1);
    assert_eq!(h.library_cache().live_entries(), 1);
    assert_eq!(
        ca.invoke("/demo/vkernel", "boot_config", b"").unwrap(),
        br#"{"cfg_sentinel":false}"#.to_vec()
    );
    assert_eq!(
        ca.invoke("/demo/vkernel", "recall", b"").unwrap(),
        b"alpha-remember"
    );
    assert_eq!(meta_after_path, h.meta_json_hashes(&alpha).unwrap());

    dirs_named_vk_or_dot_clevis(&data_dir);
    only_config_file(&config_root);
    let meta_text = metadata_text(&h, &alpha) + &metadata_text(&h, &beta);
    for marker in [
        "alpha-remember",
        "beta-remember",
        "alpha-path-value",
        "cfg_sentinel",
        "plugin-alpha-row",
        "plugin-beta-row",
    ] {
        assert!(!meta_text.contains(marker), "metadata leaked {marker}");
    }
    let state_store = read_store_file(
        &data_dir,
        &h.inspect_binding(&alpha, "kernel", "_state")
            .unwrap()
            .store_uid,
    );
    for marker in [b"alpha-remember".as_slice(), b"alpha-path-value"] {
        assert!(state_store.windows(marker.len()).any(|w| w == marker));
    }
    let audit = h.audit_entries().unwrap();
    assert!(audit.iter().any(|entry| entry.vkernel == "alpha"
        && entry.op == "state.set"
        && entry.actor == "vkernel-fixture"));
    assert!(audit
        .iter()
        .any(|entry| entry.vkernel == "alpha" && entry.op == "table.put" && entry.outcome == "ok"));
    assert!(audit.iter().any(|entry| entry.vkernel == "beta"
        && entry.op == "state.set"
        && entry.actor == "vkernel-fixture"));
    let _ = VKernelClient::clone(&ca);
    let _ = BTreeMap::<String, String>::new();
}

#[test]
fn control_api_shares_kernel_runtime_logic() {
    let temp = temp_tree("control");
    let config_root = temp.0.join("config-root");
    let data_dir = temp.0.join("user-data");
    let h = KernelHarness::init_profile(&config_root, &data_dir).unwrap();
    let kernel = h.kernel().clone();
    let create = clevis_core::kernel::control::handle_control(
        &kernel,
        None,
        "cli",
        "vkernel.create",
        br#"{"id":"alpha","kernel_services":["nexusdb"]}"#,
    )
    .unwrap();
    let value: Value = serde_json::from_slice(&create).unwrap();
    assert_eq!(value["ok"], true);
    assert_eq!(value["vkernel"], "alpha");
    let alpha = VKernelId::parse("alpha").unwrap();
    let _start = clevis_core::kernel::control::handle_control(
        &kernel,
        Some(&alpha),
        "cli",
        "vkernel.start",
        b"{}",
    )
    .unwrap();
    assert!(h.kernel().vkernel_info(&alpha).unwrap().running);
    let list =
        clevis_core::kernel::control::handle_control(&kernel, None, "cli", "instance.list", b"{}")
            .unwrap();
    let list_text = String::from_utf8(list).unwrap();
    assert!(list_text.contains("\"id\":\"alpha\""));
    assert!(!list_text.contains("store_uid"));
    assert!(!list_text.contains("data_dir"));
    let forged = br#"{"version":1,"request_id":1,"op":{"TableGet":{"namespace":null,"table":"items","key":[107]}},"vkernel_id":"beta"}"#;
    let response = clevis_core::kernel::control::handle_control(
        &kernel,
        Some(&alpha),
        "cli",
        "vkernel.data_call",
        forged,
    )
    .unwrap();
    let response: Value = serde_json::from_slice(&response).unwrap();
    assert_eq!(response["ok"], false);
    assert_eq!(response["error"]["code"], "DATA_VALIDATION");
    let audit = h.audit_entries().unwrap();
    assert!(audit
        .iter()
        .any(|entry| entry.vkernel == "alpha" && entry.outcome == "DATA_VALIDATION"));
    let error = clevis_core::kernel::control::handle_control(
        &kernel,
        Some(&alpha),
        "cli",
        "vkernel.start",
        b"{\"id\":\"missing\"}",
    )
    .unwrap_err();
    assert_eq!(error.kernel_code(), Some("VKERNEL_NOT_FOUND"));
}
