//! Project the shared theme once per language, outside the grapheme loop.
use super::*;
use devet_config::theme::{Ink, Preset, Rgba, Theme as EditorTheme};

pub(super) trait Tint {
    fn fg(self, color: Option<Rgba>) -> Self;
    fn bg(self, color: Option<Rgba>) -> Self;
}

impl Tint for Style {
    fn fg(self, color: Option<Rgba>) -> Self {
        if let Some([r, g, b, a]) = color {
            self.color(Color(r, g, b, a))
        } else {
            self
        }
    }
    fn bg(self, color: Option<Rgba>) -> Self {
        if let Some([r, g, b, a]) = color {
            self.background(Color(r, g, b, a))
        } else {
            self
        }
    }
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub(super) struct Chrome {
    pub coverage: coverage_marks::Colors,
    pub base: Option<Rgba>,
    pub line: Option<Rgba>,
    pub pinned: Option<Rgba>,
    pub execution: Option<Rgba>,
    pub number: Option<Rgba>,
    pub current_number: Option<Rgba>,
    pub whitespace: Option<Rgba>,
    pub selection: Option<Rgba>,
    pub inactive: Option<Rgba>,
    pub selected_text: Option<Rgba>,
    pub range: Option<Rgba>,
    pub search: Option<Rgba>,
    pub matched: Option<Rgba>,
    pub guides: [Option<Rgba>; 2],
    pub occurrences: [Option<Rgba>; 3],
    pub symbol: Option<Rgba>,
    pub symbol_border: Option<Rgba>,
    pub linked: Option<Rgba>,
    pub field: Option<Rgba>,
    pub pair: Option<Rgba>,
    pub caret: Option<Rgba>,
    pub secondary: Option<Rgba>,
    pub hint_bg: Option<Rgba>,
    pub hint_fg: Option<Rgba>,
    pub changes: [Option<Rgba>; 3],
    pub issues: [Option<Rgba>; 3],
    pub slider: Option<Rgba>,
}
impl Chrome {
    fn new(theme: &EditorTheme) -> Self {
        let get = |key| theme.ui(key);
        let caret = get("editorCursor.foreground");
        let selection = get("editor.selectionBackground");
        let line = get("editor.lineHighlightBackground");
        let base = get("editor.background");
        let contrast = matches!(theme.preset(), Preset::Contrast | Preset::ContrastLight);
        Self {
            coverage: coverage_marks::Colors::new(theme),
            base,
            line,
            pinned: get("editorStickyScroll.background").or(base),
            execution: get("editor.stackFrameHighlightBackground"),
            number: get("editorLineNumber.foreground"),
            current_number: get("editorLineNumber.activeForeground"),
            whitespace: get("editorWhitespace.foreground"),
            selection,
            inactive: get("editor.inactiveSelectionBackground").or(selection),
            selected_text: get("editor.selectionForeground"),
            range: get("editor.findRangeHighlightBackground"),
            search: get("editor.findMatchHighlightBackground"),
            matched: get("editor.findMatchBackground"),
            guides: [
                get("editorIndentGuide.background1"),
                get("editorIndentGuide.activeBackground1"),
            ],
            occurrences: [
                get("editor.wordHighlightTextBackground"),
                get("editor.wordHighlightBackground"),
                get("editor.wordHighlightStrongBackground"),
            ],
            linked: get("editor.linkedEditingBackground"),
            symbol: get("editor.symbolHighlightBackground").or_else(|| {
                if contrast {
                    None
                } else {
                    get("editor.findMatchHighlightBackground").or(Some([0xea, 0x5c, 0, 0x55]))
                }
            }),
            symbol_border: get("editor.symbolHighlightBorder")
                .or_else(|| contrast.then(|| get("contrastActiveBorder")).flatten()),
            field: get("editor.snippetTabstopHighlightBackground"),
            pair: get("editorBracketMatch.background"),
            caret,
            secondary: get("editorMultiCursor.secondary.foreground").or(caret),
            hint_bg: get("editorInlayHint.background"),
            hint_fg: get("editorInlayHint.foreground"),
            changes: [
                get("editorGutter.addedBackground"),
                get("editorGutter.modifiedBackground"),
                get("editorGutter.deletedBackground"),
            ],
            issues: [
                get("editorError.foreground"),
                get("editorWarning.foreground"),
                get("editorInfo.foreground"),
            ],
            slider: get("scrollbarSlider.background"),
        }
    }
    pub fn issue(&self, n: u8) -> Option<Rgba> {
        self.issues[match n {
            1 => 0,
            2 => 1,
            _ => 2,
        }]
    }
}

pub(super) const CLASSES: [&str; 14] = [
    "tok-plain",
    "tok-keyword",
    "tok-comment",
    "tok-string",
    "tok-number",
    "tok-type",
    "tok-fn",
    "tok-meta",
    "tok-op",
    "tok-parameter",
    "tok-property",
    "tok-constant",
    "tok-variable",
    "tok-macro",
];

pub(super) fn index(class: &str) -> usize {
    match class {
        "tok-keyword" => 1,
        "tok-comment" => 2,
        "tok-string" => 3,
        "tok-number" => 4,
        "tok-type" => 5,
        "tok-fn" => 6,
        "tok-meta" => 7,
        "tok-op" => 8,
        "tok-parameter" => 9,
        "tok-property" => 10,
        "tok-constant" => 11,
        "tok-variable" => 12,
        "tok-macro" => 13,
        _ => 0,
    }
}

pub(super) struct Palette {
    pub theme: Arc<EditorTheme>,
    pub language: String,
    pub chrome: Arc<Chrome>,
    lexical: [Ink; CLASSES.len()],
    brackets: [Option<Rgba>; 6],
    unexpected: Option<Rgba>,
    link: Option<Rgba>,
}
impl Default for Palette {
    fn default() -> Self {
        Self::new(Arc::default(), "plaintext".into())
    }
}

impl Palette {
    pub fn new(theme: Arc<EditorTheme>, language: String) -> Self {
        Self {
            chrome: Arc::new(Chrome::new(&theme)),
            lexical: CLASSES.map(|class| theme.token(&language, class)),
            brackets: std::array::from_fn(|i| {
                theme.ui(&format!("editorBracketHighlight.foreground{}", i + 1))
            }),
            unexpected: theme.ui("editorBracketHighlight.unexpectedBracket.foreground"),
            link: theme.ui("editorLink.activeForeground"),
            theme,
            language,
        }
    }
    pub fn lexical(&self, class: &str) -> Ink {
        self.lexical[index(class)]
    }
    pub fn bracket(&self, depth: usize) -> Option<Rgba> {
        if depth == usize::MAX {
            return self.unexpected;
        }
        self.brackets[depth % 6].or(self.brackets[depth % 3])
    }
    pub fn link(&self) -> Option<Rgba> {
        self.link
    }
}

impl Viewport {
    pub(crate) fn set_theme(self, theme: &Arc<EditorTheme>, language: String) {
        if self
            .palette
            .with_untracked(|p| Arc::ptr_eq(&p.theme, theme) && p.language == language)
        {
            return;
        }
        let next = Arc::new(Palette::new(theme.clone(), language));
        self.palette.revise(|p| *p = next);
    }
}

#[cfg(test)]
impl Viewport {
    pub(crate) fn test_ink(self, word: &str) -> Option<Ink> {
        self.lines.with_untracked(|lines| {
            lines
                .iter()
                .flat_map(|l| &l.runs)
                .find(|r| r.value == word)
                .map(|r| r.ink)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;
    use glory::apace::shell::WindowApp;
    use serde_json::json;

    #[test]
    fn symbol_ink_defaults_to_find_color_or_high_contrast_outline() {
        let data = json!({"workbench.colorCustomizations": {
            "editor.findMatchHighlightBackground": "#abc8"
        }});
        let chrome = Chrome::new(&EditorTheme::read(data.as_object().unwrap()));
        assert_eq!(chrome.symbol, Some([170, 187, 204, 136]));
        assert_eq!(chrome.symbol_border, None);
        for preset in ["Devet High Contrast", "Devet High Contrast Light"] {
            let data = json!({"workbench.colorTheme":preset});
            let theme = EditorTheme::read(data.as_object().unwrap());
            let chrome = Chrome::new(&theme);
            assert_eq!(chrome.symbol, None);
            assert_eq!(chrome.symbol_border, theme.ui("contrastActiveBorder"));
            assert!(chrome.symbol_border.is_some());
        }
    }

    #[test]
    fn mounted_symbol_has_theme_fill_and_border_and_clears_without_a_source_edit() {
        let win = WindowApp::new();
        win.renderer().set_viewport(480, 180, 1.).unwrap();
        win.renderer()
            .set_css(&format!("{}\n{}", include_str!("../ui/workbench.css"), CSS));
        let frame = view().style(at(0., 0.).width(Length::Px(480.)).height(Length::Px(180.)));
        let v = Viewport::new(win.app().scope());
        win.mount(frame.fill(v.widget_with(|_| {}))).unwrap();
        let data = json!({"workbench.colorCustomizations": {
            "editor.lineHighlightBackground":"#14181a",
            "editor.symbolHighlightBackground":"#38496d",
            "editor.symbolHighlightBorder":"#ffd477"
        }});
        let theme = Arc::new(EditorTheme::read(data.as_object().unwrap()));
        v.set_theme(&theme, "plaintext".into());
        let mut tabs = Tabs::default();
        tabs.open("symbol.txt".into(), "a    b".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        let draw = || {
            win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            let mut raster = glory::apace::Raster::new();
            raster.draw(win.renderer()).unwrap();
            raster.pixels().to_vec()
        };
        v.render(doc, &mut ed, 480., 180., false, true, false);
        let base = draw();
        v.symbol_mark(Some(SymbolMark {
            doc: doc.id,
            revision: doc.revision,
            bytes: 1..5,
        }));
        v.render(doc, &mut ed, 480., 180., false, true, false);
        let marked = draw();
        let at_y = |y: usize| (480 * y + 100) * 4;
        assert_eq!(&marked[at_y(15)..at_y(15) + 4], &[56, 73, 109, 255]);
        assert_eq!(&marked[at_y(8)..at_y(8) + 4], &[255, 212, 119, 255]);
        v.clear_symbol_mark();
        let restored = draw();
        assert!(restored == base);
        assert!(!doc.dirty());
    }

    #[test]
    fn mounted_palette_recolors_native_glyphs_selection_and_background() {
        let win = WindowApp::new();
        win.renderer().set_viewport(480, 180, 1.).unwrap();
        win.renderer()
            .set_css(&format!("{}\n{}", include_str!("../ui/workbench.css"), CSS));
        let frame = view().style(at(0., 0.).width(Length::Px(480.)).height(Length::Px(180.)));
        let view = Viewport::new(win.app().scope());
        win.mount(frame.fill(view.widget_with(|_| {}))).unwrap();
        let mut tabs = Tabs::default();
        tabs.open(
            "example.rs".into(),
            "fn main() {}\n// picture\nlet value = 7;".into(),
        );
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.set_head(3, false);
        ed.set_head(7, true);
        let draw = |ed: &mut Editor, bg: &str, fg: &str, font: &str| {
            let data = json!({
              "workbench.colorCustomizations":{"editor.background":bg,"editor.lineHighlightBackground":"#18191A",
                "editor.selectionBackground":"#674aba","editor.selectionForeground":"#22FF55",
                "editorCursor.foreground":"#ff7700"},
              "editor.tokenColorCustomizations":{"comments":{"foreground":fg,"fontStyle":font}}
            });
            let theme = Arc::new(EditorTheme::read(data.as_object().unwrap()));
            view.set_theme(&theme, "rust".into());
            view.render(doc, ed, 480., 180., false, true, false);
            win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            let mut raster = glory::apace::Raster::new();
            raster.draw(win.renderer()).unwrap();
            raster.pixels().to_vec()
        };
        let pixel = |pixels: &Vec<u8>, x: usize, y: usize| -> [u8; 4] {
            let i = (480 * y + x) * 4;
            pixels[i..i + 4].try_into().unwrap()
        };
        let first = draw(&mut ed, "#0e1f2a", "#ff2233", "");
        assert_eq!(pixel(&first, 320, 135), [14, 31, 42, 255]);
        assert_eq!(pixel(&first, 313, 22), [24, 25, 26, 255]);
        assert_eq!(pixel(&first, 112, 10), [103, 74, 186, 255]);
        assert_eq!(view.test_ink("main").unwrap().fg, Some([34, 255, 85, 255]));
        let region = |img: &Vec<u8>| {
            (33..55)
                .flat_map(|y| (77..175).map(move |x| pixel(img, x, y)))
                .collect::<Vec<_>>()
        };
        let original = region(&first);
        assert!(
            original
                .iter()
                .any(|p| p[0] > 180 && p[1] < 80 && p[2] < 90)
        );
        for style in ["italic", "bold", "underline", "strikethrough"] {
            let changed = draw(&mut ed, "#0e1f2a", "#ff2233", style);
            let delta = region(&changed)
                .iter()
                .zip(&original)
                .filter(|(a, b)| a[0].abs_diff(b[0]) > 20)
                .count();
            assert!(delta > 12, "{style} changed {delta} pixels");
        }
        let next = draw(&mut ed, "#fefefe", "#0912df", "italic underline");
        assert_eq!(pixel(&next, 320, 135), [254, 254, 254, 255]);
        assert!(region(&next).iter().any(|p| p[0] < 60 && p[2] > 160));
        assert_eq!(ed.selected(doc), "main");
    }

    #[test]
    fn adjacent_semantic_tokens_with_different_ink_remain_separate() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("a.rs".into(), "abcdef".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        let a = Ink {
            bold: true,
            ..Ink::default()
        };
        let b = Ink {
            italic: true,
            ..Ink::default()
        };
        v.semantics(Some(Arc::new(vec![
            SemanticSpan {
                start: 0,
                end: 3,
                style: "tok-variable",
                ink: a,
            },
            SemanticSpan {
                start: 3,
                end: 6,
                style: "tok-variable",
                ink: b,
            },
        ])));
        v.render(doc, &mut ed, 640., 300., false, false, false);
        assert_eq!(v.test_ink("abc"), Some(a));
        assert_eq!(v.test_ink("def"), Some(b));
    }
}
