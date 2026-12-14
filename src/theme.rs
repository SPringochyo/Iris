//! Material 3 inspired colour roles and reader palettes.
//!
//! A palette has two surfaces of concern: application chrome (`bg`, `surface`,
//! `sidebar`, …) and the reading paper (`reading_bg`, `reading_text`, …).
//! `AccentColor` supplies the primary role while each `ThemeKind` supplies the
//! neutral tones.

use gpui::{Hsla, hsla, rgb, white};
use serde::{Deserialize, Serialize};

use crate::i18n::Language;

/// Light, sepia or dark neutral scheme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeKind {
    /// Bright neutral surface.
    #[default]
    Light,
    /// Warm paper-like surface.
    Sepia,
    /// Low-light neutral surface.
    Dark,
}

impl ThemeKind {
    /// All theme options in selector order.
    pub const ALL: [ThemeKind; 3] = [ThemeKind::Light, ThemeKind::Sepia, ThemeKind::Dark];

    /// Localized theme name.
    pub fn label(self, lang: Language) -> &'static str {
        match self {
            ThemeKind::Light => lang.pick("Светлая", "Light"),
            ThemeKind::Sepia => lang.pick("Сепия", "Sepia"),
            ThemeKind::Dark => lang.pick("Тёмная", "Dark"),
        }
    }

    /// Builds the full palette for this neutral scheme and accent.
    pub fn palette(self, accent: AccentColor) -> Palette {
        match self {
            ThemeKind::Light => Palette::light(accent),
            ThemeKind::Sepia => Palette::sepia(accent),
            ThemeKind::Dark => Palette::dark(accent),
        }
    }
}

/// App-wide seed for the Material 3 primary colour role.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccentColor {
    /// ReadEra-like teal.
    #[default]
    Teal,
    /// Calm blue.
    Blue,
    /// Soft violet.
    Violet,
    /// Warm rose.
    Rose,
    /// Sunset orange.
    Orange,
    /// Botanical green.
    Green,
}

impl AccentColor {
    /// Options shown in global settings.
    pub const ALL: [AccentColor; 6] = [
        AccentColor::Teal,
        AccentColor::Blue,
        AccentColor::Violet,
        AccentColor::Rose,
        AccentColor::Orange,
        AccentColor::Green,
    ];

    /// Localized name for accessibility and settings.
    pub fn label(self, lang: Language) -> &'static str {
        match self {
            AccentColor::Teal => lang.pick("Бирюзовый", "Teal"),
            AccentColor::Blue => lang.pick("Синий", "Blue"),
            AccentColor::Violet => lang.pick("Фиолетовый", "Violet"),
            AccentColor::Rose => lang.pick("Розовый", "Rose"),
            AccentColor::Orange => lang.pick("Оранжевый", "Orange"),
            AccentColor::Green => lang.pick("Зелёный", "Green"),
        }
    }

    fn hue_sat(self) -> (f32, f32) {
        match self {
            AccentColor::Teal => (0.47, 0.58),
            AccentColor::Blue => (0.60, 0.66),
            AccentColor::Violet => (0.75, 0.50),
            AccentColor::Rose => (0.94, 0.58),
            AccentColor::Orange => (0.07, 0.78),
            AccentColor::Green => (0.35, 0.50),
        }
    }

    /// A medium-tone swatch used by the colour selector.
    pub fn swatch(self) -> Hsla {
        let (h, s) = self.hue_sat();
        hsla(h, s, 0.47, 1.0)
    }
}

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// Material 3 role set consumed by the UI.
#[derive(Clone, Copy)]
pub struct Palette {
    /// App background (surface dim).
    pub bg: Hsla,
    /// Cards, dialogs and navigation surfaces.
    pub surface: Hsla,
    /// Surface container / tonal fill.
    pub surface_soft: Hsla,
    /// Navigation drawer surface.
    pub sidebar: Hsla,
    /// On-surface text.
    pub text: Hsla,
    /// On-surface-variant text.
    pub text_soft: Hsla,
    /// Outline / disabled text.
    pub muted: Hsla,
    /// Outline variant.
    pub border: Hsla,
    /// Stronger outline.
    pub border_strong: Hsla,
    /// Hover/state layer.
    pub hover: Hsla,
    /// Primary role.
    pub accent: Hsla,
    /// Primary on hover.
    pub accent_hover: Hsla,
    /// Primary container role.
    pub accent_soft: Hsla,
    /// Text/icon colour on filled primary.
    pub on_accent: Hsla,
    /// Reading page background.
    pub reading_bg: Hsla,
    /// Reading text.
    pub reading_text: Hsla,
    /// Secondary reading text.
    pub reading_muted: Hsla,
    /// Code block background.
    pub code_bg: Hsla,
    /// Text selection background.
    pub selection: Hsla,
    /// Error role.
    pub danger: Hsla,
    /// Success role.
    pub success: Hsla,
    /// Warning role.
    pub warning: Hsla,
    /// Modal scrim.
    pub scrim: Hsla,
}

fn primary(accent: AccentColor, kind: ThemeKind) -> Hsla {
    let (h, s) = accent.hue_sat();
    let l = match kind {
        ThemeKind::Light => 0.36,
        ThemeKind::Sepia => 0.32,
        ThemeKind::Dark => 0.70,
    };
    hsla(h, s, l, 1.0)
}

fn primary_hover(accent: AccentColor, kind: ThemeKind) -> Hsla {
    let (h, s) = accent.hue_sat();
    let l = match kind {
        ThemeKind::Light => 0.29,
        ThemeKind::Sepia => 0.26,
        ThemeKind::Dark => 0.78,
    };
    hsla(h, s, l, 1.0)
}

fn primary_container(accent: AccentColor, kind: ThemeKind) -> Hsla {
    let (h, s) = accent.hue_sat();
    let (s, l) = match kind {
        ThemeKind::Light => (s * 0.34, 0.925),
        ThemeKind::Sepia => (s * 0.30, 0.86),
        ThemeKind::Dark => (s * 0.32, 0.18),
    };
    hsla(h, s, l, 1.0)
}

fn selection_role(accent: AccentColor, kind: ThemeKind) -> Hsla {
    let (h, s) = accent.hue_sat();
    let l = match kind {
        ThemeKind::Light => 0.85,
        ThemeKind::Sepia => 0.80,
        ThemeKind::Dark => 0.28,
    };
    hsla(h, s * 0.42, l, 1.0)
}

fn on_primary(color: Hsla) -> Hsla {
    if color.l > 0.62 { c(0x10201B) } else { white() }
}

impl Palette {
    fn light(accent: AccentColor) -> Self {
        let primary = primary(accent, ThemeKind::Light);
        Self {
            bg: c(0xF3F0EA),
            surface: c(0xFBF9F4),
            surface_soft: c(0xEFEBE4),
            sidebar: c(0xF0ECE5),
            text: c(0x1D1B18),
            text_soft: c(0x4B4740),
            muted: c(0x7B756B),
            border: c(0xDCD6CB),
            border_strong: c(0xC9C1B3),
            hover: c(0xE7E1D7),
            accent: primary,
            accent_hover: primary_hover(accent, ThemeKind::Light),
            accent_soft: primary_container(accent, ThemeKind::Light),
            on_accent: on_primary(primary),
            reading_bg: c(0xFCFAF6),
            reading_text: c(0x24211D),
            reading_muted: c(0x7E776C),
            code_bg: c(0xF1EDE5),
            selection: selection_role(accent, ThemeKind::Light),
            danger: c(0xB3261E),
            success: c(0x2E6B4F),
            warning: c(0x9A6700),
            scrim: c(0x000000).opacity(0.32),
        }
    }

    fn sepia(accent: AccentColor) -> Self {
        let primary = primary(accent, ThemeKind::Sepia);
        Self {
            bg: c(0xEDE3CF),
            surface: c(0xF7EFDD),
            surface_soft: c(0xE8DDC7),
            sidebar: c(0xEADFC9),
            text: c(0x383025),
            text_soft: c(0x62553F),
            muted: c(0x8A7A60),
            border: c(0xD7C7AA),
            border_strong: c(0xC2AF8C),
            hover: c(0xE1D4BB),
            accent: primary,
            accent_hover: primary_hover(accent, ThemeKind::Sepia),
            accent_soft: primary_container(accent, ThemeKind::Sepia),
            on_accent: on_primary(primary),
            reading_bg: c(0xF6ECD5),
            reading_text: c(0x3B3122),
            reading_muted: c(0x8A7658),
            code_bg: c(0xEDE1C8),
            selection: selection_role(accent, ThemeKind::Sepia),
            danger: c(0xA63F35),
            success: c(0x3D7550),
            warning: c(0x94601A),
            scrim: c(0x241B0E).opacity(0.32),
        }
    }

    fn dark(accent: AccentColor) -> Self {
        let primary = primary(accent, ThemeKind::Dark);
        Self {
            bg: c(0x111413),
            surface: c(0x1A1D1B),
            surface_soft: c(0x232724),
            sidebar: c(0x151817),
            text: c(0xE9E6DF),
            text_soft: c(0xBFBBB2),
            muted: c(0x8C877E),
            border: c(0x2E3330),
            border_strong: c(0x3D4440),
            hover: c(0x282D2A),
            accent: primary,
            accent_hover: primary_hover(accent, ThemeKind::Dark),
            accent_soft: primary_container(accent, ThemeKind::Dark),
            on_accent: on_primary(primary),
            reading_bg: c(0x161917),
            reading_text: c(0xDDD9D1),
            reading_muted: c(0x8F8A81),
            code_bg: c(0x202421),
            selection: selection_role(accent, ThemeKind::Dark),
            danger: c(0xF2B8B5),
            success: c(0x83C99E),
            warning: c(0xE0C07A),
            scrim: c(0x000000).opacity(0.52),
        }
    }
}

/// Serif font used for reading and book titles.
pub const SERIF: &str = "Noto Serif";
/// Sans font used for chrome.
pub const SANS: &str = "Noto Sans";
/// Monospace font used for code.
pub const MONO: &str = "Noto Sans Mono";

/// UI font family.
pub fn ui_font() -> &'static str {
    SANS
}
