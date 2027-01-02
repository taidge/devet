//! Workspace and language editor settings with independent per-pane overrides.
use super::*;
use crate::file_icon_ui::Style as IconStyle;
use crate::product_icon_ui::Style as ProductStyle;
use devet_config::theme::Theme;
use devet_editor::kernel::{IndentOptions, WrapIndent, WrapRules};
use serde_json::{Map, Value};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Off,
    Viewport,
    Bounded,
    Column,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Options {
    mode: Mode,
    column: usize,
    rules: WrapRules,
    pub(super) indent: IndentOptions,
    drag: bool,
    pub(super) semantic: bool,
    pub(super) parameter_hints: bool,
    pub(super) parameter_cycle: bool,
    column_selection: bool,
    ctrl_cursor: bool,
    navigation: goto_settings::Navigation,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            column: 80,
            rules: WrapRules::default(),
            indent: IndentOptions::default(),
            drag: true,
            semantic: true,
            parameter_hints: true,
            parameter_cycle: true,
            column_selection: false,
            ctrl_cursor: false,
            navigation: goto_settings::Navigation::default(),
        }
    }
}

impl Options {
    fn update(&mut self, map: &Map<String, Value>, theme_enabled: bool) {
        self.navigation.update(map);
        match map
            .get("editor.multiCursorModifier")
            .and_then(Value::as_str)
        {
            Some("ctrlCmd") => self.ctrl_cursor = true,
            Some("alt") => self.ctrl_cursor = false,
            _ => {}
        }
        self.semantic = match map.get("editor.semanticHighlighting.enabled") {
            Some(Value::Bool(value)) => *value,
            Some(Value::String(value)) if value == "configuredByTheme" => theme_enabled,
            _ => self.semantic,
        };
        self.mode = match map.get("editor.wordWrap").and_then(Value::as_str) {
            Some("on") => Mode::Viewport,
            Some("off") => Mode::Off,
            Some("wordWrapColumn") => Mode::Column,
            Some("bounded") => Mode::Bounded,
            _ => self.mode,
        };
        if let Some(n) = map.get("editor.wordWrapColumn").and_then(Value::as_u64) {
            self.column = n.clamp(1, 1 << 30) as usize;
        }
        if let Some(n) = map.get("editor.tabSize").and_then(Value::as_u64) {
            self.indent = IndentOptions::new(
                n.clamp(
                    u64::from(IndentOptions::MIN_TAB_SIZE),
                    u64::from(IndentOptions::MAX_TAB_SIZE),
                ) as u8,
                self.indent.insert_spaces,
            );
        }
        if let Some(spaces) = map.get("editor.insertSpaces").and_then(Value::as_bool) {
            self.indent = IndentOptions::new(self.indent.tab_size, spaces);
        }
        self.rules.indent = match map.get("editor.wrappingIndent").and_then(Value::as_str) {
            Some("none") => WrapIndent::None,
            Some("same") => WrapIndent::Same,
            Some("indent") => WrapIndent::Indent,
            Some("deepIndent") => WrapIndent::DeepIndent,
            _ => self.rules.indent,
        };
        if let Some(v @ ("normal" | "keepAll")) =
            map.get("editor.wordBreak").and_then(Value::as_str)
        {
            self.rules.keep_all = v == "keepAll";
        }
        for (name, option) in [
            ("editor.wrapOnEscapedLineFeeds", &mut self.rules.escaped),
            ("editor.wordWrapIndicator", &mut self.rules.indicator),
            ("editor.dragAndDrop", &mut self.drag),
            ("editor.columnSelection", &mut self.column_selection),
            ("editor.parameterHints.enabled", &mut self.parameter_hints),
            ("editor.parameterHints.cycle", &mut self.parameter_cycle),
        ] {
            if let Some(on) = map.get(name).and_then(Value::as_bool) {
                *option = on;
            }
        }
    }

    pub(super) fn apply(self, ed: &mut Editor, doc: &Document, viewport: usize) {
        ed.set_indent_options(self.indent);
        let mode = match ed.wrap_override() {
            Some(true) => Mode::Viewport,
            Some(false) => Mode::Off,
            None => self.mode,
        };
        let mut rules = self.rules;
        let width = viewport.saturating_sub(usize::from(rules.indicator)).max(1);
        let cols = match mode {
            Mode::Off => None,
            Mode::Viewport => Some(width),
            Mode::Column => {
                rules.fixed = true;
                Some(self.column)
            }
            Mode::Bounded => {
                rules.bounded = Some(self.column);
                Some(width.min(self.column))
            }
        };
        ed.configure_wrap(doc, cols, rules);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ScmCount {
    #[default]
    All,
    Focused,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum OpenTestPeek {
    #[default]
    Never,
    Visible,
    Anywhere,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum OpenResults {
    #[default]
    Start,
    Failure,
    Explorer,
    Never,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum TestCount {
    #[default]
    Failed,
    Passed,
    Skipped,
    Off,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Settings {
    pub(super) no_restore_undo: bool,
    pub(super) stable_peek: bool,
    pub(super) scm_count: ScmCount,
    pub(super) test_count: TestCount,
    pub(super) problem_position: bool,
    pub(super) open_results: OpenResults,
    pub(super) no_test_gutter: bool,
    pub(super) test_gutter_menu: bool,
    pub(super) test_gutter_debug: bool,
    pub(super) test_gutter_coverage: bool,
    pub(super) no_coverage_minimap: bool,
    pub(super) no_coverage_explorer: bool,
    pub(super) no_coverage_toolbar: bool,
    pub(super) coverage_percent: String,
    pub(super) coverage_thresholds: Option<[u8; 3]>,
    pub(super) open_test_peek: OpenTestPeek,
    pub(super) auto_run_peek: bool,
    pub(super) theme: Arc<Theme>,
    base: Options,
    overrides: HashMap<String, Options>,
}

impl Settings {
    pub(super) fn read(map: &Map<String, Value>) -> Self {
        Self::with_theme(map, Arc::new(Theme::read(map)))
    }
    pub(super) fn with_theme(map: &Map<String, Value>, theme: Arc<Theme>) -> Self {
        let enabled = theme.semantic_enabled();
        let mut result = Self {
            no_restore_undo: map.get("files.restoreUndoStack").and_then(Value::as_bool)
                == Some(false),
            stable_peek: map
                .get("editor.stablePeek")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            problem_position: map.get("problems.sortOrder").and_then(Value::as_str)
                == Some("position"),
            scm_count: match map.get("scm.countBadge").and_then(Value::as_str) {
                Some("focused") => ScmCount::Focused,
                Some("off") => ScmCount::Off,
                _ => ScmCount::All,
            },
            no_test_gutter: map.get("testing.gutterEnabled").and_then(Value::as_bool)
                == Some(false),
            test_gutter_coverage: map
                .get("testing.defaultGutterClickAction")
                .and_then(Value::as_str)
                == Some("runWithCoverage"),
            no_coverage_minimap: map
                .get("testing.coverageMinimapEnabled")
                .and_then(Value::as_bool)
                == Some(false),
            no_coverage_explorer: map
                .get("testing.showCoverageInExplorer")
                .and_then(Value::as_bool)
                == Some(false),
            no_coverage_toolbar: map
                .get("testing.coverageToolbarEnabled")
                .and_then(Value::as_bool)
                == Some(false),
            coverage_percent: map
                .get("testing.displayedCoveragePercent")
                .and_then(Value::as_str)
                .unwrap_or("totalCoverage")
                .into(),
            coverage_thresholds: map
                .get("testing.coverageBarThresholds")
                .and_then(Value::as_object)
                .map(|t| {
                    [("red", 0), ("yellow", 60), ("green", 90)].map(|(name, default)| {
                        t.get(name)
                            .and_then(Value::as_u64)
                            .filter(|&n| n <= 100)
                            .map_or(default, |n| n as u8)
                    })
                }),
            test_gutter_debug: map
                .get("testing.defaultGutterClickAction")
                .and_then(Value::as_str)
                == Some("debug"),
            test_gutter_menu: matches!(
                map.get("testing.defaultGutterClickAction")
                    .and_then(Value::as_str),
                Some("contextMenu")
            ),
            open_test_peek: match map
                .get("testing.automaticallyOpenPeekView")
                .and_then(Value::as_str)
            {
                Some("failureAnywhere") => OpenTestPeek::Anywhere,
                Some("failureInVisibleDocument") => OpenTestPeek::Visible,
                _ => OpenTestPeek::Never,
            },
            auto_run_peek: map
                .get("testing.automaticallyOpenPeekViewDuringAutoRun")
                .and_then(Value::as_bool)
                == Some(true),
            open_results: match map
                .get("testing.automaticallyOpenTestResults")
                .and_then(Value::as_str)
            {
                Some("neverOpen") => OpenResults::Never,
                Some("openExplorerOnTestStart") => OpenResults::Explorer,
                Some("openOnTestFailure") => OpenResults::Failure,
                _ => OpenResults::Start,
            },
            test_count: match map.get("testing.countBadge").and_then(Value::as_str) {
                Some("passed") => TestCount::Passed,
                Some("skipped") => TestCount::Skipped,
                Some("off") => TestCount::Off,
                _ => TestCount::Failed,
            },
            theme,
            ..Self::default()
        };
        result.base.semantic = enabled;
        result.base.update(map, enabled);
        // Combined language scopes are less specific than a single language.
        for single in [false, true] {
            for (selector, value) in map {
                let Some(names) = selector.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
                else {
                    continue;
                };
                let Some(options) = value.as_object() else {
                    continue;
                };
                if names.contains("][") == single {
                    continue;
                }
                for name in names.split("][") {
                    let name = name.trim();
                    if name.is_empty() || name.contains(['[', ']']) {
                        continue;
                    }
                    result
                        .overrides
                        .entry(name.to_ascii_lowercase())
                        .or_insert(result.base)
                        .update(options, enabled);
                }
            }
        }
        result
    }
    pub(super) fn load(
        root: &Path,
        host: host_theme::Host,
        library: &theme_library::Library,
    ) -> (Self, search_editor::State, IconStyle, ProductStyle) {
        let map = devet_config::settings::load(root).unwrap_or_default();
        let mut search = search_editor::State::default();
        let effective = host.effective(&map);
        let settings = library
            .resolve(&effective)
            .map(|(options, _)| options)
            .unwrap_or_else(|_| Self::read(&effective));
        let mode = library
            .icon_mode(library.configured_icon(&map))
            .unwrap_or_default();
        let icons = IconStyle::for_theme(mode, &settings.theme);
        let product = library
            .product(library.configured_product(&map))
            .unwrap_or_default();
        let products = ProductStyle::for_theme(product, &settings.theme);
        search.apply_settings(map);
        (settings, search, icons, products)
    }
    pub(super) fn for_doc(&self, doc: &Document) -> Options {
        if self.overrides.is_empty() {
            return self.base;
        }
        let id = if doc.search_config().is_some() {
            "search-result".to_owned()
        } else {
            services::language_id(&doc.language)
        };
        self.overrides.get(&id).copied().unwrap_or(self.base)
    }
    pub(super) fn navigation(&self, doc: Option<&Document>) -> goto_settings::Navigation {
        doc.map_or(self.base, |d| self.for_doc(d)).navigation
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct DropPoint {
    pub byte: usize,
    pub row: usize,
    pub on_text: bool,
}

impl App {
    pub(super) fn host_appearance_changed(&mut self, host: host_theme::Host) {
        if self.host_theme != host {
            self.host_theme = host;
            self.reload_editor_settings();
        }
    }

    pub(super) fn reload_editor_settings(&mut self) {
        let Ok(map) = devet_config::settings::load(&self.root) else {
            return;
        };
        // LSP settings can change independently of the palette and semantic highlighting.
        self.sync_language_settings();
        if let Some(unchanged) = self.theme_picker.watching(&map, self.host_theme) {
            if unchanged {
                return;
            }
            self.dismiss_editor_theme();
        }
        let effective = self.host_theme.effective(&map);
        let icons = self
            .theme_library
            .icon_mode(self.theme_library.configured_icon(&map));
        let product = self
            .theme_library
            .product(self.theme_library.configured_product(&map));
        self.search_editors.apply_settings(map);
        match self.theme_library.resolve(&effective) {
            Ok((options, term)) => self.install_palette(options, term),
            Err(error) => {
                // An unfinished edit of a theme shouldn't reset the window or
                // suppress updates to unrelated editor preferences.
                self.install_palette(
                    Settings::with_theme(&effective, self.editor_options.theme.clone()),
                    self.current_terminal_theme(),
                );
                self.status(format!("Cannot load color theme · {error}"));
            }
        }
        match product {
            Ok(theme) => set(
                self.ui.product_icons,
                ProductStyle::for_theme(theme, &self.editor_options.theme),
            ),
            Err(error) => self.status(format!("Cannot load product icon theme · {error}")),
        }
        match icons {
            Ok(mode) => set(
                self.ui.file_icons,
                IconStyle::for_theme(mode, &self.editor_options.theme),
            ),
            Err(error) => self.status(format!("Cannot load file icon theme · {error}")),
        }
    }

    pub(super) fn install_palette(
        &mut self,
        next: Settings,
        terminal: crate::terminal::theme::Themes,
    ) {
        if next.no_restore_undo {
            self.closed_history.clear();
        }
        self.apply_terminal_theme(terminal);
        if next != self.editor_options {
            if next.theme != self.editor_options.theme {
                self.workbench_theme.apply(&next.theme);
                let mode = self
                    .ui
                    .file_icons
                    .with_untracked(|style| style.mode.clone());
                set(self.ui.file_icons, IconStyle::for_theme(mode, &next.theme));
                let product = self
                    .ui
                    .product_icons
                    .with_untracked(|style| style.theme.clone());
                set(
                    self.ui.product_icons,
                    ProductStyle::for_theme(product, &next.theme),
                );
            }
            let changed = next.theme != self.editor_options.theme
                || self.tabs.docs.iter().any(|doc| {
                    self.editor_options.for_doc(doc).semantic != next.for_doc(doc).semantic
                });
            let changes = next.scm_count != self.editor_options.scm_count;
            let tests = next.test_count != self.editor_options.test_count;
            if next.problem_position != self.editor_options.problem_position {
                self.problems.filter.by_position = next.problem_position;
                self.filter_problems(None, false);
            }
            self.editor_options = next;
            self.refresh_coverage_settings();
            if changes {
                self.scm_badge_settings_changed();
            }
            if tests {
                self.update_test_badge();
            }
            if changed {
                self.sync_semantic_settings();
                self.mark_active();
            }
            self.render(false);
        }
    }

    pub(super) fn pane_options(&self, peer: bool) -> Options {
        let id = if peer {
            self.panes.other
        } else {
            self.tabs.active
        };
        self.tabs
            .docs
            .iter()
            .find(|d| Some(d.id) == id)
            .map(|d| self.editor_options.for_doc(d))
            .unwrap_or_default()
    }

    pub(super) fn multi_cursor_ctrl(&self, peer: bool) -> bool {
        self.pane_options(peer).ctrl_cursor
    }

    pub(super) fn column_selection_enabled(&self) -> bool {
        self.pane_options(false).column_selection
    }
    pub(super) fn text_drag_enabled(&self) -> bool {
        let options = self.pane_options(false);
        options.drag
            && !options.column_selection
            && self.tabs.active.is_some()
            && self.terminal_editor_id().is_none()
            && !self.diff_open()
            && self.ui.palette.with_untracked(String::is_empty)
    }

    pub(super) fn text_drop_point(&mut self, point: (f64, f64)) -> Option<DropPoint> {
        let bounds = self.bounds;
        let (x, y) = (point.0 - bounds.x, point.1 - bounds.y);
        let view = self.ui.viewport;
        if !self.text_drag_enabled()
            || !(viewport::x(0)..bounds.width).contains(&x)
            || !(viewport::TOP..bounds.height).contains(&y)
            || view.map_at(bounds.width, x)
            || view.pinned(y).is_some()
            || view.is_lens(y)
            || view.inline_at((x, y)).is_some()
            || view.test_at(x, y)
            || self.over_preview(point)
            || self.over_hover(point)
        {
            return None;
        }
        let (doc, ed) = self.active()?;
        let (byte, row, on_text) = viewport::drop_point(doc, ed, x, y)?;
        Some(DropPoint { byte, row, on_text })
    }
    pub(super) fn text_drop_marker(&mut self, point: Option<DropPoint>, copy: bool) {
        let view = self.ui.viewport;
        let location = point.and_then(|p| {
            let (doc, ed) = self.active()?;
            let segment = ed.screen_row(doc, p.row)?;
            if !(segment.start..=segment.end).contains(&p.byte)
                || !doc.text.is_char_boundary(p.byte)
            {
                return None;
            }
            let col = ed
                .display_column(doc, segment, p.byte)
                .checked_sub(ed.left)?;
            Some((p.row.checked_sub(ed.top)?, col, copy))
        });
        self.ui.peer.drop_marker(None);
        view.drop_marker(location);
    }

    pub(super) fn toggle_word_wrap(&mut self) -> Result<(), String> {
        let cols = viewport::columns(self.bounds.width, !self.minimap_hidden);
        let options = self.pane_options(false);
        let (doc, ed) = self.active().ok_or("Open a document first")?;
        let next = ed.wrap_override().is_none().then(|| !ed.wrapping());
        ed.set_wrap_override(next);
        options.apply(ed, doc, cols);
        let enabled = ed.wrapping();
        self.hide_suggestions();
        self.focus(Focus::Code);
        self.render(true);
        self.status(if enabled {
            "Word wrap on"
        } else {
            "Word wrap off"
        });
        Ok(())
    }
}

#[cfg(test)]
#[path = "editor_options_tests.rs"]
mod tests;
