use clevis_core::{Kernel, KernelOptions};
use clevis_repo::profile;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_root(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "clevis-svc-rebind-{label}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn ws_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap()
        .to_path_buf()
}

fn build_services() -> PathBuf {
    let root = ws_root();
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let status = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .current_dir(&root)
        .arg("build")
        .arg("-p")
        .arg("clevis-system-nexusdb")
        .arg("-p")
        .arg("clevis-common-storage-data")
        .arg("--target-dir")
        .arg(&target)
        .status()
        .unwrap();
    assert!(status.success());
    target.join("debug")
}

fn stage(dir: &Path, lib_dir: &Path, pad: usize) {
    for (rel, mf, lib) in [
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
    ] {
        let sub = dir.join(rel);
        fs::create_dir_all(&sub).unwrap();
        fs::copy(ws_root().join(mf), sub.join("plugin.clevis")).unwrap();
        let mut bytes = fs::read(lib_dir.join(lib)).unwrap();
        bytes.extend(std::iter::repeat(0u8).take(pad));
        fs::write(sub.join(lib), bytes).unwrap();
    }
}

fn read_pins(data: &Path) -> Value {
    let bytes = clevis_core::test_harness::KernelHarness::read_control_raw_for_test(
        data,
        "meta",
        b"kernel_meta",
    )
    .unwrap()
    .expect("kernel meta row in control store");
    let meta: Value = serde_json::from_slice(&bytes).unwrap();
    meta["service_pins"].clone()
}

#[test]
fn kernel_service_pins_strict_by_default_and_rebound_on_explicit_host_upgrade() {
    let lib_dir = build_services();
    let tmp = temp_root("svc");
    let p1 = tmp.join("p1");
    let p2 = tmp.join("p2");
    stage(&p1, &lib_dir, 0);
    stage(&p2, &lib_dir, 128);
    let config_root = tmp.join("cfg");
    let data_dir = tmp.join("data");
    let prof = profile::init_profile(Some(&config_root), None, &data_dir).unwrap();

    {
        let k = Kernel::open(prof.clone(), KernelOptions::new().with_plugin_dir(&p1)).unwrap();
        let statuses = k.kernel_services_status().unwrap();
        assert!(
            statuses.iter().all(|s| s.available),
            "v1 services should load: {statuses:?}"
        );
    }
    let pins_v1 = read_pins(&data_dir);

    {
        let prof2 = profile::open_profile(Some(&config_root), None).unwrap();
        let k = Kernel::open(prof2, KernelOptions::new().with_plugin_dir(&p2)).unwrap();
        let statuses = k.kernel_services_status().unwrap();
        assert!(
            statuses.iter().all(|s| !s.available),
            "strict mode must reject changed pins"
        );
    }
    assert_eq!(read_pins(&data_dir), pins_v1);

    {
        let prof3 = profile::open_profile(Some(&config_root), None).unwrap();
        let k = Kernel::open(
            prof3,
            KernelOptions::new()
                .with_plugin_dir(&p2)
                .with_service_pin_rebind(true),
        )
        .unwrap();
        let statuses = k.kernel_services_status().unwrap();
        assert!(
            statuses.iter().all(|s| s.available),
            "rebound services should load: {statuses:?}"
        );
    }
    assert_ne!(read_pins(&data_dir), pins_v1);
    let _ = fs::remove_dir_all(tmp);
}
