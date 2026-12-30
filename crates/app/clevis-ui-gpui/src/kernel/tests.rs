//! Unit tests for the unified kernel instance tree and repository surfaces.

use super::*;
use crate::admin::AdminView;
use crate::model::DetailPage;
use crate::render::AppearanceSettings;
use clevis_rpc::{VKernelInfo, VKernelPluginNode, VKernelPluginTreeResponse};
use clevis_ui::{UiIcon, UiNode, UiSlot, UiTone};
use serde_json::json;
use std::collections::BTreeSet;

fn sample_list() -> VKernelListResponse {
    VKernelListResponse {
        format_version: 1,
        current: "alpha".into(),
        vkernels: vec![
            VKernelInfo {
                id: "alpha".into(),
                display_name: "Alpha Work".into(),
                enabled: true,
                running: true,
                phase: "running".into(),
                current: true,
                kernel_base_revision: 1,
                kernel_services: vec!["nexusdb".into()],
                plugins: vec!["storage".into(), "vkernel-fixture".into()],
                pins: Default::default(),
                last_error: None,
            },
            VKernelInfo {
                id: "beta".into(),
                display_name: "Beta".into(),
                enabled: false,
                running: false,
                phase: "degraded".into(),
                current: false,
                kernel_base_revision: 1,
                kernel_services: vec![],
                plugins: vec![],
                pins: Default::default(),
                last_error: Some("DATA_STORE_CORRUPT: store checksum mismatch".into()),
            },
        ],
    }
}

fn view_with<'a>(
    state: &'a KernelUiState,
    selected: &'a BTreeSet<String>,
    pending: Option<&'a crate::model::PendingAction>,
    notice: Option<&'a crate::model::Notice>,
) -> AdminView<'a> {
    AdminView {
        snapshot: None,
        audit: &[],
        admin_error: None,
        remote_error: None,
        selected: None,
        detail_page: DetailPage::default(),
        interface_path: None,
        focused: None,
        graph_zoom: 1.0,
        show_activity: false,
        settings_open: true,
        pending,
        notice,
        launch_entries: &[],
        launch_error: None,
        launch_feedback: None,
        launch_page: 0,
        appearance: AppearanceSettings::default(),
        system_dark: true,
        kernel_state: state,
        kernel_selected_plugins: selected,
        kernel_view_instance: None,
        kernel_tree_mode: TreeViewMode::Folders,
        kernel_tree_folder: "",
        kernel_repo_folder: "",
    }
}

fn nodes(node: &UiNode) -> Vec<&UiNode> {
    let mut out = vec![node];
    for child in node.children() {
        out.extend(nodes(child));
    }
    out
}

fn sample_tree(
    id: &str,
    running: bool,
    plugins: Vec<VKernelPluginNode>,
) -> VKernelPluginTreeResponse {
    VKernelPluginTreeResponse {
        format_version: 1,
        id: id.into(),
        display_name: if id == "alpha" {
            "Alpha Work".into()
        } else {
            "Beta".into()
        },
        enabled: true,
        running,
        phase: (if running { "running" } else { "stopped" }).to_string(),
        plugins,
    }
}

fn alpha_tree_plugins() -> Vec<VKernelPluginNode> {
    vec![
        VKernelPluginNode {
            id: "plugin-bridge".into(),
            mount: "/system/plugin-bridge".into(),
            layer: "v-kernel".into(),
            trust_class: "system".into(),
            state: "loaded".into(),
            pinned: false,
        },
        VKernelPluginNode {
            id: "storage".into(),
            mount: "/common/storage".into(),
            layer: "v-kernel".into(),
            trust_class: "ordinary".into(),
            state: "loaded".into(),
            pinned: true,
        },
        VKernelPluginNode {
            id: "r-gpui".into(),
            mount: "/ui/render/r-gpui".into(),
            layer: "v-kernel".into(),
            trust_class: "ordinary".into(),
            state: "loaded".into(),
            pinned: true,
        },
    ]
}

#[test]
fn instance_selector_lists_instances_and_kernel_services_in_core() {
    let state = KernelUiState {
        list: Some(sample_list()),
        services: Some(KernelServicesResponse {
            format_version: 1,
            base_revision: 1,
            services: vec![KernelServiceView {
                id: "nexusdb".into(),
                enabled: true,
                available: true,
                phase: "available".into(),
                version: Some("0.1.0".into()),
                error: None,
            }],
        }),
        ..Default::default()
    };
    let selected = BTreeSet::new();
    let mut view = view_with(&state, &selected, None, None);
    view.kernel_view_instance = Some("beta");
    let surface = instance_selector_surface(&view);
    assert_eq!(surface.contribution.category.as_deref(), Some("core"));
    assert_eq!(surface.contribution.slot, UiSlot::Left);
    clevis_ui::validate_contribution(&surface.contribution).unwrap();

    let items: Vec<&UiNode> = nodes(&surface.contribution.root)
        .into_iter()
        .filter(|node| matches!(node, UiNode::ListItem { action, .. } if action == "kernel.view_instance"))
        .collect();
    assert_eq!(items.len(), 2);
    let mut beta_selected = false;
    for item in items {
        if let UiNode::ListItem {
            payload, selected, ..
        } = item
        {
            if payload
                .as_ref()
                .and_then(|p| p.get("id"))
                .and_then(|v| v.as_str())
                == Some("beta")
            {
                beta_selected = *selected;
            }
        }
    }
    assert!(
        beta_selected,
        "viewed instance must be highlighted in selector"
    );
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(text.contains("nexusdb"));
    assert!(!text.contains("store_uid"));

    let unavailable = KernelUiState {
        list_error: Some("UNKNOWN_CONTROL_METHOD: vkernel.list".into()),
        ..Default::default()
    };
    let view = view_with(&unavailable, &selected, None, None);
    let surface = instance_selector_surface(&view);
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(text.contains("clevis.kernel.unavailable.panel"));
    assert!(text.contains("UNKNOWN_CONTROL_METHOD"));
}

#[test]
fn instance_tree_folders_mode_browses_folders_and_switches_instances() {
    let state = KernelUiState {
        list: Some(sample_list()),
        plugin_tree: Some(sample_tree("alpha", true, alpha_tree_plugins())),
        ..Default::default()
    };
    let selected = BTreeSet::new();
    let mut view = view_with(&state, &selected, None, None);
    view.kernel_view_instance = Some("alpha");

    // Root level shows top-level folders, not flat all-plugin list.
    let surface = instance_tree_surface(&view);
    assert_eq!(surface.contribution.category.as_deref(), Some("core"));
    assert_eq!(surface.contribution.slot, UiSlot::Center);
    clevis_ui::validate_contribution(&surface.contribution).unwrap();
    let folder_titles: Vec<String> = nodes(&surface.contribution.root)
        .into_iter()
        .filter_map(|node| match node {
            UiNode::ListItem {
                icon: Some(UiIcon::Folder),
                title,
                action,
                ..
            } if action == "kernel.tree.folder" => Some(title.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(folder_titles, vec!["common", "system", "ui"]);

    // Enter /ui -> shows child folder "render", enter /ui/render -> shows plugin r-gpui.
    view.kernel_tree_folder = "/ui";
    let surface = instance_tree_surface(&view);
    let titles: Vec<String> = nodes(&surface.contribution.root)
        .into_iter()
        .filter_map(|node| match node {
            UiNode::ListItem { title, .. } => Some(title.clone()),
            _ => None,
        })
        .collect();
    assert!(titles.contains(&"render".to_string()));
    assert!(!titles.contains(&"r-gpui".to_string()));

    view.kernel_tree_folder = "/ui/render";
    let surface = instance_tree_surface(&view);
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(text.contains("r-gpui"));
    assert!(text.contains("/ui/render/r-gpui"));

    // Switching inspected instance to beta renders beta's tree and ignores alpha's.
    let mut state2 = state.clone();
    state2.plugin_tree = Some(sample_tree(
        "beta",
        false,
        vec![VKernelPluginNode {
            id: "demo-vk".into(),
            mount: "/demo/demo-vk".into(),
            layer: "v-kernel".into(),
            trust_class: "ordinary".into(),
            state: "selected".into(),
            pinned: true,
        }],
    ));
    view.kernel_state = &state2;
    view.kernel_view_instance = Some("beta");
    view.kernel_tree_folder = "";
    let surface = instance_tree_surface(&view);
    let text = serde_json::to_string(&surface.contribution).unwrap();
    // At root of /demo/demo-vk mount, folder "demo" appears and alpha folders do not leak.
    assert!(text.contains("\"title\":\"demo\""), "{text}");
    assert!(!text.contains("r-gpui"));
    assert!(!text.contains("plugin-bridge"));
    assert!(text.contains("clevis.kernel.row.beta.switch"));
    view.kernel_tree_folder = "/demo";
    let surface = instance_tree_surface(&view);
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(text.contains("demo-vk"), "{text}");
}

#[test]
fn instance_tree_modes_render_indented_tree_and_graph_and_cap_budget() {
    let mut plugins = alpha_tree_plugins();
    for index in 0..120 {
        plugins.push(VKernelPluginNode {
            id: format!("plugin-{index}"),
            mount: format!("/group-{index}/nested/plugin-{index}"),
            layer: "v-kernel".into(),
            trust_class: "ordinary".into(),
            state: "loaded".into(),
            pinned: true,
        });
    }
    let state = KernelUiState {
        list: Some(sample_list()),
        plugin_tree: Some(sample_tree("alpha", true, plugins)),
        ..Default::default()
    };
    let selected = BTreeSet::new();
    let mut view = view_with(&state, &selected, None, None);
    view.kernel_view_instance = Some("alpha");

    view.kernel_tree_mode = TreeViewMode::Tree;
    let surface = instance_tree_surface(&view);
    clevis_ui::validate_contribution(&surface.contribution).unwrap();
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(
        text.contains("FolderOpen") || text.contains("folder_open") || text.contains("folder-open"),
        "{text}"
    );
    assert!(text.contains("clevis.instance.tree.truncated"));
    let depths: Vec<Option<u8>> = nodes(&surface.contribution.root)
        .into_iter()
        .filter_map(|node| match node {
            UiNode::ListItem { depth, action, .. } if action == "kernel.tree.folder" => {
                Some(*depth)
            }
            _ => None,
        })
        .collect();
    assert!(depths.iter().any(|d| d.unwrap_or(0) >= 1));

    view.kernel_tree_mode = TreeViewMode::Graph;
    let surface = instance_tree_surface(&view);
    clevis_ui::validate_contribution(&surface.contribution).unwrap();
    let graph_nodes: Vec<&UiNode> = nodes(&surface.contribution.root)
        .into_iter()
        .filter(|node| matches!(node, UiNode::Graph { .. }))
        .collect();
    assert_eq!(graph_nodes.len(), 1);
    if let UiNode::Graph { nodes, .. } = graph_nodes[0] {
        assert!(nodes.len() <= 64, "graph protocol allows at most 64 nodes");
    }
}

#[test]
fn create_surface_only_offers_vkernel_catalog_buttons() {
    let state = KernelUiState {
        list: Some(sample_list()),
        plugins: vec![
            KernelPluginOption {
                id: "storage".into(),
                version: "0.1.0".into(),
                description: "facade".into(),
                available: true,
                layer: "v-kernel".into(),
                mount: "/common/storage".into(),
            },
            KernelPluginOption {
                id: "vkernel-fixture".into(),
                version: "0.1.0".into(),
                description: "fixture".into(),
                available: true,
                layer: "v-kernel".into(),
                mount: "/demo/vkernel-fixture".into(),
            },
        ],
        ..Default::default()
    };
    let mut selected = BTreeSet::new();
    selected.insert("vkernel-fixture".to_string());
    let view = view_with(&state, &selected, None, None);
    let surface = create_vkernel_surface(&view);
    assert_eq!(surface.contribution.category.as_deref(), Some("core"));
    clevis_ui::validate_contribution(&surface.contribution).unwrap();
    let buttons: Vec<&UiNode> = nodes(&surface.contribution.root)
        .into_iter()
        .filter(|node| matches!(node, UiNode::Button { action, .. } if action == "kernel.plugin.toggle"))
        .collect();
    assert_eq!(buttons.len(), 2);
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(text.contains("clevis.kernel.create.submit"));
    assert!(!text.contains("plugins-repo"));
    assert!(!text.contains("store_uid"));
}

#[test]
fn repo_browser_groups_by_repo_folders_and_toggles_vkernel_plugins() {
    let state = KernelUiState {
        repo: Some(RepoCatalogResponse {
            format_version: 1,
            initialized: true,
            revision: Some(3),
            package_entries: 3,
            catalog_plugins: 3,
            plugins: vec![
                RepoPluginOption {
                    id: "storage".into(),
                    version: "0.1.0".into(),
                    description: String::new(),
                    available: true,
                    layer: "v-kernel".into(),
                    mount: "/common/storage".into(),
                    trust_class: "ordinary".into(),
                },
                RepoPluginOption {
                    id: "cli-control".into(),
                    version: "0.1.0".into(),
                    description: String::new(),
                    available: true,
                    layer: "kernel-public".into(),
                    mount: "/system/cli-control".into(),
                    trust_class: "system".into(),
                },
            ],
        }),
        ..Default::default()
    };
    let mut selected = BTreeSet::new();
    selected.insert("storage".to_string());
    let view = view_with(&state, &selected, None, None);
    let surface = repo_browser_surface(&view);
    assert_eq!(surface.contribution.category.as_deref(), Some("core"));
    assert_eq!(surface.contribution.slot, UiSlot::Right);
    clevis_ui::validate_contribution(&surface.contribution).unwrap();
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(text.contains("rev 3"));
    assert!(text.contains("common"));
    assert!(text.contains("system"));
    assert!(text.contains("clevis.repo.breadcrumb"));

    let view = AdminView {
        kernel_repo_folder: "/common",
        ..view_with(&state, &selected, None, None)
    };
    let surface = repo_browser_surface(&view);
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(text.contains("storage"));
    assert!(text.contains("kernel.plugin.toggle"));
    assert!(!text.contains("/common/storage · v0.1.0 · v-kernel\",null"));
}

#[test]
fn surfaces_handle_empty_instance_lists_and_choose_fallbacks() {
    let empty = KernelUiState {
        list: Some(VKernelListResponse {
            format_version: 1,
            current: "".into(),
            vkernels: vec![],
        }),
        ..Default::default()
    };
    let selected = BTreeSet::new();
    let view = view_with(&empty, &selected, None, None);
    for surface in [
        instance_selector_surface(&view),
        instance_tree_surface(&view),
        create_vkernel_surface(&view),
    ] {
        assert_eq!(surface.contribution.category.as_deref(), Some("core"));
        clevis_ui::validate_contribution(&surface.contribution).unwrap();
    }

    let list = sample_list();
    assert_eq!(
        choose_instance_id(&list, Some("beta"), Some("alpha")).as_deref(),
        Some("beta")
    );
    assert_eq!(
        choose_instance_id(&list, Some("missing"), Some("beta")).as_deref(),
        Some("beta")
    );
    assert_eq!(
        choose_instance_id(&list, Some("missing"), Some("missing")).as_deref(),
        Some("alpha")
    );
}

#[test]
fn data_location_surface_shows_profile_paths_and_safe_migration_confirmation() {
    let state = KernelUiState {
        data_dir: Some(DataDirInfo {
            data_dir: "/srv/clevis/data".into(),
            config_root: "/home/u/.clevis".into(),
            config_file: "/home/u/.clevis/clevis.conf".into(),
            format_version: 1,
            root_kind: "clevis-data".into(),
            trust_policy: "permissive".into(),
        }),
        ..Default::default()
    };
    let selected = BTreeSet::new();
    let pending = crate::model::PendingAction {
        label: "Migrate data_dir to /srv/clevis/new-data".into(),
        method: "data_dir.migrate".into(),
        payload: json!({"new_data_dir": "/srv/clevis/new-data"}),
    };
    let notice = crate::model::Notice {
        text: "DATA_DIR_CHANGE_REQUIRES_STOP: stop the host first".into(),
        tone: UiTone::Danger,
    };
    let view = view_with(&state, &selected, Some(&pending), Some(&notice));
    let surface = data_location_surface(&view);
    clevis_ui::validate_contribution(&surface.contribution).unwrap();
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(text.contains("/srv/clevis/data"));
    assert!(text.contains("clevis-data v1"));
    assert!(text.contains("DATA_DIR_CHANGE_REQUIRES_STOP"));
    assert!(!text.contains("store_uid"));
}

#[test]
fn instance_tree_handles_colliding_folder_names_and_large_single_folder() {
    let mut plugins = vec![
        VKernelPluginNode {
            id: "plug-a".into(),
            mount: "/ui+v1/plug-a".into(),
            layer: "v-kernel".into(),
            trust_class: "ordinary".into(),
            state: "loaded".into(),
            pinned: true,
        },
        VKernelPluginNode {
            id: "plug-b".into(),
            mount: "/ui@v1/plug-b".into(),
            layer: "v-kernel".into(),
            trust_class: "ordinary".into(),
            state: "loaded".into(),
            pinned: true,
        },
        VKernelPluginNode {
            id: "zh-a".into(),
            mount: "/工具/zh-a".into(),
            layer: "v-kernel".into(),
            trust_class: "ordinary".into(),
            state: "loaded".into(),
            pinned: true,
        },
        VKernelPluginNode {
            id: "zh-b".into(),
            mount: "/插件/zh-b".into(),
            layer: "v-kernel".into(),
            trust_class: "ordinary".into(),
            state: "loaded".into(),
            pinned: true,
        },
    ];
    for index in 0..360 {
        plugins.push(VKernelPluginNode {
            id: format!("flat-{index}"),
            mount: format!("/flat-{index}"),
            layer: "v-kernel".into(),
            trust_class: "ordinary".into(),
            state: "loaded".into(),
            pinned: true,
        });
    }
    let state = KernelUiState {
        list: Some(sample_list()),
        plugin_tree: Some(sample_tree("alpha", true, plugins)),
        ..Default::default()
    };
    let selected = BTreeSet::new();
    let mut view = view_with(&state, &selected, None, None);
    view.kernel_view_instance = Some("alpha");

    for mode in [
        TreeViewMode::Folders,
        TreeViewMode::Tree,
        TreeViewMode::Graph,
    ] {
        view.kernel_tree_mode = mode;
        let surface = instance_tree_surface(&view);
        clevis_ui::validate_contribution(&surface.contribution)
            .unwrap_or_else(|error| panic!("mode {mode:?} failed validation: {error}"));
    }

    // Root folder has >300 items total (folders + root plugins): capped with notice.
    view.kernel_tree_mode = TreeViewMode::Folders;
    let surface = instance_tree_surface(&view);
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(text.contains("clevis.folder.items.capped"));
}
