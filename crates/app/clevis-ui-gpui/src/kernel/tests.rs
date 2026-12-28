//! Unit tests for the kernel settings surfaces.

use super::*;
use crate::admin::AdminView;
use crate::model::DetailPage;
use crate::render::AppearanceSettings;
use clevis_rpc::{VKernelInfo, VKernelPluginNode, VKernelPluginTreeResponse};
use clevis_ui::{UiNode, UiSlot, UiTone};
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
        folder: "",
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
        window_scope: None,
    }
}

fn nodes(node: &UiNode) -> Vec<&UiNode> {
    let mut out = vec![node];
    for child in node.children() {
        out.extend(nodes(child));
    }
    out
}

#[test]
fn kernel_surface_lists_status_controls_and_filters_plugin_catalog() {
    let mut state = KernelUiState {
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
        plugins: vec![
            KernelPluginOption {
                id: "storage".into(),
                version: "0.1.0".into(),
                description: "facade".into(),
                available: true,
            },
            KernelPluginOption {
                id: "vkernel-fixture".into(),
                version: "0.1.0".into(),
                description: "fixture".into(),
                available: true,
            },
        ],
        ..Default::default()
    };
    state.plugins_error = None;
    let mut selected = BTreeSet::new();
    selected.insert("vkernel-fixture".to_string());
    let view = view_with(&state, &selected, None, None);
    let surface = kernel_surface(&view);
    clevis_ui::validate_contribution(&surface.contribution).unwrap();
    let serialized = serde_json::to_string(&surface.contribution).unwrap();
    assert!(serialized.contains("Alpha Work"));
    assert!(serialized.contains("running"));
    assert!(serialized.contains("degraded"));
    assert!(serialized.contains("DATA_STORE_CORRUPT"));
    assert!(serialized.contains("clevis.kernel.row.alpha.start"));
    assert!(serialized.contains("clevis.kernel.row.beta.switch"));
    assert!(serialized.contains("clevis.kernel.plugin.vkernel-fixture"));
    // Only the v-kernel layer catalog entries returned by kernel.plugins
    // are ever rendered as selectable buttons.
    let buttons: Vec<&UiNode> = nodes(&surface.contribution.root)
        .into_iter()
        .filter(|node| {
            matches!(
                node,
                UiNode::Button {
                    action,
                    ..
                } if action == "kernel.plugin.toggle"
            )
        })
        .collect();
    assert_eq!(buttons.len(), 2);
    let catalog_text = serde_json::to_string(&buttons).unwrap();
    assert!(!catalog_text.contains("cli-control"));
    assert!(!catalog_text.contains("plugins-repo"));
    assert!(!catalog_text.contains("store_uid"));
    assert!(!serialized.contains("store_uid"));
}

#[test]
fn kernel_surface_handles_empty_and_unavailable_states() {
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
    let surface = kernel_surface(&view);
    clevis_ui::validate_contribution(&surface.contribution).unwrap();
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(text.contains("clevis.kernel.empty"));
    assert!(text.contains("clevis.kernel.create.submit"));

    let unavailable = KernelUiState {
        list_error: Some(
            "UNKNOWN_CONTROL_METHOD: unknown kernel control method: vkernel.list".into(),
        ),
        ..Default::default()
    };
    let view = view_with(&unavailable, &selected, None, None);
    let surface = kernel_surface(&view);
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(text.contains("clevis.kernel.unavailable.panel"));
    assert!(text.contains("UNKNOWN_CONTROL_METHOD"));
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
    assert!(text.contains("clevis.data.confirm.ok"));
    assert!(text.contains("clevis.data.target"));
    assert!(!text.contains("store_uid"));
    assert!(!text.contains("stores/"));
    assert!(!text.contains("db/store.db"));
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
        phase: if running {
            "running".into()
        } else {
            "stopped".into()
        },
        plugins,
    }
}

#[test]
fn core_instances_surface_shows_active_instances_and_switches_plugin_tree() {
    let mut state = KernelUiState {
        list: Some(sample_list()),
        plugin_tree: Some(sample_tree(
            "alpha",
            true,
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
                    id: "vkernel-fixture".into(),
                    mount: "/demo/vkernel".into(),
                    layer: "v-kernel".into(),
                    trust_class: "ordinary".into(),
                    state: "loaded".into(),
                    pinned: true,
                },
            ],
        )),
        ..Default::default()
    };
    let selected = BTreeSet::new();
    {
        let mut view = view_with(&state, &selected, None, None);
        view.kernel_view_instance = Some("alpha");
        let surface = core_instances_surface(&view);
        assert_eq!(surface.contribution.category.as_deref(), Some("core"));
        assert_eq!(surface.contribution.surface_id, "clevis.core.instances");
        assert_eq!(surface.contribution.window, "settings");
        assert_eq!(surface.contribution.slot, UiSlot::Center);
        clevis_ui::validate_contribution(&surface.contribution).unwrap();
        let serialized = serde_json::to_string(&surface.contribution).unwrap();
        assert!(serialized.contains("clevis.core.instances.active_count"));
        assert!(serialized.contains("clevis.core.instances.switch.alpha"));
        assert!(serialized.contains("clevis.core.instances.switch.beta"));
        assert!(serialized.contains("/system/plugin-bridge"));
        assert!(serialized.contains("/common/storage"));
        assert!(serialized.contains("/demo/vkernel"));
        assert!(serialized.contains("vkernel-fixture"));
        assert!(serialized.contains("bootstrap"));
    }

    // Switching the inspected instance shows that instance's plugin tree.
    state.plugin_tree = Some(sample_tree(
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
    let mut view = view_with(&state, &selected, None, None);
    view.kernel_view_instance = Some("beta");
    let surface = core_instances_surface(&view);
    clevis_ui::validate_contribution(&surface.contribution).unwrap();
    let serialized = serde_json::to_string(&surface.contribution).unwrap();
    assert!(serialized.contains("/demo/demo-vk"));
    assert!(serialized.contains("demo-vk"));
    assert!(serialized.contains("selected"));
    assert!(!serialized.contains("vkernel-fixture"));
}

#[test]
fn core_instances_surface_handles_no_active_and_unavailable_instances() {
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
    let surface = core_instances_surface(&view);
    clevis_ui::validate_contribution(&surface.contribution).unwrap();
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(text.contains("clevis.core.instances.empty"));
    assert!(text.contains("clevis.core.instances.active.empty"));

    let unavailable = KernelUiState {
        list_error: Some("UNKNOWN_CONTROL_METHOD: vkernel.list".into()),
        ..Default::default()
    };
    let view = view_with(&unavailable, &selected, None, None);
    let surface = core_instances_surface(&view);
    let text = serde_json::to_string(&surface.contribution).unwrap();
    assert!(text.contains("clevis.core.instances.unavailable.panel"));
    assert!(text.contains("UNKNOWN_CONTROL_METHOD"));
}

#[test]
fn choose_instance_id_prefers_valid_request_then_tree_then_running() {
    let list = sample_list();
    assert_eq!(
        choose_instance_id(&list, Some("beta"), Some("alpha")).as_deref(),
        Some("beta")
    );
    // Missing request falls back to the last inspected tree, then active/current.
    assert_eq!(
        choose_instance_id(&list, Some("missing"), Some("beta")).as_deref(),
        Some("beta")
    );
    assert_eq!(
        choose_instance_id(&list, Some("missing"), Some("missing")).as_deref(),
        Some("alpha")
    );
    let mut list = list;
    list.vkernels[0].running = false;
    list.vkernels[0].current = false;
    list.vkernels[1].running = true;
    assert_eq!(
        choose_instance_id(&list, None, None).as_deref(),
        Some("beta")
    );
    list.vkernels[1].running = false;
    list.vkernels[0].current = true;
    assert_eq!(
        choose_instance_id(&list, None, None).as_deref(),
        Some("alpha")
    );
    assert_eq!(
        choose_instance_id(
            &VKernelListResponse {
                format_version: 1,
                current: String::new(),
                vkernels: vec![],
            },
            None,
            None,
        ),
        None
    );
}

#[test]
fn core_instances_surface_caps_large_plugin_trees_within_node_budget() {
    let mut state = KernelUiState {
        list: Some(sample_list()),
        ..Default::default()
    };
    let plugins: Vec<VKernelPluginNode> = (0..120)
        .map(|index| VKernelPluginNode {
            id: format!("plugin-{index}"),
            mount: format!("/group-{index}/nested/plugin-{index}"),
            layer: "v-kernel".into(),
            trust_class: "ordinary".into(),
            state: "loaded".into(),
            pinned: true,
        })
        .collect();
    state.plugin_tree = Some(sample_tree("alpha", true, plugins));
    let selected = BTreeSet::new();
    let view = view_with(&state, &selected, None, None);
    let surface = core_instances_surface(&view);
    clevis_ui::validate_contribution(&surface.contribution).unwrap();
    let serialized = serde_json::to_string(&surface.contribution).unwrap();
    assert!(serialized.contains("clevis.core.instances.tree.truncated"));
    assert!(serialized.contains("Showing first "));
    assert!(serialized.contains("of 120 plugins"));
}
