//! Semantic design tokens shared by UI producers and renderers.
//!
//! Palette-dependent values live on the renderer theme (base/accent aware);
//! everything that must stay consistent across components is defined once here
//! so nodes never hardcode raw spacing, radii, type sizes, elevation or motion.

/// Spacing scale in logical pixels.
pub mod spacing {
    /// Hairline gap inside a control.
    pub const XS: u8 = 4;
    /// Default gap between inline items.
    pub const SM: u8 = 8;
    /// Gap between related rows.
    pub const MD: u8 = 12;
    /// Panel and card padding.
    pub const LG: u8 = 16;
    /// Section separation.
    pub const XL: u8 = 24;
    /// Page padding.
    pub const XXL: u8 = 32;
    pub const SCALE: [u8; 6] = [XS, SM, MD, LG, XL, XXL];
}

/// Corner radius scale in logical pixels.
pub mod radius {
    pub const SM: f32 = 6.0;
    pub const MD: f32 = 10.0;
    pub const LG: f32 = 14.0;
    pub const XL: f32 = 18.0;
    pub const SCALE: [f32; 4] = [SM, MD, LG, XL];
}

/// Type scale in logical pixels.
pub mod typography {
    pub const CAPTION: f32 = 11.0;
    pub const SMALL: f32 = 12.0;
    pub const BODY: f32 = 13.0;
    pub const STRONG: f32 = 14.0;
    pub const TITLE: f32 = 16.0;
    pub const DISPLAY: f32 = 20.0;
    pub const SCALE: [f32; 6] = [CAPTION, SMALL, BODY, STRONG, TITLE, DISPLAY];
}

/// Elevation shadows as `(blur, y offset, opacity)`.
pub mod elevation {
    pub const LOW: (f32, f32, f32) = (6.0, 2.0, 0.18);
    pub const MEDIUM: (f32, f32, f32) = (16.0, 6.0, 0.26);
    pub const HIGH: (f32, f32, f32) = (32.0, 12.0, 0.34);
}

/// Motion durations in milliseconds.
pub mod motion {
    pub const FAST_MS: u32 = 120;
    pub const BASE_MS: u32 = 180;
    pub const SLOW_MS: u32 = 280;
    pub const SPINNER_MS: u32 = 900;
}

/// Border widths in logical pixels.
pub mod borders {
    pub const HAIRLINE: f32 = 1.0;
    pub const FOCUS_WIDTH: f32 = 2.0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spacing_radius_and_type_scales_are_monotonic() {
        assert!(spacing::SCALE.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(radius::SCALE.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(typography::SCALE.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(spacing::SCALE[0], 4);
        assert_eq!(spacing::SCALE[5], 32);
        assert_eq!(radius::SCALE[0], 6.0);
        assert_eq!(radius::SCALE[3], 18.0);
        assert_eq!(typography::SCALE[0], 11.0);
        assert_eq!(typography::SCALE[5], 20.0);
    }

    #[test]
    fn elevation_opacity_and_motion_durations_increase() {
        assert!(elevation::LOW.2 < elevation::MEDIUM.2);
        assert!(elevation::MEDIUM.2 < elevation::HIGH.2);
        assert!(motion::FAST_MS < motion::BASE_MS);
        assert!(motion::BASE_MS < motion::SLOW_MS);
        assert!(borders::HAIRLINE < borders::FOCUS_WIDTH);
    }
}
