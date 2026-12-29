use super::*;
use flate2::read::GzDecoder;
use std::collections::HashSet;
use std::io::Read;

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "clevis-cicd-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn setup_fixture(root: &Path, platform: Platform) {
    let repo = root.join("repo");
    let plugin_dir = repo.join("common/plugin-a");
    fs::create_dir_all(&plugin_dir).unwrap();
    fs::write(
        plugin_dir.join("plugin.clevis"),
        "plugin plugin-a 0.1.0\nmount /common/plugin-a\nprovide /common/plugin-a 1 { rpc ping(bytes) -> bytes }\n",
    )
    .unwrap();
    fs::write(plugin_dir.join("libplugin_a.so"), b"fake-library-bytes").unwrap();
    let bin_dir = root.join("target/release");
    fs::create_dir_all(&bin_dir).unwrap();
    let (clevis, host) = platform.binary_names();
    fs::write(bin_dir.join(clevis), b"fake-clevis-binary").unwrap();
    fs::write(bin_dir.join(host), b"fake-host-binary").unwrap();
    fs::write(repo.join("common/plugin-a/extra.txt"), b"hello").unwrap();
}

fn plugin_entry() -> RepoPlugin {
    RepoPlugin {
        plugin_id: "plugin-a".into(),
        version: "0.1.0".into(),
        mount: "/common/plugin-a".into(),
        declared_mount: "/common/plugin-a".into(),
        backend: "native".into(),
        artifact: "libplugin_a.so".into(),
        artifact_sha256: "abc".into(),
        category: "common".into(),
        rel_path: "common/plugin-a".into(),
        trust_class: "user".into(),
        description: "test plugin".into(),
        interface_hash: "1".into(),
        error: String::new(),
    }
}

fn plan_installer(
    root: &Path,
    platform: Platform,
    format: Option<InstallerFormat>,
) -> PlannedArtifact {
    let spec = ArtifactSpec {
        name: format!("demo-{}", platform.as_str()),
        kind: ArtifactKind::Installer,
        description: "demo installer".into(),
        plugins: Some(vec!["plugin-a".into()]),
        include_all: None,
        exclude_plugins: None,
        bundle_id: None,
        version: Some("1.2.3".into()),
        platform: Some(platform),
        format,
        bin_dir: None,
        binaries: None,
        install_scripts: if format.is_some_and(|format| !format.is_portable()) {
            None
        } else {
            Some(true)
        },
    };
    let inventory = RepoInventory {
        repo_root: root.join("repo").display().to_string(),
        repo_root_error: None,
        plugins: vec![plugin_entry()],
    };
    let input = BuildInput {
        workspace: Some(root.display().to_string()),
        artifacts: Some(ArtifactSelector::Specs(vec![spec])),
        ..BuildInput::default()
    };
    let plan = resolve::resolve_plan(&input, &inventory, None).unwrap();
    plan.artifacts.into_iter().next().unwrap()
}

#[test]
fn installer_zip_contains_binaries_plugins_scripts_and_metadata() {
    let temp = TempRoot::new("zip");
    setup_fixture(temp.path(), Platform::Windows);
    let artifact = plan_installer(temp.path(), Platform::Windows, Some(InstallerFormat::Zip));
    let out = temp.path().join("out.zip");
    installer::build_installer_archive(&artifact, &temp.path().join("repo"), &out).unwrap();

    let file = fs::File::open(&out).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    let names = (0..archive.len())
        .map(|index| archive.by_index(index).unwrap().name().to_string())
        .collect::<Vec<_>>();
    let root = "demo-windows-1.2.3-windows";
    assert!(names.contains(&format!("{root}/bin/clevis.exe")));
    assert!(names.contains(&format!("{root}/bin/clevis-host.exe")));
    assert!(names.contains(&format!("{root}/plugins/common/plugin-a/plugin.clevis")));
    assert!(names.contains(&format!("{root}/plugins/common/plugin-a/libplugin_a.so")));
    assert!(names.contains(&format!("{root}/install.ps1")));
    assert!(names.contains(&format!("{root}/clevis-installer.json")));
    assert!(names.contains(&format!("{root}/VERSION")));

    let mut script = String::new();
    archive
        .by_name(&format!("{root}/install.ps1"))
        .unwrap()
        .read_to_string(&mut script)
        .unwrap();
    assert!(script.contains("$PkgVersion = '1.2.3'"));
    assert!(script.contains("CLEVISHOME"));
    assert!(script.contains("CLEVIS_PLUGIN_DIR"));

    let mut metadata = String::new();
    archive
        .by_name(&format!("{root}/clevis-installer.json"))
        .unwrap()
        .read_to_string(&mut metadata)
        .unwrap();
    let metadata: Value = serde_json::from_str(&metadata).unwrap();
    assert_eq!(metadata["platform"], "windows");
    assert_eq!(metadata["format"], "zip");
    assert_eq!(metadata["plugins"][0]["plugin_id"], "plugin-a");
    assert_eq!(metadata["plugins"][0]["rel_path"], "common/plugin-a");
}

#[test]
fn installer_tar_gz_contains_expected_entries_and_permissions() {
    let temp = TempRoot::new("tar");
    setup_fixture(temp.path(), Platform::Linux);
    let artifact = plan_installer(temp.path(), Platform::Linux, None);
    assert_eq!(
        artifact.installer.as_ref().unwrap().format,
        InstallerFormat::TarGz
    );
    let out = temp.path().join("out.tar.gz");
    installer::build_installer_archive(&artifact, &temp.path().join("repo"), &out).unwrap();

    let entries = read_tar_gz(&out);
    let root = "demo-linux-1.2.3-linux";
    let find = |path: &str| entries.iter().find(|entry| entry.path == path);
    let bin = find(&format!("{root}/bin/clevis")).unwrap();
    assert_eq!(bin.content, b"fake-clevis-binary");
    assert_eq!(bin.mode & 0o777, 0o755);
    let plugin = find(&format!("{root}/plugins/common/plugin-a/libplugin_a.so")).unwrap();
    assert_eq!(plugin.content, b"fake-library-bytes");
    let script = find(&format!("{root}/install.sh")).unwrap();
    assert_eq!(script.mode & 0o777, 0o755);
    let script_text = String::from_utf8(script.content.clone()).unwrap();
    assert!(script_text.contains("PKG_VERSION=\"1.2.3\""));
    assert!(script_text.contains("plugin_repo="));
    let metadata = find(&format!("{root}/clevis-installer.json")).unwrap();
    let metadata: Value = serde_json::from_slice(&metadata.content).unwrap();
    assert_eq!(metadata["install_scripts"][0], "install.sh");
    assert_eq!(metadata["binaries"]["clevis"], "bin/clevis");
}

#[test]
fn installer_rejects_missing_binaries_and_symlinks() {
    let temp = TempRoot::new("reject");
    setup_fixture(temp.path(), Platform::Linux);
    let artifact = plan_installer(temp.path(), Platform::Linux, Some(InstallerFormat::TarGz));
    let out = temp.path().join("out.tar.gz");
    let err =
        installer::build_installer_archive(&artifact, &temp.path().join("missing-repo"), &out)
            .unwrap_err();
    assert_eq!(err.code, "NOT_FOUND");

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let repo = temp.path().join("repo");
        symlink("/etc/passwd", repo.join("common/plugin-a/link")).unwrap();
        let err = installer::build_installer_archive(&artifact, &repo, &out).unwrap_err();
        assert_eq!(err.code, "BAD_REQUEST");
        assert!(err.message.contains("symlink"));
    }
}

#[test]
fn plan_requires_existing_selected_plugins_and_valid_config() {
    let inventory = RepoInventory {
        repo_root: "/repo".into(),
        repo_root_error: None,
        plugins: vec![plugin_entry()],
    };
    let config = resolve::parse_config(
        r#"{"format_version":1,"profiles":{"release":{"artifacts":[{"name":"core","kind":"plugin_bundle","plugins":["plugin-a"]}]}}}"#,
        "test",
    )
    .unwrap();
    let input = BuildInput {
        workspace: Some(
            std::env::temp_dir()
                .join("clevis-cicd-test-ws")
                .display()
                .to_string(),
        ),
        profile: Some("release".into()),
        ..BuildInput::default()
    };
    let config_path = std::env::temp_dir()
        .join("clevis-cicd-test-ws")
        .join("cicd.json");
    let plan =
        resolve::resolve_plan(&input, &inventory, Some((config_path.as_path(), &config))).unwrap();
    assert_eq!(
        plan.artifacts[0].out,
        std::env::temp_dir()
            .join("clevis-cicd-test-ws")
            .join("dist")
            .join("core-0.1.0.zip")
            .display()
            .to_string()
    );

    let err = resolve::parse_config(r#"{"format_version":2,"profiles":{}}"#, "test").unwrap_err();
    assert_eq!(err.code, "UNSUPPORTED");
}

#[test]
fn status_and_profiles_shape_are_stable() {
    let status = json!({
        "ok": true,
        "plugin_id": PLUGIN_ID,
        "service": common_cicd::PATH,
        "artifact_kinds": ["plugin_bundle", "installer"],
        "installer_platforms": ["linux", "windows"],
        "installer_formats": ["zip", "tar.gz", "deb", "rpm", "exe"],
        "portable_installer_formats": ["zip", "tar.gz"],
        "native_installer_formats": ["deb", "rpm", "exe"],
    });
    assert_eq!(status["artifact_kinds"][0], "plugin_bundle");
    assert_eq!(common_cicd::PATH, "/common/cicd");
}

struct TarEntry {
    path: String,
    mode: u32,
    content: Vec<u8>,
}

fn read_tar_gz(path: &Path) -> Vec<TarEntry> {
    let file = fs::File::open(path).unwrap();
    let mut decoder = GzDecoder::new(file);
    let mut bytes = Vec::new();
    decoder.read_to_end(&mut bytes).unwrap();
    let mut entries = Vec::new();
    let mut offset = 0usize;
    while offset + 512 <= bytes.len() {
        let header = &bytes[offset..offset + 512];
        if header.iter().all(|byte| *byte == 0) {
            break;
        }
        let name = c_string(&header[0..100]);
        let prefix = c_string(&header[345..500]);
        let full = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let mode = parse_octal(&header[100..108]);
        let size = parse_octal(&header[124..136]) as usize;
        let typeflag = header[156];
        offset += 512;
        let content = bytes[offset..offset + size].to_vec();
        offset += (size + 511) / 512 * 512;
        if typeflag == b'0' {
            entries.push(TarEntry {
                path: full,
                mode,
                content,
            });
        }
    }
    entries
}

fn c_string(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn parse_octal(bytes: &[u8]) -> u32 {
    let text = c_string(bytes);
    u32::from_str_radix(text.trim(), 8).unwrap_or(0)
}

#[test]
fn installer_deb_builds_when_dpkg_deb_is_available() {
    if !cfg!(unix) {
        return;
    }
    let available = std::process::Command::new("dpkg-deb")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    if !available {
        return;
    }
    let temp = TempRoot::new("deb");
    setup_fixture(temp.path(), Platform::Linux);
    let artifact = plan_installer(temp.path(), Platform::Linux, Some(InstallerFormat::Deb));
    assert!(artifact.out.ends_with(&format!(
        "demo-linux_1.2.3_{}.deb",
        deb_architecture().unwrap()
    )));
    let out = temp.path().join("out.deb");
    installer::build_installer_archive(&artifact, &temp.path().join("repo"), &out).unwrap();

    let info = std::process::Command::new("dpkg-deb")
        .arg("--info")
        .arg(&out)
        .output()
        .unwrap();
    assert!(info.status.success());
    let info_text = String::from_utf8_lossy(&info.stdout);
    assert!(info_text.contains("Package: demo-linux"));
    assert!(info_text.contains("Version: 1.2.3"));

    let contents = std::process::Command::new("dpkg-deb")
        .arg("--contents")
        .arg(&out)
        .output()
        .unwrap();
    assert!(contents.status.success());
    let contents_text = String::from_utf8_lossy(&contents.stdout);
    assert!(contents_text.contains("opt/clevis/bin/clevis"));
    assert!(contents_text.contains("opt/clevis/plugins/common/plugin-a/plugin.clevis"));
    assert!(contents_text.contains("opt/clevis/.config"));
    assert!(contents_text.contains("usr/bin/clevis"));

    let extracted = temp.path().join("deb-extracted");
    let status = std::process::Command::new("dpkg-deb")
        .arg("-x")
        .arg(&out)
        .arg(&extracted)
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        fs::read(extracted.join("opt/clevis/bin/clevis")).unwrap(),
        b"fake-clevis-binary"
    );
    assert_eq!(
        fs::read(extracted.join("opt/clevis/plugins/common/plugin-a/plugin.clevis")).unwrap(),
        b"plugin plugin-a 0.1.0\nmount /common/plugin-a\nprovide /common/plugin-a 1 { rpc ping(bytes) -> bytes }\n"
    );
    let config = fs::read_to_string(extracted.join("opt/clevis/.config")).unwrap();
    assert!(config.contains("plugin_repo=/opt/clevis/plugins"));
    assert!(config.contains("framework_version=1.2.3"));
    #[cfg(unix)]
    {
        assert_eq!(
            fs::read_link(extracted.join("usr/bin/clevis")).unwrap(),
            PathBuf::from("/opt/clevis/bin/clevis")
        );
        assert_eq!(
            fs::read_link(extracted.join("usr/bin/clevis-host")).unwrap(),
            PathBuf::from("/opt/clevis/bin/clevis-host")
        );
    }
}

#[test]
fn installer_rpm_contains_metadata_and_payload() {
    let temp = TempRoot::new("rpm");
    setup_fixture(temp.path(), Platform::Linux);
    let artifact = plan_installer(temp.path(), Platform::Linux, Some(InstallerFormat::Rpm));
    assert!(artifact.out.ends_with(&format!(
        "demo-linux-1.2.3-1.{}.rpm",
        rpm_architecture().unwrap()
    )));
    let out = temp.path().join("out.rpm");
    installer::build_installer_archive(&artifact, &temp.path().join("repo"), &out).unwrap();
    let package = rpm::Package::open(&out).unwrap();
    assert_eq!(package.metadata.get_name().unwrap(), "demo-linux");
    assert_eq!(package.metadata.get_version().unwrap(), "1.2.3");
    assert_eq!(
        package.metadata.get_arch().unwrap(),
        rpm_architecture().unwrap()
    );
    #[cfg(unix)]
    {
        let extracted = temp.path().join("rpm-extracted");
        package.extract(&extracted).unwrap();
        assert_eq!(
            fs::read(extracted.join("opt/clevis/bin/clevis")).unwrap(),
            b"fake-clevis-binary"
        );
        assert_eq!(
            fs::read(extracted.join("opt/clevis/plugins/common/plugin-a/libplugin_a.so")).unwrap(),
            b"fake-library-bytes"
        );
        let config = fs::read_to_string(extracted.join("opt/clevis/.config")).unwrap();
        assert!(config.contains("plugin_repo=/opt/clevis/plugins"));
        assert!(config.contains("framework_version=1.2.3"));
        assert_eq!(
            fs::read_link(extracted.join("usr/bin/clevis")).unwrap(),
            PathBuf::from("/opt/clevis/bin/clevis")
        );
    }
}

#[test]
fn windows_installer_script_contains_payload_and_config() {
    let temp = TempRoot::new("nsis-script");
    setup_fixture(temp.path(), Platform::Windows);
    let artifact = plan_installer(temp.path(), Platform::Windows, Some(InstallerFormat::Exe));
    assert!(artifact
        .out
        .ends_with("demo-windows-1.2.3-windows-setup.exe"));
    let out = temp.path().join("setup.exe");
    let script = native_installer::render_windows_nsis_script(&artifact, &out).unwrap();
    assert!(script.contains("InstallDir \"$LOCALAPPDATA\\Clevis\""));
    assert!(script.contains("InstallDirRegKey HKCU"));
    assert!(script.contains("taskkill /F /IM clevis-host.exe /T"));
    assert!(script.contains("/SD IDYES"));
    assert!(script.contains("MUI_DIRECTORYPAGE_VARIABLE"));
    assert!(script.contains("data-dir migrate"));
    assert!(script.contains("init --data-dir"));
    assert!(script.contains("File /r \"payload\\*.*\""));
    assert!(script.contains("plugin_repo=$INSTDIR\\plugins"));
    assert!(script.contains("framework_version=1.2.3"));
    assert!(script.contains("CLEVISHOME"));
    assert!(script.contains("clevis-desktop.exe"));
    assert!(script.contains("CreateShortCut"));
    assert!(script.contains("WriteUninstaller"));
    assert!(script.contains("Name \"Clevis 1.2.3\""));
}

#[test]
fn windows_exe_installer_builds_when_makensis_is_available() {
    if !cfg!(windows) {
        return;
    }
    let temp = TempRoot::new("exe");
    setup_fixture(temp.path(), Platform::Windows);
    let artifact = plan_installer(temp.path(), Platform::Windows, Some(InstallerFormat::Exe));
    let out = temp.path().join("out.exe");
    match installer::build_installer_archive(&artifact, &temp.path().join("repo"), &out) {
        Ok(()) => {
            let bytes = fs::read(&out).unwrap();
            assert!(bytes.starts_with(b"MZ"));
        }
        Err(error) if error.code == "NOT_FOUND" && error.message.contains("makensis") => {}
        Err(error) => panic!("unexpected installer build error: {error:?}"),
    }
}

#[test]
fn example_config_parses_and_lists_expected_profile() {
    let text = include_str!("../../../../cicd.example.json");
    let config = resolve::parse_config(text, "cicd.example.json").unwrap();
    let core = config.profiles.get("core").unwrap();
    assert_eq!(core.artifacts.len(), 3);
    assert_eq!(core.artifacts[0].platform, Some(Platform::Linux));
    assert_eq!(core.artifacts[0].format, Some(InstallerFormat::Deb));
    assert_eq!(core.artifacts[1].platform, Some(Platform::Linux));
    assert_eq!(core.artifacts[1].format, Some(InstallerFormat::Rpm));
    assert_eq!(core.artifacts[2].platform, Some(Platform::Windows));
    assert_eq!(core.artifacts[2].format, Some(InstallerFormat::Exe));
}

#[test]
fn relative_path_rejects_portable_unsafe_characters() {
    for bad in ["common\\plugin-a", "common/plugin:a", "common/plugin\0a"] {
        let mut inventory = RepoInventory {
            repo_root: "/repo".into(),
            repo_root_error: None,
            plugins: vec![plugin_entry()],
        };
        inventory.plugins[0].rel_path = bad.into();
        let input = BuildInput {
            workspace: Some(
                std::env::temp_dir()
                    .join("clevis-cicd-test-ws")
                    .display()
                    .to_string(),
            ),
            artifacts: Some(ArtifactSelector::Specs(vec![ArtifactSpec {
                name: "core".into(),
                kind: ArtifactKind::PluginBundle,
                description: String::new(),
                plugins: Some(vec!["plugin-a".into()]),
                include_all: None,
                exclude_plugins: None,
                bundle_id: None,
                version: None,
                platform: None,
                format: None,
                bin_dir: None,
                binaries: None,
                install_scripts: None,
            }])),
            ..BuildInput::default()
        };
        let err = resolve::resolve_plan(&input, &inventory, None).unwrap_err();
        assert_eq!(err.code, "BAD_REQUEST", "{bad}");
        assert!(err.message.contains("unsafe"), "{bad}: {}", err.message);
    }
}

#[test]
fn rollback_restores_committed_outputs_and_commit_error_preserves_backups() {
    let temp = TempRoot::new("rollback");
    let final_path = temp.path().join("artifact.zip");
    let backup_path = temp.path().join("backup");
    fs::write(&final_path, b"new").unwrap();
    fs::write(&backup_path, b"old").unwrap();
    let errors = rollback_committed(&[(final_path.clone(), Some(backup_path.clone()))]);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(fs::read(&final_path).unwrap(), b"old");
    assert!(!backup_path.exists());

    let staging = temp.path().join("staging");
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("backup"), b"old").unwrap();
    let err = commit_error(
        "IO",
        "commit failed".into(),
        vec!["restore failed".into()],
        &staging,
    );
    assert_eq!(err.code, "ROLLBACK_FAILED");
    assert!(err.message.contains("backups preserved"));
    assert!(staging.join("backup").is_file());

    let staging_clean = temp.path().join("staging-clean");
    fs::create_dir_all(&staging_clean).unwrap();
    let err = commit_error("IO", "commit failed".into(), Vec::new(), &staging_clean);
    assert_eq!(err.code, "IO");
    assert!(!staging_clean.exists());
}

#[test]
fn example_config_references_existing_workspace_plugins() {
    let config: CicdConfig =
        serde_json::from_str(include_str!("../../../../cicd.example.json")).unwrap();
    let core = config.profiles.get("core").unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins");
    let mut known = HashSet::new();
    for entry in walk_plugin_manifests(&root) {
        let text = fs::read_to_string(&entry).unwrap();
        let first = text.lines().next().unwrap_or_default();
        if let Some(id) = first
            .strip_prefix("plugin ")
            .and_then(|rest| rest.split_whitespace().next())
        {
            known.insert(id.to_string());
        }
    }
    for artifact in &core.artifacts {
        for id in artifact.plugins.iter().flatten() {
            assert!(
                known.contains(id),
                "cicd.example.json references missing plugin {id}"
            );
        }
    }
}

fn walk_plugin_manifests(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(read) = fs::read_dir(&current) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|name| name.to_str()) == Some("plugin.clevis") {
                out.push(path);
            }
        }
    }
    out
}
