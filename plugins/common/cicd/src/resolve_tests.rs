use crate::model::*;
use crate::resolve::*;
use std::path::PathBuf;

use serde_json::json;

fn plugin(id: &str, mount: &str, rel_path: &str) -> RepoPlugin {
    RepoPlugin {
        plugin_id: id.into(),
        version: "0.1.0".into(),
        mount: mount.into(),
        declared_mount: mount.into(),
        backend: "native".into(),
        artifact: format!("lib{id}.so"),
        artifact_sha256: format!("sha-{id}"),
        category: "common".into(),
        rel_path: rel_path.into(),
        trust_class: "system".into(),
        description: String::new(),
        interface_hash: "1".into(),
        error: String::new(),
    }
}

fn inventory() -> RepoInventory {
    RepoInventory {
        repo_root: "/repo".into(),
        repo_root_error: None,
        plugins: vec![
            plugin("alpha", "/common/alpha", "common/alpha"),
            plugin("beta", "/common/beta", "common/beta"),
            plugin("gamma", "/system/gamma", "sys/gamma"),
        ],
    }
}

fn workspace() -> PathBuf {
    std::env::temp_dir().join("clevis-cicd-resolve-ws")
}

fn ws_path(parts: &[&str]) -> String {
    let mut path = workspace();
    for part in parts {
        path.push(part);
    }
    path.display().to_string()
}

fn input_with_specs(specs: Vec<ArtifactSpec>) -> BuildInput {
    BuildInput {
        workspace: Some(workspace().display().to_string()),
        artifacts: Some(ArtifactSelector::Specs(specs)),
        ..BuildInput::default()
    }
}

fn bundle_spec() -> ArtifactSpec {
    ArtifactSpec {
        name: "core".into(),
        kind: ArtifactKind::PluginBundle,
        description: String::new(),
        plugins: Some(vec!["alpha".into(), "beta".into()]),
        include_all: None,
        exclude_plugins: None,
        bundle_id: Some("clevis-core".into()),
        version: Some("1.2.3".into()),
        platform: None,
        format: None,
        bin_dir: None,
        binaries: None,
        install_scripts: None,
    }
}

#[test]
fn bundle_selection_preserves_explicit_order_and_plans_output() {
    let input = input_with_specs(vec![bundle_spec()]);
    let plan = resolve_plan(&input, &inventory(), None).unwrap();
    assert_eq!(plan.out_dir, ws_path(&["dist"]));
    assert_eq!(plan.artifacts.len(), 1);
    let artifact = &plan.artifacts[0];
    assert_eq!(artifact.kind, "plugin_bundle");
    assert_eq!(artifact.out, ws_path(&["dist", "core-1.2.3.zip"]));
    assert_eq!(
        artifact
            .plugins
            .iter()
            .map(|p| p.plugin_id.as_str())
            .collect::<Vec<_>>(),
        vec!["alpha", "beta"]
    );
    let bundle = artifact.bundle.as_ref().unwrap();
    assert_eq!(bundle.bundle_id, "clevis-core");
    assert_eq!(bundle.version, "1.2.3");
}

#[test]
fn include_all_and_exclusions_are_supported() {
    let spec = ArtifactSpec {
        name: "everything".into(),
        kind: ArtifactKind::PluginBundle,
        description: "all".into(),
        plugins: None,
        include_all: Some(true),
        exclude_plugins: Some(vec!["beta".into()]),
        bundle_id: None,
        version: None,
        platform: None,
        format: None,
        bin_dir: None,
        binaries: None,
        install_scripts: None,
    };
    let input = input_with_specs(vec![spec]);
    let plan = resolve_plan(&input, &inventory(), None).unwrap();
    assert_eq!(
        plan.artifacts[0]
            .plugins
            .iter()
            .map(|p| p.plugin_id.as_str())
            .collect::<Vec<_>>(),
        vec!["alpha", "gamma"]
    );
    assert_eq!(
        plan.artifacts[0].out,
        ws_path(&["dist", "everything-0.1.0.zip"])
    );
}

#[test]
fn installer_plan_resolves_binaries_and_defaults() {
    let spec = ArtifactSpec {
        name: "clevis-linux".into(),
        kind: ArtifactKind::Installer,
        description: String::new(),
        plugins: Some(vec!["gamma".into(), "alpha".into()]),
        include_all: None,
        exclude_plugins: None,
        bundle_id: None,
        version: Some("2.0.0".into()),
        platform: Some(Platform::Linux),
        format: None,
        bin_dir: Some("out/bin".into()),
        binaries: None,
        install_scripts: None,
    };
    let input = input_with_specs(vec![spec]);
    let plan = resolve_plan(&input, &inventory(), None).unwrap();
    let artifact = &plan.artifacts[0];
    assert_eq!(
        artifact.out,
        ws_path(&["dist", "clevis-linux-2.0.0-linux.tar.gz"])
    );
    let installer = artifact.installer.as_ref().unwrap();
    assert_eq!(installer.platform, Platform::Linux);
    assert_eq!(installer.format, InstallerFormat::TarGz);
    assert_eq!(installer.root_dir, "clevis-linux-2.0.0-linux");
    assert_eq!(installer.clevis_binary, ws_path(&["out", "bin", "clevis"]));
    assert_eq!(
        installer.clevis_host_binary,
        ws_path(&["out", "bin", "clevis-host"])
    );
    assert!(installer.install_scripts);
}

#[test]
fn windows_installer_defaults_to_zip_and_exe_names() {
    let spec = ArtifactSpec {
        name: "clevis-win".into(),
        kind: ArtifactKind::Installer,
        description: String::new(),
        plugins: Some(vec!["alpha".into()]),
        include_all: None,
        exclude_plugins: None,
        bundle_id: None,
        version: None,
        platform: Some(Platform::Windows),
        format: None,
        bin_dir: None,
        binaries: None,
        install_scripts: None,
    };
    let input = input_with_specs(vec![spec]);
    let plan = resolve_plan(&input, &inventory(), None).unwrap();
    let artifact = &plan.artifacts[0];
    assert_eq!(
        artifact.out,
        ws_path(&["dist", "clevis-win-0.1.0-windows.zip"])
    );
    let installer = artifact.installer.as_ref().unwrap();
    assert_eq!(installer.format, InstallerFormat::Zip);
    assert_eq!(
        installer.clevis_binary,
        ws_path(&["target", "release", "clevis.exe"])
    );
    assert_eq!(
        installer.clevis_host_binary,
        ws_path(&["target", "release", "clevis-host.exe"])
    );
}

#[test]
fn missing_plugin_and_duplicate_mount_are_rejected() {
    let mut spec = bundle_spec();
    spec.plugins = Some(vec!["absent".into()]);
    let err = resolve_plan(&input_with_specs(vec![spec]), &inventory(), None).unwrap_err();
    assert_eq!(err.code, "NOT_FOUND");

    let mut bad_inventory = inventory();
    bad_inventory.plugins[1].mount = "/common/alpha".into();
    let spec = bundle_spec();
    let err = resolve_plan(&input_with_specs(vec![spec]), &bad_inventory, None).unwrap_err();
    assert_eq!(err.code, "BAD_REQUEST");
    assert!(err.message.contains("mount"));
}

#[test]
fn profile_selection_and_name_filter_work_from_json() {
    let config = parse_config(
        &json!({
            "format_version": 1,
            "profiles": {
                "release": {
                    "description": "release artifacts",
                    "out_dir": "release",
                    "artifacts": [
                        {
                            "name": "core",
                            "kind": "plugin_bundle",
                            "plugins": ["alpha"],
                            "version": "0.2.0"
                        },
                        {
                            "name": "win",
                            "kind": "installer",
                            "plugins": ["alpha"],
                            "platform": "windows",
                            "version": "0.2.0"
                        }
                    ]
                }
            }
        })
        .to_string(),
        "test",
    )
    .unwrap();
    let path = workspace().join("cicd.json");
    let input = BuildInput {
        workspace: Some(workspace().display().to_string()),
        profile: Some("release".into()),
        artifacts: Some(ArtifactSelector::Names(vec!["win".into()])),
        ..BuildInput::default()
    };
    let plan = resolve_plan(&input, &inventory(), Some((path.as_path(), &config))).unwrap();
    assert_eq!(
        plan.config_path.as_deref(),
        Some(path.display().to_string().as_str())
    );
    assert_eq!(plan.profile.as_deref(), Some("release"));
    assert_eq!(plan.out_dir, ws_path(&["release"]));
    assert_eq!(plan.artifacts.len(), 1);
    assert_eq!(plan.artifacts[0].name, "win");
}

#[test]
fn malformed_specs_are_rejected() {
    let mut spec = bundle_spec();
    spec.name.clear();
    assert_eq!(
        resolve_plan(&input_with_specs(vec![spec]), &inventory(), None)
            .unwrap_err()
            .code,
        "BAD_REQUEST"
    );
    let mut spec = bundle_spec();
    spec.include_all = Some(true);
    assert_eq!(
        resolve_plan(&input_with_specs(vec![spec]), &inventory(), None)
            .unwrap_err()
            .code,
        "BAD_REQUEST"
    );
    let mut spec = bundle_spec();
    spec.plugins = Some(vec!["alpha".into(), "alpha".into()]);
    assert_eq!(
        resolve_plan(&input_with_specs(vec![spec]), &inventory(), None)
            .unwrap_err()
            .code,
        "BAD_REQUEST"
    );
}

#[test]
fn profile_kind_filter_selects_multiple_artifacts_and_rejects_bad_filters() {
    let config = parse_config(
        &json!({
            "format_version": 1,
            "profiles": {
                "release": {
                    "artifacts": [
                        {"name": "core", "kind": "plugin_bundle", "plugins": ["alpha"]},
                        {
                            "name": "deb",
                            "kind": "installer",
                            "plugins": ["alpha"],
                            "platform": "linux",
                            "format": "deb"
                        },
                        {
                            "name": "rpm",
                            "kind": "installer",
                            "plugins": ["alpha"],
                            "platform": "linux",
                            "format": "rpm"
                        },
                        {
                            "name": "exe",
                            "kind": "installer",
                            "plugins": ["alpha"],
                            "platform": "windows",
                            "format": "exe"
                        }
                    ]
                }
            }
        })
        .to_string(),
        "test",
    )
    .unwrap();
    let path = workspace().join("cicd.json");
    let config_ref = Some((path.as_path(), &config));

    let installers = BuildInput {
        workspace: Some(workspace().display().to_string()),
        profile: Some("release".into()),
        kinds: Some(vec![ArtifactKind::Installer]),
        ..BuildInput::default()
    };
    let plan = resolve_plan(&installers, &inventory(), config_ref).unwrap();
    assert_eq!(
        plan.artifacts
            .iter()
            .map(|artifact| artifact.name.as_str())
            .collect::<Vec<_>>(),
        vec!["deb", "rpm", "exe"]
    );
    assert!(plan.artifacts.iter().all(|a| a.kind == "installer"));

    let both = BuildInput {
        workspace: Some(workspace().display().to_string()),
        profile: Some("release".into()),
        kinds: Some(vec![ArtifactKind::PluginBundle, ArtifactKind::Installer]),
        ..BuildInput::default()
    };
    assert_eq!(
        resolve_plan(&both, &inventory(), config_ref)
            .unwrap()
            .artifacts
            .len(),
        4
    );

    let name_and_kind = BuildInput {
        workspace: Some(workspace().display().to_string()),
        profile: Some("release".into()),
        artifacts: Some(ArtifactSelector::Names(vec!["core".into(), "deb".into()])),
        kinds: Some(vec![ArtifactKind::Installer]),
        ..BuildInput::default()
    };
    let plan = resolve_plan(&name_and_kind, &inventory(), config_ref).unwrap();
    assert_eq!(plan.artifacts.len(), 1);
    assert_eq!(plan.artifacts[0].name, "deb");

    for bad in [
        Some(Vec::new()),
        Some(vec![ArtifactKind::Installer, ArtifactKind::Installer]),
    ] {
        let input = BuildInput {
            workspace: Some(workspace().display().to_string()),
            profile: Some("release".into()),
            kinds: bad,
            ..BuildInput::default()
        };
        assert_eq!(
            resolve_plan(&input, &inventory(), config_ref)
                .unwrap_err()
                .code,
            "BAD_REQUEST"
        );
    }

    let empty_after_filter = BuildInput {
        workspace: Some(workspace().display().to_string()),
        profile: Some("release".into()),
        artifacts: Some(ArtifactSelector::Names(vec!["core".into()])),
        kinds: Some(vec![ArtifactKind::Installer]),
        ..BuildInput::default()
    };
    assert_eq!(
        resolve_plan(&empty_after_filter, &inventory(), config_ref)
            .unwrap_err()
            .code,
        "BAD_REQUEST"
    );

    let inline_with_kinds = BuildInput {
        workspace: Some(workspace().display().to_string()),
        artifacts: Some(ArtifactSelector::Specs(vec![bundle_spec()])),
        kinds: Some(vec![ArtifactKind::PluginBundle]),
        ..BuildInput::default()
    };
    assert_eq!(
        resolve_plan(&inline_with_kinds, &inventory(), None)
            .unwrap_err()
            .code,
        "BAD_REQUEST"
    );
}

#[test]
fn native_installer_formats_plan_outputs_and_validate_metadata() {
    let mut spec = ArtifactSpec {
        name: "clevis-linux".into(),
        kind: ArtifactKind::Installer,
        description: "linux package".into(),
        plugins: Some(vec!["alpha".into()]),
        include_all: None,
        exclude_plugins: None,
        bundle_id: None,
        version: Some("2.0.0".into()),
        platform: Some(Platform::Linux),
        format: Some(InstallerFormat::Deb),
        bin_dir: Some("out/bin".into()),
        binaries: None,
        install_scripts: None,
    };
    let plan = resolve_plan(&input_with_specs(vec![spec.clone()]), &inventory(), None).unwrap();
    assert!(plan.artifacts[0].out.ends_with(&format!(
        "clevis-linux_2.0.0_{}.deb",
        deb_architecture().unwrap()
    )));
    assert!(
        !plan.artifacts[0]
            .installer
            .as_ref()
            .unwrap()
            .install_scripts
    );

    spec.format = Some(InstallerFormat::Rpm);
    let plan = resolve_plan(&input_with_specs(vec![spec.clone()]), &inventory(), None).unwrap();
    assert!(plan.artifacts[0].out.ends_with(&format!(
        "clevis-linux-2.0.0-1.{}.rpm",
        rpm_architecture().unwrap()
    )));

    spec.format = Some(InstallerFormat::Exe);
    assert_eq!(
        resolve_plan(&input_with_specs(vec![spec.clone()]), &inventory(), None)
            .unwrap_err()
            .code,
        "BAD_REQUEST"
    );

    spec.platform = Some(Platform::Windows);
    spec.format = Some(InstallerFormat::Exe);
    spec.install_scripts = Some(true);
    assert_eq!(
        resolve_plan(&input_with_specs(vec![spec.clone()]), &inventory(), None)
            .unwrap_err()
            .code,
        "BAD_REQUEST"
    );
    spec.install_scripts = None;
    let plan = resolve_plan(&input_with_specs(vec![spec.clone()]), &inventory(), None).unwrap();
    assert!(plan.artifacts[0]
        .out
        .ends_with("clevis-linux-2.0.0-windows-setup.exe"));

    spec.name = "Bad_Deb".into();
    spec.platform = Some(Platform::Linux);
    spec.format = Some(InstallerFormat::Deb);
    assert_eq!(
        resolve_plan(&input_with_specs(vec![spec.clone()]), &inventory(), None)
            .unwrap_err()
            .code,
        "BAD_REQUEST"
    );
}
