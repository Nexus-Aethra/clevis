use super::archive::*;
use super::*;

use std::sync::atomic::{AtomicU64, Ordering};

struct TempTree(PathBuf);

impl TempTree {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "clevis-repo-package-test-{tag}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_plugin(dir: &Path, id: &str, version: &str, bytes: &[u8]) {
    fs::create_dir_all(dir).unwrap();
    let manifest = format!(
            "plugin {id} {version}\ndescription Test plugin {id}\nmount /demo/{id}\nstate 1\nconcurrency 1\nbackend native\n"
        );
    fs::write(dir.join(PLUGIN_MANIFEST_FILE), manifest).unwrap();
    let artifact = format!("lib{}.so", id.replace('-', "_"));
    fs::write(dir.join(artifact), bytes).unwrap();
}

fn inventory(root: &Path) -> Vec<RepoEntry> {
    crate::scan_repository(root)
}

fn no_meta(_: &[ImportedPlugin]) -> Result<(), RpcError> {
    Ok(())
}

#[test]
fn plugin_archive_roundtrip_is_idempotent_and_requires_replace_for_new_bytes() {
    let temp = TempTree::new("single");
    let repo = temp.0.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let source = temp.0.join("src/plugin-a");
    write_plugin(&source, "plugin-a", "0.1.0", b"artifact-v1");
    let archive = temp.0.join("dist/plugin-a.zip");
    let exported = export_plugin_archive(&source, &archive, false).unwrap();
    assert_eq!(exported["kind"], "plugin");
    assert!(archive.is_file());

    {
        let extracted = extract_and_verify_archive(&archive).unwrap();
        assert_eq!(extracted.kind_name(), "plugin");
        let report = import_directory(
            extracted.path(),
            &repo,
            false,
            &inventory(&repo),
            &mut no_meta,
        )
        .unwrap();
        assert_eq!(report.kind, "plugin");
        assert_eq!(report.plugins.len(), 1);
        assert!(!report.plugins[0].unchanged);
        assert!(!report.plugins[0].overwritten);
        assert_eq!(report.plugins[0].dest_rel, "external/plugin-a");
        assert_eq!(
            fs::read(repo.join("external/plugin-a/libplugin_a.so")).unwrap(),
            b"artifact-v1"
        );
    }

    {
        let extracted = extract_and_verify_archive(&archive).unwrap();
        let report = import_directory(
            extracted.path(),
            &repo,
            false,
            &inventory(&repo),
            &mut no_meta,
        )
        .unwrap();
        assert!(report.plugins[0].unchanged);
        assert_eq!(report.plugins[0].dest_rel, "external/plugin-a");
    }

    let changed = temp.0.join("src/plugin-a-changed");
    write_plugin(&changed, "plugin-a", "0.1.0", b"artifact-v2");
    let error =
        import_directory(&changed, &repo, false, &inventory(&repo), &mut no_meta).unwrap_err();
    assert_eq!(error.code, "CONFLICT");
    assert!(error.message.contains("different bytes"));
    assert!(error.message.contains("policy=replace"));

    let report = import_directory(&changed, &repo, true, &inventory(&repo), &mut no_meta).unwrap();
    assert!(report.plugins[0].overwritten);
    assert!(report.plugins[0].replaced);
    assert!(!report.plugins[0].unchanged);
    assert_eq!(
        fs::read(repo.join("external/plugin-a/libplugin_a.so")).unwrap(),
        b"artifact-v2"
    );
}

#[test]
fn bundle_archive_roundtrip_handles_unchanged_and_replaced_plugins() {
    let temp = TempTree::new("bundle");
    let repo = temp.0.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let a = temp.0.join("src/plugin-a");
    let b = temp.0.join("src/plugin-b");
    write_plugin(&a, "plugin-a", "0.1.0", b"artifact-a-v1");
    write_plugin(&b, "plugin-b", "0.2.0", b"artifact-b-v1");
    let bundle = temp.0.join("dist/clevis-plugins.zip");
    let exported = export_bundle_archive(
        &[
            ("plugin-a".into(), a.clone()),
            ("plugin-b".into(), b.clone()),
        ],
        &bundle,
        "clevis-plugins",
        "1.0.0",
        "Test bundle",
        false,
    )
    .unwrap();
    assert_eq!(exported["kind"], "bundle");
    assert_eq!(exported["plugins"].as_array().unwrap().len(), 2);

    {
        let extracted = extract_and_verify_archive(&bundle).unwrap();
        assert_eq!(extracted.kind_name(), "bundle");
        let report = import_directory(
            extracted.path(),
            &repo,
            false,
            &inventory(&repo),
            &mut no_meta,
        )
        .unwrap();
        assert_eq!(report.kind, "bundle");
        assert_eq!(report.plugins.len(), 2);
        assert_eq!(report.plugins[0].dest_rel, "external/plugin-a");
        assert_eq!(report.plugins[1].dest_rel, "external/plugin-b");
    }
    {
        let extracted = extract_and_verify_archive(&bundle).unwrap();
        let report = import_directory(
            extracted.path(),
            &repo,
            false,
            &inventory(&repo),
            &mut no_meta,
        )
        .unwrap();
        assert!(report.plugins.iter().all(|plugin| plugin.unchanged));
    }

    let b_v2 = temp.0.join("src/plugin-b-v2");
    write_plugin(&b_v2, "plugin-b", "0.2.0", b"artifact-b-v2");
    let bundle_v2 = temp.0.join("dist/clevis-plugins-v2.zip");
    export_bundle_archive(
        &[("plugin-a".into(), a.clone()), ("plugin-b".into(), b_v2)],
        &bundle_v2,
        "clevis-plugins",
        "1.0.1",
        "Test bundle",
        false,
    )
    .unwrap();
    {
        let extracted = extract_and_verify_archive(&bundle_v2).unwrap();
        let error = import_directory(
            extracted.path(),
            &repo,
            false,
            &inventory(&repo),
            &mut no_meta,
        )
        .unwrap_err();
        assert_eq!(error.code, "CONFLICT");
        assert_eq!(
            fs::read(repo.join("external/plugin-b/libplugin_b.so")).unwrap(),
            b"artifact-b-v1"
        );
    }
    {
        let extracted = extract_and_verify_archive(&bundle_v2).unwrap();
        let report = import_directory(
            extracted.path(),
            &repo,
            true,
            &inventory(&repo),
            &mut no_meta,
        )
        .unwrap();
        assert!(report.plugins[0].unchanged);
        assert!(report.plugins[1].replaced);
        assert_eq!(
            fs::read(repo.join("external/plugin-b/libplugin_b.so")).unwrap(),
            b"artifact-b-v2"
        );
    }
}

#[test]
fn archive_rejects_path_traversal_and_platform_mismatch() {
    let temp = TempTree::new("security");
    let traversal = temp.0.join("traversal.zip");
    {
        let file = File::create(&traversal).unwrap();
        let mut zip = ZipWriter::new(file);
        zip.start_file("../escape.txt", zip_file_options(0o644))
            .unwrap();
        zip.write_all(b"escape").unwrap();
        zip.finish().unwrap();
    }
    let error = extract_and_verify_archive(&traversal).unwrap_err();
    assert_eq!(error.code, "BAD_REQUEST");

    let mismatch = temp.0.join("mismatch.zip");
    let index = PackageIndex {
        format_version: PACKAGE_FORMAT_VERSION,
        kind: KIND_PLUGIN.into(),
        platform: "other-arch".into(),
        bundle: None,
        plugins: vec![PackagePlugin {
            plugin_id: "plugin-a".into(),
            version: "0.1.0".into(),
            mount: "/demo/plugin-a".into(),
            artifact: "libplugin_a.so".into(),
            artifact_sha256: "0".repeat(64),
            manifest_sha256: "0".repeat(64),
            interface_hash: "0000000000000000".into(),
            signature_sha256: None,
            artifact_json_sha256: None,
        }],
        created_at_ms: 0,
    };
    {
        let file = File::create(&mismatch).unwrap();
        let mut zip = ZipWriter::new(file);
        add_zip_bytes(
            &mut zip,
            PACKAGE_INDEX_FILE,
            &serde_json::to_vec(&index).unwrap(),
            0o644,
        )
        .unwrap();
        zip.finish().unwrap();
    }
    let error = extract_and_verify_archive(&mismatch).unwrap_err();
    assert_eq!(error.code, "INCOMPATIBLE");
}

#[test]
fn import_rejects_system_mounts_and_tampered_index() {
    let temp = TempTree::new("reject");
    let repo = temp.0.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let system = temp.0.join("src/plugin-bridge");
    fs::create_dir_all(&system).unwrap();
    fs::write(
            system.join(PLUGIN_MANIFEST_FILE),
            "plugin plugin-bridge 0.1.0\ndescription System fixture\nmount /system/plugin-bridge\nstate 1\nconcurrency 1\nbackend native\n",
        )
        .unwrap();
    fs::write(system.join("libclevis_bridge_plugin.so"), b"artifact").unwrap();
    let error =
        import_directory(&system, &repo, true, &inventory(&repo), &mut no_meta).unwrap_err();
    assert_eq!(error.code, "FORBIDDEN");

    let source = temp.0.join("src/plugin-a");
    write_plugin(&source, "plugin-a", "0.1.0", b"artifact");
    let archive = temp.0.join("plugin-a.zip");
    export_plugin_archive(&source, &archive, false).unwrap();
    let extracted = extract_and_verify_archive(&archive).unwrap();
    let artifact = extracted.path().join("libplugin_a.so");
    fs::write(&artifact, b"tampered").unwrap();
    let error = verify_single_package(extracted.path(), &{
        let raw = fs::read(extracted.path().join(PACKAGE_INDEX_FILE)).unwrap();
        serde_json::from_slice(&raw).unwrap()
    })
    .unwrap_err();
    assert_eq!(error.code, "HASH_MISMATCH");
}

#[test]
fn bundle_directory_import_supports_direct_source_and_policy() {
    let temp = TempTree::new("bundle-dir");
    let repo = temp.0.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let bundle_dir = temp.0.join("src/bundle");
    fs::create_dir_all(&bundle_dir).unwrap();
    fs::write(
            bundle_dir.join(BUNDLE_MANIFEST_FILE),
            "bundle demo-dir 1.0.0\ndescription Directory bundle\n\nplugins {\n  plugin-a\n  plugin-b\n}\n",
        )
        .unwrap();
    // Reuse write_plugin by creating real plugin dirs next to the manifest.
    write_plugin(
        &bundle_dir.join("plugin-a"),
        "plugin-a",
        "0.1.0",
        b"artifact-a",
    );
    write_plugin(
        &bundle_dir.join("plugin-b"),
        "plugin-b",
        "0.1.0",
        b"artifact-b",
    );
    let report =
        import_directory(&bundle_dir, &repo, false, &inventory(&repo), &mut no_meta).unwrap();
    assert_eq!(report.kind, "bundle");
    assert_eq!(report.bundle_id.as_deref(), Some("demo-dir"));
    assert_eq!(report.plugins.len(), 2);
    assert!(repo.join("external/plugin-a/plugin.clevis").is_file());
    assert!(repo.join("external/plugin-b/plugin.clevis").is_file());
    let report =
        import_directory(&bundle_dir, &repo, false, &inventory(&repo), &mut no_meta).unwrap();
    assert!(report.plugins.iter().all(|plugin| plugin.unchanged));

    // Same id/version and artifact bytes, but a different signature must be treated as different bytes.
    let signed = temp.0.join("src/plugin-a-signed");
    write_plugin(&signed, "plugin-a", "0.1.0", b"artifact-a");
    fs::write(signed.join("libplugin_a.so.sig"), b"signature").unwrap();
    let error =
        import_directory(&signed, &repo, false, &inventory(&repo), &mut no_meta).unwrap_err();
    assert_eq!(error.code, "CONFLICT");
    let report = import_directory(&signed, &repo, true, &inventory(&repo), &mut no_meta).unwrap();
    assert!(report.plugins[0].replaced);
    assert!(repo.join("external/plugin-a/libplugin_a.so.sig").is_file());
}

#[test]
fn ambiguous_bundle_archive_with_root_manifest_is_rejected_without_import() {
    let temp = TempTree::new("ambiguous");
    let repo = temp.0.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let a = temp.0.join("src/plugin-a");
    write_plugin(&a, "plugin-a", "0.1.0", b"artifact-a");
    let bundle = temp.0.join("dist/bundle.zip");
    export_bundle_archive(
        &[("plugin-a".into(), a)],
        &bundle,
        "demo",
        "1.0.0",
        "Demo",
        false,
    )
    .unwrap();
    let evil = temp.0.join("dist/evil.zip");
    {
        let mut reader = ZipArchive::new(File::open(&bundle).unwrap()).unwrap();
        let mut writer = ZipWriter::new(File::create(&evil).unwrap());
        for i in 0..reader.len() {
            let mut entry = reader.by_index(i).unwrap();
            let name = entry.name().to_string();
            let mode = if entry.is_dir() { 0o755 } else { 0o644 };
            if entry.is_dir() {
                continue;
            }
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            writer.start_file(name, zip_file_options(mode)).unwrap();
            writer.write_all(&bytes).unwrap();
        }
        writer
            .start_file("plugin.clevis", zip_file_options(0o644))
            .unwrap();
        writer
            .write_all(b"plugin plugin-a 0.1.0\ndescription Root\nmount /demo/plugin-a\nstate 1\nconcurrency 1\nbackend native\n")
            .unwrap();
        writer.finish().unwrap();
    }
    let error = extract_and_verify_archive(&evil).unwrap_err();
    assert_eq!(error.code, "BAD_REQUEST");
    assert!(inventory(&repo).is_empty());
    assert!(!repo.join("external").exists());
}

#[test]
fn ambiguous_directory_with_both_manifests_is_rejected() {
    let temp = TempTree::new("ambiguous-dir");
    let repo = temp.0.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let dir = temp.0.join("src/both");
    write_plugin(&dir, "plugin-a", "0.1.0", b"artifact");
    fs::write(
        dir.join(BUNDLE_MANIFEST_FILE),
        "bundle demo 1.0.0\ndescription Demo\n\nplugins {\n  .\n}\n",
    )
    .unwrap();
    let error = import_directory(&dir, &repo, true, &inventory(&repo), &mut no_meta).unwrap_err();
    assert_eq!(error.code, "BAD_REQUEST");
    assert!(inventory(&repo).is_empty());
}

#[test]
fn metadata_failure_rolls_back_new_and_replaced_files() {
    let temp = TempTree::new("meta-rollback");
    let repo = temp.0.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let a = temp.0.join("src/plugin-a");
    write_plugin(&a, "plugin-a", "0.1.0", b"artifact-v1");
    import_directory(&a, &repo, false, &inventory(&repo), &mut no_meta).unwrap();
    assert!(repo.join("external/plugin-a/libplugin_a.so").is_file());

    let b = temp.0.join("src/plugin-b");
    write_plugin(&b, "plugin-b", "0.1.0", b"artifact-b");
    let mut fail_metadata = |plugins: &[ImportedPlugin]| -> Result<(), RpcError> {
        assert_eq!(plugins.len(), 1);
        assert!(!plugins[0].unchanged);
        Err(RpcError::new("STORAGE_DOWN", "injected metadata failure"))
    };
    let error =
        import_directory(&b, &repo, false, &inventory(&repo), &mut fail_metadata).unwrap_err();
    assert_eq!(error.code, "STORAGE_DOWN");
    assert!(!repo.join("external/plugin-b").exists());
    assert_eq!(inventory(&repo).len(), 1);
    let mut leftovers: Vec<_> = fs::read_dir(repo.join("external"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    leftovers.sort();
    assert_eq!(leftovers, vec!["plugin-a"]);

    let a_v2 = temp.0.join("src/plugin-a-v2");
    write_plugin(&a_v2, "plugin-a", "0.1.0", b"artifact-v2");
    let error =
        import_directory(&a_v2, &repo, true, &inventory(&repo), &mut fail_metadata).unwrap_err();
    assert_eq!(error.code, "STORAGE_DOWN");
    assert_eq!(
        fs::read(repo.join("external/plugin-a/libplugin_a.so")).unwrap(),
        b"artifact-v1"
    );
    let mut leftovers: Vec<_> = fs::read_dir(repo.join("external"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    leftovers.sort();
    assert_eq!(leftovers, vec!["plugin-a"]);
}
