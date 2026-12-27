use clevis_manifest::Manifest;
use clevis_repo::{
    verify_package, Entry, EntrySource, GcRefs, GcRequest, Layer, LoadedPackage, PluginPin,
    PublishRequest, Repo, RepoConfig, Requirement, ResolvedPackage, TrustClass, CAP_KERNEL_SERVICE,
    CAP_SYNC, FORMAT_VERSION,
};
use clevis_trust::{hex_encode, sha256_bytes};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

struct TempTree(PathBuf);

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp_tree(name: &str) -> TempTree {
    let counter = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "clevis-repo-it-{name}-{}-{counter}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    TempTree(path)
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(&sha256_bytes(bytes))
}

struct TestEnv {
    tree: TempTree,
}

impl TestEnv {
    fn new(name: &str) -> Self {
        Self {
            tree: temp_tree(name),
        }
    }
    fn base(&self) -> &Path {
        &self.tree.0
    }
    fn data_dir(&self) -> PathBuf {
        self.tree.0.join("user-data")
    }
    fn init(&self) -> (Repo, PathBuf) {
        let data_dir = self.data_dir();
        let repo = Repo::init_data_dir(&data_dir).unwrap();
        (repo, data_dir)
    }
}

/// Writes a normal v-kernel package directory. `extra` lines are placed after
/// the description (e.g. `layer v-kernel`, `requires kernel ...`, `platform`).
fn write_package(
    parent: &Path,
    dir_name: &str,
    id: &str,
    version: &str,
    extra: &str,
    artifact_bytes: &[u8],
) -> PathBuf {
    let dir = parent.join(dir_name);
    fs::create_dir_all(&dir).unwrap();
    let artifact = format!("lib{}.so", id.replace('-', "_"));
    let manifest = format!(
        "plugin {id} {version}\ndescription Test plugin {id} {version}\n{extra}\nstate 1\nconcurrency 1\nbackend native\nbuild cargo\nartifact {artifact}\n\nprovide /test/svc/{id} 1 {{\n  description Test service {id}\n  rpc ping(bytes) -> bytes\n}}\n"
    );
    fs::write(dir.join("plugin.clevis"), manifest).unwrap();
    fs::write(dir.join(&artifact), artifact_bytes).unwrap();
    dir
}

fn write_manifest_package(
    parent: &Path,
    dir_name: &str,
    manifest: &str,
    artifact_name: &str,
    artifact_bytes: &[u8],
) -> PathBuf {
    let dir = parent.join(dir_name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plugin.clevis"), manifest).unwrap();
    if !artifact_name.is_empty() {
        fs::write(dir.join(artifact_name), artifact_bytes).unwrap();
    }
    dir
}

struct LegacyFixturePlugin {
    rel: String,
    id: String,
    version: String,
    manifest_bytes: Vec<u8>,
    artifact_name: String,
    artifact_bytes: Vec<u8>,
}

const REAL_PLUGIN_REL_DIRS: &[&str] = &[
    "plugins/common/storage",
    "plugins/common/storage-data",
    "plugins/common/registry",
    "plugins/common/clevis-gateway",
    "plugins/sys/cli-control",
    "plugins/sys/nexusdb",
    "plugins/ui/ui-bridge",
    "plugins/ui/ui-demo",
    "plugins/ui/render/r-gpui",
    "plugins/example/plugin-a",
    "plugins/example/plugin-b",
    "plugins/example/storage-demo",
    "plugins/example/gateway-client",
];

fn build_real_legacy_fixture(root: &Path) -> Vec<LegacyFixturePlugin> {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let mut plugins = Vec::new();
    for rel in REAL_PLUGIN_REL_DIRS {
        let source = repo_root.join(rel).join("plugin.clevis");
        let manifest_bytes = fs::read(&source).unwrap_or_else(|error| {
            panic!("read real manifest {}: {error}", source.display());
        });
        let text = String::from_utf8(manifest_bytes.clone()).unwrap();
        let mut id = String::new();
        let mut version = String::new();
        let mut declared_artifact: Option<String> = None;
        for line in text.lines() {
            let stripped = line.split('#').next().unwrap_or("").trim();
            let tokens: Vec<&str> = stripped.split_whitespace().collect();
            match tokens.as_slice() {
                ["plugin", pid, ver] => {
                    id = (*pid).to_string();
                    version = (*ver).to_string();
                }
                ["artifact", name] => declared_artifact = Some((*name).to_string()),
                _ => {}
            }
        }
        assert!(
            !id.is_empty(),
            "manifest {} has no plugin id",
            source.display()
        );
        let artifact_name =
            declared_artifact.unwrap_or_else(|| format!("libfixture_{}.so", id.replace('-', "_")));
        let artifact_bytes = format!("legacy-fixture-artifact-{id}-{version}").into_bytes();
        let target_rel = rel
            .strip_prefix("plugins/")
            .expect("plugins/ prefix")
            .to_string();
        let target_dir = root.join(&target_rel);
        fs::create_dir_all(&target_dir).unwrap();
        fs::write(target_dir.join("plugin.clevis"), &manifest_bytes).unwrap();
        fs::write(target_dir.join(&artifact_name), &artifact_bytes).unwrap();
        plugins.push(LegacyFixturePlugin {
            rel: target_rel,
            id,
            version,
            manifest_bytes,
            artifact_name,
            artifact_bytes,
        });
    }
    assert_eq!(plugins.len(), 13);
    plugins
}

fn only_entry_in_dir(dir: &Path) -> String {
    let entries: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries.len(), 1, "dir {} has {entries:?}", dir.display());
    entries.into_iter().next().unwrap()
}

#[test]
fn init_import_legacy_real_12_plugins_with_config_data_root_separation() {
    let env = TestEnv::new("legacy12");
    let config_root = env.base().join("config-root");
    let data_dir = env.base().join("chosen-data-dir");
    let legacy_root = env.base().join("legacy-plugins");
    let fixtures = build_real_legacy_fixture(&legacy_root);

    // Dual-root config: small clevis.conf in config root, data elsewhere.
    let config_file = clevis_repo::set_data_dir(&config_root, &data_dir).unwrap();
    assert_eq!(config_file, config_root.join("clevis.conf"));
    assert_eq!(only_entry_in_dir(&config_root), "clevis.conf");
    let config_text = fs::read_to_string(&config_file).unwrap();
    assert_eq!(
        config_text.trim(),
        format!("data_dir {}", data_dir.display())
    );
    assert!(config_text.len() < 1024, "config must stay tiny");
    assert!(!data_dir.exists(), "config write must not create data dir");

    let config = RepoConfig::load(Some(&config_root), None).unwrap();
    let (resolved_data, source) = config.resolve_data_dir(None).unwrap();
    assert_eq!(source, clevis_repo::DataDirSource::Config);
    assert_eq!(resolved_data, data_dir);

    let repo = Repo::init_data_dir(&resolved_data).unwrap();
    assert_eq!(repo.root(), data_dir.join("kernel").join("repo").as_path());
    assert_eq!(only_entry_in_dir(&config_root), "clevis.conf");
    assert!(!config_root.join("kernel").exists());
    assert!(!config_root.join(".clevis-repo").exists());
    assert!(!config_root.join(".clevis-packages").exists());
    assert!(!config_root.join(".clevis-repo").exists());
    assert_eq!(repo.head().unwrap().revision, 0);
    let repo_root = repo.root().to_path_buf();
    assert!(repo_root.join(".clevis-repo/format.json").is_file());
    assert!(repo_root.join(".clevis-repo/head.json").is_file());
    assert!(repo_root
        .join(".clevis-repo/revisions/000000.json")
        .is_file());

    let outcome = repo.import_legacy(&legacy_root, None).unwrap();
    assert_eq!(outcome.revision, 1);
    assert_eq!(outcome.entries.len(), 13);
    assert_eq!(only_entry_in_dir(&config_root), "clevis.conf");
    // Only kernel/repo exists inside the data root for P1 (no config-shaped dirs).
    assert_eq!(only_entry_in_dir(&data_dir), "kernel");
    assert_eq!(only_entry_in_dir(&data_dir.join("kernel")), "repo");
    assert!(data_dir.join("kernel/repo/.clevis-repo").is_dir());
    assert!(data_dir.join("kernel/repo/.clevis-packages").is_dir());

    let head = repo.head().unwrap();
    assert_eq!(head.revision, 1);
    let revision_path = repo_root.join(".clevis-repo/revisions/000001.json");
    let revision_bytes = fs::read(&revision_path).unwrap();
    assert_eq!(head.revision_sha256, sha256_hex(&revision_bytes));
    let revision_json: Value = serde_json::from_slice(&revision_bytes).unwrap();
    assert_eq!(revision_json["format_version"], 1);
    assert_eq!(revision_json["revision"], 1);
    assert_eq!(revision_json["parent"], 0);
    assert_eq!(revision_json["entries"].as_array().unwrap().len(), 13);
    let format_json: Value =
        serde_json::from_slice(&fs::read(repo_root.join(".clevis-repo/format.json")).unwrap())
            .unwrap();
    assert_eq!(format_json["format_version"], 1);
    assert_eq!(format_json["hash_algorithm"], "sha256");

    let system_ids = [
        "storage",
        "storage-data",
        "registry",
        "clevis-gateway",
        "cli-control",
        "nexusdb",
    ];
    let entries: BTreeMap<String, Entry> = outcome
        .entries
        .iter()
        .cloned()
        .map(|entry| (entry.plugin_id.clone(), entry))
        .collect();
    assert_eq!(entries.len(), 13);
    for fixture in &fixtures {
        let entry = entries.get(&fixture.id).unwrap_or_else(|| {
            panic!("missing imported entry for {}", fixture.id);
        });
        assert_eq!(entry.version, fixture.version);
        let expected_trust = if system_ids.contains(&fixture.id.as_str()) {
            TrustClass::System
        } else {
            TrustClass::Ordinary
        };
        assert_eq!(entry.trust_class, expected_trust, "id {}", fixture.id);
        let expected_layer = match fixture.id.as_str() {
            "nexusdb" | "storage-data" => Layer::KernelPublic,
            "cli-control" => Layer::KernelInternal,
            _ => Layer::VKernel,
        };
        assert_eq!(entry.layer, expected_layer, "layer for {}", fixture.id);
        let host_platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        let expected_platform = if expected_layer == Layer::VKernel {
            "any".to_string()
        } else {
            host_platform
        };
        assert_eq!(
            entry.platform, expected_platform,
            "platform for {}",
            fixture.id
        );
        match expected_layer {
            Layer::KernelPublic => {
                assert_eq!(entry.api_min, 11);
                assert_eq!(entry.api_max, 11);
                assert_eq!(entry.capabilities, CAP_SYNC | (1 << 5));
            }
            Layer::KernelInternal | Layer::VKernel => {
                assert_eq!(entry.api_min, 11);
                assert_eq!(entry.api_max, 11);
                assert_eq!(entry.capabilities, CAP_SYNC);
            }
        }
        assert_eq!(entry.source, EntrySource::Builtin);
        if fixture.id == "storage" {
            let rendered: Vec<String> = entry.requires.iter().map(|req| req.to_string()).collect();
            assert_eq!(rendered, vec!["kernel:storage-data@1".to_string()]);
        } else {
            assert!(entry.requires.is_empty(), "requires for {}", fixture.id);
        }
        assert_eq!(entry.manifest_sha256, sha256_hex(&fixture.manifest_bytes));
        assert_eq!(entry.artifact_sha256, sha256_hex(&fixture.artifact_bytes));
        let manifest = Manifest::parse(&String::from_utf8(fixture.manifest_bytes.clone()).unwrap())
            .unwrap_or_else(|error| panic!("real manifest {} parse: {error}", fixture.id));
        manifest.validate().unwrap();
        assert_eq!(
            entry.interface_hash,
            format!("{:016x}", manifest.interface_hash())
        );
        let hash12 = &entry.artifact_sha256[..12];
        assert_eq!(
            entry.package,
            format!(
                ".clevis-packages/{}/{}-{hash12}",
                entry.plugin_id, entry.version
            )
        );
        let package_dir = repo_root.join(&entry.package);
        assert!(
            package_dir.is_dir(),
            "package dir {}",
            package_dir.display()
        );
        assert!(package_dir.join("plugin.clevis").is_file());
        assert_eq!(
            fs::read(package_dir.join(&entry.artifact)).unwrap(),
            fixture.artifact_bytes
        );
        assert_eq!(
            fs::read(package_dir.join("plugin.clevis")).unwrap(),
            fixture.manifest_bytes
        );
        let meta_json: Value =
            serde_json::from_slice(&fs::read(package_dir.join("meta.json")).unwrap()).unwrap();
        assert_eq!(meta_json["format_version"], 1);
        assert_eq!(meta_json["plugin_id"], entry.plugin_id);
        assert_eq!(meta_json["artifact_sha256"], entry.artifact_sha256);
        assert_eq!(meta_json["manifest_sha256"], entry.manifest_sha256);
        assert_eq!(meta_json["artifact_size"], fixture.artifact_bytes.len());
        assert_eq!(meta_json["manifest_size"], fixture.manifest_bytes.len());
        // Immutable package verifies end to end.
        verify_package(&repo_root, entry).unwrap();
        let rel = fixture.rel.clone();
        assert!(!rel.is_empty());
        assert_eq!(
            repo.show_entry(&fixture.id, Some(1))
                .unwrap()
                .entry
                .artifact,
            fixture.artifact_name
        );
    }
    let list = repo.list_entries(None).unwrap();
    assert_eq!(list.revision, 1);
    assert_eq!(list.entries.len(), 13);
    let status = repo.status().unwrap();
    assert_eq!(status.head_revision, 1);
    assert_eq!(status.current_entries, 13);
    assert_eq!(status.revisions_stored, vec![0, 1]);
    assert_eq!(status.packages_on_disk, 13);
    assert!(status.missing_head_packages.is_empty());
    // Config root remains untouched after all operations.
    assert_eq!(only_entry_in_dir(&config_root), "clevis.conf");
}

#[test]
fn config_validation_and_explicit_override() {
    let env = TestEnv::new("config");
    let config_root = env.base().join("cfg");
    let data_one = env.base().join("data-one");
    let data_two = env.base().join("data-two");
    clevis_repo::set_data_dir(&config_root, &data_one).unwrap();

    let config = RepoConfig::load(Some(&config_root), None).unwrap();
    let (resolved, source) = config.resolve_data_dir(None).unwrap();
    assert_eq!(source, clevis_repo::DataDirSource::Config);
    assert_eq!(resolved, data_one);
    let (override_dir, override_source) = config.resolve_data_dir(Some(&data_two)).unwrap();
    assert_eq!(override_source, clevis_repo::DataDirSource::Flag);
    assert_eq!(override_dir, data_two);

    // data_dir inside config root is rejected.
    let inside = config_root.join("nested-data");
    let error = clevis_repo::set_data_dir(&config_root, &inside).unwrap_err();
    assert!(
        error.to_string().contains("outside the config root"),
        "{error}"
    );
    let error = config.resolve_data_dir(Some(&inside)).unwrap_err();
    assert!(
        error.to_string().contains("outside the config root"),
        "{error}"
    );

    // Missing data_dir is a clear failure.
    let empty_root = env.base().join("empty-cfg");
    let empty = RepoConfig::load(Some(&empty_root), None).unwrap();
    let error = empty.resolve_data_dir(None).unwrap_err();
    assert!(
        error.to_string().contains("data_dir is not configured"),
        "{error}"
    );

    // Custom config file path: relative data_dir is rejected fail-closed.
    let custom_dir = env.base().join("custom");
    fs::create_dir_all(&custom_dir).unwrap();
    let custom_file = custom_dir.join("my-clevis.conf");
    fs::write(
        &custom_file,
        "plugin_dir ./plugins\ndata_dir ../relative-data\n",
    )
    .unwrap();
    let error = RepoConfig::load(None, Some(&custom_file)).unwrap_err();
    assert!(
        error.to_string().contains("DATA_DIR_NOT_ABSOLUTE"),
        "{error}"
    );
    fs::write(
        &custom_file,
        format!("plugin_dir ./plugins\ndata_dir {}\n", data_one.display()),
    )
    .unwrap();
    let config = RepoConfig::load(None, Some(&custom_file)).unwrap();
    assert!(config.config_exists);
    let (resolved, source) = config.resolve_data_dir(None).unwrap();
    assert_eq!(source, clevis_repo::DataDirSource::Config);
    assert_eq!(resolved, data_one);

    // set-data-dir preserves other small config lines while replacing data_dir.
    clevis_repo::set_data_dir_file(&custom_file, &custom_dir, &data_one).unwrap();
    let text = fs::read_to_string(&custom_file).unwrap();
    assert!(text.contains("plugin_dir ./plugins"));
    assert!(text.contains(&format!("data_dir {}", data_one.display())));
    assert!(!text.contains("../relative-data"));

    // Duplicate data_dir is rejected.
    fs::write(&custom_file, "data_dir /tmp/a\ndata_dir /tmp/b\n").unwrap();
    let error = RepoConfig::load(None, Some(&custom_file)).unwrap_err();
    assert!(error.to_string().contains("duplicate data_dir"), "{error}");

    // Config root must be a directory.
    let file_root = env.base().join("not-a-dir");
    fs::write(&file_root, "x").unwrap();
    let error = RepoConfig::load(Some(&file_root), None).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("config root must be a directory"),
        "{error}"
    );
}

#[test]
fn init_and_open_failures_are_clear() {
    let env = TestEnv::new("init-errors");
    let missing = env.base().join("missing-data");
    let error = Repo::open_data_dir(&missing).unwrap_err();
    assert!(
        error.to_string().contains("data directory does not exist"),
        "{error}"
    );

    let empty = env.base().join("empty-data");
    fs::create_dir_all(&empty).unwrap();
    let error = Repo::open_data_dir(&empty).unwrap_err();
    assert!(error.to_string().contains("not initialized"), "{error}");

    let data = env.base().join("data");
    let repo = Repo::init_data_dir(&data).unwrap();
    assert_eq!(repo.head().unwrap().revision, 0);
    let error = Repo::init_data_dir(&data).unwrap_err();
    assert!(error.to_string().contains("already initialized"), "{error}");

    let as_file = env.base().join("plain-file");
    fs::write(&as_file, "not a directory").unwrap();
    let error = Repo::init_data_dir(&as_file).unwrap_err();
    assert!(error.to_string().contains("not a directory"), "{error}");
    let error = Repo::open_data_dir(&as_file).unwrap_err();
    assert!(error.to_string().contains("not a directory"), "{error}");

    let blocker = env.base().join("blocker");
    fs::write(&blocker, "file").unwrap();
    let error = Repo::init_data_dir(&blocker.join("child")).unwrap_err();
    assert!(
        error.to_string().contains("create data_dir failed"),
        "{error}"
    );
}

#[test]
fn publish_idempotent_conflict_upgrade_diff_and_rollback() {
    let env = TestEnv::new("publish");
    let (repo, _) = env.init();
    let source_parent = env.base().join("packages");
    let pkg_v1 = write_package(
        &source_parent,
        "a-v1",
        "app",
        "0.1.0",
        "mount /demo/app",
        b"artifact-v1",
    );
    let first = repo
        .publish_external(&pkg_v1, Some("first".into()))
        .unwrap();
    assert_eq!(first.revision, 1);
    assert!(first.head_changed);
    assert!(!first.unchanged);
    assert_eq!(first.entry.plugin_id, "app");
    assert_eq!(first.entry.source, EntrySource::Publish);
    let head_bytes_after_v1 = fs::read(repo.root().join(".clevis-repo/head.json")).unwrap();
    let rev1_bytes = fs::read(repo.root().join(".clevis-repo/revisions/000001.json")).unwrap();

    // Idempotent repeat: no new revision, head untouched.
    let repeat = repo
        .publish_external(&pkg_v1, Some("ignored".into()))
        .unwrap();
    assert!(repeat.unchanged);
    assert!(!repeat.head_changed);
    assert_eq!(repeat.revision, 1);
    assert_eq!(
        fs::read(repo.root().join(".clevis-repo/head.json")).unwrap(),
        head_bytes_after_v1
    );
    assert!(!repo
        .root()
        .join(".clevis-repo/revisions/000002.json")
        .exists());

    // Same id/version with different artifact hash is rejected.
    let pkg_v1_changed = write_package(
        &source_parent,
        "a-v1-changed",
        "app",
        "0.1.0",
        "mount /demo/app",
        b"artifact-v1-changed",
    );
    let error = repo.publish_external(&pkg_v1_changed, None).unwrap_err();
    assert!(error.to_string().contains("version conflict"), "{error}");
    assert_eq!(repo.head().unwrap().revision, 1);
    assert_eq!(
        fs::read(repo.root().join(".clevis-repo/head.json")).unwrap(),
        head_bytes_after_v1
    );

    // Same id/version same artifact but changed manifest is also rejected.
    let pkg_v1_changed_manifest = write_package(
        &source_parent,
        "a-v1-manifest",
        "app",
        "0.1.0",
        "mount /demo/app",
        b"artifact-v1",
    );
    let manifest_path = pkg_v1_changed_manifest.join("plugin.clevis");
    let manifest = fs::read_to_string(&manifest_path).unwrap().replace(
        "description Test plugin app 0.1.0",
        "description Changed manifest app 0.1.0",
    );
    fs::write(&manifest_path, manifest).unwrap();
    let error = repo
        .publish_external(&pkg_v1_changed_manifest, None)
        .unwrap_err();
    assert!(error.to_string().contains("version conflict"), "{error}");

    // New version upgrades the catalog entry while keeping old immutable package.
    let pkg_v2 = write_package(
        &source_parent,
        "a-v2",
        "app",
        "0.2.0",
        "mount /demo/app",
        b"artifact-v2",
    );
    let second = repo
        .publish_external(&pkg_v2, Some("upgrade".into()))
        .unwrap();
    assert_eq!(second.revision, 2);
    assert!(second.head_changed);
    assert_eq!(second.entry.version, "0.2.0");
    let old_rel = first.entry.package.clone();
    let new_rel = second.entry.package.clone();
    assert_ne!(old_rel, new_rel);
    assert!(repo.root().join(&old_rel).is_dir());
    assert!(repo.root().join(&new_rel).is_dir());
    let head_list = repo.list_entries(None).unwrap();
    assert_eq!(head_list.revision, 2);
    assert_eq!(head_list.entries.len(), 1);
    assert_eq!(head_list.entries[0].version, "0.2.0");
    assert_eq!(
        repo.list_entries(Some(1)).unwrap().entries[0].version,
        "0.1.0"
    );

    // Same new version with different bytes is rejected.
    let pkg_v2_changed = write_package(
        &source_parent,
        "a-v2-changed",
        "app",
        "0.2.0",
        "mount /demo/app",
        b"artifact-v2-other",
    );
    let error = repo.publish_external(&pkg_v2_changed, None).unwrap_err();
    assert!(error.to_string().contains("version conflict"), "{error}");

    // Diff old/new and default-to-head.
    let diff = repo.diff(1, Some(2)).unwrap();
    assert_eq!(diff.format_version, FORMAT_VERSION);
    assert_eq!(diff.from_revision, 1);
    assert_eq!(diff.to_revision, 2);
    assert!(diff.added.is_empty());
    assert!(diff.removed.is_empty());
    assert_eq!(diff.changed.len(), 1);
    assert_eq!(diff.changed[0].plugin_id, "app");
    assert_eq!(diff.changed[0].from.version, "0.1.0");
    assert_eq!(diff.changed[0].to.version, "0.2.0");
    let diff_to_head = repo.diff(1, None).unwrap();
    assert_eq!(diff_to_head.to_revision, 2);
    let same_diff = repo.diff(2, Some(2)).unwrap();
    assert!(
        same_diff.added.is_empty() && same_diff.removed.is_empty() && same_diff.changed.is_empty()
    );

    // Rollback creates a new linear revision; old revisions stay immutable.
    let rev2_bytes = fs::read(repo.root().join(".clevis-repo/revisions/000002.json")).unwrap();
    let rollback = repo.rollback(1, Some("rollback v1".into())).unwrap();
    assert_eq!(rollback.revision, 3);
    assert_eq!(rollback.parent, 2);
    assert_eq!(rollback.target_revision, 1);
    assert_eq!(rollback.entries, 1);
    assert_eq!(
        fs::read(repo.root().join(".clevis-repo/revisions/000001.json")).unwrap(),
        rev1_bytes
    );
    assert_eq!(
        fs::read(repo.root().join(".clevis-repo/revisions/000002.json")).unwrap(),
        rev2_bytes
    );
    let head = repo.head().unwrap();
    assert_eq!(head.revision, 3);
    assert_eq!(
        head.revision_sha256,
        sha256_hex(&fs::read(repo.root().join(".clevis-repo/revisions/000003.json")).unwrap())
    );
    let restored = repo.list_entries(None).unwrap();
    assert_eq!(restored.entries[0].version, "0.1.0");
    assert_eq!(
        repo.list_entries(Some(2)).unwrap().entries[0].version,
        "0.2.0"
    );
    // Rolling back beyond history fails clearly.
    let error = repo.rollback(99, None).unwrap_err();
    assert!(
        error.to_string().contains("revision 99 does not exist"),
        "{error}"
    );
    // Pin for the rolled-back v1 still resolves from the new head.
    let resolved = repo.resolve_pin(3, "app", &first.entry.to_pin()).unwrap();
    assert_eq!(resolved.entry.version, "0.1.0");
}

#[test]
fn external_import_rules_and_edge_cases() {
    let env = TestEnv::new("external");
    let (repo, _) = env.init();
    let parent = env.base().join("packages");

    let reserved = write_package(
        &parent,
        "reserved",
        "nexusdb",
        "0.1.0",
        "mount /demo/nexusdb",
        b"x",
    );
    let error = repo.publish_external(&reserved, None).unwrap_err();
    assert!(error.to_string().contains("reserved"), "{error}");

    let storage_data = write_package(
        &parent,
        "reserved2",
        "storage-data",
        "0.1.0",
        "mount /demo/sd",
        b"x",
    );
    let error = repo.publish_external(&storage_data, None).unwrap_err();
    assert!(error.to_string().contains("reserved"), "{error}");

    let protected_sys = write_package(
        &parent,
        "protected-sys",
        "evil-sys",
        "0.1.0",
        "mount /system/evil",
        b"x",
    );
    let error = repo.publish_external(&protected_sys, None).unwrap_err();
    assert!(error.to_string().contains("protected"), "{error}");
    let protected_common = write_package(
        &parent,
        "protected-common",
        "evil-common",
        "0.1.0",
        "mount /common/evil",
        b"x",
    );
    let error = repo.publish_external(&protected_common, None).unwrap_err();
    assert!(error.to_string().contains("protected"), "{error}");

    let bundle_dir = parent.join("bundle-dir");
    fs::create_dir_all(&bundle_dir).unwrap();
    fs::write(
        bundle_dir.join("bundle.clevis"),
        "bundle x 0.1.0\ndescription x\nplugins {\n}\n",
    )
    .unwrap();
    let error = repo.publish_external(&bundle_dir, None).unwrap_err();
    assert!(
        error.to_string().contains("bundle import is not supported"),
        "{error}"
    );
    let bundle_file = parent.join("single.clevis");
    fs::write(&bundle_file, "bundle x 0.1.0\n").unwrap();
    let error = repo.publish_external(&bundle_file, None).unwrap_err();
    assert!(
        error.to_string().contains("bundle import is not supported"),
        "{error}"
    );

    let missing_artifact = write_manifest_package(
        &parent,
        "missing-artifact",
        "plugin no-art 0.1.0\ndescription No artifact\nmount /demo/no-art\nconcurrency 1\nprovide /test/svc/no-art 1 {\n  description svc\n  rpc ping(bytes) -> bytes\n}\n",
        "",
        b"",
    );
    fs::write(missing_artifact.join("plugin.clevis"), "plugin no-art 0.1.0\ndescription No artifact\nmount /demo/no-art\nconcurrency 1\nprovide /test/svc/no-art 1 {\n  description svc\n  rpc ping(bytes) -> bytes\n}\n").unwrap();
    let error = repo.publish_external(&missing_artifact, None).unwrap_err();
    assert!(
        error.to_string().contains("no .so artifact found"),
        "{error}"
    );

    let ambiguous = write_package(
        &parent,
        "ambiguous",
        "ambig",
        "0.1.0",
        "mount /demo/ambig",
        b"x",
    );
    fs::write(ambiguous.join("libextra.so"), b"y").unwrap();
    // Remove the artifact declaration so discovery sees two libraries.
    let manifest = fs::read_to_string(ambiguous.join("plugin.clevis")).unwrap();
    let manifest = manifest
        .lines()
        .filter(|line| !line.trim_start().starts_with("artifact "))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(ambiguous.join("plugin.clevis"), manifest).unwrap();
    let error = repo.publish_external(&ambiguous, None).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("expected exactly one .so artifact"),
        "{error}"
    );

    let empty_artifact = write_package(
        &parent,
        "empty-artifact",
        "empty-art",
        "0.1.0",
        "mount /demo/empty-art",
        b"",
    );
    let error = repo.publish_external(&empty_artifact, None).unwrap_err();
    assert!(
        error.to_string().contains("artifact") && error.to_string().contains("empty"),
        "{error}"
    );

    let bad_path = write_manifest_package(
        &parent,
        "bad-artifact-path",
        "plugin bad-path 0.1.0\ndescription Bad path\nmount /demo/bad-path\nconcurrency 1\nartifact sub/libbad.so\nprovide /test/svc/bad-path 1 {\n  description svc\n  rpc ping(bytes) -> bytes\n}\n",
        "",
        b"",
    );
    let error = repo.publish_external(&bad_path, None).unwrap_err();
    assert!(
        error.to_string().contains("invalid artifact name"),
        "{error}"
    );

    let huge_manifest = parent.join("huge-manifest");
    fs::create_dir_all(&huge_manifest).unwrap();
    let padding = "x".repeat(300 * 1024);
    fs::write(
        huge_manifest.join("plugin.clevis"),
        format!("# {padding}\nplugin huge 0.1.0\ndescription huge\n"),
    )
    .unwrap();
    let error = repo.publish_external(&huge_manifest, None).unwrap_err();
    assert!(error.to_string().contains("too large"), "{error}");

    let kernel_public_external = write_package(
        &parent,
        "kernel-public-external",
        "kp-ext",
        "0.1.0",
        "mount /demo/kp\nlayer kernel-public",
        b"x",
    );
    let error = repo
        .publish_external(&kernel_public_external, None)
        .unwrap_err();
    assert!(error.to_string().contains("trust"), "{error}");

    let kernel_internal_external = write_package(
        &parent,
        "kernel-internal-external",
        "ki-ext",
        "0.1.0",
        "mount /demo/ki\nlayer kernel-internal",
        b"x",
    );
    let error = repo
        .publish_external(&kernel_internal_external, None)
        .unwrap_err();
    assert!(error.to_string().contains("trust"), "{error}");

    assert_eq!(repo.head().unwrap().revision, 0);
    assert_eq!(repo.list_entries(None).unwrap().entries.len(), 0);

    // import-path and publish both work for valid ordinary v-kernel packages.
    let import_pkg = write_package(
        &parent,
        "import-path-ok",
        "imported",
        "0.1.0",
        "mount /demo/imported",
        b"imp",
    );
    let imported = repo.import_path(&import_pkg, None).unwrap();
    assert_eq!(imported.revision, 1);
    assert_eq!(imported.entry.source, EntrySource::ImportPath);
    let pub_pkg = write_package(
        &parent,
        "publish-ok",
        "published",
        "0.1.0",
        "mount /demo/published",
        b"pub",
    );
    let published = repo.publish_external(&pub_pkg, None).unwrap();
    assert_eq!(published.revision, 2);
    assert_eq!(published.entry.source, EntrySource::Publish);
    let list = repo.list_entries(None).unwrap();
    assert_eq!(list.entries.len(), 2);
}

#[test]
fn builtin_layers_requirements_and_resolve_verification() {
    let env = TestEnv::new("layers");
    let (repo, _) = env.init();
    let parent = env.base().join("packages");

    let kernel_public = write_manifest_package(
        &parent,
        "storage-data",
        "plugin storage-data 0.1.0\ndescription Kernel-public storage data service\nlayer kernel-public\nconcurrency 1\nartifact libstorage_data.so\nprovide /kernel/storage 1 {\n  description storage backend\n  rpc ping(bytes) -> bytes\n}\n",
        "libstorage_data.so",
        b"storage-data-binary",
    );
    let kp_outcome = repo
        .publish_package(&kernel_public, PublishRequest::builtin_system())
        .unwrap();
    assert_eq!(kp_outcome.revision, 1);
    let kp_entry = &kp_outcome.entry;
    assert_eq!(kp_entry.layer, Layer::KernelPublic);
    assert_eq!(kp_entry.trust_class, TrustClass::System);
    assert_eq!(kp_entry.api_min, 11);
    assert_eq!(kp_entry.api_max, 11);
    assert_eq!(kp_entry.capabilities, CAP_SYNC | CAP_KERNEL_SERVICE);
    assert_eq!(
        kp_entry.platform,
        format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
    );

    let kernel_internal = write_manifest_package(
        &parent,
        "cli-control",
        "plugin cli-control 0.1.0\ndescription Kernel-internal control\nlayer kernel-internal\nmount /system/cli-control\nprovide /system/cli/status 1 {\n  description legacy status\n  rpc status(bytes) -> bytes\n}\n",
        "libcli_control.so",
        b"cli-control-binary",
    );
    let ki_outcome = repo
        .publish_package(&kernel_internal, PublishRequest::builtin_system())
        .unwrap();
    assert_eq!(ki_outcome.revision, 2);
    assert_eq!(ki_outcome.entry.layer, Layer::KernelInternal);
    assert_eq!(ki_outcome.entry.trust_class, TrustClass::System);
    assert_eq!(ki_outcome.entry.api_min, 11);
    assert_eq!(ki_outcome.entry.api_max, 11);
    assert_eq!(ki_outcome.entry.capabilities, CAP_SYNC);

    // Invalid layer metadata fails closed.
    let bad_api = write_manifest_package(
        &parent,
        "bad-api",
        "plugin bad-api 0.1.0\ndescription Bad kernel public API\nlayer kernel-public\napi_min 1\napi_max 9\nartifact libbad_api.so\nprovide /kernel/bad 1 {\n  description bad\n  rpc ping(bytes) -> bytes\n}\n",
        "libbad_api.so",
        b"bad",
    );
    let error = repo
        .publish_package(&bad_api, PublishRequest::builtin_system())
        .unwrap_err();
    assert!(error.to_string().contains("HostApi v11"), "{error}");
    // The v11-only floor applies to every layer, including v-kernel: a
    // spanning 9..=11 range with a legacy lower bound is rejected too.
    let bad_api_vk = write_manifest_package(
        &parent,
        "bad-api-vk",
        "plugin bad-api-vk 0.1.0\ndescription Bad v-kernel API\nlayer v-kernel\napi_min 9\napi_max 11\nartifact libbad_api_vk.so\nprovide /demo/badvk 1 {\n  description bad\n  rpc ping(bytes) -> bytes\n}\n",
        "libbad_api_vk.so",
        b"bad",
    );
    let error = repo.publish_external(&bad_api_vk, None).unwrap_err();
    assert!(error.to_string().contains("HostApi v11"), "{error}");
    let bad_caps = write_manifest_package(
        &parent,
        "bad-caps",
        "plugin bad-caps 0.1.0\ndescription Bad kernel public caps\nlayer kernel-public\ncapabilities 1\nartifact libbad_caps.so\nprovide /kernel/badcaps 1 {\n  description bad\n  rpc ping(bytes) -> bytes\n}\n",
        "libbad_caps.so",
        b"bad",
    );
    let error = repo
        .publish_package(&bad_caps, PublishRequest::builtin_system())
        .unwrap_err();
    assert!(error.to_string().contains("CAP_KERNEL_SERVICE"), "{error}");
    let ordinary_kp = write_manifest_package(
        &parent,
        "ordinary-kp",
        "plugin ordinary-kp 0.1.0\ndescription Ordinary kernel public\nlayer kernel-public\nartifact libordinary_kp.so\nprovide /kernel/ordinary 1 {\n  description bad\n  rpc ping(bytes) -> bytes\n}\n",
        "libordinary_kp.so",
        b"bad",
    );
    let error = repo
        .publish_package(&ordinary_kp, PublishRequest::builtin_ordinary())
        .unwrap_err();
    assert!(error.to_string().contains("trust"), "{error}");

    let facade = write_manifest_package(
        &parent,
        "facade",
        "plugin storage 0.1.0\ndescription Per-v-kernel storage facade\nmount /demo/storage\nlayer v-kernel\nrequires kernel storage-data 1\nconcurrency 1\nartifact libstorage.so\nprovide /test/svc/storage 1 {\n  description facade\n  rpc ping(bytes) -> bytes\n}\n",
        "libstorage.so",
        b"facade-binary",
    );
    let facade_outcome = repo.publish_external(&facade, None).unwrap();
    assert_eq!(facade_outcome.revision, 3);
    assert_eq!(facade_outcome.entry.requires.len(), 1);
    assert_eq!(
        facade_outcome.entry.requires[0],
        Requirement::new("storage-data", 1).unwrap()
    );

    let missing_req = write_package(
        &parent,
        "missing-req",
        "needs-ghost",
        "0.1.0",
        "mount /demo/needs-ghost\nrequires kernel ghost 1",
        b"x",
    );
    let error = repo.publish_external(&missing_req, None).unwrap_err();
    assert!(
        error.to_string().contains("not present in the catalog"),
        "{error}"
    );
    let version_req = write_package(
        &parent,
        "version-req",
        "needs-newer",
        "0.1.0",
        "mount /demo/needs-newer\nrequires kernel storage-data 2",
        b"x",
    );
    let error = repo.publish_external(&version_req, None).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("only provides kernel API version 1"),
        "{error}"
    );
    let non_public_req = write_package(
        &parent,
        "non-public-req",
        "needs-internal",
        "0.1.0",
        "mount /demo/needs-internal\nrequires kernel cli-control 1",
        b"x",
    );
    let error = repo.publish_external(&non_public_req, None).unwrap_err();
    assert!(
        error.to_string().contains("expected kernel-public"),
        "{error}"
    );

    // Resolve the facade pin against head with kernel_services selection.
    let rev = repo.list_entries(None).unwrap();
    let facade_entry = rev
        .entries
        .iter()
        .find(|entry| entry.plugin_id == "storage")
        .unwrap()
        .clone();
    let kp_entry_head = rev
        .entries
        .iter()
        .find(|entry| entry.plugin_id == "storage-data")
        .unwrap()
        .clone();
    let mut pins = BTreeMap::new();
    pins.insert("storage".to_string(), facade_entry.to_pin());
    let selected = vec!["storage-data".to_string()];
    let resolved = repo
        .resolve_pins_with_selection(3, &pins, Some(&selected))
        .unwrap();
    assert_eq!(resolved.revision, 3);
    assert_eq!(resolved.kernel_services, Some(selected.clone()));
    let resolved_pkg: &ResolvedPackage = resolved.packages.get("storage").unwrap();
    assert_eq!(resolved_pkg.entry.version, "0.1.0");
    assert_eq!(
        resolved_pkg.artifact_path,
        resolved_pkg.package_path.clone() + "/libstorage.so"
    );
    assert_eq!(resolved_pkg.artifact_size, b"facade-binary".len() as u64);
    assert_eq!(
        resolved_pkg.manifest_size,
        fs::metadata(resolved_pkg.manifest_path.as_str())
            .unwrap()
            .len()
    );
    assert!(resolved_pkg
        .package_path
        .starts_with(repo.root().to_str().unwrap()));

    // Missing selection rejects the facade's kernel requirement.
    let error = repo
        .resolve_pins_with_selection(3, &pins, Some(&[]))
        .unwrap_err();
    assert!(error.to_string().contains("not selected"), "{error}");
    // Unknown selected service rejects.
    let error = repo
        .resolve_pins_with_selection(3, &pins, Some(&["ghost".to_string()]))
        .unwrap_err();
    assert!(
        error.to_string().contains("not present in revision"),
        "{error}"
    );
    // Selecting a non-kernel-public plugin rejects.
    let error = repo
        .resolve_pins_with_selection(3, &pins, Some(&["storage".to_string()]))
        .unwrap_err();
    assert!(
        error.to_string().contains("expected kernel-public/system"),
        "{error}"
    );
    // Requirements-only resolution (no selection) still validates the catalog service.
    repo.resolve_pins(3, &pins).unwrap();

    // Pin identity mismatches fail closed.
    let mut wrong_interface = facade_entry.to_pin();
    wrong_interface.interface_hash = "0".repeat(16);
    let error = repo
        .resolve_pin(3, "storage", &wrong_interface)
        .unwrap_err();
    assert!(error.to_string().contains("interface_hash"), "{error}");
    let mut wrong_schema = facade_entry.to_pin();
    wrong_schema.state_schema = 2;
    let error = repo.resolve_pin(3, "storage", &wrong_schema).unwrap_err();
    assert!(error.to_string().contains("state_schema"), "{error}");
    let mut wrong_hash = facade_entry.to_pin();
    wrong_hash.artifact_sha256 = "a".repeat(64);
    let error = repo.resolve_pin(3, "storage", &wrong_hash).unwrap_err();
    assert!(error.to_string().contains("artifact_sha256"), "{error}");
    let mut kernel_public_pin = kp_entry_head.to_pin();
    kernel_public_pin.interface_hash = "0".repeat(16);
    let error = repo
        .resolve_pin(3, "storage-data", &kernel_public_pin)
        .unwrap_err();
    assert!(error.to_string().contains("interface_hash"), "{error}");

    // Unknown plugin pin and invalid pin fail clearly.
    let mut missing_pins = BTreeMap::new();
    missing_pins.insert("ghost".to_string(), facade_entry.to_pin());
    let error = repo.resolve_pins(3, &missing_pins).unwrap_err();
    assert!(
        error.to_string().contains("not present in revision"),
        "{error}"
    );
    let mut invalid_pin = facade_entry.to_pin();
    invalid_pin.interface_hash = "short".into();
    let error = repo.resolve_pin(3, "storage", &invalid_pin).unwrap_err();
    assert!(error.to_string().contains("16 lowercase hex"), "{error}");

    // Platform mismatch.
    let other_platform = write_package(
        &parent,
        "other-platform",
        "other-platform",
        "0.1.0",
        "mount /demo/other-platform\nplatform other-os",
        b"x",
    );
    let other_outcome = repo.publish_external(&other_platform, None).unwrap();
    let error = repo
        .resolve_pin(4, "other-platform", &other_outcome.entry.to_pin())
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("not compatible with host platform"),
        "{error}"
    );

    // Corrupt package detection: flip a byte in the facade artifact (same size).
    let artifact_path = PathBuf::from(&resolved_pkg.artifact_path);
    let mut bytes = fs::read(&artifact_path).unwrap();
    bytes[0] ^= 0xff;
    fs::write(&artifact_path, bytes).unwrap();
    let error = repo
        .resolve_pin(3, "storage", &facade_entry.to_pin())
        .unwrap_err();
    assert!(
        error.to_string().contains("hash mismatch") || error.to_string().contains("corrupt"),
        "{error}"
    );
    // Missing artifact file fails closed.
    let missing_path = PathBuf::from(&resolved_pkg.artifact_path);
    fs::remove_file(&missing_path).unwrap();
    let error = repo
        .resolve_pin(3, "storage", &facade_entry.to_pin())
        .unwrap_err();
    assert!(
        error.to_string().contains("missing") || error.to_string().contains("corrupt"),
        "{error}"
    );
}

#[test]
fn gc_protects_pinned_loaded_and_recent_with_grace_behavior() {
    let env = TestEnv::new("gc");
    let (repo, _) = env.init();
    let parent = env.base().join("packages");
    let mut entries_by_version: BTreeMap<String, Entry> = BTreeMap::new();
    let mut last_entry: Option<Entry> = None;
    for index in 1..=8 {
        let version = format!("0.{index}.0");
        let bytes = format!("artifact-version-{index}");
        let pkg = write_package(
            &parent,
            &format!("app-{index}"),
            "app",
            &version,
            "mount /demo/app",
            bytes.as_bytes(),
        );
        let outcome = repo
            .publish_external(&pkg, Some(format!("publish {version}")))
            .unwrap();
        assert_eq!(outcome.revision, index);
        entries_by_version.insert(version, outcome.entry.clone());
        last_entry = Some(outcome.entry);
    }
    assert_eq!(repo.head().unwrap().revision, 8);
    let e1 = entries_by_version["0.1.0"].clone();
    let e2 = entries_by_version["0.2.0"].clone();
    let e3 = entries_by_version["0.3.0"].clone();
    let e4 = entries_by_version["0.4.0"].clone();
    let e5 = entries_by_version["0.5.0"].clone();
    let e6 = entries_by_version["0.6.0"].clone();
    let e7 = entries_by_version["0.7.0"].clone();
    let e8 = last_entry.unwrap();
    assert_eq!(e8.version, "0.8.0");
    let rels = [
        e1.package.clone(),
        e2.package.clone(),
        e3.package.clone(),
        e4.package.clone(),
        e5.package.clone(),
        e6.package.clone(),
        e7.package.clone(),
        e8.package.clone(),
    ];
    for rel in &rels {
        assert!(repo.root().join(rel).is_dir(), "missing {rel}");
    }

    let mut refs = GcRefs::default();
    refs.pinned_revisions.insert(1);
    refs.rollback_revisions.insert(5);
    refs.snapshot_revisions.insert(6);
    refs.pinned_packages.insert("app".into(), e2.to_pin());
    refs.loaded_packages.push(LoadedPackage {
        plugin_id: "app".into(),
        version: Some("0.3.0".into()),
        artifact_sha256: e3.artifact_sha256.clone(),
    });

    let head_bytes_before = fs::read(repo.root().join(".clevis-repo/head.json")).unwrap();
    let dry_plan = repo
        .gc(GcRequest {
            dry_run: true,
            retain_revisions: 2,
            grace_ms: 0,
            refs: refs.clone(),
        })
        .unwrap();
    assert!(dry_plan.dry_run);
    assert!(!dry_plan.executed);
    assert_eq!(dry_plan.head_revision, 8);
    for rev in [1u64, 5, 6, 7, 8] {
        assert!(
            dry_plan.protected_revisions.contains(&rev),
            "protected missing {rev}: {:?}",
            dry_plan.protected_revisions
        );
    }
    for rev in [0u64, 2, 3, 4] {
        assert!(
            dry_plan.retire_revisions.contains(&rev),
            "retire missing {rev}: {:?}",
            dry_plan.retire_revisions
        );
    }
    assert_eq!(dry_plan.referenced_revisions, vec![1, 5, 6]);
    assert!(dry_plan.removed_revisions.is_empty());
    assert!(dry_plan.removed_packages.is_empty());
    // Package protection: pinned e2 and loaded e3 survive even though revisions 2/3 are pruned.
    assert!(
        dry_plan.protected_packages.contains(&e2.package),
        "{:?}",
        dry_plan.protected_packages
    );
    assert!(
        dry_plan.protected_packages.contains(&e3.package),
        "{:?}",
        dry_plan.protected_packages
    );
    assert!(dry_plan.kept_packages.contains(&e1.package));
    assert!(dry_plan.kept_packages.contains(&e5.package));
    assert!(dry_plan.kept_packages.contains(&e6.package));
    assert!(dry_plan.kept_packages.contains(&e7.package));
    assert!(dry_plan.kept_packages.contains(&e8.package));
    assert!(
        dry_plan.retire_packages.contains(&e4.package),
        "{:?}",
        dry_plan.retire_packages
    );
    assert!(!dry_plan.retire_packages.contains(&e2.package));
    assert!(!dry_plan.retire_packages.contains(&e3.package));
    assert!(dry_plan.retire_revisions.contains(&0));
    assert!(dry_plan.reclaimable_bytes > 0);
    assert_eq!(dry_plan.reclaimed_bytes, 0);
    // Dry-run changed nothing.
    assert_eq!(
        fs::read(repo.root().join(".clevis-repo/head.json")).unwrap(),
        head_bytes_before
    );
    for rev in 0..=8u64 {
        assert!(repo
            .root()
            .join(format!(".clevis-repo/revisions/{rev:06}.json"))
            .exists());
    }
    assert!(repo.root().join(&e4.package).is_dir());

    let apply = repo
        .gc(GcRequest {
            dry_run: false,
            retain_revisions: 2,
            grace_ms: 0,
            refs: refs.clone(),
        })
        .unwrap();
    assert!(apply.executed);
    assert_eq!(apply.head_revision, 8);
    assert_eq!(apply.removed_revisions, vec![0, 2, 3, 4]);
    assert_eq!(apply.removed_packages, vec![e4.package.clone()]);
    assert_eq!(
        fs::read(repo.root().join(".clevis-repo/head.json")).unwrap(),
        head_bytes_before
    );
    assert!(!repo
        .root()
        .join(".clevis-repo/revisions/000002.json")
        .exists());
    assert!(!repo.root().join(&e4.package).exists());
    // Pinned/loaded packages still verify after their revisions were pruned.
    verify_package(repo.root(), &e2).unwrap();
    verify_package(repo.root(), &e3).unwrap();
    for rel in [
        &e1.package,
        &e2.package,
        &e3.package,
        &e5.package,
        &e6.package,
        &e7.package,
        &e8.package,
    ] {
        assert!(
            repo.root().join(rel).is_dir(),
            "protected package removed {rel}"
        );
    }
    assert!(repo
        .root()
        .join(".clevis-repo/revisions/000001.json")
        .is_file());
    assert!(repo
        .root()
        .join(".clevis-repo/revisions/000005.json")
        .is_file());
    assert!(repo
        .root()
        .join(".clevis-repo/revisions/000006.json")
        .is_file());
    assert!(repo
        .root()
        .join(".clevis-repo/revisions/000007.json")
        .is_file());
    assert!(repo
        .root()
        .join(".clevis-repo/revisions/000008.json")
        .is_file());

    // Grace period protects freshly unreferenced package/revision from GC.
    let pkg9 = write_package(
        &parent,
        "app-9",
        "app",
        "0.9.0",
        "mount /demo/app",
        b"artifact-version-9",
    );
    let outcome9 = repo.publish_external(&pkg9, None).unwrap();
    assert_eq!(outcome9.revision, 9);
    let e9 = outcome9.entry.clone();
    let rolled = repo.rollback(8, None).unwrap();
    assert_eq!(rolled.revision, 10);
    // Head now references 0.8.0; package 0.9.0 is unreferenced; retain=1 keeps only head 10.
    let grace_plan = repo
        .gc(GcRequest {
            dry_run: true,
            retain_revisions: 1,
            grace_ms: 60_000,
            refs: GcRefs::default(),
        })
        .unwrap();
    assert!(
        grace_plan.retire_packages.is_empty(),
        "{:?}",
        grace_plan.retire_packages
    );
    assert!(
        grace_plan.skipped_grace_packages.contains(&e9.package),
        "{:?}",
        grace_plan.skipped_grace_packages
    );
    assert!(grace_plan.skipped_grace_revisions.contains(&9));
    assert!(!grace_plan.retire_revisions.contains(&9));

    // With grace 0 the fresh orphan is retired.
    let zero_grace = repo
        .gc(GcRequest {
            dry_run: true,
            retain_revisions: 1,
            grace_ms: 0,
            refs: GcRefs::default(),
        })
        .unwrap();
    assert!(zero_grace.retire_packages.contains(&e9.package));
    assert!(zero_grace.retire_revisions.contains(&9));

    // Invalid GC requests/references fail clearly.
    let error = repo
        .gc(GcRequest {
            dry_run: true,
            retain_revisions: 0,
            grace_ms: 0,
            refs: GcRefs::default(),
        })
        .unwrap_err();
    assert!(
        error.to_string().contains("retain_revisions must be >= 1"),
        "{error}"
    );
    let mut bad_refs = GcRefs::default();
    bad_refs.pinned_revisions.insert(999);
    let error = repo
        .gc(GcRequest {
            dry_run: true,
            retain_revisions: 2,
            grace_ms: 0,
            refs: bad_refs,
        })
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("pinned_revisions revision 999 does not exist"),
        "{error}"
    );
}

#[test]
fn corrupt_repository_metadata_fails_closed() {
    let env = TestEnv::new("corrupt");
    let (repo, data_dir) = env.init();
    let parent = env.base().join("packages");
    let pkg = write_package(&parent, "a", "app", "0.1.0", "mount /demo/app", b"payload");
    repo.publish_external(&pkg, None).unwrap();
    let repo_root = repo.root().to_path_buf();
    let revision_path = repo_root.join(".clevis-repo/revisions/000001.json");
    let head_path = repo_root.join(".clevis-repo/head.json");
    let format_path = repo_root.join(".clevis-repo/format.json");
    let revision_original = fs::read(&revision_path).unwrap();
    let head_original = fs::read(&head_path).unwrap();
    let format_original = fs::read(&format_path).unwrap();

    // Byte-level revision tampering without updating head is detected by sha check.
    let mut tampered = revision_original.clone();
    tampered[0] = if tampered[0] == b'{' { b'[' } else { b'{' };
    fs::write(&revision_path, &tampered).unwrap();
    let error = Repo::open_data_dir(&data_dir).unwrap_err();
    assert!(error.to_string().contains("hash mismatch"), "{error}");
    fs::write(&revision_path, &revision_original).unwrap();

    // Head sha tampering is detected.
    let mut head_json: Value = serde_json::from_slice(&head_original).unwrap();
    head_json["revision_sha256"] = Value::String("0".repeat(64));
    fs::write(&head_path, serde_json::to_vec_pretty(&head_json).unwrap()).unwrap();
    let error = Repo::open_data_dir(&data_dir).unwrap_err();
    assert!(error.to_string().contains("hash mismatch"), "{error}");
    fs::write(&head_path, &head_original).unwrap();

    // Structural revision corruption with a matching head hash fails validation.
    let mut bad_revision: Value = serde_json::from_slice(&revision_original).unwrap();
    bad_revision["parent"] = Value::Null;
    bad_revision["revision"] = Value::from(2);
    let bad_bytes = serde_json::to_vec_pretty(&bad_revision).unwrap();
    fs::write(&revision_path, &bad_bytes).unwrap();
    let mut head_json: Value = serde_json::from_slice(&head_original).unwrap();
    head_json["revision_sha256"] = Value::String(sha256_hex(&bad_bytes));
    fs::write(&head_path, serde_json::to_vec_pretty(&head_json).unwrap()).unwrap();
    let error = Repo::open_data_dir(&data_dir).unwrap_err();
    assert!(
        error.to_string().contains("linear history") || error.to_string().contains("corrupt"),
        "{error}"
    );
    fs::write(&revision_path, &revision_original).unwrap();
    fs::write(&head_path, &head_original).unwrap();

    // Unsupported format version fails closed.
    let mut format_json: Value = serde_json::from_slice(&format_original).unwrap();
    format_json["format_version"] = Value::from(99);
    fs::write(
        &format_path,
        serde_json::to_vec_pretty(&format_json).unwrap(),
    )
    .unwrap();
    let error = Repo::open_data_dir(&data_dir).unwrap_err();
    assert!(error.to_string().contains("format_version 99"), "{error}");
    fs::write(&format_path, &format_original).unwrap();

    // Missing head file fails closed rather than rebuilding silently.
    fs::remove_file(&head_path).unwrap();
    let error = Repo::open_data_dir(&data_dir).unwrap_err();
    assert!(
        error.to_string().contains("missing") || error.to_string().contains("corrupt"),
        "{error}"
    );
    fs::write(&head_path, &head_original).unwrap();
    Repo::open_data_dir(&data_dir).unwrap();
}

#[test]
fn concurrent_publishes_serialize_without_lost_updates() {
    let env = TestEnv::new("concurrent");
    let (repo, data_dir) = env.init();
    let parent = env.base().join("packages");
    let mut packages = Vec::new();
    for index in 0..4 {
        let id = format!("worker-{index}");
        packages.push((
            id.clone(),
            write_package(
                &parent,
                &id,
                &id,
                "0.1.0",
                &format!("mount /demo/{id}"),
                id.as_bytes(),
            ),
        ));
    }
    let barrier = Arc::new(Barrier::new(packages.len()));
    let mut handles = Vec::new();
    for (_id, pkg) in packages {
        let data_dir = data_dir.clone();
        let barrier = barrier.clone();
        handles.push(std::thread::spawn(move || {
            let repo = Repo::open_data_dir(&data_dir).unwrap();
            barrier.wait();
            repo.publish_external(&pkg, None)
        }));
    }
    let mut revisions = Vec::new();
    for handle in handles {
        let outcome = handle.join().unwrap().unwrap();
        assert!(outcome.head_changed);
        assert!(!outcome.unchanged);
        revisions.push(outcome.revision);
    }
    revisions.sort();
    assert_eq!(revisions, vec![1, 2, 3, 4]);
    let reopened = Repo::open_data_dir(&data_dir).unwrap();
    let head = reopened.head().unwrap();
    assert_eq!(head.revision, 4);
    assert_eq!(reopened.list_revisions().unwrap(), vec![0, 1, 2, 3, 4]);
    let list = reopened.list_entries(None).unwrap();
    assert_eq!(list.entries.len(), 4);
    let head_bytes = fs::read(reopened.root().join(".clevis-repo/revisions/000004.json")).unwrap();
    assert_eq!(head.revision_sha256, sha256_hex(&head_bytes));
    for rev in 1..=4u64 {
        let parsed: Value = serde_json::from_slice(
            &fs::read(
                reopened
                    .root()
                    .join(format!(".clevis-repo/revisions/{rev:06}.json")),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(parsed["parent"], rev - 1);
    }
    // No staging temp dirs remain under .clevis-packages.
    let packages_root = reopened.root().join(".clevis-packages");
    for plugin in fs::read_dir(&packages_root).unwrap() {
        let plugin = plugin.unwrap();
        if !plugin.path().is_dir() {
            continue;
        }
        for child in fs::read_dir(plugin.path()).unwrap() {
            let child = child.unwrap();
            let name = child.file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with(".tmp-"), "leftover staging dir {name}");
        }
    }
    let _ = (&repo, &env);
}

#[test]
fn import_legacy_edges_and_duplicate_mounts() {
    let env = TestEnv::new("legacy-edges");

    // Bundle at legacy root is rejected.
    let bundle_root = env.base().join("bundle-tree");
    fs::create_dir_all(&bundle_root).unwrap();
    fs::write(
        bundle_root.join("bundle.clevis"),
        "bundle b 0.1.0\ndescription b\nplugins {\n}\n",
    )
    .unwrap();
    let (repo, _) = env.init();
    let error = repo.import_legacy(&bundle_root, None).unwrap_err();
    assert!(
        error.to_string().contains("bundle import is not supported"),
        "{error}"
    );

    // Duplicate id is rejected and head stays at revision 0.
    let dup_id = env.base().join("dup-id");
    write_package(
        &dup_id.join("sys"),
        "one",
        "dup",
        "0.1.0",
        "mount /demo/one",
        b"a",
    );
    write_package(
        &dup_id.join("example"),
        "two",
        "dup",
        "0.1.0",
        "mount /demo/two",
        b"b",
    );
    let error = repo.import_legacy(&dup_id, None).unwrap_err();
    assert!(error.to_string().contains("duplicate plugin id"), "{error}");
    assert_eq!(repo.head().unwrap().revision, 0);

    // Duplicate mount across plugins is rejected.
    let dup_mount = env.base().join("dup-mount");
    write_package(
        &dup_mount.join("example"),
        "one",
        "mount-one",
        "0.1.0",
        "mount /demo/shared",
        b"a",
    );
    write_package(
        &dup_mount.join("example"),
        "two",
        "mount-two",
        "0.1.0",
        "mount /demo/shared",
        b"b",
    );
    let error = repo.import_legacy(&dup_mount, None).unwrap_err();
    assert!(error.to_string().contains("duplicate mount"), "{error}");

    // Reserved host/cli ids and wrongly-located system ids are rejected.
    let reserved = env.base().join("reserved");
    write_package(
        &reserved.join("example"),
        "host",
        "host",
        "0.1.0",
        "mount /demo/host",
        b"a",
    );
    let error = repo.import_legacy(&reserved, None).unwrap_err();
    assert!(error.to_string().contains("reserved"), "{error}");

    let misplaced_system = env.base().join("misplaced");
    write_package(
        &misplaced_system.join("example"),
        "cli-control",
        "cli-control",
        "0.1.0",
        "mount /demo/cli",
        b"a",
    );
    let error = repo.import_legacy(&misplaced_system, None).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("must be located under sys/** or common/**"),
        "{error}"
    );

    // Missing legacy directory is a clear error on a fresh repository.
    let error = repo
        .import_legacy(&env.base().join("does-not-exist"), None)
        .unwrap_err();
    assert!(
        error.to_string().contains("io error") || error.to_string().contains("does not exist"),
        "{error}"
    );

    // Importing into a non-empty repository is refused.
    let valid = write_package(
        &env.base().join("valid-tree").join("example"),
        "ok",
        "ok-plugin",
        "0.1.0",
        "mount /demo/ok",
        b"a",
    );
    let _ = valid;
    let outcome = repo
        .import_legacy(&env.base().join("valid-tree"), None)
        .unwrap();
    assert_eq!(outcome.revision, 1);
    let error = repo
        .import_legacy(&env.base().join("valid-tree"), None)
        .unwrap_err();
    assert!(
        error.to_string().contains("requires an empty repository"),
        "{error}"
    );
    assert_eq!(repo.head().unwrap().revision, 1);
}

#[test]
fn pins_document_and_gc_refs_document_shapes() {
    let env = TestEnv::new("docs");
    let (repo, _) = env.init();
    let parent = env.base().join("packages");
    let pkg = write_package(
        &parent,
        "doc-pkg",
        "doc-pkg",
        "0.1.0",
        "mount /demo/doc-pkg",
        b"doc",
    );
    let outcome = repo.publish_external(&pkg, None).unwrap();
    let pins = clevis_repo::PinsDocument {
        format_version: FORMAT_VERSION,
        kernel_services: None,
        pins: BTreeMap::from([("doc-pkg".to_string(), outcome.entry.to_pin())]),
    };
    let pins_json = serde_json::to_string(&pins).unwrap();
    assert!(pins_json.contains("\"kernel_services\"") == false);
    let parsed: clevis_repo::PinsDocument = serde_json::from_str(&pins_json).unwrap();
    parsed.validate(Path::new("pins.json")).unwrap();

    let refs = GcRefs {
        pinned_revisions: BTreeSet::from([1]),
        ..GcRefs::default()
    };
    let doc = clevis_repo::GcRefsDocument {
        format_version: FORMAT_VERSION,
        pinned_revisions: refs.pinned_revisions.clone(),
        rollback_revisions: BTreeSet::new(),
        snapshot_revisions: BTreeSet::new(),
        loaded_revisions: BTreeSet::new(),
        pinned_packages: BTreeMap::new(),
        loaded_packages: Vec::new(),
    };
    let doc_path = env.base().join("refs.json");
    fs::write(&doc_path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    let loaded = clevis_repo::GcRefsDocument::read_file(&doc_path).unwrap();
    assert_eq!(loaded.into_refs().pinned_revisions, BTreeSet::from([1]));
    let _ = PluginPin::new(
        Layer::VKernel,
        TrustClass::Ordinary,
        outcome.entry.artifact_sha256.clone(),
        outcome.entry.manifest_sha256.clone(),
        outcome.entry.interface_hash.clone(),
        1,
    );
}
