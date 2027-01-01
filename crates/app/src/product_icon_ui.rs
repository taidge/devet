//! Render a product icon as a passive child. Keep the original Sapid button
//! mounted through theme previews, activity changes and missing glyphs.
use devet_config::theme::{Rgba, extensions::product::ProductTheme};
use glory::prelude::{Cage, Length, Style as Css, Widget, each, image, text};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{Arc, Weak},
};
#[derive(Clone, Debug, Default)]
pub(crate) struct Style {
    pub theme: Option<Arc<ProductTheme>>,
    pub foreground: Rgba,
    pub activity: Rgba,
    pub inactive: Rgba,
    pub badge: Rgba,
    pub debug: crate::debug_icon_colors::DebugColors,
}
impl PartialEq for Style {
    fn eq(&self, other: &Self) -> bool {
        self.foreground == other.foreground
            && self.activity == other.activity
            && self.inactive == other.inactive
            && self.badge == other.badge
            && self.debug == other.debug
            && match (&self.theme, &other.theme) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}
impl Eq for Style {}

pub(crate) type Icons = Cage<Style>;

#[derive(Default)]
struct Cache {
    theme: Weak<ProductTheme>,
    // Cache misses too: most product themes only replace a few glyphs.
    images: HashMap<(Arc<str>, Rgba), Option<Arc<str>>>,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

fn source(theme: &Arc<ProductTheme>, id: &Arc<str>, ink: Rgba) -> Option<Arc<str>> {
    CACHE.with_borrow_mut(|cache| {
        if cache.theme.as_ptr() != Arc::as_ptr(theme) {
            cache.theme = Arc::downgrade(theme);
            cache.images.clear();
        }
        let key = (id.clone(), ink);
        if let Some(value) = cache.images.get(&key) {
            return value.clone();
        }
        // Apace accepts at most 4096 bytes for a resolved resource URL.
        // Product glyphs are monochrome; 24px also fits at zero compression.
        let render = |size| {
            devet_icon_render::product::raster(theme, id, ink, size)
                .ok()
                .flatten()?
                .data_url()
                .ok()
        };
        let value = render(32)
            .and_then(|url| {
                if url.len() <= crate::file_icon_ui::MAX_URL {
                    Some(url)
                } else {
                    render(24)
                }
            })
            .map(Arc::<str>::from);
        if cache.images.len() >= 512 {
            cache.images.clear();
        }
        cache.images.insert(key, value.clone());
        value
    })
}

fn icon_name(raw: &str) -> Option<Arc<str>> {
    let name = raw.split_once('~').map_or(raw, |(name, _)| name);
    (!name.is_empty()
        && name.len() <= 512
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then(|| Arc::from(name))
}

pub(crate) fn picture<W: Widget>(
    icons: Icons,
    id: impl Into<String> + 'static,
    side: f64,
    color: impl Fn(&Style) -> Rgba + 'static,
    fallback: impl Fn() -> W + 'static,
) -> impl Widget {
    let id = icon_name(&id.into());
    let class = id.as_ref().map(|name| format!("product-icon pi-{name}"));
    each(icons.map(move |style| {
        let url = style
            .theme
            .as_ref()
            .and_then(|theme| source(theme, id.as_ref()?, color(style)));
        vec![url]
    }))
    .key(Clone::clone)
    .seed(move |url| -> Box<dyn Widget> {
        if let (Some(url), Some(class)) = (url, &class) {
            Box::new(
                image()
                    .decorative()
                    .class(class.clone())
                    .source(url.to_string())
                    .style(
                        Css::new()
                            .width(Length::Px(side))
                            .height(Length::Px(side))
                            .shrink(0.),
                    ),
            )
        } else {
            Box::new(fallback())
        }
    })
}

pub(crate) fn symbol(icons: Icons, id: &'static str, label: &'static str) -> impl Widget {
    picture(
        icons,
        id,
        16.,
        |style| style.foreground,
        move || text().selectable(false).content(label),
    )
}

pub(crate) fn option(key: &str) -> &'static str {
    match key {
        "Case" | "termCase" | "searchEditor.case" => "case-sensitive",
        "Word" | "termWord" | "searchEditor.word" => "whole-word",
        "Regex" | "termRegex" | "searchEditor.regex" => "regex",
        "searchEditor.details" => "search-details",
        "searchEditor.toggleContext" => "search-show-context",
        "searchEditor.ignores" => "exclude",
        "searchEditor.onlyOpen" => "book",
        _ => "find-selection",
    }
}

// Resolve the operation first: the same fallback glyph is reused for
// different buttons and should not force them to share a theme definition.
pub(crate) fn tool_id(class: &'static str, command: &str, activity: bool) -> &'static str {
    if activity {
        return match command {
            "explorer" => "explorer-view-icon",
            "search" => "search-view-icon",
            "scm" => "source-control-view-icon",
            "debug" => "run-view-icon",
            "workbench.view.extensions" => "extensions-view-icon",
            "testsView" => "test-view-icon",
            "taskRun" => "tools",
            "problems" => "markers-view-icon",
            "terminal" => "terminal-view-icon",
            "commands" => "keybindings-editor-label-icon",
            _ => "multiple-windows",
        };
    }
    let command = command.rsplit(':').next().unwrap_or(command);
    match command {
        "fileNew" => "new-file",
        "fileFolder" => "new-folder",
        "fileActions" => "toolbar-more",
        "folder" => "folder-opened",
        "open" => "go-to-file",
        "commands" => "terminal",
        "sidebar" => "layout-sidebar-left",
        "search.action.openInEditor" => "search-open-in-file",
        "search.action.openNewEditorFromView" => "search-new-editor",
        "searchRefresh" => "search-refresh",
        "testing.results" => "output",
        "testsRefresh" => "testing-refresh-tests",
        "testing.startContinuousRun" => "testing-turn-continuous-run-on",
        "testing.stopContinuousRun" => "testing-turn-continuous-run-off",
        "taskRun" => "run",
        "taskRepeat" => "debug-rerun",
        "taskStop" => "debug-stop",
        "match" | "termNext" | "searchEditor.next" => "find-next-match",
        "previousMatch" | "termPrev" | "searchEditor.previous" => "find-previous-match",
        "hidePanel" => "panel-close",
        "closeDiff" => "diff-review-close",
        "killTerm" => "terminal-kill",
        "newPanelTerm" | "termNewEditor" | "termNewEditorSide" => "terminal-new",
        "workbench.action.localHistory.create" => "add",
        _ => match class {
            "close" => "widget-close",
            "back" => "arrow-left",
            "definition" => "symbol-method",
            "collapse" => "collapse-all",
            "find" => "search",
            "split" | "term-side" => "split-horizontal",
            "join" => "editor-layout",
            "prev" => "chevron-left",
            "next" => "chevron-right",
            "down" => "chevron-down",
            "new" => "add",
            "clear" => "clear-all",
            "term-history" => "history",
            "term-to-panel" => "layout-panel",
            "term-to-editor" => "editor-layout",
            "term-new-window" | "term-to-window" => "multiple-windows",
            "term-select-all" => "selection",
            _ => class,
        },
    }
}

pub(crate) fn active(layout: &str, command: &str) -> bool {
    let panel = match command {
        "explorer" => "explorer",
        "search" => "searching",
        "scm" => "scm",
        "debug" => "debugging",
        "testsView" => "testing",
        _ => return false,
    };
    layout.split_ascii_whitespace().any(|class| class == panel)
}
