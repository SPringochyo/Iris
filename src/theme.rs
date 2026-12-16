//! Derived colour roles for the utility-core UI.
//!
//! Each [`ThemeKind`] supplies neutral anchors and reading-paper colours. The
//! user-selected [`AccentColor`] fills the accent roles and lightly tints the
//! chrome neutrals; reading surfaces stay fixed per theme.

use gpui::{Hsla, rgb};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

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
        Palette::build(self, accent)
    }
}

/// User-selected app accent stored as sRGB bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccentColor([u8; 3]);

impl Default for AccentColor {
    fn default() -> Self {
        Self::PRESETS[0]
    }
}

impl AccentColor {
    /// Preset accents, matching the previous teal/blue/violet/rose/orange/green seeds.
    pub const PRESETS: [AccentColor; 6] = [
        AccentColor([0x32, 0xBD, 0xA4]),
        AccentColor([0x29, 0x68, 0xC7]),
        AccentColor([0x78, 0x3C, 0xB4]),
        AccentColor([0xBD, 0x32, 0x64]),
        AccentColor([0xD5, 0x69, 0x1A]),
        AccentColor([0x3C, 0xB4, 0x48]),
    ];

    /// Parses a strict six-digit hex colour with an optional leading `#`.
    pub fn parse(input: &str) -> Option<Self> {
        let digits = input.trim();
        let digits = digits.strip_prefix('#').unwrap_or(digits);
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let r = u8::from_str_radix(&digits[0..2], 16).ok()?;
        let g = u8::from_str_radix(&digits[2..4], 16).ok()?;
        let b = u8::from_str_radix(&digits[4..6], 16).ok()?;
        Some(Self([r, g, b]))
    }

    /// Uppercase `#RRGGBB` representation.
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.0[0], self.0[1], self.0[2])
    }

    /// Raw sRGB bytes.
    pub fn rgb(self) -> [u8; 3] {
        self.0
    }
}

impl Serialize for AccentColor {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for AccentColor {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Ok(match value.as_str() {
            Some("Teal") => Self::PRESETS[0],
            Some("Blue") => Self::PRESETS[1],
            Some("Violet") => Self::PRESETS[2],
            Some("Rose") => Self::PRESETS[3],
            Some("Orange") => Self::PRESETS[4],
            Some("Green") => Self::PRESETS[5],
            Some(text) => Self::parse(text).unwrap_or_default(),
            None => Self::default(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rgb([u8; 3]);

impl Rgb {
    const BLACK: Rgb = Rgb([0, 0, 0]);
    const WHITE: Rgb = Rgb([255, 255, 255]);

    fn from_hex(hex: u32) -> Self {
        Self([(hex >> 16) as u8, (hex >> 8) as u8, hex as u8])
    }

    fn hsla(self) -> Hsla {
        let hex = (u32::from(self.0[0]) << 16) | (u32::from(self.0[1]) << 8) | u32::from(self.0[2]);
        rgb(hex).into()
    }
}

fn mix(base: Rgb, accent: Rgb, weight: f32) -> Rgb {
    let channel = |b: u8, a: u8| -> u8 {
        (f32::from(b) * (1.0 - weight) + f32::from(a) * weight)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Rgb([
        channel(base.0[0], accent.0[0]),
        channel(base.0[1], accent.0[1]),
        channel(base.0[2], accent.0[2]),
    ])
}

fn linearize(channel: u8) -> f32 {
    let c = f32::from(channel) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance(color: Rgb) -> f32 {
    0.2126 * linearize(color.0[0]) + 0.7152 * linearize(color.0[1]) + 0.0722 * linearize(color.0[2])
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn on_color(color: Rgb) -> Rgb {
    if contrast(color, Rgb::BLACK) >= contrast(color, Rgb::WHITE) {
        Rgb::BLACK
    } else {
        Rgb::WHITE
    }
}

fn rgb_to_hsl(color: Rgb) -> (f32, f32, f32) {
    let r = f32::from(color.0[0]) / 255.0;
    let g = f32::from(color.0[1]) / 255.0;
    let b = f32::from(color.0[2]) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    if (max - min).abs() < f32::EPSILON {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == r {
        ((g - b) / d + if g < b { 6.0 } else { 0.0 }) / 6.0
    } else if max == g {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    (h, s, l)
}

fn hue_to_rgb(p: f32, q: f32, mut t: f32) -> f32 {
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }
    if t < 1.0 / 6.0 {
        p + (q - p) * 6.0 * t
    } else if t < 0.5 {
        q
    } else if t < 2.0 / 3.0 {
        p + (q - p) * (2.0 / 3.0 - t) * 6.0
    } else {
        p
    }
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> Rgb {
    if s <= f32::EPSILON {
        let v = (l * 255.0).round().clamp(0.0, 255.0) as u8;
        return Rgb([v, v, v]);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let channel = |t: f32| -> u8 { (hue_to_rgb(p, q, t) * 255.0).round().clamp(0.0, 255.0) as u8 };
    Rgb([channel(h + 1.0 / 3.0), channel(h), channel(h - 1.0 / 3.0)])
}

fn min_accent_text_contrast(color: Rgb, surface: Rgb, soft: Rgb, reading: Rgb) -> f32 {
    contrast(color, surface)
        .min(contrast(color, soft))
        .min(contrast(color, reading))
}

fn accent_text_color(
    seed: Rgb,
    surface: Rgb,
    soft: Rgb,
    reading: Rgb,
    dark: bool,
    fallback: Rgb,
) -> Rgb {
    if min_accent_text_contrast(seed, surface, soft, reading) >= 4.5 {
        return seed;
    }
    let (h, s, mut l) = rgb_to_hsl(seed);
    for _ in 0..45 {
        l = if dark {
            (l + 0.02).min(1.0)
        } else {
            (l - 0.02).max(0.0)
        };
        let candidate = hsl_to_rgb(h, s, l);
        if min_accent_text_contrast(candidate, surface, soft, reading) >= 4.5 {
            return candidate;
        }
    }
    fallback
}

struct NeutralBases {
    bg: Rgb,
    surface: Rgb,
    surface_soft: Rgb,
    sidebar: Rgb,
    hover: Rgb,
    text: Rgb,
    text_soft: Rgb,
    muted: Rgb,
    border: Rgb,
    border_strong: Rgb,
}

struct TintWeights {
    bg: f32,
    surface: f32,
    surface_soft: f32,
    sidebar: f32,
    hover: f32,
    text: f32,
    text_soft: f32,
    muted: f32,
    border: f32,
    border_strong: f32,
}

fn neutral_bases(kind: ThemeKind) -> NeutralBases {
    let h = Rgb::from_hex;
    match kind {
        ThemeKind::Light => NeutralBases {
            bg: h(0xF3F0EA),
            surface: h(0xFBFAF7),
            surface_soft: h(0xECE8E0),
            sidebar: h(0xEEEBE4),
            hover: h(0xE5E0D7),
            text: h(0x1B1A18),
            text_soft: h(0x4B4740),
            muted: h(0x777168),
            border: h(0xD8D2C7),
            border_strong: h(0x171614),
        },
        ThemeKind::Sepia => NeutralBases {
            bg: h(0xEDE3CF),
            surface: h(0xF7EFDD),
            surface_soft: h(0xE8DDC7),
            sidebar: h(0xEADFC9),
            hover: h(0xE1D4BB),
            text: h(0x383025),
            text_soft: h(0x62553F),
            muted: h(0x8A7A60),
            border: h(0xD7C7AA),
            border_strong: h(0x2B241A),
        },
        ThemeKind::Dark => NeutralBases {
            bg: h(0x111413),
            surface: h(0x1A1D1B),
            surface_soft: h(0x232724),
            sidebar: h(0x151817),
            hover: h(0x282D2A),
            text: h(0xE9E6DF),
            text_soft: h(0xBFBBB2),
            muted: h(0x8C877E),
            border: h(0x3A413D),
            border_strong: h(0xF0EDE6),
        },
    }
}

fn tint_weights(kind: ThemeKind) -> TintWeights {
    match kind {
        ThemeKind::Light | ThemeKind::Sepia => TintWeights {
            bg: 0.06,
            surface: 0.025,
            surface_soft: 0.08,
            sidebar: 0.06,
            hover: 0.08,
            text: 0.05,
            text_soft: 0.08,
            muted: 0.05,
            border: 0.10,
            border_strong: 0.04,
        },
        ThemeKind::Dark => TintWeights {
            bg: 0.05,
            surface: 0.03,
            surface_soft: 0.07,
            sidebar: 0.05,
            hover: 0.08,
            text: 0.04,
            text_soft: 0.06,
            muted: 0.05,
            border: 0.10,
            border_strong: 0.04,
        },
    }
}

fn reading_roles(kind: ThemeKind) -> (Rgb, Rgb, Rgb, Rgb) {
    let h = Rgb::from_hex;
    match kind {
        ThemeKind::Light => (h(0xFCFAF6), h(0x24211D), h(0x7E776C), h(0xF1EDE5)),
        ThemeKind::Sepia => (h(0xF6ECD5), h(0x3B3122), h(0x8A7658), h(0xEDE1C8)),
        ThemeKind::Dark => (h(0x161917), h(0xDDD9D1), h(0x8F8A81), h(0x202421)),
    }
}

/// Utility-core role set consumed by the UI.
#[derive(Clone, Copy)]
pub struct Palette {
    /// App background.
    pub bg: Hsla,
    /// Cards, dialogs and navigation surfaces.
    pub surface: Hsla,
    /// Secondary container fill.
    pub surface_soft: Hsla,
    /// Navigation sidebar surface.
    pub sidebar: Hsla,
    /// Primary text on surfaces.
    pub text: Hsla,
    /// Secondary text on surfaces.
    pub text_soft: Hsla,
    /// Disabled and tertiary text.
    pub muted: Hsla,
    /// Passive separators.
    pub border: Hsla,
    /// Strong outlines, ink and hard shadows.
    pub border_strong: Hsla,
    /// Neutral hover fill.
    pub hover: Hsla,
    /// Exact user accent for fills, indicators and selection background.
    pub accent: Hsla,
    /// Accent fill on hover.
    pub accent_hover: Hsla,
    /// Soft accent-tinted container.
    pub accent_soft: Hsla,
    /// Contrast-safe accent for text, icons and links on neutral surfaces.
    pub accent_text: Hsla,
    /// Text/icon colour on accent fills.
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

impl Palette {
    fn build(kind: ThemeKind, accent: AccentColor) -> Self {
        let accent_rgb = Rgb(accent.rgb());
        let base = neutral_bases(kind);
        let w = tint_weights(kind);
        let bg = mix(base.bg, accent_rgb, w.bg);
        let surface = mix(base.surface, accent_rgb, w.surface);
        let surface_soft = mix(base.surface_soft, accent_rgb, w.surface_soft);
        let sidebar = mix(base.sidebar, accent_rgb, w.sidebar);
        let hover = mix(base.hover, accent_rgb, w.hover);
        let text = mix(base.text, accent_rgb, w.text);
        let text_soft = mix(base.text_soft, accent_rgb, w.text_soft);
        let muted = mix(base.muted, accent_rgb, w.muted);
        let border = mix(base.border, accent_rgb, w.border);
        let border_strong = match kind {
            ThemeKind::Dark => mix(accent_rgb, Rgb::BLACK, 0.25),
            ThemeKind::Light | ThemeKind::Sepia => {
                mix(base.border_strong, accent_rgb, w.border_strong)
            }
        };

        let accent_soft = mix(surface, accent_rgb, 0.14);
        let on_accent = on_color(accent_rgb);
        let accent_hover = if on_accent == Rgb::WHITE {
            mix(accent_rgb, Rgb::BLACK, 0.12)
        } else {
            mix(accent_rgb, Rgb::WHITE, 0.12)
        };
        let (reading_bg, reading_text, reading_muted, code_bg) = reading_roles(kind);
        let dark = matches!(kind, ThemeKind::Dark);
        let accent_text = accent_text_color(
            accent_rgb,
            surface,
            accent_soft,
            reading_bg,
            dark,
            if dark { Rgb::WHITE } else { Rgb::BLACK },
        );
        let (danger, success, warning, scrim) = match kind {
            ThemeKind::Light => (
                Rgb::from_hex(0xB3261E),
                Rgb::from_hex(0x2E6B4F),
                Rgb::from_hex(0x9A6700),
                Rgb::BLACK.hsla().opacity(0.32),
            ),
            ThemeKind::Sepia => (
                Rgb::from_hex(0xA63F35),
                Rgb::from_hex(0x3D7550),
                Rgb::from_hex(0x94601A),
                Rgb::from_hex(0x241B0E).hsla().opacity(0.32),
            ),
            ThemeKind::Dark => (
                Rgb::from_hex(0xF2B8B5),
                Rgb::from_hex(0x83C99E),
                Rgb::from_hex(0xE0C07A),
                Rgb::BLACK.hsla().opacity(0.52),
            ),
        };

        Self {
            bg: bg.hsla(),
            surface: surface.hsla(),
            surface_soft: surface_soft.hsla(),
            sidebar: sidebar.hsla(),
            text: text.hsla(),
            text_soft: text_soft.hsla(),
            muted: muted.hsla(),
            border: border.hsla(),
            border_strong: border_strong.hsla(),
            hover: hover.hsla(),
            accent: accent_rgb.hsla(),
            accent_hover: accent_hover.hsla(),
            accent_soft: accent_soft.hsla(),
            accent_text: accent_text.hsla(),
            on_accent: on_accent.hsla(),
            reading_bg: reading_bg.hsla(),
            reading_text: reading_text.hsla(),
            reading_muted: reading_muted.hsla(),
            code_bg: code_bg.hsla(),
            selection: accent_rgb.hsla().opacity(0.30),
            danger: danger.hsla(),
            success: success.hsla(),
            warning: warning.hsla(),
            scrim,
        }
    }
}

/// Serif font used for reading and book titles.
pub const SERIF: &str = "Noto Serif";
/// Sans font used for chrome.
pub const SANS: &str = "Noto Sans";
/// Monospace font used for code and utility metadata.
pub const MONO: &str = "Noto Sans Mono";

/// UI font family.
pub fn ui_font() -> &'static str {
    SANS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ReaderSettings;

    fn hsla(hex: u32) -> Hsla {
        rgb(hex).into()
    }

    fn hsla_rgb(color: Hsla) -> Rgb {
        let rgba: gpui::Rgba = color.into();
        Rgb([
            (rgba.r * 255.0).round() as u8,
            (rgba.g * 255.0).round() as u8,
            (rgba.b * 255.0).round() as u8,
        ])
    }

    #[test]
    fn accent_parses_normalizes_and_rejects_invalid_lengths() {
        assert_eq!(
            AccentColor::parse(" #0a84ff "),
            AccentColor::parse("#0A84FF")
        );
        assert_eq!(AccentColor::parse("0A84FF").unwrap().to_hex(), "#0A84FF");
        assert_eq!(AccentColor::parse("#fff"), None);
        assert_eq!(AccentColor::parse("#12345"), None);
        assert_eq!(AccentColor::parse("#1234567"), None);
        assert_eq!(AccentColor::parse("#12G456"), None);
        assert_eq!(AccentColor::parse(""), None);
    }

    #[test]
    fn accent_serializes_as_hex_and_reader_settings_roundtrips() {
        let accent = AccentColor::parse("#783CB4").unwrap();
        assert_eq!(serde_json::to_string(&accent).unwrap(), "\"#783CB4\"");
        let mut settings = ReaderSettings {
            language: Language::En,
            ui_scale: 1.25,
            accent,
            code_font_size: 18.0,
            ..ReaderSettings::default()
        };
        let encoded = serde_json::to_string(&settings).unwrap();
        let decoded: ReaderSettings = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.language, Language::En);
        assert!((decoded.ui_scale - 1.25).abs() < f32::EPSILON);
        assert_eq!(decoded.accent, accent);
        assert!((decoded.code_font_size - 18.0).abs() < f32::EPSILON);

        settings.increase_code_font();
        assert!((settings.code_font_size - 19.0).abs() < f32::EPSILON);
    }

    #[test]
    fn legacy_and_invalid_accents_do_not_break_settings_deserialization() {
        let mut value = serde_json::to_value(ReaderSettings::default()).unwrap();
        value["accent"] = Value::String("Violet".into());
        let decoded: ReaderSettings = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.accent, AccentColor::PRESETS[2]);
        assert_eq!(decoded.accent.to_hex(), "#783CB4");

        let mut value = serde_json::to_value(ReaderSettings::default()).unwrap();
        value["accent"] = Value::String("not-a-colour".into());
        value["code_font_size"] = serde_json::json!(17.0);
        let decoded: ReaderSettings = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.accent, AccentColor::default());
        assert!((decoded.code_font_size - 17.0).abs() < f32::EPSILON);

        let mut value = serde_json::to_value(ReaderSettings::default()).unwrap();
        value["accent"] = serde_json::json!(42);
        let decoded: ReaderSettings = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.accent, AccentColor::default());
    }

    #[test]
    fn palette_keeps_exact_accent_and_theme_reading_roles() {
        let accent = AccentColor::parse("#0A84FF").unwrap();
        for kind in ThemeKind::ALL {
            let palette = kind.palette(accent);
            assert_eq!(palette.accent, hsla(0x0A84FF));
            let (reading_bg, reading_text, reading_muted, code_bg) = match kind {
                ThemeKind::Light => (0xFCFAF6, 0x24211D, 0x7E776C, 0xF1EDE5),
                ThemeKind::Sepia => (0xF6ECD5, 0x3B3122, 0x8A7658, 0xEDE1C8),
                ThemeKind::Dark => (0x161917, 0xDDD9D1, 0x8F8A81, 0x202421),
            };
            assert_eq!(palette.reading_bg, hsla(reading_bg));
            assert_eq!(palette.reading_text, hsla(reading_text));
            assert_eq!(palette.reading_muted, hsla(reading_muted));
            assert_eq!(palette.code_bg, hsla(code_bg));
        }
    }

    #[test]
    fn chrome_tint_follows_accent_while_reading_roles_stay_fixed() {
        let teal = ThemeKind::Light.palette(AccentColor::parse("#32BDA4").unwrap());
        let red = ThemeKind::Light.palette(AccentColor::parse("#D52020").unwrap());
        assert_ne!(teal.bg, red.bg);
        assert_ne!(teal.surface, red.surface);
        assert_eq!(teal.reading_bg, red.reading_bg);
        assert_eq!(teal.reading_text, red.reading_text);
    }

    #[test]
    fn accent_roles_meet_contrast_for_extreme_seeds() {
        let seeds = [
            "#000000", "#FFFFFF", "#777777", "#FFFF00", "#0000FF", "#FF00FF",
        ];
        for kind in ThemeKind::ALL {
            for seed in seeds {
                let accent = AccentColor::parse(seed).unwrap();
                let palette = kind.palette(accent);
                let accent_rgb = Rgb(accent.rgb());
                let on = hsla_rgb(palette.on_accent);
                let hover = hsla_rgb(palette.accent_hover);
                let text = hsla_rgb(palette.accent_text);
                let surface = hsla_rgb(palette.surface);
                let soft = hsla_rgb(palette.accent_soft);
                let reading = hsla_rgb(palette.reading_bg);
                assert!(contrast(on, accent_rgb) >= 4.5, "{kind:?} {seed} on");
                assert!(contrast(on, hover) >= 4.5, "{kind:?} {seed} on hover");
                assert!(contrast(text, surface) >= 4.5, "{kind:?} {seed} surface");
                assert!(contrast(text, soft) >= 4.5, "{kind:?} {seed} soft");
                assert!(contrast(text, reading) >= 4.5, "{kind:?} {seed} reading");
            }
        }
    }

    #[test]
    fn dark_border_is_opaque_and_darker_than_accent() {
        let seeds = [
            "#32BDA4", "#2968C7", "#783CB4", "#BD3264", "#D5691A", "#3CB448", "#000000", "#FFFFFF",
            "#777777", "#FFFF00", "#0000FF", "#FF00FF",
        ];
        for seed in seeds {
            let accent = AccentColor::parse(seed).unwrap();
            let palette = ThemeKind::Dark.palette(accent);
            assert!((palette.border_strong.a - 1.0).abs() < f32::EPSILON);
            let accent_rgb = Rgb(accent.rgb());
            if seed == "#000000" {
                assert_eq!(hsla_rgb(palette.border_strong), Rgb::BLACK);
                continue;
            }
            for border_color in [palette.border, palette.border_strong] {
                let border = hsla_rgb(border_color);
                assert!(
                    luminance(border) < luminance(accent_rgb),
                    "{seed} border is not darker than accent"
                );
            }
        }
    }
}
