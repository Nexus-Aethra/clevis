use crate::protocol::UiSurface;

/// Canonical snapshot ordering: window, settings category, slot rank, explicit
/// order, owner and surface id. Renderers may regroup slots but keep this order
/// within a slot.
pub fn sort_surfaces(surfaces: &mut [UiSurface]) {
    surfaces.sort_by(|left, right| {
        left.contribution
            .window
            .cmp(&right.contribution.window)
            .then_with(|| {
                left.contribution
                    .category_or_default()
                    .cmp(right.contribution.category_or_default())
            })
            .then_with(|| {
                left.contribution
                    .slot
                    .rank()
                    .cmp(&right.contribution.slot.rank())
            })
            .then_with(|| left.contribution.order.cmp(&right.contribution.order))
            .then_with(|| left.owner.cmp(&right.owner))
            .then_with(|| {
                left.contribution
                    .surface_id
                    .cmp(&right.contribution.surface_id)
            })
    });
}

/// Surfaces belonging to one window, preserving the canonical order.
pub fn window_surfaces(surfaces: &[UiSurface], window: &str) -> Vec<UiSurface> {
    let mut matched: Vec<UiSurface> = surfaces
        .iter()
        .filter(|surface| surface.contribution.window == window)
        .cloned()
        .collect();
    sort_surfaces(&mut matched);
    matched
}
