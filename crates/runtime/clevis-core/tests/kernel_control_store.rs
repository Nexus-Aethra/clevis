use clevis_core::test_harness::KernelHarness;
use clevis_core::VKernelSpec;
use clevis_kernel_api::ColumnSpec;
use clevis_repo::profile;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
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
        "clevis-control-store-{name}-{}-{}-{nanos}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    TempTree(path)
}

fn write_json(path: &std::path::Path, value: &Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

fn write_legacy_metadata(profile: &profile::Profile) {
    write_json(
        &profile.kernel_json_file(),
        &json!({
            "format_version": 1,
            "base_revision": 3,
            "kernel_services": [],
            "service_pins": {}
        }),
    );
    write_json(
        &profile.mapping_file(),
        &json!({
            "format_version": 1,
            "next_store_seq": 1,
            "next_table_seq": 0,
            "next_path_seq": 0,
            "next_blob_seq": 0,
            "stores": {
                "store-00000001": {
                    "engine": "nexusdb",
                    "state": "active",
                    "created_at_ms": 1
                }
            },
            "vkernel_store_bindings": {
                "alpha": { "store_uid": "store-00000001" }
            },
            "logical_table_bindings": [],
            "path_namespaces": [],
            "blob_bindings": []
        }),
    );
    write_json(
        &profile.vkernel_file("alpha"),
        &json!({
            "format_version": 1,
            "id": "alpha",
            "display_name": "Alpha Legacy",
            "enabled": true,
            "kernel_base_revision": 3,
            "kernel_services": [],
            "plugins": [],
            "pins": {},
            "store_binding": { "store_uid": "store-00000001" },
            "repo_revision": null
        }),
    );
    write_json(
        &profile.current_file(),
        &json!({ "format_version": 1, "vkernel": "alpha" }),
    );
    write_json(
        &profile.grants_file(),
        &json!({
            "format_version": 1,
            "vkernels": {
                "alpha": {
                    "grants": {
                        "cli": ["/demo/a", "/common/storage"]
                    }
                }
            }
        }),
    );
    let audit = [
        json!({
            "seq": 7,
            "ts_ms": 1000,
            "vkernel": "alpha",
            "actor": "cli",
            "op": "legacy.one",
            "object": "alpha",
            "outcome": "ok",
            "detail": ""
        }),
        json!({
            "seq": 8,
            "ts_ms": 2000,
            "vkernel": "alpha",
            "actor": "kernel",
            "op": "legacy.two",
            "object": "alpha",
            "outcome": "ok"
        }),
    ];
    let lines = audit
        .iter()
        .map(|entry| serde_json::to_string(entry).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    fs::create_dir_all(profile.audit_dir()).unwrap();
    fs::write(profile.audit_file(), format!("{lines}\n")).unwrap();
}

fn legacy_file_paths(profile: &profile::Profile) -> Vec<PathBuf> {
    vec![
        profile.kernel_json_file(),
        profile.mapping_file(),
        profile.current_file(),
        profile.grants_file(),
        profile.audit_file(),
        profile.vkernel_file("alpha"),
    ]
}

#[test]
fn legacy_json_control_metadata_migrates_into_control_store_and_is_authoritative() {
    let temp = temp_tree("legacy");
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let initial = profile::init_profile(Some(&config_root), None, &data_dir).unwrap();
    write_legacy_metadata(&initial);

    let h = KernelHarness::open_profile(&config_root).unwrap();
    // Legacy metadata was imported into the control store verbatim.
    assert_eq!(h.kernel_meta_json().unwrap()["base_revision"], 3);
    assert_eq!(
        h.mapping_json().unwrap()["stores"]["store-00000001"]["state"],
        "active"
    );
    let record = h.vkernel_record_json("alpha").unwrap();
    assert_eq!(record["display_name"], "Alpha Legacy");
    assert_eq!(record["store_binding"]["store_uid"], "store-00000001");
    assert_eq!(h.current_vkernel(), "alpha");
    let list = h.list_vkernels().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "alpha");
    let metadata = h.metadata_snapshot_text().unwrap();
    assert!(metadata.contains("/demo/a"), "{metadata}");
    assert!(metadata.contains("/common/storage"), "{metadata}");
    let audit = h.audit_entries().unwrap();
    let seqs: Vec<u64> = audit.iter().map(|entry| entry.seq).collect();
    assert!(seqs.contains(&7) && seqs.contains(&8), "{seqs:?}");

    // New control writes go to the control store, not back to legacy files.
    let legacy_current_before = fs::read(initial.current_file()).unwrap();
    let beta = h.create_vkernel(VKernelSpec::new("beta")).unwrap();
    h.switch_current(&beta).unwrap();
    assert_eq!(h.current_vkernel(), "beta");
    assert_eq!(
        fs::read(initial.current_file()).unwrap(),
        legacy_current_before,
        "legacy current.json must not be mutated after migration"
    );
    assert!(!initial.vkernel_file("beta").exists());
    let audit = h.audit_entries().unwrap();
    let max_seq = audit.iter().map(|entry| entry.seq).max().unwrap();
    assert!(
        max_seq > 8,
        "new audit entries must continue after legacy seq 8"
    );
    assert!(audit.iter().any(|entry| entry.op == "vkernel.create"));
    drop(h);

    // After deletion of all legacy files the control store remains authoritative.
    for path in legacy_file_paths(&initial) {
        if path.exists() {
            fs::remove_file(path).unwrap();
        }
    }
    let reopened = KernelHarness::open_profile(&config_root).unwrap();
    assert_eq!(reopened.current_vkernel(), "beta");
    let ids: Vec<String> = reopened
        .list_vkernels()
        .unwrap()
        .into_iter()
        .map(|info| info.id)
        .collect();
    assert!(ids.contains(&"alpha".to_string()) && ids.contains(&"beta".to_string()));
    assert_eq!(
        reopened.vkernel_record_json("alpha").unwrap()["display_name"],
        "Alpha Legacy"
    );
    assert!(reopened
        .metadata_snapshot_text()
        .unwrap()
        .contains("/demo/a"));
    assert!(reopened
        .audit_entries()
        .unwrap()
        .iter()
        .any(|entry| entry.seq == 7));
    let gamma = reopened.create_vkernel(VKernelSpec::new("gamma")).unwrap();
    assert_eq!(reopened.current_vkernel(), "beta");
    assert!(reopened.vkernel_record_json(gamma.as_str()).is_ok());
    for path in legacy_file_paths(&initial) {
        assert!(
            !path.exists(),
            "legacy file was recreated: {}",
            path.display()
        );
    }
}

#[test]
fn schema_declare_mapping_persists_in_control_store_across_reopen() {
    let temp = temp_tree("schema-declare");
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let h = KernelHarness::init_profile(&config_root, &data_dir).unwrap();
    let alpha = h.create_vkernel(VKernelSpec::new("alpha")).unwrap();
    let ca = h.client(&alpha).unwrap();
    ca.declare_table(
        "default",
        "items",
        1,
        vec![ColumnSpec {
            name: "id".into(),
            logical_type: "bytes".into(),
            nullable: false,
            indexed: true,
        }],
    )
    .unwrap();
    let before = h.inspect_binding(&alpha, "default", "items").unwrap();
    assert!(!h.profile().mapping_file().exists());
    drop(ca);
    drop(h);

    let reopened = KernelHarness::open_profile(&config_root).unwrap();
    let after = reopened
        .inspect_binding(&alpha, "default", "items")
        .unwrap();
    assert_eq!(before.store_uid, after.store_uid);
    assert_eq!(before.physical_table, after.physical_table);
    assert_eq!(after.logical_table, "items");
    assert!(!reopened.profile().mapping_file().exists());
}

#[test]
fn fresh_profile_writes_control_store_only() {
    let temp = temp_tree("fresh");
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let h = KernelHarness::init_profile(&config_root, &data_dir).unwrap();
    assert!(data_dir.join("stores/kernel-control/db/store.db").is_file());
    assert!(!h.profile().kernel_json_file().exists());
    assert!(!h.profile().mapping_file().exists());
    assert!(!h.profile().current_file().exists());
    assert!(!h.profile().grants_file().exists());
    assert!(!h.profile().audit_file().exists());
    let alpha = h.create_vkernel(VKernelSpec::new("alpha")).unwrap();
    h.switch_current(&alpha).unwrap();
    assert!(h.vkernel_record_json("alpha").is_ok());
    assert_eq!(h.current_vkernel(), "alpha");
    assert!(h
        .audit_entries()
        .unwrap()
        .iter()
        .any(|entry| entry.seq >= 1));
    assert!(!h.profile().kernel_json_file().exists());
    assert!(!h.profile().mapping_file().exists());
    assert!(!h.profile().vkernel_file("alpha").exists());
    assert!(!h.profile().current_file().exists());
    assert!(!h.profile().audit_file().exists());
}

#[test]
fn invalid_grant_plugin_ids_are_rejected_and_control_store_reopens() {
    let temp = temp_tree("grant-key");
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let h = KernelHarness::init_profile(&config_root, &data_dir).unwrap();
    let alpha = h.create_vkernel(VKernelSpec::new("alpha")).unwrap();
    let client = h.client(&alpha).unwrap();
    let empty = client.grant("", "/demo/a").unwrap_err();
    assert!(
        format!("{empty}").contains("DATA_VALIDATION"),
        "empty plugin id must be rejected: {empty}"
    );
    let nul = client.grant("bad\0caller", "/demo/a").unwrap_err();
    assert!(
        format!("{nul}").contains("DATA_VALIDATION"),
        "NUL plugin id must be rejected: {nul}"
    );
    client.grant("plugin-a", "/demo/a").unwrap();
    drop(client);
    drop(h);
    let reopened = KernelHarness::open_profile(&config_root).unwrap();
    assert!(reopened
        .metadata_snapshot_text()
        .unwrap()
        .contains("/demo/a"));
}

#[test]
fn existing_control_store_missing_table_fails_closed() {
    let temp = temp_tree("missing-table");
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let h = KernelHarness::init_profile(&config_root, &data_dir).unwrap();
    h.create_vkernel(VKernelSpec::new("alpha")).unwrap();
    drop(h);
    assert!(KernelHarness::drop_control_table_for_test(&data_dir, "vkernels").unwrap());
    let error = match KernelHarness::open_profile(&config_root) {
        Ok(_) => panic!("missing control table must fail closed"),
        Err(error) => error,
    };
    assert!(
        format!("{error}").contains("missing table vkernels"),
        "{error}"
    );
}

#[test]
fn existing_control_store_missing_format_version_fails_closed() {
    let temp = temp_tree("missing-version");
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let h = KernelHarness::init_profile(&config_root, &data_dir).unwrap();
    h.create_vkernel(VKernelSpec::new("alpha")).unwrap();
    drop(h);
    assert!(
        KernelHarness::delete_control_raw_for_test(&data_dir, "meta", b"format_version").unwrap()
    );
    let error = match KernelHarness::open_profile(&config_root) {
        Ok(_) => panic!("missing control format_version must fail closed"),
        Err(error) => error,
    };
    assert!(
        format!("{error}").contains("missing format_version"),
        "{error}"
    );
}

#[test]
fn reserved_control_store_mapping_is_rejected_and_import_can_retry() {
    let temp = temp_tree("reserved-store");
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let initial = profile::init_profile(Some(&config_root), None, &data_dir).unwrap();
    write_json(
        &initial.kernel_json_file(),
        &json!({
            "format_version": 1,
            "base_revision": 1,
            "kernel_services": [],
            "service_pins": {}
        }),
    );
    write_json(
        &initial.mapping_file(),
        &json!({
            "format_version": 1,
            "next_store_seq": 1,
            "next_table_seq": 0,
            "next_path_seq": 0,
            "next_blob_seq": 0,
            "stores": {
                "kernel-control": {
                    "engine": "nexusdb",
                    "state": "active",
                    "created_at_ms": 1
                }
            },
            "vkernel_store_bindings": {
                "alpha": { "store_uid": "kernel-control" }
            },
            "logical_table_bindings": [],
            "path_namespaces": [],
            "blob_bindings": []
        }),
    );
    write_json(
        &initial.vkernel_file("alpha"),
        &json!({
            "format_version": 1,
            "id": "alpha",
            "display_name": "Alpha",
            "enabled": true,
            "kernel_base_revision": 1,
            "kernel_services": [],
            "plugins": [],
            "pins": {},
            "store_binding": { "store_uid": "kernel-control" },
            "repo_revision": null
        }),
    );
    let error = match KernelHarness::open_profile(&config_root) {
        Ok(_) => panic!("reserved control store mapping must be rejected"),
        Err(error) => error,
    };
    assert!(
        format!("{error}").contains("reserved kernel control store"),
        "{error}"
    );
    assert!(
        !data_dir.join("stores/kernel-control").exists(),
        "failed first import must clean up the new control store"
    );
    // Fixing the legacy metadata allows the import to be retried cleanly.
    write_legacy_metadata(&initial);
    let reopened = KernelHarness::open_profile(&config_root).unwrap();
    assert_eq!(reopened.list_vkernels().unwrap().len(), 1);
    assert!(data_dir.join("stores/kernel-control/db/store.db").is_file());
}

#[test]
fn legacy_empty_grant_caller_is_skipped_without_blocking_reopen() {
    let temp = temp_tree("legacy-grant-key");
    let config_root = temp.0.join("config");
    let data_dir = temp.0.join("data");
    let initial = profile::init_profile(Some(&config_root), None, &data_dir).unwrap();
    write_legacy_metadata(&initial);
    write_json(
        &initial.grants_file(),
        &json!({
            "format_version": 1,
            "vkernels": {
                "alpha": {
                    "grants": {
                        "": ["/demo/ignored"],
                        "cli": ["/demo/a"]
                    }
                }
            }
        }),
    );
    let h = KernelHarness::open_profile(&config_root).unwrap();
    let snapshot = h.metadata_snapshot_text().unwrap();
    assert!(snapshot.contains("/demo/a"), "{snapshot}");
    assert!(!snapshot.contains("/demo/ignored"), "{snapshot}");
    drop(h);
    let reopened = KernelHarness::open_profile(&config_root).unwrap();
    assert!(reopened
        .metadata_snapshot_text()
        .unwrap()
        .contains("/demo/a"));
}
