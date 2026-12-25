use super::*;
use clevis_rpc::{ImportInfo, ManifestMethodInfo, PluginManifestInfo, ProvideInfo};

fn snapshot() -> ControlSnapshot {
    ControlSnapshot {
        backend: "NativeBackend".into(),
        scope_policies: Vec::new(),
        snapshot_seq: 7,
        plugins: vec![
            PluginSnapshot {
                plugin_id: "plugin-a".into(),
                version: "0.1.0".into(),
                path: "/demo/a".into(),
                generation: 4,
                state: "accepting".into(),
                active_calls: 1,
                services: vec!["/demo/a".into()],
                grants: vec!["/demo/b".into()],
                inherited_grants: Vec::new(),
                effective_grants: vec!["/demo/b".into()],
                retired: Vec::new(),
                trust_class: "ordinary".into(),
                enabled: true,
                auto_load: true,
                artifact_hash: "a".repeat(64),
                library_path: "plugin-a/lib.so".into(),
                manifest_path: "plugin-a/plugin.clevis".into(),
                state_schema: 1,
                priority: 0,
                declared_mount: Some("/demo/a".into()),
                dependencies: Default::default(),
                manifest: Some(PluginManifestInfo {
                    plugin_id: "plugin-a".into(),
                    version: "0.1.0".into(),
                    description: "Demo plugin A".into(),
                    imports: vec![ImportInfo {
                        path: "/demo/b".into(),
                        version: 1,
                        description: "Dependency on B".into(),
                        methods: vec!["ping".into()],
                        optional: false,
                    }],
                    provides: vec![ProvideInfo {
                        path: "/demo/a".into(),
                        version: 1,
                        description: "Service A".into(),
                        methods: vec![
                            ManifestMethodInfo {
                                name: "ping".into(),
                                input: "bytes".into(),
                                output: "bytes".into(),
                                kind: "rpc".into(),
                            },
                            ManifestMethodInfo {
                                name: "call_b".into(),
                                input: "bytes".into(),
                                output: "bytes".into(),
                                kind: "rpc".into(),
                            },
                        ],
                    }],
                    mount: Some("/demo/a".into()),
                    state_schema: 1,
                    priority: 0,
                    concurrency: 1,
                    backend: "native".into(),
                    interface_hash: "0000000000000000".into(),
                }),
            },
            PluginSnapshot {
                plugin_id: "cli-control".into(),
                version: "0.1.0".into(),
                path: "/system/cli-control".into(),
                generation: 1,
                state: "accepting".into(),
                active_calls: 0,
                services: vec!["/system/cli/grant".into(), "/system/cli/status".into()],
                grants: vec!["/system/cli/status".into()],
                inherited_grants: Vec::new(),
                effective_grants: vec!["/system/cli/status".into()],
                retired: Vec::new(),
                trust_class: "system".into(),
                enabled: true,
                auto_load: true,
                artifact_hash: "b".repeat(64),
                library_path: "cli-control/lib.so".into(),
                manifest_path: "cli-control/plugin.clevis".into(),
                state_schema: 1,
                priority: 0,
                declared_mount: Some("/system/cli-control".into()),
                dependencies: Default::default(),
                manifest: Some(PluginManifestInfo {
                    plugin_id: "cli-control".into(),
                    version: "0.1.0".into(),
                    description: "Control plane plugin".into(),
                    imports: Vec::new(),
                    provides: vec![
                        ProvideInfo {
                            path: "/system/cli/grant".into(),
                            version: 1,
                            description: "Grant permissions".into(),
                            methods: vec![ManifestMethodInfo {
                                name: "grant".into(),
                                input: "bytes".into(),
                                output: "bytes".into(),
                                kind: "rpc".into(),
                            }],
                        },
                        ProvideInfo {
                            path: "/system/cli/status".into(),
                            version: 1,
                            description: "Query status".into(),
                            methods: vec![ManifestMethodInfo {
                                name: "status".into(),
                                input: "bytes".into(),
                                output: "bytes".into(),
                                kind: "rpc".into(),
                            }],
                        },
                    ],
                    mount: Some("/system/cli-control".into()),
                    state_schema: 1,
                    priority: 0,
                    concurrency: 1,
                    backend: "native".into(),
                    interface_hash: "0000000000000000".into(),
                }),
            },
        ],
    }
}

#[test]
fn aggregate_nodes_report_scope_policy_and_subtree_grants() {
    let mut snapshot = snapshot();
    snapshot.scope_policies.push(clevis_rpc::ScopePolicyInfo {
        scope: "/demo".into(),
        required_trust: "ordinary".into(),
        default_grants: vec!["/shared".into()],
        updated_at: 1,
    });
    if let Some(plugin) = snapshot
        .plugins
        .iter_mut()
        .find(|p| p.plugin_id == "plugin-a")
    {
        plugin.effective_grants = vec!["/demo".into()];
    }
    let model = Model::from_snapshot(&snapshot);
    assert_eq!(
        model.scope_policy("/demo").unwrap().default_grants,
        vec!["/shared".to_string()]
    );
    let grants = model.grants_in_subtree("/demo/a");
    assert!(grants.contains(&("plugin-a".into(), "/demo".into())));
    assert!(model.grants_in_subtree("/system/cli-control").is_empty());
}

#[test]
fn builds_plugin_paths_and_method_children() {
    let model = Model::from_snapshot(&snapshot());
    let plugin = model.node("plugin:plugin-a").unwrap();
    assert_eq!(plugin.path, "/demo/a");
    assert_eq!(plugin.children.len(), 2);
    assert!(model.node("method:plugin-a:/demo/a:ping").is_some());

    let control = model.node("plugin:cli-control").unwrap();
    assert_eq!(control.path, "/system/cli-control");
    assert_eq!(control.children.len(), 2);
    assert!(model
        .node("interface:cli-control:/system/cli/status")
        .is_some());
}

#[test]
fn focused_tree_shows_current_and_adjacent_layer() {
    let model = Model::from_snapshot(&snapshot());
    let plugin_rows = model.focused_tree("plugin:plugin-a");
    assert_eq!(
        plugin_rows
            .iter()
            .map(|row| row.key.as_str())
            .collect::<Vec<_>>(),
        vec![
            "plugin:plugin-a",
            "method:plugin-a:/demo/a:call_b",
            "method:plugin-a:/demo/a:ping",
        ]
    );

    let leaf_rows = model.focused_tree("method:plugin-a:/demo/a:ping");
    assert_eq!(leaf_rows.len(), 3);
    assert!(leaf_rows
        .iter()
        .any(|row| row.key == "method:plugin-a:/demo/a:ping"));

    let interface_rows = model.focused_tree("interface:cli-control:/system/cli/status");
    assert_eq!(interface_rows.len(), 3);
    assert!(interface_rows
        .iter()
        .any(|row| row.key == "method:cli-control:/system/cli/status:status"));

    let root_rows = model.focused_tree("/");
    assert_eq!(root_rows.len(), 5);
    assert!(root_rows.iter().any(|row| row.depth == 2));
    assert!(root_rows
        .iter()
        .any(|row| row.key == "plugin:plugin-a" && row.depth == 2));
    assert!(root_rows
        .iter()
        .any(|row| row.key == "plugin:cli-control" && row.depth == 2));
}

#[test]
fn focused_tree_expands_two_descendant_layers() {
    let model = Model::from_snapshot(&snapshot());
    let rows = model.focused_tree("plugin:cli-control");
    let keys = rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>();
    assert_eq!(keys[0], "plugin:cli-control");
    assert!(keys
        .iter()
        .any(|key| key == &"interface:cli-control:/system/cli/status"));
    assert!(keys
        .iter()
        .any(|key| key == &"method:cli-control:/system/cli/status:status"));
    assert!(rows.iter().any(|row| row.depth == 2));
    let interface = rows
        .iter()
        .find(|row| row.key == "interface:cli-control:/system/cli/status")
        .unwrap();
    let method = rows
        .iter()
        .find(|row| row.key == "method:cli-control:/system/cli/status:status")
        .unwrap();
    assert_eq!(interface.depth, 1);
    assert_eq!(method.depth, 2);

    let rows = model.focused_tree("/");
    assert_eq!(rows[0].key, "/");
    assert_eq!(rows[0].depth, 0);
    assert!(rows
        .iter()
        .any(|row| row.key == "plugin:cli-control" && row.depth == 2));
}

#[test]
fn focused_rows_use_indentation_without_tree_glyphs() {
    let model = Model::from_snapshot(&snapshot());
    let rows = model.focused_tree("plugin:plugin-a");
    assert!(rows.iter().all(|row| row.depth <= 2));
    let rendered = rows
        .iter()
        .map(|row| {
            format!(
                "{}{}",
                "  ".repeat(row.depth),
                model.node(&row.key).unwrap().label
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!rendered.contains('├'));
    assert!(!rendered.contains('└'));
    assert!(!rendered.contains('│'));
}

#[test]
fn focused_tree_keeps_children_under_their_parent() {
    let mut snapshot = snapshot();
    snapshot.plugins.push(PluginSnapshot {
        plugin_id: "plugin-b".into(),
        version: "0.1.0".into(),
        path: "/demo/b".into(),
        generation: 7,
        state: "accepting".into(),
        active_calls: 0,
        services: vec!["/demo/b".into()],
        grants: Vec::new(),
        inherited_grants: Vec::new(),
        effective_grants: Vec::new(),
        retired: Vec::new(),
        trust_class: "ordinary".into(),
        enabled: true,
        auto_load: true,
        artifact_hash: "c".repeat(64),
        library_path: "plugin-b/lib.so".into(),
        manifest_path: "plugin-b/plugin.clevis".into(),
        state_schema: 1,
        priority: 0,
        declared_mount: Some("/demo/b".into()),
        dependencies: Default::default(),
        manifest: None,
    });
    let model = Model::from_snapshot(&snapshot);

    let rows = model.focused_tree("plugin:plugin-a");
    let keys = rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>();
    assert_eq!(keys.first(), Some(&"plugin:plugin-a"));
    assert_eq!(keys.last(), Some(&"plugin:plugin-b"));
    assert!(keys[1..keys.len() - 1]
        .iter()
        .all(|key| key.starts_with("method:plugin-a:")));
    assert!(rows[1..rows.len() - 1].iter().all(|row| row.depth == 1));

    let rows = model.focused_tree("method:plugin-a:/demo/a:ping");
    let keys = rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>();
    let plugin_a = keys
        .iter()
        .position(|key| *key == "plugin:plugin-a")
        .unwrap();
    let plugin_b = keys
        .iter()
        .position(|key| *key == "plugin:plugin-b")
        .unwrap();
    let ping = keys
        .iter()
        .position(|key| *key == "method:plugin-a:/demo/a:ping")
        .unwrap();
    assert!(plugin_a < ping && ping < plugin_b);
}

#[test]
fn breadcrumb_and_search_keep_stable_identity() {
    let model = Model::from_snapshot(&snapshot());
    assert_eq!(model.breadcrumb("plugin:plugin-a"), "/demo/a");
    assert_eq!(
        model.breadcrumb("method:plugin-a:/demo/a:ping"),
        "/demo/a/ping"
    );
    assert_eq!(
        model.breadcrumb("interface:cli-control:/system/cli/status"),
        "/system/cli-control/status"
    );
    let rows = model.search_tree("call_b");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, "method:plugin-a:/demo/a:call_b");
}
