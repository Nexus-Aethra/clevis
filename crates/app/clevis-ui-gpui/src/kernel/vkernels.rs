//! Kernel page rows and status helpers.

use super::ui::*;
use clevis_rpc::VKernelInfo;
use clevis_ui::{UiNode, UiTextStyle, UiTone};
use serde_json::json;

pub(super) fn phase_tone(info: &VKernelInfo) -> UiTone {
    match info.phase.as_str() {
        "running" => UiTone::Success,
        "degraded" => UiTone::Warning,
        "failed" | "error" => UiTone::Danger,
        _ => UiTone::Neutral,
    }
}

pub(super) fn phase_label(info: &VKernelInfo) -> String {
    if info.phase.trim().is_empty() {
        if info.running {
            "running".into()
        } else {
            "stopped".into()
        }
    } else {
        info.phase.trim().to_string()
    }
}

pub(super) fn join_list(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_string()
    } else {
        items.join(", ")
    }
}

pub(super) fn vkernel_row(index: usize, info: &VKernelInfo) -> UiNode {
    let safe_id = node_id_part(&info.id);
    let display_name = if info.display_name.trim().is_empty() {
        info.id.as_str()
    } else {
        info.display_name.trim()
    };
    let phase = phase_label(info);
    let mut badges = vec![
        badge_raw(
            &format!("clevis.kernel.row.{safe_id}.badge.phase"),
            phase.clone(),
            phase_tone(info),
        ),
        badge(
            &format!("clevis.kernel.row.{safe_id}.badge.enabled"),
            if info.enabled { "Enabled" } else { "Disabled" },
            if info.enabled {
                UiTone::Success
            } else {
                UiTone::Neutral
            },
        ),
    ];
    if info.current {
        badges.push(badge(
            &format!("clevis.kernel.row.{safe_id}.badge.current"),
            "Current",
            UiTone::Info,
        ));
    }
    if phase.eq_ignore_ascii_case("degraded") {
        badges.push(badge(
            &format!("clevis.kernel.row.{safe_id}.badge.degraded"),
            "Degraded",
            UiTone::Warning,
        ));
    }
    let mut header = vec![
        raw_text(
            &format!("clevis.kernel.row.{safe_id}.name"),
            display_name,
            UiTextStyle::Strong,
        ),
        badge_raw(
            &format!("clevis.kernel.row.{safe_id}.id"),
            format!("id: {}", info.id),
            UiTone::Neutral,
        ),
    ];
    header.extend(badges);

    let meta = format!(
        "id {} · base revision {} · services: {} · plugins: {}",
        info.id,
        info.kernel_base_revision,
        join_list(&info.kernel_services),
        join_list(&info.plugins)
    );

    let mut children = vec![
        row(&format!("clevis.kernel.row.{safe_id}.header"), 2, header),
        raw_text(
            &format!("clevis.kernel.row.{safe_id}.meta"),
            meta,
            UiTextStyle::Small,
        ),
    ];
    if let Some(error) = &info.last_error {
        if !error.trim().is_empty() {
            children.push(column(
                &format!("clevis.kernel.row.{safe_id}.error"),
                1,
                vec![
                    badge(
                        &format!("clevis.kernel.row.{safe_id}.error.badge"),
                        "Last error",
                        UiTone::Danger,
                    ),
                    raw_text(
                        &format!("clevis.kernel.row.{safe_id}.error.text"),
                        error.trim(),
                        UiTextStyle::Small,
                    ),
                ],
            ));
        }
    }

    let start_disabled = info.running || !info.enabled;
    let stop_disabled = !info.running;
    let switch_disabled = info.current || !info.enabled;
    let enable_or_disable = if info.enabled {
        button(
            &format!("clevis.kernel.row.{safe_id}.disable"),
            "Disable",
            "vkernel.disable",
            Some(json!({"id": info.id})),
            UiTone::Warning,
            false,
            false,
            true,
        )
    } else {
        button(
            &format!("clevis.kernel.row.{safe_id}.enable"),
            "Enable",
            "vkernel.enable",
            Some(json!({"id": info.id})),
            UiTone::Success,
            false,
            false,
            true,
        )
    };
    children.push(row(
        &format!("clevis.kernel.row.{safe_id}.actions"),
        2,
        vec![
            button(
                &format!("clevis.kernel.row.{safe_id}.start"),
                "Start",
                "vkernel.start",
                Some(json!({"id": info.id})),
                UiTone::Success,
                false,
                start_disabled,
                true,
            ),
            button(
                &format!("clevis.kernel.row.{safe_id}.stop"),
                "Stop",
                "vkernel.stop",
                Some(json!({"id": info.id})),
                UiTone::Warning,
                false,
                stop_disabled,
                true,
            ),
            enable_or_disable,
            button(
                &format!("clevis.kernel.row.{safe_id}.switch"),
                "Switch",
                "vkernel.switch",
                Some(json!({"id": info.id})),
                UiTone::Info,
                false,
                switch_disabled,
                true,
            ),
        ],
    ));

    panel(
        &format!("clevis.kernel.row.{safe_id}.panel"),
        if info.current {
            Some(UiTone::Info)
        } else if phase.eq_ignore_ascii_case("degraded") {
            Some(UiTone::Warning)
        } else if phase.eq_ignore_ascii_case("failed") {
            Some(UiTone::Danger)
        } else {
            None
        },
        Some(&format!("V-kernel {}", index + 1)),
        children,
    )
}
