//! Resolve workbench colors without reading extension files or changing the PTY.
use super::{Overlays, Palette, Rgb, Rgba, Themes};
#[cfg(test)]
use devet_config::theme::color as parse;
use devet_config::theme::{Preset, color_overrides, configured_name};
use serde_json::{Map, Value};

#[path = "theme_overlays.rs"]
mod overlays;

// terminalColorRegistry defaults: dark, light, high contrast dark and light.
const ANSI: [(&str, [u32; 4]); 16] = [
    (
        "terminal.ansiBlack",
        [0x000000, 0x000000, 0x000000, 0x292929],
    ),
    ("terminal.ansiRed", [0xcd3131, 0xcd3131, 0xcd0000, 0xcd3131]),
    (
        "terminal.ansiGreen",
        [0x0dbc79, 0x107c10, 0x00cd00, 0x136c13],
    ),
    (
        "terminal.ansiYellow",
        [0xe5e510, 0x949800, 0xcdcd00, 0x949800],
    ),
    (
        "terminal.ansiBlue",
        [0x2472c8, 0x0451a5, 0x0000ee, 0x0451a5],
    ),
    (
        "terminal.ansiMagenta",
        [0xbc3fbc, 0xbc05bc, 0xcd00cd, 0xbc05bc],
    ),
    (
        "terminal.ansiCyan",
        [0x11a8cd, 0x0598bc, 0x00cdcd, 0x0598bc],
    ),
    (
        "terminal.ansiWhite",
        [0xe5e5e5, 0x555555, 0xe5e5e5, 0x555555],
    ),
    (
        "terminal.ansiBrightBlack",
        [0x666666, 0x666666, 0x7f7f7f, 0x666666],
    ),
    (
        "terminal.ansiBrightRed",
        [0xf14c4c, 0xf14c4c, 0xff0000, 0xcd3131],
    ),
    (
        "terminal.ansiBrightGreen",
        [0x23d18b, 0x14ce14, 0x00ff00, 0x00bc00],
    ),
    (
        "terminal.ansiBrightYellow",
        [0xf5f543, 0xb5ba00, 0xffff00, 0xb5ba00],
    ),
    (
        "terminal.ansiBrightBlue",
        [0x3b8eea, 0x3b8eea, 0x5c5cff, 0x0451a5],
    ),
    (
        "terminal.ansiBrightMagenta",
        [0xd670d6, 0xd670d6, 0xff00ff, 0xbc05bc],
    ),
    (
        "terminal.ansiBrightCyan",
        [0x29b8db, 0x29b8db, 0x00ffff, 0x0598bc],
    ),
    (
        "terminal.ansiBrightWhite",
        [0xe5e5e5, 0xa5a5a5, 0xffffff, 0xa5a5a5],
    ),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Dark,
    Light,
    HighDark,
    HighLight,
    Devet,
}

impl Kind {
    fn for_name(name: &str) -> Self {
        match name {
            "Default Dark"
            | "Dark 2026"
            | "2026 Dark"
            | "Dark Modern"
            | "Default Dark Modern"
            | "Dark+"
            | "Default Dark+"
            | "Visual Studio Dark"
            | "Dark (Visual Studio)" => Self::Dark,
            _ => match Preset::read(name) {
                Preset::Light => Self::Light,
                Preset::Contrast => Self::HighDark,
                Preset::ContrastLight => Self::HighLight,
                Preset::Dark => Self::Devet,
            },
        }
    }

    fn defaults(self, overlays: Overlays) -> Palette {
        if self == Self::Devet {
            return Palette {
                overlays,
                ..Palette::default()
            };
        }
        let i = self as usize;
        let foreground = rgb([0xcccccc, 0x333333, 0xffffff, 0x292929][i]);
        let background = rgb([0x1e1e1e, 0xffffff, 0x000000, 0xffffff][i]);
        let selection = opaque(rgb([0x264f78, 0xadd6ff, 0xf3f518, 0x0f4a85][i]));
        let (selection_foreground, border) = match self {
            Self::HighDark => (Some([0; 3]), Some(rgb(0x6fc3df))),
            Self::HighLight => (Some([255; 3]), Some(rgb(0x0f4a85))),
            _ => (None, None),
        };
        Palette {
            ansi: ANSI.map(|(_, variants)| rgb(variants[i])),
            foreground,
            background,
            cursor: foreground,
            cursor_accent: background,
            selection,
            inactive_selection: self.inactive(selection),
            selection_foreground,
            sticky: background,
            sticky_hover: rgb([0x2a2d2e, 0xf0f0f0, 0xe48b39, 0x0f4a85][i]),
            border,
            sticky_border: border,
            overlays,
        }
    }

    fn inactive(self, [r, g, b, alpha]: Rgba) -> Rgba {
        let factor = if self == Self::HighDark { 7 } else { 5 };
        [r, g, b, ((u16::from(alpha) * factor + 5) / 10) as u8]
    }
}

fn rgb(hex: u32) -> Rgb {
    [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8]
}

fn opaque([r, g, b]: Rgb) -> Rgba {
    [r, g, b, 255]
}

fn over(color: Rgba, background: Rgb) -> Rgb {
    let alpha = u16::from(color[3]);
    std::array::from_fn(|i| {
        ((u16::from(color[i]) * alpha + u16::from(background[i]) * (255 - alpha) + 127) / 255) as u8
    })
}

type Colors<'a> = std::collections::BTreeMap<&'a str, Rgba>;

impl Themes {
    pub fn from_settings(settings: &Map<String, Value>) -> Self {
        let name = configured_name(settings).unwrap_or("Devet");
        let kind = Kind::for_name(name);
        let colors = color_overrides(settings);
        Self::resolve_colors(kind, colors)
    }

    pub fn from_theme(settings: &Map<String, Value>, theme: &devet_config::theme::Theme) -> Self {
        let kind = if theme.is_external() {
            match theme.preset() {
                Preset::Dark => Kind::Dark,
                Preset::Light => Kind::Light,
                Preset::Contrast => Kind::HighDark,
                Preset::ContrastLight => Kind::HighLight,
            }
        } else {
            Kind::for_name(configured_name(settings).unwrap_or("Devet"))
        };
        Self::resolve_colors(kind, theme.colors().collect())
    }

    fn resolve_colors(kind: Kind, colors: Colors<'_>) -> Self {
        let base = kind.defaults(overlays::resolve(kind, &colors));
        let editor = colors
            .get("editor.background")
            .map(|&v| over(v, base.background));
        let panel = colors
            .get("panel.background")
            .map(|&v| over(v, editor.unwrap_or(base.background)))
            .or(editor);
        Self {
            panel: resolve(kind, base, &colors, panel),
            editor: resolve(kind, base, &colors, editor),
        }
    }
}

fn resolve(kind: Kind, mut palette: Palette, colors: &Colors<'_>, surface: Option<Rgb>) -> Palette {
    let get = |key: &str| colors.get(key).copied();
    let under = surface.unwrap_or(palette.background);
    let background = get("terminal.background").map_or(under, |v| over(v, under));
    palette.background = background;
    for (slot, (key, _)) in palette.ansi.iter_mut().zip(ANSI) {
        if let Some(color) = get(key) {
            *slot = over(color, background);
        }
    }
    if let Some(color) = get("terminal.foreground") {
        palette.foreground = over(color, background);
        palette.cursor = palette.foreground;
    }
    if let Some(color) = get("terminalCursor.foreground") {
        palette.cursor = over(color, background);
    }
    palette.cursor_accent =
        get("terminalCursor.background").map_or(background, |v| over(v, palette.cursor));

    // Selection backgrounds are composited later on top of actual cells.
    if let Some(selection) =
        get("terminal.selectionBackground").or_else(|| get("editor.selectionBackground"))
    {
        palette.selection = selection;
        palette.inactive_selection = kind.inactive(selection);
    }
    if let Some(color) = get("terminal.inactiveSelectionBackground") {
        palette.inactive_selection = color;
    }
    if let Some(color) = get("terminal.selectionForeground") {
        palette.selection_foreground = Some(over(color, over(palette.selection, background)));
    }
    if let Some(color) = get("terminalStickyScroll.background") {
        palette.sticky = over(color, background);
    } else if surface.is_some() || colors.contains_key("terminal.background") {
        palette.sticky = background;
    }
    if let Some(color) = get("terminalStickyScrollHover.background") {
        palette.sticky_hover = over(color, palette.sticky);
    }
    if let Some(color) = get("terminalStickyScroll.border") {
        palette.sticky_border = Some(over(color, palette.sticky));
    }
    let border = get("terminal.border")
        .or_else(|| get("panel.border"))
        .or_else(|| match kind {
            Kind::HighDark | Kind::HighLight => get("contrastBorder"),
            _ => None,
        })
        .or_else(|| matches!(kind, Kind::Dark | Kind::Light).then_some([128, 128, 128, 89]));
    if let Some(color) = border {
        palette.border = Some(over(color, background));
    }
    palette
}

#[cfg(test)]
#[path = "theme_settings_tests.rs"]
mod tests;
