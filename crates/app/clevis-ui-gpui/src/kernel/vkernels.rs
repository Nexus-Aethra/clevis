//! Kernel page rows and status helpers.

use clevis_rpc::VKernelInfo;
use clevis_ui::UiTone;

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
