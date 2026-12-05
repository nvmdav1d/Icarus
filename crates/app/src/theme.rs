//! Colours that follow the system appearance. Values are macOS system colours, not invented ones.
use engine::CustomTheme;
use gpui::{rgb, rgba, App, Global, Hsla, Window, WindowAppearance};

// Type scale (px).
pub const T_CAPTION: f32 = 11.0;
pub const T_SMALL: f32 = 12.0;
pub const T_BODY: f32 = 13.0;
pub const T_LEAD: f32 = 15.0;
pub const T_TITLE: f32 = 20.0;
pub const T_DISPLAY: f32 = 28.0;

// Spacing scale (px).
pub const S1: f32 = 4.0;
pub const S2: f32 = 8.0;
pub const S3: f32 = 12.0;
pub const S4: f32 = 16.0;
pub const S5: f32 = 24.0;
pub const S6: f32 = 32.0;

// Corner radii (px).
pub const R_SM: f32 = 4.0;
pub const R_MD: f32 = 8.0;
pub const R_LG: f32 = 12.0;

// Control and bar heights (px). macOS 26 sizes: large/toolbar 28, regular 22.
pub const H_CONTROL: f32 = 28.0;
pub const H_CONTROL_SM: f32 = 22.0;
/// Regular (compact) control height, for controls inside dense rows.
pub const H_ROW: f32 = 40.0;
pub const H_TOOLBAR: f32 = 52.0;

/// Widest a settings or game page grows before it stops filling the window.
pub const PAGE_MAX_W: f32 = 720.0;

#[derive(Clone, Copy)]
pub struct Theme {
    /// Kept for views that need to branch on appearance.
    #[allow(dead_code)]
    pub dark: bool,
    pub content: Hsla,
    /// Translucent so the window blur shows through.
    pub sidebar: Hsla,
    pub text: Hsla,
    pub text2: Hsla,
    pub text3: Hsla,
    pub line: Hsla,
    /// Subtle fill for controls and selected rows.
    pub fill: Hsla,
    pub fill_hover: Hsla,
    pub accent: Hsla,
    pub accent_text: Hsla,
    pub field: Hsla,
    pub danger: Hsla,
    pub poster: Hsla,
    pub success: Hsla,
    pub warn: Hsla,
    /// Dim layer behind popovers and over art.
    #[allow(dead_code)]
    pub scrim: Hsla,
    /// Chip drawn over cover art; readable on any image.
    pub badge_bg: Hsla,
    /// Fill of the selected row or tile.
    pub selected: Hsla,
    /// Keyboard focus ring drawn outside a control (keyboardFocusIndicatorColor).
    pub focus_ring: Hsla,
    /// Raised surface: popovers, notices.
    pub card: Hsla,
    /// Face of a bordered push button or the selected segment of a segmented control.
    pub control: Hsla,
    pub control_pressed: Hsla,
    /// Hairline around a bordered control.
    pub control_border: Hsla,
    /// Background of selected text (selectedTextBackgroundColor).
    pub selection: Hsla,
}

/// A named colour scheme. "system" follows the macOS appearance; the rest are fixed.
pub struct Scheme {
    pub id: &'static str,
    pub name: &'static str,
    dark: bool,
    bg: u32,
    sidebar: u32,
    card: u32,
    poster: u32,
    accent: u32,
    text: u32,
}

impl Scheme {
    /// The same colours as an editable custom theme with the given id and name.
    pub fn to_custom(&self, id: &str, name: &str) -> CustomTheme {
        CustomTheme {
            id: id.into(),
            name: name.into(),
            dark: self.dark,
            bg: self.bg,
            sidebar: self.sidebar,
            card: self.card,
            poster: self.poster,
            accent: self.accent,
            text: self.text,
        }
    }
}

const fn s(
    id: &'static str,
    name: &'static str,
    dark: bool,
    [bg, sidebar, card, poster, accent, text]: [u32; 6],
) -> Scheme {
    Scheme {
        id,
        name,
        dark,
        bg,
        sidebar,
        card,
        poster,
        accent,
        text,
    }
}

/// Every theme the Settings page offers, after "System".
pub const SCHEMES: &[Scheme] = &[
    s(
        "light",
        "Light",
        false,
        [0xffffff, 0xf0f0f2, 0xf6f6f6, 0xe5e5ea, 0x007aff, 0x000000],
    ),
    s(
        "dark",
        "Dark",
        true,
        [0x1e1e1e, 0x2a2a2c, 0x323234, 0x2c2c2e, 0x0a84ff, 0xffffff],
    ),
    s(
        "oled",
        "OLED Black",
        true,
        [0x000000, 0x0a0a0a, 0x161616, 0x121212, 0x0a84ff, 0xffffff],
    ),
    s(
        "steam",
        "Steam Classic",
        true,
        [0x1b2838, 0x171a21, 0x2a475e, 0x223449, 0x66c0f4, 0xc7d5e0],
    ),
    s(
        "midnight",
        "Midnight",
        true,
        [0x0f1424, 0x0b0f1c, 0x1a2138, 0x161c30, 0x7c8cff, 0xe6e9ff],
    ),
    s(
        "nord",
        "Nord",
        true,
        [0x2e3440, 0x272c36, 0x3b4252, 0x353b48, 0x88c0d0, 0xeceff4],
    ),
    s(
        "dracula",
        "Dracula",
        true,
        [0x282a36, 0x21222c, 0x343746, 0x2f3140, 0xbd93f9, 0xf8f8f2],
    ),
    s(
        "tokyo",
        "Tokyo Night",
        true,
        [0x1a1b26, 0x16161e, 0x24283b, 0x1f2335, 0x7aa2f7, 0xc0caf5],
    ),
    s(
        "mocha",
        "Catppuccin Mocha",
        true,
        [0x1e1e2e, 0x181825, 0x313244, 0x2a2b3c, 0xcba6f7, 0xcdd6f4],
    ),
    s(
        "rosepine",
        "Rosé Pine",
        true,
        [0x191724, 0x1f1d2e, 0x26233a, 0x232136, 0xebbcba, 0xe0def4],
    ),
    s(
        "gruvbox",
        "Gruvbox",
        true,
        [0x282828, 0x1d2021, 0x3c3836, 0x32302f, 0xfabd2f, 0xebdbb2],
    ),
    s(
        "solar-dark",
        "Solarized Dark",
        true,
        [0x002b36, 0x00242e, 0x073642, 0x06303b, 0x2aa198, 0x93a1a1],
    ),
    s(
        "forest",
        "Forest",
        true,
        [0x1a211c, 0x141a16, 0x26302a, 0x212a24, 0x7fc97f, 0xdfe8df],
    ),
    s(
        "crimson",
        "Crimson",
        true,
        [0x1c1416, 0x160f11, 0x2a1d20, 0x24191c, 0xff5c6c, 0xf2e4e6],
    ),
    s(
        "latte",
        "Catppuccin Latte",
        false,
        [0xeff1f5, 0xe6e9ef, 0xe6e9ef, 0xdce0e8, 0x8839ef, 0x4c4f69],
    ),
    s(
        "solar-light",
        "Solarized Light",
        false,
        [0xfdf6e3, 0xeee8d5, 0xeee8d5, 0xe4ddc8, 0x268bd2, 0x586e75],
    ),
    s(
        "sakura",
        "Sakura",
        false,
        [0xfff7f9, 0xfbe9ee, 0xfdeff3, 0xf3dce3, 0xe05a8a, 0x3d2a30],
    ),
];

/// The theme the user picked (a `SCHEMES` id or "system"); set from Prefs.
#[derive(Default)]
pub struct ThemeChoice(pub String);
impl Global for ThemeChoice {}

/// The user's custom themes, kept in sync with the engine; `custom:<id>` choices resolve here.
#[derive(Default)]
pub struct CustomThemes(pub Vec<CustomTheme>);
impl Global for CustomThemes {}

/// Id of the unsaved theme the editor is previewing.
pub const DRAFT_ID: &str = "__draft";

fn linear(c: u32) -> f64 {
    let f = |v: u32| {
        let v = v as f64 / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f((c >> 16) & 0xff) + 0.7152 * f((c >> 8) & 0xff) + 0.0722 * f(c & 0xff)
}

/// WCAG contrast ratio of two 0xRRGGBB colours, 1.0 to 21.0.
pub fn contrast_ratio(a: u32, b: u32) -> f64 {
    let (la, lb) = (linear(a), linear(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Body text below this ratio against the background is hard to read.
pub const MIN_CONTRAST: f64 = 4.5;

/// Parse six hex digits (an optional leading `#` is allowed).
pub fn parse_hex(s: &str) -> Option<u32> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(s, 16).ok()
}

fn alpha(c: u32, a: u8) -> Hsla {
    rgba((c << 8) | a as u32).into()
}

impl Theme {
    pub fn of(window: &Window, cx: &App) -> Self {
        let id = cx
            .try_global::<ThemeChoice>()
            .map(|c| c.0.as_str())
            .unwrap_or("system");
        if let Some(s) = SCHEMES.iter().find(|s| s.id == id) {
            return Self::scheme(s);
        }
        if let Some(cid) = id.strip_prefix("custom:") {
            let found = cx
                .try_global::<CustomThemes>()
                .and_then(|l| l.0.iter().find(|t| t.id == cid));
            if let Some(t) = found {
                return Self::custom(t);
            }
        }
        match window.appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            _ => Self::light(),
        }
    }

    /// A scheme on top of the matching system palette: only surfaces, accent and text change.
    pub fn scheme(s: &Scheme) -> Self {
        Self::palette(
            s.dark,
            [s.bg, s.sidebar, s.card, s.poster, s.accent, s.text],
        )
    }

    /// A user-made theme; same derivation as the built-in schemes.
    pub fn custom(t: &CustomTheme) -> Self {
        Self::palette(
            t.dark,
            [t.bg, t.sidebar, t.card, t.poster, t.accent, t.text],
        )
    }

    fn palette(dark: bool, [bg, sidebar, card, poster, accent, text]: [u32; 6]) -> Self {
        let base = if dark { Self::dark() } else { Self::light() };
        Self {
            content: rgb(bg).into(),
            sidebar: alpha(sidebar, 0xe6),
            card: rgb(card).into(),
            poster: rgb(poster).into(),
            accent: rgb(accent).into(),
            // Light accents (pastels) need dark text on them.
            accent_text: if Hsla::from(rgb(accent)).l > 0.68 {
                rgb(0x111111).into()
            } else {
                rgb(0xffffff).into()
            },
            selected: alpha(accent, 0x40),
            focus_ring: alpha(accent, 0x80),
            selection: alpha(accent, 0x55),
            text: alpha(text, 0xe6),
            text2: alpha(text, 0x99),
            text3: alpha(text, 0x70),
            ..base
        }
    }

    // Values follow AppKit's dynamic system colours (labelColor 85%, secondaryLabelColor 50/55%,
    // separatorColor 10%, controlAccentColor, systemRed/Green/Orange). text3 sits between
    // secondary and tertiary label so captions stay legible.
    fn dark() -> Self {
        Self {
            dark: true,
            content: rgb(0x1e1e1e).into(),
            sidebar: rgba(0x2a2a2c99).into(),
            text: rgba(0xffffffd9).into(),
            text2: rgba(0xffffff8c).into(),
            text3: rgba(0xffffff66).into(),
            line: rgba(0xffffff1a).into(),
            fill: rgba(0xffffff14).into(),
            fill_hover: rgba(0xffffff1f).into(),
            accent: rgb(0x0a84ff).into(),
            accent_text: rgb(0xffffff).into(),
            field: rgba(0xffffff0d).into(),
            danger: rgb(0xff453a).into(),
            poster: rgb(0x2c2c2e).into(),
            success: rgb(0x32d74b).into(),
            warn: rgb(0xff9f0a).into(),
            scrim: rgba(0x00000066).into(),
            badge_bg: rgba(0x000000a6).into(),
            selected: rgba(0x0a84ff40).into(),
            focus_ring: rgba(0x0a84ff80).into(),
            card: rgb(0x323234).into(),
            control: rgba(0xffffff33).into(),
            control_pressed: rgba(0xffffff4d).into(),
            control_border: rgba(0xffffff0f).into(),
            selection: rgb(0x3f638b).into(),
        }
    }

    fn light() -> Self {
        Self {
            dark: false,
            content: rgb(0xffffff).into(),
            sidebar: rgba(0xf0f0f2b3).into(),
            text: rgba(0x000000d9).into(),
            text2: rgba(0x00000080).into(),
            text3: rgba(0x00000061).into(),
            line: rgba(0x0000001a).into(),
            fill: rgba(0x0000000d).into(),
            fill_hover: rgba(0x00000017).into(),
            accent: rgb(0x007aff).into(),
            accent_text: rgb(0xffffff).into(),
            field: rgba(0x00000008).into(),
            danger: rgb(0xff3b30).into(),
            poster: rgb(0xe5e5ea).into(),
            success: rgb(0x28cd41).into(),
            warn: rgb(0xff9500).into(),
            scrim: rgba(0x00000040).into(),
            badge_bg: rgba(0x000000a6).into(),
            selected: rgba(0x007aff30).into(),
            focus_ring: rgba(0x007aff80).into(),
            card: rgb(0xf6f6f6).into(),
            control: rgb(0xffffff).into(),
            control_pressed: rgb(0xe3e3e3).into(),
            control_border: rgba(0x00000021).into(),
            selection: rgb(0xb3d7ff).into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast() {
        assert!((contrast_ratio(0x000000, 0xffffff) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(0x777777, 0x777777) - 1.0).abs() < 1e-9);
        assert!(contrast_ratio(0x777777, 0x888888) < MIN_CONTRAST);
        // Symmetric.
        assert_eq!(contrast_ratio(1, 0xabcdef), contrast_ratio(0xabcdef, 1));
    }

    #[test]
    fn hex() {
        assert_eq!(parse_hex("#0a84ff"), Some(0x0a84ff));
        assert_eq!(parse_hex(" FFFFFF "), Some(0xffffff));
        assert_eq!(parse_hex("fff"), None);
        assert_eq!(parse_hex("12345g"), None);
        assert_eq!(parse_hex("+12345"), None);
    }
}
