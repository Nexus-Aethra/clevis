//! Overlay geometry, animation and collection logic for the GPUI renderer.
//!
//! Overlays are positioned inside the Clevis window's root layer using window
//! coordinates (not OS window coordinates), so all of the math here is pure and
//! unit-testable without initializing GPUI.

use crate::interaction::element_key_for;
use crate::model::ActionOrigin;
use clevis_ui::{UiAnchor, UiAnimation, UiEasing, UiMotion, UiNode, UiOverlayBackdrop, UiSurface};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const TWEEN_EPSILON: f32 = 0.01;
const DEFAULT_ANIMATION_MS: u32 = 240;

/// Process-wide token making every animated tween's animation id unique.
/// GPUI keys element AnimationState by (element id, type): reusing the same
/// `key:generation` across enter/exit/resume transitions would inherit a
/// stale animation start and fast-forward the new tween.
static NEXT_ANIMATION_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
pub(crate) struct OverlaySpec {
    pub(crate) key: String,
    pub(crate) node_id: String,
    pub(crate) origin: ActionOrigin,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) anchor: UiAnchor,
    pub(crate) z: i32,
    pub(crate) scale: f32,
    pub(crate) opacity: f32,
    pub(crate) action: Option<String>,
    pub(crate) payload: Option<Value>,
    pub(crate) animation: UiAnimation,
    pub(crate) motion: Option<UiMotion>,
    pub(crate) follow: Option<String>,
    pub(crate) dismiss_action: Option<String>,
    pub(crate) backdrop: Option<UiOverlayBackdrop>,
    pub(crate) children: Vec<UiNode>,
    pub(crate) order: i32,
    pub(crate) slot_rank: u8,
    pub(crate) owner_key: String,
    pub(crate) surface_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OverlayPose {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) opacity: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct OverlayTween {
    pub(crate) from: OverlayPose,
    pub(crate) to: OverlayPose,
    pub(crate) duration_ms: u32,
    pub(crate) easing: UiEasing,
    pub(crate) generation: u64,
    pub(crate) started_at: Instant,
}

impl OverlayTween {
    pub(crate) fn new(target: OverlayPose) -> Self {
        Self {
            from: target,
            to: target,
            duration_ms: 0,
            easing: UiEasing::EaseOut,
            generation: 0,
            started_at: Instant::now(),
        }
    }

    /// Starts an animated tween between two poses using the overlay's
    /// declared animation duration/easing (enter or exit transitions).
    pub(crate) fn animated(
        from: OverlayPose,
        to: OverlayPose,
        animation: &UiAnimation,
        now: Instant,
    ) -> Self {
        Self {
            from,
            to,
            duration_ms: animation.duration_ms,
            easing: animation.easing,
            generation: NEXT_ANIMATION_GENERATION.fetch_add(1, Ordering::Relaxed),
            started_at: now,
        }
    }

    /// Retargets the tween to a new pose. Returns `false` (and keeps the
    /// current state untouched) when the target is effectively unchanged.
    pub(crate) fn retarget(
        &mut self,
        target: OverlayPose,
        animation: &UiAnimation,
        now: Instant,
    ) -> bool {
        if poses_close(target, self.to) {
            return false;
        }
        let current = self.pose_at(now);
        self.from = current;
        self.to = target;
        self.duration_ms = animation.duration_ms;
        self.easing = animation.easing;
        self.generation += 1;
        self.started_at = now;
        true
    }

    pub(crate) fn pose_at(&self, now: Instant) -> OverlayPose {
        if self.duration_ms == 0 || self.from == self.to {
            return self.to;
        }
        let elapsed_ms = now.saturating_duration_since(self.started_at).as_secs_f32() * 1000.0;
        let t = (elapsed_ms / self.duration_ms as f32).clamp(0.0, 1.0);
        lerp_pose(self.from, self.to, apply_easing(self.easing, t))
    }

    pub(crate) fn is_animating(&self, now: Instant) -> bool {
        if self.duration_ms == 0 || self.from == self.to {
            return false;
        }
        let elapsed_ms = now.saturating_duration_since(self.started_at).as_secs_f32() * 1000.0;
        elapsed_ms < self.duration_ms as f32
    }
}

fn poses_close(left: OverlayPose, right: OverlayPose) -> bool {
    (left.x - right.x).abs() < TWEEN_EPSILON
        && (left.y - right.y).abs() < TWEEN_EPSILON
        && (left.width - right.width).abs() < TWEEN_EPSILON
        && (left.height - right.height).abs() < TWEEN_EPSILON
        && (left.opacity - right.opacity).abs() < TWEEN_EPSILON
}

pub(crate) fn apply_easing(easing: UiEasing, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    match easing {
        UiEasing::Linear => t,
        UiEasing::EaseIn => t * t,
        UiEasing::EaseOut => 1.0 - (1.0 - t).powi(5),
        UiEasing::EaseInOut => {
            if t < 0.5 {
                16.0 * t.powi(5)
            } else {
                1.0 - (-2.0 * t + 2.0).powi(5) / 2.0
            }
        }
    }
}

pub(crate) fn lerp_pose(from: OverlayPose, to: OverlayPose, t: f32) -> OverlayPose {
    let t = t.clamp(0.0, 1.0);
    OverlayPose {
        x: from.x + (to.x - from.x) * t,
        y: from.y + (to.y - from.y) * t,
        width: from.width + (to.width - from.width) * t,
        height: from.height + (to.height - from.height) * t,
        opacity: from.opacity + (to.opacity - from.opacity) * t,
    }
}

pub(crate) fn compute_pose(
    spec: &OverlaySpec,
    window_width: f32,
    window_height: f32,
) -> OverlayPose {
    let width = spec.width as f32 * spec.scale;
    let height = spec.height as f32 * spec.scale;
    let x = spec.x as f32;
    let y = spec.y as f32;
    let (left, top) = match spec.anchor {
        UiAnchor::TopLeft => (x, y),
        UiAnchor::TopCenter => ((window_width - width) / 2.0 + x, y),
        UiAnchor::TopRight => (window_width - width - x, y),
        UiAnchor::CenterLeft => (x, (window_height - height) / 2.0 + y),
        UiAnchor::Center => (
            (window_width - width) / 2.0 + x,
            (window_height - height) / 2.0 + y,
        ),
        UiAnchor::CenterRight => (window_width - width - x, (window_height - height) / 2.0 + y),
        UiAnchor::BottomLeft => (x, window_height - height - y),
        UiAnchor::BottomCenter => ((window_width - width) / 2.0 + x, window_height - height - y),
        UiAnchor::BottomRight => (window_width - width - x, window_height - height - y),
    };
    OverlayPose {
        x: left,
        y: top,
        width,
        height,
        opacity: spec.opacity,
    }
}

pub(crate) fn collect_overlays(entries: &[(UiSurface, ActionOrigin)]) -> Vec<OverlaySpec> {
    let mut overlays = Vec::new();
    for (surface, origin) in entries {
        let slot_rank = surface.contribution.slot.rank();
        let order = surface.contribution.order;
        let owner_key = surface.owner.clone();
        let surface_key = surface.contribution.surface_id.clone();
        walk_overlays(
            &surface.contribution.root,
            origin,
            order,
            slot_rank,
            &owner_key,
            &surface_key,
            &mut overlays,
        );
    }
    overlays.sort_by(|left, right| {
        left.z
            .cmp(&right.z)
            .then_with(|| left.slot_rank.cmp(&right.slot_rank))
            .then_with(|| left.order.cmp(&right.order))
            .then_with(|| left.owner_key.cmp(&right.owner_key))
            .then_with(|| left.surface_key.cmp(&right.surface_key))
            .then_with(|| left.node_id.cmp(&right.node_id))
    });
    overlays
}

fn walk_overlays(
    node: &UiNode,
    origin: &ActionOrigin,
    order: i32,
    slot_rank: u8,
    owner_key: &str,
    surface_key: &str,
    out: &mut Vec<OverlaySpec>,
) {
    if let UiNode::Overlay {
        id,
        x,
        y,
        width,
        height,
        anchor,
        z,
        scale,
        opacity,
        action,
        payload,
        animation,
        motion,
        follow,
        dismiss_action,
        backdrop,
        children,
    } = node
    {
        out.push(OverlaySpec {
            key: element_key_for(origin, id),
            node_id: id.clone(),
            origin: origin.clone(),
            x: x.unwrap_or(0),
            y: y.unwrap_or(0),
            width: *width,
            height: *height,
            anchor: *anchor,
            z: *z,
            scale: scale.unwrap_or(1.0),
            opacity: opacity.unwrap_or(1.0),
            action: action.clone(),
            payload: payload.clone(),
            animation: animation.clone().unwrap_or(UiAnimation {
                duration_ms: DEFAULT_ANIMATION_MS,
                easing: UiEasing::EaseOut,
            }),
            motion: motion.clone(),
            follow: follow.clone(),
            dismiss_action: dismiss_action.clone(),
            backdrop: backdrop.clone(),
            children: children.clone(),
            order,
            slot_rank,
            owner_key: owner_key.to_string(),
            surface_key: surface_key.to_string(),
        });
        // Overlay children belong to this overlay layer; nested overlays are
        // not hoisted into the window-level overlay list.
        return;
    }
    for child in node.children() {
        walk_overlays(child, origin, order, slot_rank, owner_key, surface_key, out);
    }
}

/// Window-resident overlays never cover the bottom-left settings gear.
pub(crate) const SETTINGS_KEEP_OUT: f32 = 84.0;

fn clamp_to_window(
    mut pose: OverlayPose,
    window_width: f32,
    window_height: f32,
    modal_backdrop: bool,
) -> OverlayPose {
    pose.width = pose.width.min(window_width.max(1.0));
    pose.height = pose.height.min(window_height.max(1.0));
    pose.x = pose.x.clamp(0.0, (window_width - pose.width).max(0.0));
    pose.y = pose.y.clamp(0.0, (window_height - pose.height).max(0.0));
    if modal_backdrop {
        // A full-window modal scrim is exempt from the settings-gear
        // keep-out: the gear renders above the overlay layer and stays
        // clickable on top of the backdrop.
        return pose;
    }
    let keep_x = SETTINGS_KEEP_OUT.min(window_width);
    let keep_top = (window_height - SETTINGS_KEEP_OUT).max(0.0);
    let overlaps_keep_out =
        pose.x < keep_x && pose.y < window_height && pose.y + pose.height > keep_top;
    if overlaps_keep_out {
        if keep_x + pose.width <= window_width {
            pose.x = keep_x;
        } else {
            let above_top = keep_top - pose.height;
            if above_top >= 0.0 {
                pose.y = pose.y.min(above_top);
            } else {
                pose.x = keep_x.min((window_width - pose.width).max(0.0));
            }
        }
    }
    pose.x = pose.x.clamp(0.0, (window_width - pose.width).max(0.0));
    pose.y = pose.y.clamp(0.0, (window_height - pose.height).max(0.0));
    pose
}

pub(crate) fn clamp_manual_position(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    window_width: f32,
    window_height: f32,
    modal_backdrop: bool,
) -> (f32, f32) {
    let pose = clamp_to_window(
        OverlayPose {
            x,
            y,
            width,
            height,
            opacity: 1.0,
        },
        window_width,
        window_height,
        modal_backdrop,
    );
    (pose.x, pose.y)
}

/// Computes the effective pose of every visible overlay, honoring dragged
/// positions and follow relationships, kept inside the window and clear of
/// the bottom-left settings button.
pub(crate) fn compute_poses(
    overlays: &[OverlaySpec],
    window_width: f32,
    window_height: f32,
    manual_positions: &BTreeMap<String, (f32, f32)>,
) -> BTreeMap<String, OverlayPose> {
    fn resolve(
        index: usize,
        overlays: &[OverlaySpec],
        window_width: f32,
        window_height: f32,
        manual_positions: &BTreeMap<String, (f32, f32)>,
        memo: &mut BTreeMap<usize, OverlayPose>,
        visiting: &mut BTreeSet<usize>,
    ) -> OverlayPose {
        if let Some(pose) = memo.get(&index) {
            return *pose;
        }
        let spec = &overlays[index];
        let mut width = spec.width as f32 * spec.scale;
        let mut height = spec.height as f32 * spec.scale;
        let left;
        let top;
        if let Some(follow) = &spec.follow {
            let target_index = overlays
                .iter()
                .enumerate()
                .position(|(i, other)| {
                    i != index
                        && other.node_id == *follow
                        && other.owner_key == spec.owner_key
                        && other.surface_key == spec.surface_key
                })
                .or_else(|| {
                    overlays
                        .iter()
                        .enumerate()
                        .position(|(i, other)| i != index && other.node_id == *follow)
                });
            if let Some(target_index) = target_index {
                if visiting.contains(&target_index) || visiting.contains(&index) {
                    let fallback = compute_pose(spec, window_width, window_height);
                    let clamped = clamp_to_window(
                        fallback,
                        window_width,
                        window_height,
                        spec.backdrop.is_some(),
                    );
                    memo.insert(index, clamped);
                    return clamped;
                }
                visiting.insert(index);
                let target_pose = resolve(
                    target_index,
                    overlays,
                    window_width,
                    window_height,
                    manual_positions,
                    memo,
                    visiting,
                );
                visiting.remove(&index);
                let gap = 10.0;
                let mut candidate_left = target_pose.x + target_pose.width + gap + spec.x as f32;
                if candidate_left + width > window_width {
                    let flipped = target_pose.x - width - gap + spec.x as f32;
                    candidate_left = if flipped >= 0.0 {
                        flipped
                    } else {
                        (window_width - width).max(0.0)
                    };
                }
                left = candidate_left;
                top = target_pose.y + spec.y as f32;
            } else {
                let base = compute_pose(spec, window_width, window_height);
                left = base.x;
                top = base.y;
            }
        } else {
            let base = compute_pose(spec, window_width, window_height);
            if let Some((x, y)) = manual_positions.get(&spec.key) {
                left = *x;
                top = *y;
            } else {
                left = base.x;
                top = base.y;
            }
        }
        width = width.min(window_width.max(1.0));
        height = height.min(window_height.max(1.0));
        let pose = clamp_to_window(
            OverlayPose {
                x: left,
                y: top,
                width,
                height,
                opacity: spec.opacity,
            },
            window_width,
            window_height,
            spec.backdrop.is_some(),
        );
        memo.insert(index, pose);
        pose
    }

    let mut memo = BTreeMap::new();
    let mut visiting = BTreeSet::new();
    let mut result = BTreeMap::new();
    for index in 0..overlays.len() {
        let pose = resolve(
            index,
            overlays,
            window_width,
            window_height,
            manual_positions,
            &mut memo,
            &mut visiting,
        );
        result.insert(overlays[index].key.clone(), pose);
    }
    result
}

/// Scale factor applied at the start of an enter tween and at the end of an
/// exit tween (0.96 -> 1.0 -> 0.96); the duration comes from the overlay's
/// `animation` field.
pub(crate) const OVERLAY_ANIMATION_SCALE: f32 = 0.96;

/// An overlay that vanished from the surface tree but is still fading out.
#[derive(Clone, Debug)]
pub(crate) struct ExitingOverlay {
    pub(crate) spec: OverlaySpec,
    pub(crate) tween: OverlayTween,
}

/// Pose an overlay enters from and exits to: slightly smaller than `pose`,
/// centred on it, fully transparent.
pub(crate) fn hidden_pose(pose: OverlayPose) -> OverlayPose {
    let width = pose.width * OVERLAY_ANIMATION_SCALE;
    let height = pose.height * OVERLAY_ANIMATION_SCALE;
    OverlayPose {
        x: pose.x + (pose.width - width) / 2.0,
        y: pose.y + (pose.height - height) / 2.0,
        width,
        height,
        opacity: 0.0,
    }
}

/// Advances the overlay tween/exit state for one frame. Pure so the enter,
/// exit and reduce-motion transitions can be unit tested without GPUI.
///
/// Returns the exit duration when new exiting ghosts were started (the
/// caller should schedule a repaint after it to prune them).
#[allow(clippy::too_many_arguments)]
pub(crate) fn update_overlay_states(
    states: &mut BTreeMap<String, OverlayTween>,
    exiting: &mut BTreeMap<String, ExitingOverlay>,
    specs: &mut BTreeMap<String, OverlaySpec>,
    overlays: &[OverlaySpec],
    poses: &BTreeMap<String, OverlayPose>,
    animate: bool,
    allow_exit: bool,
    dragging_key: Option<&str>,
    now: Instant,
) -> Option<Duration> {
    let active: BTreeSet<String> = overlays.iter().map(|spec| spec.key.clone()).collect();
    if !animate {
        // Reduced motion: never keep ghosts around; removals take effect now.
        exiting.clear();
    }
    // Drop ghosts whose fade-out finished (active keys are cancelled below
    // when they reappear and resume from the ghost pose).
    exiting.retain(|_, ghost| ghost.tween.is_animating(now));

    for spec in overlays {
        let Some(target) = poses.get(&spec.key).copied() else {
            continue;
        };
        // A key that reappears while fading out resumes from the faded pose.
        let resumed_from = exiting
            .remove(&spec.key)
            .map(|ghost| ghost.tween.pose_at(now));
        match states.get_mut(&spec.key) {
            Some(tween) => {
                if spec.follow.is_some() || dragging_key == Some(spec.key.as_str()) {
                    tween.from = target;
                    tween.to = target;
                    tween.duration_ms = 0;
                    tween.generation = tween.generation.wrapping_add(1);
                    tween.started_at = now;
                } else {
                    tween.retarget(target, &spec.animation, now);
                }
            }
            None => {
                let tween = match resumed_from {
                    Some(from) if animate && spec.animation.duration_ms > 0 => {
                        OverlayTween::animated(from, target, &spec.animation, now)
                    }
                    None if animate && spec.follow.is_none() && spec.animation.duration_ms > 0 => {
                        OverlayTween::animated(hidden_pose(target), target, &spec.animation, now)
                    }
                    _ => OverlayTween::new(target),
                };
                states.insert(spec.key.clone(), tween);
            }
        }
        specs.insert(spec.key.clone(), spec.clone());
    }
    let mut exit_delay: Option<Duration> = None;
    let leaving: Vec<String> = states
        .keys()
        .filter(|key| !active.contains(key.as_str()))
        .cloned()
        .collect();
    for key in leaving {
        let Some(tween) = states.remove(&key) else {
            continue;
        };
        let Some(spec) = specs.remove(&key) else {
            continue;
        };
        if animate && allow_exit && spec.animation.duration_ms > 0 {
            let current = tween.pose_at(now);
            let exit_tween =
                OverlayTween::animated(current, hidden_pose(current), &spec.animation, now);
            let delay = Duration::from_millis(exit_tween.duration_ms as u64);
            exit_delay = Some(exit_delay.map_or(delay, |existing: Duration| existing.max(delay)));
            exiting.insert(
                key,
                ExitingOverlay {
                    spec,
                    tween: exit_tween,
                },
            );
        }
    }
    specs.retain(|key, _| active.contains(key));
    exit_delay
}
#[cfg(test)]
mod tests {
    use super::*;
    use clevis_ui::{UiContribution, UiSlot, UI_PROTOCOL_VERSION};
    use serde_json::json;
    use std::time::Duration;

    fn spec(width: u16, height: u16, anchor: UiAnchor, x: i32, y: i32, scale: f32) -> OverlaySpec {
        OverlaySpec {
            key: "local:overlay".into(),
            node_id: "overlay".into(),
            origin: ActionOrigin::Local,
            x,
            y,
            width,
            height,
            anchor,
            z: 0,
            scale,
            opacity: 0.8,
            action: None,
            payload: None,
            animation: UiAnimation {
                duration_ms: DEFAULT_ANIMATION_MS,
                easing: UiEasing::EaseOut,
            },
            motion: None,
            follow: None,
            dismiss_action: None,
            backdrop: None,
            children: Vec::new(),
            order: 0,
            slot_rank: 2,
            owner_key: "owner".into(),
            surface_key: "surface".into(),
        }
    }

    fn pose(x: f32, y: f32, width: f32, height: f32, opacity: f32) -> OverlayPose {
        OverlayPose {
            x,
            y,
            width,
            height,
            opacity,
        }
    }

    #[test]
    fn compute_pose_covers_all_anchors_scale_and_insets() {
        // 200x100 scaled by 2 => 400x200 inside a 1000x800 window.
        let cases = [
            (UiAnchor::TopLeft, 10.0, 20.0),
            (UiAnchor::TopCenter, 310.0, 20.0),
            (UiAnchor::TopRight, 590.0, 20.0),
            (UiAnchor::CenterLeft, 10.0, 320.0),
            (UiAnchor::Center, 310.0, 320.0),
            (UiAnchor::CenterRight, 590.0, 320.0),
            (UiAnchor::BottomLeft, 10.0, 580.0),
            (UiAnchor::BottomCenter, 310.0, 580.0),
            (UiAnchor::BottomRight, 590.0, 580.0),
        ];
        for (anchor, expected_x, expected_y) in cases {
            let spec = spec(200, 100, anchor, 10, 20, 2.0);
            let pose = compute_pose(&spec, 1000.0, 800.0);
            assert!(
                (pose.x - expected_x).abs() < 1e-4,
                "anchor {anchor:?} x: {} != {expected_x}",
                pose.x
            );
            assert!(
                (pose.y - expected_y).abs() < 1e-4,
                "anchor {anchor:?} y: {} != {expected_y}",
                pose.y
            );
            assert_eq!(pose.width, 400.0);
            assert_eq!(pose.height, 200.0);
            assert_eq!(pose.opacity, 0.8);
        }

        // Negative insets push the overlay outward from the anchored edge.
        let spec = spec(200, 100, UiAnchor::BottomRight, -10, -5, 1.0);
        let pose = compute_pose(&spec, 1000.0, 800.0);
        assert_eq!(pose.x, 1000.0 - 200.0 + 10.0);
        assert_eq!(pose.y, 800.0 - 100.0 + 5.0);
    }

    #[test]
    fn easing_hits_endpoints_is_clamped_and_monotonic() {
        let easings = [
            UiEasing::Linear,
            UiEasing::EaseIn,
            UiEasing::EaseOut,
            UiEasing::EaseInOut,
        ];
        for easing in easings {
            assert_eq!(apply_easing(easing, 0.0), 0.0);
            assert!((apply_easing(easing, 1.0) - 1.0).abs() < 1e-6);
            assert_eq!(apply_easing(easing, -2.0), 0.0);
            assert_eq!(apply_easing(easing, 2.0), 1.0);
            let mut previous = 0.0;
            for step in 0..=100 {
                let t = step as f32 / 100.0;
                let value = apply_easing(easing, t);
                assert!(
                    value >= previous - 1e-6,
                    "easing {easing:?} decreased at t={t}: {value} < {previous}"
                );
                previous = value;
            }
        }
        assert!((apply_easing(UiEasing::Linear, 0.25) - 0.25).abs() < 1e-6);
        assert!((apply_easing(UiEasing::EaseIn, 0.5) - 0.25).abs() < 1e-6);
        assert!((apply_easing(UiEasing::EaseOut, 0.5) - 0.96875).abs() < 1e-6);
        assert!((apply_easing(UiEasing::EaseInOut, 0.5) - 0.5).abs() < 1e-6);
        assert!((apply_easing(UiEasing::EaseInOut, 0.25) - 16.0 * 0.25_f32.powi(5)).abs() < 1e-6);
    }

    #[test]
    fn lerp_pose_interpolates_all_fields() {
        let from = pose(0.0, 10.0, 100.0, 50.0, 0.2);
        let to = pose(20.0, 30.0, 200.0, 150.0, 1.0);
        assert_eq!(lerp_pose(from, to, 0.0), from);
        assert_eq!(lerp_pose(from, to, 1.0), to);
        let mid = lerp_pose(from, to, 0.5);
        assert_eq!(mid, pose(10.0, 20.0, 150.0, 100.0, 0.6));
        // Out-of-range t is clamped.
        assert_eq!(lerp_pose(from, to, -1.0), from);
        assert_eq!(lerp_pose(from, to, 3.0), to);
    }

    #[test]
    fn tween_starts_static_and_ignores_identical_targets() {
        let target = pose(10.0, 20.0, 100.0, 50.0, 1.0);
        let mut tween = OverlayTween::new(target);
        assert_eq!(tween.from, target);
        assert_eq!(tween.to, target);
        assert_eq!(tween.duration_ms, 0);
        assert_eq!(tween.easing, UiEasing::EaseOut);
        assert_eq!(tween.generation, 0);
        let now = tween.started_at + Duration::from_millis(10);
        assert!(!tween.is_animating(now));
        assert_eq!(tween.pose_at(now), target);

        let animation = UiAnimation {
            duration_ms: 200,
            easing: UiEasing::Linear,
        };
        // Within epsilon => no retarget, generation unchanged.
        let almost = pose(10.005, 20.0, 100.0, 50.0, 1.0);
        assert!(!tween.retarget(almost, &animation, now));
        assert_eq!(tween.generation, 0);
        assert_eq!(tween.duration_ms, 0);
    }

    #[test]
    fn tween_retarget_interpolates_and_interrupts_without_jump() {
        let start = pose(0.0, 0.0, 100.0, 50.0, 1.0);
        let mut tween = OverlayTween::new(start);
        let animation = UiAnimation {
            duration_ms: 200,
            easing: UiEasing::Linear,
        };
        let t0 = tween.started_at;
        let target = pose(100.0, 200.0, 300.0, 150.0, 0.5);
        assert!(tween.retarget(target, &animation, t0));
        assert_eq!(tween.generation, 1);
        assert_eq!(tween.from, start);
        assert_eq!(tween.to, target);
        assert_eq!(tween.duration_ms, 200);
        assert_eq!(tween.easing, UiEasing::Linear);
        assert!(tween.is_animating(t0));
        assert_eq!(tween.pose_at(t0), start);

        let mid = t0 + Duration::from_millis(100);
        let midway = tween.pose_at(mid);
        assert_eq!(midway, pose(50.0, 100.0, 200.0, 100.0, 0.75));
        assert!(tween.is_animating(mid));

        let end = t0 + Duration::from_millis(250);
        assert_eq!(tween.pose_at(end), target);
        assert!(!tween.is_animating(end));

        // Interrupting mid-flight starts from the in-flight pose so there is
        // no visual jump, and advances the generation.
        let third = pose(0.0, 0.0, 100.0, 50.0, 1.0);
        let animation2 = UiAnimation {
            duration_ms: 400,
            easing: UiEasing::EaseIn,
        };
        assert!(tween.retarget(third, &animation2, mid));
        assert_eq!(tween.generation, 2);
        assert_eq!(tween.from, midway);
        assert_eq!(tween.to, third);
        assert_eq!(tween.duration_ms, 400);
        assert_eq!(tween.easing, UiEasing::EaseIn);
        assert_eq!(tween.started_at, mid);
        assert_eq!(tween.pose_at(mid), midway);
    }

    #[test]
    fn tween_with_zero_duration_is_immediately_at_target() {
        let mut tween = OverlayTween::new(pose(0.0, 0.0, 10.0, 10.0, 1.0));
        let target = pose(50.0, 60.0, 70.0, 80.0, 0.4);
        let now = tween.started_at;
        let animation = UiAnimation {
            duration_ms: 0,
            easing: UiEasing::EaseInOut,
        };
        assert!(tween.retarget(target, &animation, now));
        assert_eq!(tween.generation, 1);
        assert!(!tween.is_animating(now));
        assert_eq!(tween.pose_at(now), target);
    }

    fn overlay_node(id: &str, z: i32, children: Vec<UiNode>) -> UiNode {
        UiNode::Overlay {
            id: id.into(),
            x: None,
            y: None,
            width: 100,
            height: 50,
            anchor: UiAnchor::TopLeft,
            z,
            scale: None,
            opacity: None,
            action: None,
            payload: None,
            animation: None,
            motion: None,
            follow: None,
            dismiss_action: None,
            backdrop: None,
            children,
        }
    }

    fn surface(owner: &str, surface_id: &str, slot: UiSlot, order: i32, root: UiNode) -> UiSurface {
        UiSurface {
            owner: owner.into(),
            seq: 1,
            contribution: UiContribution {
                protocol: UI_PROTOCOL_VERSION,
                surface_id: surface_id.into(),
                title: None,
                window: "main".into(),
                category: None,
                chrome: None,
                slot,
                order,
                root,
                components: Vec::new(),
            },
        }
    }

    #[test]
    fn modal_backdrop_is_exempt_from_settings_gear_keep_out() {
        let mut modal = spec(300, 200, UiAnchor::BottomLeft, 0, 0, 1.0);
        modal.backdrop = Some(UiOverlayBackdrop {
            opacity: 0.4,
            dismiss_on_click: true,
        });
        let poses = compute_poses(&[modal.clone()], 800.0, 600.0, &BTreeMap::new());
        let pose = poses.get("local:overlay").unwrap();
        assert_eq!((pose.x, pose.y), (0.0, 400.0));

        // A plain (non-modal) overlay anchored in the same corner is nudged
        // clear of the bottom-left settings gear.
        modal.backdrop = None;
        let poses = compute_poses(&[modal], 800.0, 600.0, &BTreeMap::new());
        let pose = poses.get("local:overlay").unwrap();
        assert_eq!(pose.x, SETTINGS_KEEP_OUT);
    }
    #[test]
    fn hidden_pose_fades_and_shrinks_about_the_center() {
        let target = pose(100.0, 50.0, 200.0, 100.0, 1.0);
        let hidden = hidden_pose(target);
        assert_eq!(hidden.opacity, 0.0);
        assert!((hidden.width - 192.0).abs() < 1e-4);
        assert!((hidden.height - 96.0).abs() < 1e-4);
        assert!((hidden.x - 104.0).abs() < 1e-4);
        assert!((hidden.y - 52.0).abs() < 1e-4);
    }

    #[test]
    fn new_overlay_enters_with_fade_and_scale_tween() {
        let mut states = BTreeMap::new();
        let mut exiting = BTreeMap::new();
        let mut specs = BTreeMap::new();
        let spec = spec(200, 100, UiAnchor::Center, 0, 0, 1.0);
        let now = Instant::now();
        let poses = compute_poses(std::slice::from_ref(&spec), 800.0, 600.0, &BTreeMap::new());
        let delay = update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            std::slice::from_ref(&spec),
            &poses,
            true,
            true,
            None,
            now,
        );
        assert_eq!(delay, None);
        let tween = states.get("local:overlay").unwrap();
        let target = poses.get("local:overlay").unwrap();
        assert!(tween.is_animating(now));
        assert_eq!(tween.to, *target);
        assert_eq!(tween.from.opacity, 0.0);
        assert!(tween.from.width < target.width);
        assert_eq!(tween.duration_ms, DEFAULT_ANIMATION_MS);
        let mid = tween.pose_at(now + Duration::from_millis((DEFAULT_ANIMATION_MS / 2) as u64));
        assert!(mid.opacity > 0.0 && mid.opacity < 1.0);
        assert_eq!(
            tween.pose_at(now + Duration::from_millis((DEFAULT_ANIMATION_MS + 1) as u64)),
            *target
        );
    }

    #[test]
    fn reduced_motion_and_follow_overlays_appear_instantly() {
        let spec = spec(200, 100, UiAnchor::Center, 0, 0, 1.0);
        let mut follow = spec.clone();
        follow.key = "local:follow".into();
        follow.follow = Some("overlay".into());
        let overlays = vec![spec.clone(), follow];
        let poses = compute_poses(&overlays, 800.0, 600.0, &BTreeMap::new());
        let now = Instant::now();
        let mut states = BTreeMap::new();
        let mut exiting = BTreeMap::new();
        let mut specs = BTreeMap::new();
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            &overlays,
            &poses,
            false,
            true,
            None,
            now,
        );
        assert_eq!(states["local:overlay"].duration_ms, 0);
        assert_eq!(states["local:follow"].duration_ms, 0);

        let mut states = BTreeMap::new();
        let mut exiting = BTreeMap::new();
        let mut specs = BTreeMap::new();
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            &overlays,
            &poses,
            true,
            true,
            None,
            now,
        );
        assert_eq!(states["local:follow"].duration_ms, 0);
        assert_eq!(states["local:overlay"].duration_ms, DEFAULT_ANIMATION_MS);
    }

    #[test]
    fn vanishing_overlay_becomes_fading_ghost_and_is_pruned() {
        let spec = spec(200, 100, UiAnchor::Center, 0, 0, 1.0);
        let now = Instant::now();
        let poses = compute_poses(std::slice::from_ref(&spec), 800.0, 600.0, &BTreeMap::new());
        let mut states = BTreeMap::new();
        let mut exiting = BTreeMap::new();
        let mut specs = BTreeMap::new();
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            std::slice::from_ref(&spec),
            &poses,
            true,
            true,
            None,
            now,
        );
        let later = now + Duration::from_millis((DEFAULT_ANIMATION_MS + 5) as u64);
        let delay = update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            &[],
            &BTreeMap::new(),
            true,
            true,
            None,
            later,
        );
        assert_eq!(
            delay,
            Some(Duration::from_millis(DEFAULT_ANIMATION_MS as u64))
        );
        assert!(states.is_empty());
        let ghost = exiting.get("local:overlay").unwrap();
        assert_eq!(ghost.spec.key, "local:overlay");
        assert_eq!(ghost.tween.from.opacity, 0.8);
        assert_eq!(ghost.tween.to.opacity, 0.0);
        assert!(ghost.tween.is_animating(later));
        let mid = ghost
            .tween
            .pose_at(later + Duration::from_millis((DEFAULT_ANIMATION_MS / 2) as u64));
        assert!(mid.opacity > 0.0 && mid.opacity < 0.8);
        let done = later + Duration::from_millis((DEFAULT_ANIMATION_MS + 5) as u64);
        assert_eq!(
            update_overlay_states(
                &mut states,
                &mut exiting,
                &mut specs,
                &[],
                &BTreeMap::new(),
                true,
                true,
                None,
                done,
            ),
            None
        );
        assert!(exiting.is_empty());
    }

    #[test]
    fn vanishing_overlay_disappears_immediately_when_animations_are_off() {
        let spec = spec(200, 100, UiAnchor::Center, 0, 0, 1.0);
        let now = Instant::now();
        let poses = compute_poses(std::slice::from_ref(&spec), 800.0, 600.0, &BTreeMap::new());
        let mut states = BTreeMap::new();
        let mut exiting = BTreeMap::new();
        let mut specs = BTreeMap::new();
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            std::slice::from_ref(&spec),
            &poses,
            true,
            true,
            None,
            now,
        );
        let delay = update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            &[],
            &BTreeMap::new(),
            false,
            true,
            None,
            now + Duration::from_millis((DEFAULT_ANIMATION_MS + 5) as u64),
        );
        assert_eq!(delay, None);
        assert!(exiting.is_empty());
        assert!(states.is_empty());
    }

    #[test]
    fn reappearing_overlay_cancels_exit_and_resumes_from_ghost_pose() {
        let spec = spec(200, 100, UiAnchor::Center, 0, 0, 1.0);
        let now = Instant::now();
        let poses = compute_poses(std::slice::from_ref(&spec), 800.0, 600.0, &BTreeMap::new());
        let mut states = BTreeMap::new();
        let mut exiting = BTreeMap::new();
        let mut specs = BTreeMap::new();
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            std::slice::from_ref(&spec),
            &poses,
            true,
            true,
            None,
            now,
        );
        let t1 = now + Duration::from_millis((DEFAULT_ANIMATION_MS + 5) as u64);
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            &[],
            &BTreeMap::new(),
            true,
            true,
            None,
            t1,
        );
        assert!(exiting.contains_key("local:overlay"));
        let t2 = t1 + Duration::from_millis(60);
        let ghost_pose = exiting["local:overlay"].tween.pose_at(t2);
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            std::slice::from_ref(&spec),
            &poses,
            true,
            true,
            None,
            t2,
        );
        assert!(!exiting.contains_key("local:overlay"));
        let tween = &states["local:overlay"];
        assert_eq!(tween.from, ghost_pose);
        assert_eq!(tween.to, poses["local:overlay"]);
        assert!(tween.is_animating(t2));
    }
    #[test]
    fn collect_overlays_extracts_nested_specs_and_sorts_them() {
        let button = UiNode::Button {
            id: "inside".into(),
            label: "Inside".into(),
            action: "act.inside".into(),
            payload: None,
            tone: clevis_ui::UiTone::Neutral,
            selected: false,
            disabled: false,
            compact: false,
        };
        let detailed = UiNode::Overlay {
            id: "detailed".into(),
            x: Some(3),
            y: Some(-4),
            width: 120,
            height: 60,
            anchor: UiAnchor::BottomRight,
            z: 2,
            scale: Some(1.5),
            opacity: Some(0.5),
            action: Some("act.overlay".into()),
            payload: Some(json!({"k": 1})),
            animation: Some(UiAnimation {
                duration_ms: 500,
                easing: UiEasing::EaseInOut,
            }),
            motion: Some(UiMotion {
                dx: 4,
                dy: -2,
                scale_delta: Some(0.1),
                duration_ms: 1200,
                easing: UiEasing::EaseInOut,
            }),
            follow: None,
            dismiss_action: None,
            backdrop: None,
            // A nested overlay inside an overlay must not be hoisted.
            children: vec![button.clone(), overlay_node("hidden-nested", 9, Vec::new())],
        };
        let root_a = UiNode::Column {
            id: "root-a".into(),
            gap: None,
            children: vec![
                detailed,
                UiNode::Panel {
                    id: "panel".into(),
                    title: None,
                    tone: None,
                    grow: false,
                    padding: None,
                    max_width: None,
                    align: None,
                    elevated: false,
                    children: vec![UiNode::Column {
                        id: "inner".into(),
                        gap: None,
                        children: vec![overlay_node("a-z0", 0, Vec::new())],
                    }],
                },
                overlay_node("a-z1", 1, Vec::new()),
            ],
        };
        let root_b = UiNode::Column {
            id: "root-b".into(),
            gap: None,
            children: vec![overlay_node("b-z1", 1, Vec::new())],
        };
        let remote_a = ActionOrigin::Remote {
            owner: "owner-a".into(),
            surface_id: "s1".into(),
            seq: 1,
        };
        let remote_b = ActionOrigin::Remote {
            owner: "owner-b".into(),
            surface_id: "s0".into(),
            seq: 1,
        };
        let entries = vec![
            (
                surface("owner-a", "s1", UiSlot::Left, 5, root_a),
                remote_a.clone(),
            ),
            (
                surface("owner-b", "s0", UiSlot::Top, 10, root_b),
                remote_b.clone(),
            ),
        ];
        let overlays = collect_overlays(&entries);
        let keys: Vec<&str> = overlays.iter().map(|spec| spec.key.as_str()).collect();
        // z0 first; z1 tie broken by slot rank (Top 0 before Left 1); z2 last.
        assert_eq!(
            keys,
            vec![
                "remote:owner-a/s1:a-z0",
                "remote:owner-b/s0:b-z1",
                "remote:owner-a/s1:a-z1",
                "remote:owner-a/s1:detailed",
            ]
        );

        let defaults = &overlays[0];
        assert_eq!(defaults.node_id, "a-z0");
        assert_eq!(defaults.x, 0);
        assert_eq!(defaults.y, 0);
        assert_eq!(defaults.width, 100);
        assert_eq!(defaults.height, 50);
        assert_eq!(defaults.anchor, UiAnchor::TopLeft);
        assert_eq!(defaults.scale, 1.0);
        assert_eq!(defaults.opacity, 1.0);
        assert_eq!(defaults.animation.duration_ms, 240);
        assert_eq!(defaults.animation.easing, UiEasing::EaseOut);
        assert!(defaults.motion.is_none());
        assert!(defaults.children.is_empty());
        assert_eq!(defaults.slot_rank, UiSlot::Left.rank());
        assert_eq!(defaults.order, 5);
        assert_eq!(defaults.owner_key, "owner-a");
        assert_eq!(defaults.surface_key, "s1");

        let detail = overlays.last().unwrap();
        assert_eq!(detail.x, 3);
        assert_eq!(detail.y, -4);
        assert_eq!(detail.width, 120);
        assert_eq!(detail.height, 60);
        assert_eq!(detail.anchor, UiAnchor::BottomRight);
        assert_eq!(detail.z, 2);
        assert_eq!(detail.scale, 1.5);
        assert_eq!(detail.opacity, 0.5);
        assert_eq!(detail.action.as_deref(), Some("act.overlay"));
        assert_eq!(detail.payload, Some(json!({"k": 1})));
        assert_eq!(detail.animation.duration_ms, 500);
        assert_eq!(detail.animation.easing, UiEasing::EaseInOut);
        let motion = detail.motion.as_ref().unwrap();
        assert_eq!(motion.dx, 4);
        assert_eq!(motion.dy, -2);
        assert_eq!(motion.scale_delta, Some(0.1));
        assert_eq!(motion.duration_ms, 1200);
        assert_eq!(detail.children.len(), 2);
        assert_eq!(detail.children[0], button);
        assert_eq!(detail.children[1].id(), "hidden-nested");

        // No nested "hidden-nested" overlay was collected.
        assert!(overlays.iter().all(|spec| spec.node_id != "hidden-nested"));
    }

    #[test]
    fn collect_overlays_uses_local_keys_and_tie_breaks_surface_and_node_id() {
        let mk = |surface_id: &str, order: i32, nodes: Vec<&str>| {
            let children = nodes
                .into_iter()
                .map(|id| overlay_node(id, 1, Vec::new()))
                .collect();
            let root = UiNode::Column {
                id: "root".into(),
                gap: None,
                children,
            };
            (
                surface("owner", surface_id, UiSlot::Center, order, root),
                ActionOrigin::Local,
            )
        };
        let mut entries = Vec::new();
        entries.push(mk("s2", 1, vec!["b"]));
        entries.push(mk("s1", 1, vec!["z", "a"]));
        entries.push(mk("s0", 2, vec!["a"]));
        let overlays = collect_overlays(&entries);
        let keys: Vec<&str> = overlays.iter().map(|spec| spec.key.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "local:a", // order 1, surface s1, node a
                "local:z", // order 1, surface s1, node z
                "local:b", // order 1, surface s2
                "local:a", // order 2, surface s0
            ]
        );
        assert_eq!(overlays[0].surface_key, "s1");
        assert_eq!(overlays[3].surface_key, "s0");
    }

    #[test]
    fn animated_tweens_get_unique_generations() {
        let target = pose(10.0, 20.0, 100.0, 50.0, 1.0);
        let animation = UiAnimation {
            duration_ms: 240,
            easing: UiEasing::EaseOut,
        };
        let now = Instant::now();
        let first = OverlayTween::animated(hidden_pose(target), target, &animation, now);
        let second = OverlayTween::animated(hidden_pose(target), target, &animation, now);
        assert_ne!(first.generation, second.generation);
        assert!(first.generation > 0);
        assert!(second.generation > 0);
    }

    #[test]
    fn dragging_and_follow_overlays_snap_without_tween() {
        let spec = spec(200, 100, UiAnchor::Center, 0, 0, 1.0);
        let now = Instant::now();
        let poses = compute_poses(std::slice::from_ref(&spec), 800.0, 600.0, &BTreeMap::new());
        let mut states = BTreeMap::new();
        let mut exiting = BTreeMap::new();
        let mut specs = BTreeMap::new();
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            std::slice::from_ref(&spec),
            &poses,
            true,
            true,
            None,
            now,
        );
        let target = poses["local:overlay"];
        let mid = now + Duration::from_millis(80);
        assert!(states["local:overlay"].is_animating(mid));
        // Holding the overlay freezes it at the target immediately.
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            std::slice::from_ref(&spec),
            &poses,
            true,
            true,
            Some("local:overlay"),
            mid,
        );
        let tween = &states["local:overlay"];
        assert_eq!(tween.from, target);
        assert_eq!(tween.to, target);
        assert_eq!(tween.duration_ms, 0);
        assert!(!tween.is_animating(mid));
        assert_eq!(tween.pose_at(mid), target);

        // A follow overlay never tweens; retargeting snaps to the new pose.
        let mut follow = spec.clone();
        follow.key = "local:follow".into();
        follow.follow = Some("overlay".into());
        let mut poses = BTreeMap::new();
        let first = pose(0.0, 0.0, 200.0, 100.0, 1.0);
        poses.insert("local:follow".into(), first);
        let mut states = BTreeMap::new();
        let mut exiting = BTreeMap::new();
        let mut specs = BTreeMap::new();
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            std::slice::from_ref(&follow),
            &poses,
            true,
            true,
            None,
            now,
        );
        assert_eq!(states["local:follow"].from, first);
        assert_eq!(states["local:follow"].to, first);
        assert_eq!(states["local:follow"].duration_ms, 0);
        let moved = pose(40.0, 30.0, 200.0, 100.0, 1.0);
        poses.insert("local:follow".into(), moved);
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            std::slice::from_ref(&follow),
            &poses,
            true,
            true,
            None,
            mid,
        );
        let tween = &states["local:follow"];
        assert_eq!(tween.from, moved);
        assert_eq!(tween.to, moved);
        assert_eq!(tween.duration_ms, 0);
        assert!(!tween.is_animating(mid));
    }

    #[test]
    fn closing_overlay_mid_enter_fades_from_current_pose() {
        let spec = spec(200, 100, UiAnchor::Center, 0, 0, 1.0);
        let now = Instant::now();
        let poses = compute_poses(std::slice::from_ref(&spec), 800.0, 600.0, &BTreeMap::new());
        let mut states = BTreeMap::new();
        let mut exiting = BTreeMap::new();
        let mut specs = BTreeMap::new();
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            std::slice::from_ref(&spec),
            &poses,
            true,
            true,
            None,
            now,
        );
        let enter_generation = states["local:overlay"].generation;
        let mid = now + Duration::from_millis(80);
        let in_flight = states["local:overlay"].pose_at(mid);
        assert!(in_flight.opacity > 0.0 && in_flight.opacity < poses["local:overlay"].opacity);
        let delay = update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            &[],
            &BTreeMap::new(),
            true,
            true,
            None,
            mid,
        );
        assert_eq!(
            delay,
            Some(Duration::from_millis(DEFAULT_ANIMATION_MS as u64))
        );
        assert!(states.is_empty());
        let ghost = exiting.get("local:overlay").unwrap();
        assert_eq!(ghost.tween.from, in_flight);
        assert_eq!(ghost.tween.to.opacity, 0.0);
        assert!(ghost.tween.is_animating(mid));
        assert_ne!(ghost.tween.generation, enter_generation);
        assert_eq!(ghost.tween.pose_at(mid), in_flight);
    }

    #[test]
    fn disabling_animations_clears_existing_ghosts() {
        let spec = spec(200, 100, UiAnchor::Center, 0, 0, 1.0);
        let now = Instant::now();
        let poses = compute_poses(std::slice::from_ref(&spec), 800.0, 600.0, &BTreeMap::new());
        let mut states = BTreeMap::new();
        let mut exiting = BTreeMap::new();
        let mut specs = BTreeMap::new();
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            std::slice::from_ref(&spec),
            &poses,
            true,
            true,
            None,
            now,
        );
        let t1 = now + Duration::from_millis(5);
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            &[],
            &BTreeMap::new(),
            true,
            true,
            None,
            t1,
        );
        assert!(exiting.contains_key("local:overlay"));
        let t2 = t1 + Duration::from_millis(40);
        let delay = update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            &[],
            &BTreeMap::new(),
            false,
            true,
            None,
            t2,
        );
        assert_eq!(delay, None);
        assert!(exiting.is_empty());
        assert!(states.is_empty());
    }

    #[test]
    fn window_switch_skips_exit_ghosts() {
        let spec = spec(200, 100, UiAnchor::Center, 0, 0, 1.0);
        let now = Instant::now();
        let poses = compute_poses(std::slice::from_ref(&spec), 800.0, 600.0, &BTreeMap::new());
        let mut states = BTreeMap::new();
        let mut exiting = BTreeMap::new();
        let mut specs = BTreeMap::new();
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            std::slice::from_ref(&spec),
            &poses,
            true,
            true,
            None,
            now,
        );
        let later = now + Duration::from_millis(80);
        let delay = update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            &[],
            &BTreeMap::new(),
            true,
            false,
            None,
            later,
        );
        assert_eq!(delay, None);
        assert!(exiting.is_empty());
        assert!(states.is_empty());
        assert!(specs.is_empty());
    }

    #[test]
    fn leaving_follow_overlay_also_fades_as_ghost() {
        let base = spec(200, 100, UiAnchor::Center, 0, 0, 1.0);
        let mut follow = base.clone();
        follow.key = "local:follow".into();
        follow.follow = Some("overlay".into());
        let overlays = vec![base.clone(), follow.clone()];
        let poses = compute_poses(&overlays, 800.0, 600.0, &BTreeMap::new());
        let now = Instant::now();
        let mut states = BTreeMap::new();
        let mut exiting = BTreeMap::new();
        let mut specs = BTreeMap::new();
        update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            &overlays,
            &poses,
            true,
            true,
            None,
            now,
        );
        assert_eq!(states["local:follow"].duration_ms, 0);
        let there = poses["local:follow"];
        let t1 = now + Duration::from_millis(10);
        let delay = update_overlay_states(
            &mut states,
            &mut exiting,
            &mut specs,
            std::slice::from_ref(&base),
            &poses,
            true,
            true,
            None,
            t1,
        );
        assert_eq!(
            delay,
            Some(Duration::from_millis(DEFAULT_ANIMATION_MS as u64))
        );
        assert!(states.contains_key("local:overlay"));
        assert!(!states.contains_key("local:follow"));
        let ghost = exiting.get("local:follow").unwrap();
        assert_eq!(ghost.spec.follow.as_deref(), Some("overlay"));
        assert_eq!(ghost.tween.from, there);
        assert_eq!(ghost.tween.to.opacity, 0.0);
        assert!(ghost.tween.is_animating(t1));
    }
}
