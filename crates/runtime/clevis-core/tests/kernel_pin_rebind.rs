use clevis_core::{Kernel, KernelOptions, VKernelSpec};
use clevis_kernel_api::VKernelId;
use clevis_repo::profile;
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
        "clevis-pin-rebind-{label}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn build_examples() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap()
        .to_path_buf();
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let status = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .current_dir(&root)
        .arg("build")
        .arg("-p")
        .arg("clevis-plugin-a")
        .arg("-p")
        .arg("clevis-plugin-b")
        .arg("--target-dir")
        .arg(&target)
        .status()
        .unwrap();
    assert!(status.success());
    target.join("debug")
}

fn stage(dir: &Path, so_dir: &Path, pad: usize) {
    for (rel, stem) in [
        ("plugin-a", "clevis_plugin_a"),
        ("plugin-b", "clevis_plugin_b"),
    ] {
        let sub = dir.join(rel);
        fs::create_dir_all(&sub).unwrap();
        let ws = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap()
            .to_path_buf();
        fs::copy(
            ws.join("plugins/example").join(rel).join("plugin.clevis"),
            sub.join("plugin.clevis"),
        )
        .unwrap();
        let mut bytes = fs::read(so_dir.join(format!("lib{stem}.so"))).unwrap();
        bytes.extend(std::iter::repeat(0u8).take(pad));
        fs::write(sub.join(format!("lib{stem}.so")), bytes).unwrap();
    }
}

#[test]
fn default_vkernel_rebinds_multiple_changed_pins_atomically() {
    let target = build_examples();
    let tmp = temp_root("multi");
    let plugins_v1 = tmp.join("v1");
    let plugins_v2 = tmp.join("v2");
    stage(&plugins_v1, &target, 0);
    stage(&plugins_v2, &target, 128);

    let config_root = tmp.join("cfg");
    let data_dir = tmp.join("data");
    let prof = profile::init_profile(Some(&config_root), None, &data_dir).unwrap();
    let opts1 = KernelOptions::new().with_plugin_dir(&plugins_v1);
    {
        let kernel = Kernel::open(prof.clone(), opts1).unwrap();
        kernel
            .create_vkernel(
                VKernelSpec::new("default")
                    .display_name("Default")
                    .plugins(vec!["plugin-a", "plugin-b"]),
            )
            .unwrap();
        kernel
            .start_vkernel(&VKernelId::parse("default").unwrap())
            .unwrap();
        kernel
            .stop_vkernel(&VKernelId::parse("default").unwrap())
            .unwrap();
    }

    let prof2 = profile::open_profile(Some(&config_root), None).unwrap();
    let opts2 = KernelOptions::new().with_plugin_dir(&plugins_v2);
    let kernel2 = Kernel::open(prof2, opts2).unwrap();
    let id = VKernelId::parse("default").unwrap();
    let first_err = kernel2.start_vkernel(&id).unwrap_err();
    assert_eq!(first_err.kernel_code(), Some("PIN_MISMATCH"));

    let info = kernel2.rebind_catalog_pins(&id).unwrap();
    assert_eq!(info.plugins.len(), 2);
    kernel2.start_vkernel(&id).unwrap();
    assert!(kernel2.vkernel_info(&id).unwrap().running);
    kernel2.stop_vkernel(&id).unwrap();
    let _ = fs::remove_dir_all(tmp);
}
