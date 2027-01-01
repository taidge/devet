//! A minimap draws a bounded number of single-colour native paths. Resolve
//! selectors once per theme/language, never while scrolling or per glyph.
use devet_config::theme::{Rgba, Theme};

use super::super::editor_palette::{CLASSES, index};

const TEXT: [Rgba; CLASSES.len()] = [
    [187, 198, 219, 155],
    [197, 165, 255, 215],
    [128, 140, 162, 130],
    [171, 214, 146, 195],
    [255, 185, 133, 210],
    [126, 216, 198, 205],
    [144, 180, 255, 225],
    [247, 204, 132, 200],
    [187, 198, 219, 155],
    [226, 179, 141, 205],
    [171, 200, 232, 205],
    [255, 188, 139, 210],
    [200, 212, 229, 155],
    [213, 161, 233, 205],
];

pub(super) const MAX_COLORS: usize = 48;

pub(super) struct Palette {
    pub text: Vec<Rgba>,
    pub marks: [Rgba; 8],
    pub background: Option<Rgba>,
    pub slider: Option<Rgba>,
    opacity: u8,
}

fn fade(mut rgba: Rgba, opacity: u8) -> Rgba {
    rgba[3] = ((u16::from(rgba[3]) * u16::from(opacity) + 127) / 255) as u8;
    rgba
}

impl Palette {
    pub fn new(theme: &Theme, language: &str) -> Self {
        let ui = |key: &str, fallback: &str| theme.ui(key).or_else(|| theme.ui(fallback));
        let opacity = theme
            .ui("minimap.foregroundOpacity")
            .map_or(255, |color| color[3]);
        let foreground = theme.ui("minimap.foreground");
        let mut text = Vec::with_capacity(MAX_COLORS);
        for (i, class) in CLASSES.iter().enumerate() {
            debug_assert_eq!(i, index(class));
            let ink = theme.token(language, class).fg;
            let fg = match i {
                0 => foreground.or(ink).or_else(|| theme.ui("editor.foreground")),
                8 => ink.or(foreground).or_else(|| theme.ui("editor.foreground")),
                _ => ink,
            };
            text.push(fade(fg.unwrap_or(TEXT[i]), opacity));
        }
        Self {
            text,
            marks: [
                ui(
                    "minimapGutter.addedBackground",
                    "editorGutter.addedBackground",
                )
                .unwrap_or([96, 189, 136, 255]),
                ui(
                    "minimapGutter.modifiedBackground",
                    "editorGutter.modifiedBackground",
                )
                .unwrap_or([99, 156, 230, 255]),
                ui(
                    "minimapGutter.deletedBackground",
                    "editorGutter.deletedBackground",
                )
                .unwrap_or([242, 119, 123, 255]),
                ui("minimap.errorHighlight", "editorError.foreground")
                    .unwrap_or([255, 103, 119, 255]),
                ui("minimap.warningHighlight", "editorWarning.foreground")
                    .unwrap_or([245, 197, 93, 255]),
                ui("minimap.infoHighlight", "editorInfo.foreground")
                    .unwrap_or([113, 186, 247, 255]),
                ui(
                    "testing.coveredMinimapBackground",
                    "testing.coveredGutterBackground",
                )
                .or_else(|| theme.ui("testing.iconPassed"))
                .unwrap_or([115, 201, 145, 255]),
                ui(
                    "testing.uncoveredMinimapBackground",
                    "testing.uncoveredGutterBackground",
                )
                .or_else(|| theme.ui("testing.iconFailed"))
                .unwrap_or([244, 141, 140, 255]),
            ],
            background: ui("minimap.background", "editor.background"),
            slider: theme.ui("minimapSlider.background"),
            opacity,
        }
    }

    pub fn reset_semantic(&mut self) {
        self.text.truncate(CLASSES.len());
    }

    // Reserve all lexical colours even when an adapter provides a different
    // semantic colour for every identifier. Overflow uses the class fallback.
    pub fn tone(&mut self, class: &str, explicit: Option<Rgba>) -> usize {
        let fallback = index(class);
        let Some(rgba) = explicit else {
            // Preserve the single text/operator lane of the default map.
            return if fallback == 8 && self.text[8] == self.text[0] {
                0
            } else {
                fallback
            };
        };
        let rgba = fade(rgba, self.opacity);
        if self.text[fallback] == rgba {
            fallback
        } else if let Some(i) = self.text.iter().position(|c| *c == rgba) {
            i
        } else if self.text.len() < MAX_COLORS {
            self.text.push(rgba);
            self.text.len() - 1
        } else {
            fallback
        }
    }
}
