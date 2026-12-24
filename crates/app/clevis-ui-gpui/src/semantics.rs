//! Semantic colour layer on top of the base/accent theme pair.
//!
//! Every component reads named roles from here instead of raw hex values so
//! the palette stays coherent across dark, light and system modes.

use crate::render::{Theme, ThemeBase};
use gpui::{rgb, Rgba};

impl Theme {
    /// Window backdrop behind all columns.
    pub fn canvas(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x08080a),
            ThemeBase::White => rgb(0xf7f7f9),
        }
    }

    /// Primary column / panel surface.
    pub fn surface_1(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x0e0e13),
            ThemeBase::White => rgb(0xffffff),
        }
    }

    /// Raised row, input and tab-track surface.
    pub fn surface_2(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x14141a),
            ThemeBase::White => rgb(0xf1f1f4),
        }
    }

    /// Hovered or selected surface.
    pub fn surface_3(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x1c1c24),
            ThemeBase::White => rgb(0xe8e8ee),
        }
    }

    pub fn border_subtle(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x1e1e26),
            ThemeBase::White => rgb(0xe4e4ea),
        }
    }

    pub fn border_strong(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x2f2f3a),
            ThemeBase::White => rgb(0xcfcfd8),
        }
    }

    pub fn accent_hover(self) -> Rgba {
        self.accent().opacity(0.86)
    }

    pub fn accent_pressed(self) -> Rgba {
        self.accent().opacity(0.72)
    }

    pub fn accent_ghost(self) -> Rgba {
        self.accent().opacity(0.14)
    }

    /// Focus ring shown around focused inputs.
    pub fn focus_ring(self) -> Rgba {
        self.accent().opacity(0.55)
    }

    pub fn success(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x4ade80),
            ThemeBase::White => rgb(0x0b8a60),
        }
    }

    pub fn warning(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0xf2c56b),
            ThemeBase::White => rgb(0x9a5f00),
        }
    }

    pub fn danger(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0xff7f8e),
            ThemeBase::White => rgb(0xcc3347),
        }
    }

    pub fn info(self) -> Rgba {
        self.accent()
    }
}
