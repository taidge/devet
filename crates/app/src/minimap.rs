//! The map uses the same screen-row projection as the editor. Only a bounded
//! sample of shared physical-line tokens is drawn. Native paths survive scrolling.
use super::coverage_marks::Lines as CoverageLines;
use super::{
    ChangeSpan, Diagnostic, Document, Editor, SemanticSpan, TOP, Token, at, cells_with_tab,
};
use crate::ui::set;
use devet_config::theme::{Rgba, Theme};
use glory::prelude::*;
use glory::render::{
    GraphicFit, GraphicPoint, GraphicProps, GraphicStroke, MAX_GRAPHIC_COMMANDS, PathCommand,
    StrokeCap,
};
use glory::ui::graphic;
use std::sync::{Arc, Weak};
use unicode_segmentation::UnicodeSegmentation;

#[path = "minimap_theme.rs"]
mod colors;
use colors::Palette;

// The last 10 pixels belong to dv-thumb. The left border takes one pixel.
pub(super) const WIDTH: f64 = 92.;
const TRACK: f64 = WIDTH - 11.;
const COLS: usize = 69;
const MAX_SAMPLES: usize = 512;
const MAX_RUNS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Map {
    rows: usize,
    visible: usize,
    depth: usize,
    samples: usize,
}

impl Map {
    fn new(rows: usize, visible: usize, height: f64) -> Option<Self> {
        if !height.is_finite() || height < TOP * 2. + 4. || rows == 0 {
            return None;
        }
        let depth = ((height - TOP * 2.).min(16384.) as usize).min(rows.saturating_mul(3));
        let samples = rows.min(depth / 2).min(MAX_SAMPLES);
        Some(Self {
            rows,
            visible: visible.clamp(1, rows),
            depth,
            samples,
        })
    }

    fn boundary(self, index: usize) -> usize {
        self.rows / self.samples * index + (self.rows % self.samples) * index / self.samples
    }

    fn sample(self, index: usize) -> usize {
        if index == 0 {
            0
        } else if index + 1 == self.samples {
            self.rows - 1
        } else {
            let start = self.boundary(index);
            start + (self.boundary(index + 1) - start - 1) / 2
        }
    }

    fn y(self, index: usize) -> u16 {
        ((2 * index + 1) * self.depth / (2 * self.samples)) as u16
    }

    fn slider(self) -> f64 {
        (self.depth as f64 * self.visible as f64 / self.rows as f64)
            .max(10.)
            .min(self.depth as f64 - if self.visible < self.rows { 2. } else { 0. })
    }

    fn frame(self, top: usize) -> (f64, f64) {
        let height = self.slider();
        let last = self.rows - self.visible;
        let offset = (self.depth as f64 - height) * top.min(last) as f64 / last.max(1) as f64;
        (TOP + offset, height)
    }

    fn target(self, y: f64) -> Option<usize> {
        if !y.is_finite() {
            return None;
        }
        let slider = self.slider();
        let travel = self.depth as f64 - slider;
        if travel <= 0. {
            return Some(0);
        }
        let fraction = ((y - TOP - slider / 2.) / travel).clamp(0., 1.);
        Some((fraction * (self.rows - self.visible) as f64).round() as usize)
    }
}

// Each graphic has one stroke color. Batch horizontal runs by color and
// split only at the renderer's path command limit.
fn color([r, g, b, a]: Rgba) -> Color {
    Color(r, g, b, a)
}

fn background(style: Style, ink: Option<Rgba>) -> Style {
    if let Some(rgba) = ink {
        style.background(color(rgba))
    } else {
        style
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Stroke {
    y: u16,
    start: u8,
    end: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Layer {
    ink: Rgba,
    marker: bool,
    runs: Vec<Stroke>,
}

#[derive(Default)]
struct Paint(Vec<Vec<Stroke>>);

impl Paint {
    fn add(&mut self, ink: usize, run: Stroke) {
        if self.0.len() <= ink {
            self.0.resize_with(ink + 1, Vec::new);
        }
        self.0[ink].push(run);
    }

    fn layers(self, colors: &[Rgba], marker: bool) -> Vec<Layer> {
        let mut result = Vec::new();
        for (ink, runs) in self.0.into_iter().enumerate() {
            for batch in runs.chunks(MAX_GRAPHIC_COMMANDS / 2) {
                result.push(Layer {
                    ink: colors[ink],
                    marker,
                    runs: batch.to_vec(),
                });
            }
        }
        result
    }
}

impl Layer {
    fn drawing(&self) -> GraphicProps {
        let first = self.runs[0].y;
        let mut commands = Vec::with_capacity(self.runs.len() * 2);
        for run in &self.runs {
            let y = f64::from(run.y - first) + 1.5;
            commands.push(PathCommand::Move(GraphicPoint::new(
                f64::from(run.start),
                y,
            )));
            commands.push(PathCommand::Line(GraphicPoint::new(f64::from(run.end), y)));
        }
        GraphicProps {
            width: TRACK,
            height: f64::from(self.runs.last().unwrap().y - first) + 3.,
            fit: GraphicFit::Stretch,
            commands,
            stroke: Some(GraphicStroke {
                color: color(self.ink),
                width: if self.marker { 3. } else { 1.25 },
                cap: StrokeCap::Butt,
            }),
            ..Default::default()
        }
    }
}

fn layer_widget(layer: Layer) -> impl Widget {
    let drawing = layer.drawing();
    let style = at(0., TOP + f64::from(layer.runs[0].y) - 1.)
        .width(Length::Px(TRACK))
        .height(Length::Px(drawing.height));
    graphic().drawing(drawing).style(style)
}

#[derive(Default)]
struct Sample {
    line: usize,
    blank: bool,
    runs: Vec<(usize, u8, u8)>,
}

// Avoid sampling synthetic rows as source. Skip entire zone fragments
// even when thousands of reserved rows project into one pixel band.
fn first_source(doc: &Document, ed: &Editor, mut row: usize, end: usize) -> Option<usize> {
    while row < end {
        if let Some(zone) = ed.zone_at(doc, row) {
            row += zone.rows - zone.offset;
        } else if ed.lens_line(doc, row).is_some() {
            row += 1;
        } else {
            return Some(row);
        }
    }
    None
}

struct Segment<'a> {
    spans: &'a [Token],
    // Physical line start and screen-row start, both absolute UTF-8 bytes.
    line: usize,
    start: usize,
    semantic: &'a [SemanticSpan],
}

impl Sample {
    fn outline(
        &mut self,
        source: &str,
        indent: usize,
        tab_width: usize,
        segment: Segment<'_>,
        palette: &mut Palette,
    ) {
        // Color only this visual segment. A delimiter anywhere upstream
        // can change the ink even when all sampled characters are unchanged.
        let text = &source[..source.floor_char_boundary(COLS * 4)];
        self.runs.clear();
        let Segment {
            spans,
            line,
            start: absolute,
            semantic,
        } = segment;
        let base = absolute - line;
        let mut span = spans.partition_point(|(r, _)| r.end <= base);
        let mut overlay = semantic.partition_point(|s| s.end <= absolute);
        let mut x = indent;
        for (offset, g) in text.grapheme_indices(true) {
            if x >= COLS {
                break;
            }
            let start = (5 + x) as u8;
            x = (x + cells_with_tab(g, tab_width)).min(COLS);
            let end = (5 + x) as u8;
            if start == end || g.trim().is_empty() {
                continue;
            }
            while spans.get(span).is_some_and(|(r, _)| r.end <= base + offset) {
                span += 1;
            }
            let byte = absolute + offset;
            while semantic.get(overlay).is_some_and(|s| s.end <= byte) {
                overlay += 1;
            }
            let ink = if let Some(s) = semantic.get(overlay).filter(|s| s.start <= byte) {
                palette.tone(s.style, s.ink.fg)
            } else {
                palette.tone(spans.get(span).map_or("tok-plain", |t| t.1), None)
            };
            let full = self.runs.len() == MAX_RUNS;
            if let Some((tone, _, right)) = self.runs.last_mut()
                && (full || (*right == start && *tone == ink))
            {
                if full {
                    *tone = 0;
                }
                *right = end;
            } else {
                self.runs.push((ink, start, end));
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    id: u64,
    revision: u64,
    text: usize,
    layout: (usize, u64),
    map: Map,
}

#[derive(Default)]
struct Cache {
    stamp: Option<Stamp>,
    language: String,
    samples: Vec<Sample>,
    // Weak identities distinguish equal-length updates and do not pin an
    // old language-server response while the map is hidden or replaced.
    theme: Weak<Theme>,
    dialect: String,
    palette: Option<Palette>,
    semantic: Option<Weak<Vec<SemanticSpan>>>,
    coverage: Option<Weak<CoverageLines>>,
    coverage_bands: Vec<(usize, Stroke)>,
}

impl Cache {
    fn same_theme(&self, theme: &Arc<Theme>, language: &str) -> bool {
        self.theme.as_ptr() == Arc::as_ptr(theme) && self.dialect == language
    }

    fn rebuild(
        &mut self,
        doc: &Document,
        ed: &Editor,
        stamp: Stamp,
        theme: &Arc<Theme>,
        language: &str,
        semantic: Option<&Arc<Vec<SemanticSpan>>>,
    ) -> Vec<Layer> {
        let map = stamp.map;
        if !self.same_theme(theme, language) {
            self.theme = Arc::downgrade(theme);
            self.dialect = language.to_owned();
            self.palette = Some(Palette::new(theme, language));
        }
        self.semantic = semantic.map(Arc::downgrade);
        let semantic = semantic
            .filter(|_| theme.semantic_enabled())
            .map_or(&[][..], |s| s.as_slice());
        let palette = self.palette.as_mut().unwrap();
        palette.reset_semantic();
        if doc.language != self.language {
            self.samples.clear();
            self.language.clone_from(&doc.language);
        }
        self.samples.resize_with(map.samples, Sample::default);
        let tab_width = ed.indent_options().width();
        let mut code = Paint::default();
        let mut lexical = None;
        for (i, sample) in self.samples.iter_mut().enumerate() {
            sample.blank = true;
            sample.runs.clear();
            let end = map.boundary(i + 1);
            let Some(start) = first_source(doc, ed, map.boundary(i), end) else {
                continue;
            };
            let preferred = map.sample(i);
            let index = if preferred <= start {
                start
            } else {
                first_source(doc, ed, preferred, end).unwrap_or(start)
            };
            let Some(row) = ed.screen_row(doc, index) else {
                continue;
            };
            sample.line = if start == index {
                row.line
            } else {
                ed.screen_row(doc, start).map_or(row.line, |r| r.line)
            } + 1;
            sample.blank = false;
            let start = ed.folds().start(row.line).unwrap();
            if lexical.as_ref().map(|(at, _)| *at) != Some(start) {
                let tokens = super::display_tokens(doc, ed, row.line, start);
                lexical = Some((start, tokens));
            }
            let spans = &lexical.as_ref().unwrap().1;
            sample.outline(
                &doc.text[row.start..row.end],
                row.indent,
                tab_width,
                Segment {
                    spans,
                    line: start,
                    start: row.start,
                    semantic,
                },
                palette,
            );
            for &(ink, start, end) in &sample.runs {
                code.add(
                    ink,
                    Stroke {
                        y: map.y(i),
                        start,
                        end,
                    },
                );
            }
        }
        // A blank band does not consume any physical lines. In particular,
        // it must not swallow diagnostics inside the preceding folded range.
        let mut next = doc.line_count() + 1;
        for sample in self.samples.iter_mut().rev() {
            if sample.blank {
                sample.line = next;
            } else {
                next = sample.line;
            }
        }
        self.stamp = Some(stamp);
        self.coverage = None;
        self.coverage_bands.clear();
        code.layers(&palette.text, false)
    }

    fn bands(&self, lines: usize) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
        self.samples
            .iter()
            .enumerate()
            .filter_map(move |(i, sample)| {
                if sample.blank {
                    return None;
                }
                let start = sample.line;
                let end = self
                    .samples
                    .get(i + 1)
                    .map_or(lines, |s| s.line.saturating_sub(1).max(start));
                Some((i, start, end))
            })
    }

    // Cache the bounded sample, not the source map. A missed line or branch
    // wins over hits within a compressed band, including a folded range.
    fn set_coverage(&mut self, map: Map, lines: usize, data: Option<&Arc<CoverageLines>>) {
        self.coverage = data.map(Arc::downgrade);
        self.coverage_bands.clear();
        let Some(data) = data else { return };
        let bands = self
            .bands(lines)
            .filter_map(|(i, start, end)| {
                let mut range = data.range(start..=end);
                let (_, first) = range.next()?;
                let missed = first.missed() || range.any(|(_, line)| line.missed());
                // Git occupies 0..3; the first code cell starts at 5.
                Some((
                    if missed { 7 } else { 6 },
                    Stroke {
                        y: map.y(i),
                        start: 3,
                        end: 5,
                    },
                ))
            })
            .collect();
        self.coverage_bands = bands;
    }

    fn markers(
        &self,
        map: Map,
        lines: usize,
        changes: &[ChangeSpan],
        issues: &[Diagnostic],
    ) -> Vec<Layer> {
        if changes.is_empty() && issues.is_empty() && self.coverage_bands.is_empty() {
            return Vec::new();
        }
        let mut paint = Paint::default();
        for &(ink, stroke) in &self.coverage_bands {
            paint.add(ink, stroke);
        }
        // Each pixel band represents an interval of physical lines. Folded
        // and skipped rows still contribute to its git and diagnostic lanes.
        for (i, start, end) in self.bands(lines) {
            let y = map.y(i);
            let index = changes.partition_point(|c| c.end < start);
            if let Some(change) = changes.get(index).filter(|c| c.start <= end) {
                let ink = match change.style {
                    "added" => 0,
                    "removed" => 2,
                    _ => 1,
                };
                paint.add(
                    ink,
                    Stroke {
                        y,
                        start: 0,
                        end: 3,
                    },
                );
            }
            let index = issues.partition_point(|d| d.line < start);
            if let Some(severity) = issues[index..]
                .iter()
                .take_while(|d| d.line <= end)
                .take(64)
                .map(|d| d.severity)
                .min()
            {
                let ink = match severity {
                    1 => 3,
                    2 => 4,
                    _ => 5,
                };
                paint.add(
                    ink,
                    Stroke {
                        y,
                        start: 75,
                        end: 81,
                    },
                );
            }
        }
        paint.layers(&self.palette.as_ref().unwrap().marks, true)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Minimap {
    map: Cage<Option<Map>>,
    frame: Cage<Style>,
    background: Cage<Style>,
    cache: Cage<Cache>,
    code: Cage<Vec<Layer>>,
    markers: Cage<Vec<Layer>>,
}

impl Minimap {
    pub(super) fn new(s: &Scope) -> Self {
        Self {
            map: s.cage(None),
            frame: s.cage(Style::new()),
            background: s.cage(Style::new()),
            cache: s.cage(Cache::default()),
            code: s.cage(Vec::new()),
            markers: s.cage(Vec::new()),
        }
    }

    pub(super) fn widget(self) -> impl Widget {
        view()
            .style(self.background)
            .class(
                self.map
                    .map(|m| if m.is_some() { "dv-map" } else { "hidden" }.to_owned()),
            )
            .fill((
                each(self.code).key(Clone::clone).seed(layer_widget),
                view().class("dv-map-frame").style(self.frame),
                each(self.markers).key(Clone::clone).seed(layer_widget),
            ))
    }

    pub(super) fn clear(self) {
        if self.map.get_untracked().is_some() {
            set(self.map, None);
            self.cache.revise(|c| *c = Cache::default());
            set(self.code, Vec::new());
            set(self.markers, Vec::new());
        }
    }

    #[cfg(test)]
    pub(super) fn render(
        self,
        doc: &Document,
        ed: &Editor,
        height: f64,
        visible: usize,
        changes: &[ChangeSpan],
        issues: &[Diagnostic],
    ) {
        static DEFAULT: std::sync::LazyLock<Arc<Theme>> =
            std::sync::LazyLock::new(|| Arc::new(Theme::default()));
        self.render_themed(
            doc, ed, height, visible, changes, issues, &DEFAULT, "", None, None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_themed(
        self,
        doc: &Document,
        ed: &Editor,
        height: f64,
        visible: usize,
        changes: &[ChangeSpan],
        issues: &[Diagnostic],
        theme: &Arc<Theme>,
        language: &str,
        semantic: Option<&Arc<Vec<SemanticSpan>>>,
        coverage: Option<&Arc<CoverageLines>>,
    ) {
        let Some(map) = Map::new(ed.row_count(doc), visible, height) else {
            self.clear();
            return;
        };
        let stamp = Stamp {
            id: doc.id,
            revision: doc.revision,
            text: doc.text.as_ptr() as usize,
            layout: ed.layout_key(),
            map,
        };
        if !self.cache.with_untracked(|cache| {
            cache.stamp.as_ref() == Some(&stamp)
                && cache.language == doc.language
                && cache.same_theme(theme, language)
                && cache.semantic.as_ref().map(Weak::as_ptr) == semantic.map(Arc::as_ptr)
        }) {
            let layers = self
                .cache
                .revise(|cache| cache.rebuild(doc, ed, stamp, theme, language, semantic));
            set(self.code, layers);
            let bg = self
                .cache
                .with_untracked(|c| c.palette.as_ref().unwrap().background);
            set(self.background, background(Style::new(), bg));
        }
        if self
            .cache
            .with_untracked(|c| c.coverage.as_ref().map(Weak::as_ptr))
            != coverage.map(Arc::as_ptr)
        {
            self.cache
                .revise(|c| c.set_coverage(map, doc.line_count(), coverage));
        }
        let (markers, slider) = self.cache.with_untracked(|cache| {
            (
                cache.markers(map, doc.line_count(), changes, issues),
                cache.palette.as_ref().unwrap().slider,
            )
        });
        set(self.markers, markers);
        let (y, h) = map.frame(ed.top);
        set(
            self.frame,
            background(at(0., y).height(Length::Px(h)), slider),
        );
        set(self.map, Some(map));
    }

    pub(super) fn target(self, y: f64) -> Option<usize> {
        self.map.get_untracked()?.target(y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;

    #[test]
    fn slider_center_round_trips_at_both_ends_and_inside_large_files() {
        for rows in [1, 31, 100, 2_000_000] {
            let map = Map::new(rows, 30, 740.).unwrap();
            assert_eq!(map.sample(0), 0);
            assert_eq!(map.sample(map.samples - 1), rows - 1);
            let last = rows.saturating_sub(30);
            for position in [0, last / 2, last] {
                let (top, height) = map.frame(position);
                assert_eq!(map.target(top + height / 2.), Some(position));
            }
            assert_eq!(map.target(-1.), Some(0));
            assert_eq!(map.target(2000.), Some(last));
            assert_eq!(map.target(f64::NAN), None);
        }
        assert!(Map::new(1, 1, 0.).is_none());
        assert!(Map::new(1, 1, f64::INFINITY).is_none());
    }

    #[test]
    fn outlines_preserve_indentation_and_bound_long_unicode_lines() {
        let mut line = Sample::default();
        let mut palette = Palette::new(&Theme::default(), "rust");
        let s = "\t界 fn sample()";
        let tokens = crate::syntax::tokens(s, "Rust");
        line.outline(
            s,
            2,
            4,
            Segment {
                spans: &tokens,
                line: 0,
                start: 0,
                semantic: &[],
            },
            &mut palette,
        );
        assert_eq!(line.runs[0], (0, 11, 13));
        assert!(line.runs.iter().any(|r| r.0 == 1));
        line.outline(
            &"a=1,界".repeat(100_000),
            0,
            4,
            Segment {
                spans: &[],
                line: 0,
                start: 0,
                semantic: &[],
            },
            &mut palette,
        );
        assert!(line.runs.len() <= MAX_RUNS);
        assert_eq!(line.runs.last().unwrap().2 as usize, 5 + COLS);
    }

    #[test]
    fn a_theme_change_alone_repaints_lexical_paths_slider_background_and_lanes() {
        let app = glory::App::memory();
        let map = Minimap::new(app.scope());
        app.mount(map.widget()).unwrap();
        let mut tabs = Tabs::default();
        tabs.open("main.rs".into(), "fn a() {}\nlet b = 3;\nlast".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.resync(doc);
        let changes = ["added", "modified", "removed"]
            .into_iter()
            .enumerate()
            .map(|(i, style)| ChangeSpan {
                start: i + 1,
                end: i + 1,
                style,
            })
            .collect::<Vec<_>>();
        let issues = (1..=3)
            .map(|i| Diagnostic {
                line: i,
                column: 1,
                end_line: i,
                end_column: 2,
                severity: i as u8,
                source: String::new(),
                message: String::new(),
            })
            .collect::<Vec<_>>();
        map.render(doc, &ed, 260., 2, &changes, &issues);
        let default = map.code.get_untracked();
        assert!(default.iter().any(|l| l.ink == [197, 165, 255, 215]));
        let config = serde_json::json!({
            "editor.tokenColorCustomizations":{"keywords":"#102030"},
            "workbench.colorCustomizations":{
                "editor.foreground":"#333333", "minimap.foreground":"#112233",
                "minimap.background":"#abcdef", "minimap.foregroundOpacity":"#00000080",
                "minimapSlider.background":"#fe843240",
                "minimapGutter.addedBackground":"#010101", "minimapGutter.modifiedBackground":"#020202",
                "minimapGutter.deletedBackground":"#030303", "minimap.errorHighlight":"#040404",
                "minimap.warningHighlight":"#050505", "minimap.infoHighlight":"#060606"
            }
        });
        let theme = Arc::new(Theme::read(config.as_object().unwrap()));
        map.render_themed(
            doc, &ed, 260., 2, &changes, &issues, &theme, "rust", None, None,
        );
        app.flush().unwrap();
        let layers = map.code.get_untracked();
        assert!(layers.iter().any(|l| l.ink == [16, 32, 48, 128]));
        assert!(layers.iter().any(|l| l.ink == [17, 34, 51, 128]));
        assert!(
            map.background.get_untracked() == Style::new().background(Color(171, 205, 239, 255))
        );
        let (y, h) = map.map.get_untracked().unwrap().frame(0);
        assert!(
            map.frame.get_untracked()
                == at(0., y)
                    .height(Length::Px(h))
                    .background(Color(254, 132, 50, 64))
        );
        let markers = map.markers.get_untracked();
        assert_eq!(markers.len(), 6);
        for (i, layer) in markers.iter().enumerate() {
            let n = i as u8 + 1;
            assert_eq!(layer.ink, [n, n, n, 255]);
            assert_eq!(layer.drawing().stroke.unwrap().color, Color(n, n, n, 255));
        }
        map.render(doc, &ed, 260., 2, &changes, &issues);
        app.flush().unwrap();
        assert_eq!(default, map.code.get_untracked());
        assert!(map.background.get_untracked() == Style::new());
    }

    #[test]
    fn coverage_remaps_compressed_bands_and_reuses_code_without_retaining_the_report() {
        use devet_testing::coverage::{Count, Line};
        let app = glory::App::memory();
        let view = super::super::Viewport::new(app.scope());
        let map = view.minimap;
        let mut tabs = Tabs::default();
        tabs.open("lib.rs".into(), "call();\n".repeat(800));
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        let settings = serde_json::json!({"workbench.colorCustomizations":{
            "testing.coveredMinimapBackground":"#123456",
            "testing.uncoveredMinimapBackground":"#ABCDEF80"
        }});
        view.set_theme(
            &Arc::new(Theme::read(settings.as_object().unwrap())),
            "rust".into(),
        );
        let hit = Line {
            hits: 4,
            ..Line::default()
        };
        let partial = Line {
            hits: 4,
            branches: Count {
                covered: 1,
                total: 2,
            },
        };
        let mut report = super::super::CoverageMarks {
            doc: doc.id,
            revision: doc.revision,
            inline: false,
            minimap: true,
            lines: Arc::new([(1, hit), (2, partial), (800, hit)].into()),
        };
        let draw = |ed: &mut Editor, marks: &super::super::CoverageMarks| {
            view.coverage_marks(Some(marks.clone()));
            view.render(doc, ed, 800., 240., false, true, true);
            map.markers.get_untracked()
        };
        let original = draw(&mut ed, &report);
        assert_eq!(original.len(), 2);
        assert_eq!(original[0].ink, [0x12, 0x34, 0x56, 255]);
        assert_eq!(original[1].ink, [0xab, 0xcd, 0xef, 128]);
        assert!(original[0].runs[0].y > original[1].runs[0].y);
        assert!(
            original
                .iter()
                .flat_map(|layer| &layer.runs)
                .all(|s| s.start == 3 && s.end == 5)
        );
        let code = map.code.get_untracked();
        let old = Arc::downgrade(&report.lines);
        ed.top = 200;
        assert_eq!(draw(&mut ed, &report), original);
        Arc::make_mut(&mut report.lines).insert(2, hit);
        let revised = draw(&mut ed, &report);
        assert!(old.upgrade().is_none());
        assert_eq!(revised.len(), 1);
        assert_eq!(revised[0].runs.len(), 2);
        assert_eq!(map.code.get_untracked(), code);
        report.minimap = false;
        assert!(draw(&mut ed, &report).is_empty());
        report.minimap = true;
        assert_eq!(draw(&mut ed, &report), revised);
        report.revision += 1;
        assert!(draw(&mut ed, &report).is_empty());
        assert_eq!(map.code.get_untracked(), code);
    }

    #[test]
    fn wrapped_semantic_runs_use_absolute_bytes_and_view_local_snapshots() {
        let app = glory::App::memory();
        let main = Minimap::new(app.scope());
        let peer = Minimap::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), "猫\nabcdefghij".into());
        let doc = tabs.current().unwrap();
        let mut narrow = Editor::default();
        narrow.set_wrap(doc, Some(5));
        let mut wide = Editor::default();
        wide.resync(doc);
        let theme = Arc::new(Theme::default());
        let red = [240, 24, 11, 213];
        let blue = [1, 32, 243, 255];
        let mut semantic = Arc::new(vec![SemanticSpan {
            start: doc.text.find("de").unwrap(),
            end: doc.text.find("hi").unwrap(),
            style: "tok-property",
            ink: devet_config::theme::Ink {
                fg: Some(red),
                ..Default::default()
            },
        }]);
        main.render_themed(
            doc,
            &narrow,
            240.,
            2,
            &[],
            &[],
            &theme,
            "rust",
            Some(&semantic),
            None,
        );
        peer.render_themed(
            doc,
            &wide,
            240.,
            2,
            &[],
            &[],
            &theme,
            "rust",
            Some(&semantic),
            None,
        );
        let ranges = |map: Minimap, rgba| {
            map.code.with_untracked(|layers| {
                layers
                    .iter()
                    .filter(|layer| layer.ink == rgba)
                    .flat_map(|layer| layer.runs.iter().map(|s| (s.start, s.end)))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(ranges(main, red), [(8, 10), (5, 7)]);
        assert_eq!(ranges(peer, red), [(8, 12)]);
        assert_eq!(Arc::strong_count(&semantic), 1);
        Arc::make_mut(&mut semantic)[0].ink.fg = Some(blue);
        main.render_themed(
            doc,
            &narrow,
            240.,
            2,
            &[],
            &[],
            &theme,
            "rust",
            Some(&semantic),
            None,
        );
        assert_eq!(ranges(main, blue), [(8, 10), (5, 7)]);
        assert!(ranges(main, red).is_empty());
        assert_eq!(ranges(peer, red), [(8, 12)]);
        let settings =
            serde_json::json!({"editor.semanticTokenColorCustomizations":{"enabled":false}});
        let disabled = Arc::new(Theme::read(settings.as_object().unwrap()));
        main.render_themed(
            doc,
            &narrow,
            240.,
            2,
            &[],
            &[],
            &disabled,
            "rust",
            Some(&semantic),
            None,
        );
        assert!(ranges(main, blue).is_empty());
        main.render_themed(
            doc,
            &narrow,
            240.,
            2,
            &[],
            &[],
            &theme,
            "rust",
            Some(&semantic),
            None,
        );
        assert_eq!(ranges(main, blue), [(8, 10), (5, 7)]);
        main.render_themed(doc, &narrow, 240., 2, &[], &[], &theme, "rust", None, None);
        assert!(ranges(main, blue).is_empty());
    }

    #[test]
    fn semantic_color_budget_falls_back_to_theme_and_keeps_paths_valid() {
        let settings =
            serde_json::json!({"workbench.colorCustomizations":{"editor.foreground":"#05759a"}});
        let theme = Theme::read(settings.as_object().unwrap());
        let mut palette = Palette::new(&theme, "rust");
        assert_eq!(palette.text[0], [5, 117, 154, 255]);
        let mut paint = Paint::default();
        for i in 0..MAX_SAMPLES {
            let tone = palette.tone("tok-fn", Some([i as u8, (i >> 8) as u8, 1, 255]));
            paint.add(
                tone,
                Stroke {
                    y: i as u16 * 2,
                    start: 7,
                    end: 12,
                },
            );
        }
        assert_eq!(palette.text.len(), colors::MAX_COLORS);
        assert_eq!(palette.tone("tok-fn", Some([4, 5, 6, 7])), 6);
        let layers = paint.layers(&palette.text, false);
        assert!(layers.len() <= colors::MAX_COLORS + MAX_SAMPLES / (MAX_GRAPHIC_COMMANDS / 2));
        for layer in layers {
            layer.drawing().validate().unwrap();
        }
        palette.reset_semantic();
        let i = palette.tone("tok-fn", Some([4, 5, 6, 7]));
        assert_eq!(palette.text[i], [4, 5, 6, 7]);
    }

    #[test]
    fn reprojects_unchanged_wrapped_text_after_an_upstream_delimiter_edit() {
        let app = glory::App::memory();
        let map = Minimap::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), "/*\nfn covered() { 123 }\n*/\n".into());
        let doc = &mut tabs.docs[0];
        let mut ed = Editor::default();
        ed.set_wrap(doc, Some(8));
        for phase in 0..3 {
            if phase == 1 {
                ed.replace_and_select(doc, 0..2, "//".into(), 0..0);
            }
            if phase == 2 {
                ed.undo(doc);
            }
            ed.resync(doc);
            map.render(doc, &ed, 600., 2, &[], &[]);
            map.cache.with_untracked(|cache| {
                let rows: Vec<_> = cache.samples.iter().filter(|s| s.line == 2).collect();
                assert!(rows.len() > 1);
                let tones: Vec<_> = rows
                    .iter()
                    .flat_map(|s| s.runs.iter().map(|r| r.0))
                    .collect();
                assert!(!tones.is_empty());
                assert_eq!(tones.iter().all(|&n| n == 2), phase != 1);
                assert_eq!(tones.contains(&1), phase == 1);
                assert_eq!(tones.contains(&4), phase == 1);
            });
        }
    }

    #[test]
    fn native_paths_are_bounded_and_scroll_reuses_the_cached_projection() {
        let app = glory::App::memory();
        let minimap = Minimap::new(app.scope());
        app.mount(minimap.widget()).unwrap();
        let mut tabs = Tabs::default();
        tabs.open(
            "sample.rs".into(),
            "fn main() { let value = 123; }\n".repeat(10_000),
        );
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.resync(doc);
        minimap.render(doc, &ed, 1600., 60, &[], &[]);
        app.flush().unwrap();
        let layers = minimap.code.get_untracked();
        assert!(!layers.is_empty());
        for layer in &layers {
            layer.drawing().validate().unwrap();
        }
        minimap
            .cache
            .with_untracked(|cache| assert_eq!(cache.samples.len(), MAX_SAMPLES));
        let previous = minimap.frame.get_untracked();
        ed.top = 400;
        minimap.render(doc, &ed, 1600., 60, &[], &[]);
        app.flush().unwrap();
        assert_eq!(minimap.code.get_untracked(), layers);
        assert!(minimap.frame.get_untracked() != previous);
        assert_eq!(minimap.target(1600.), Some(doc.line_count() - 60));
        minimap.clear();
        app.flush().unwrap();
        assert!(minimap.code.get_untracked().is_empty());
        assert_eq!(minimap.target(1600.), None);
    }

    #[test]
    fn lens_spaces_do_not_repeat_declarations_or_git_marks() {
        let app = glory::App::memory();
        let minimap = Minimap::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("file.rs".into(), "fn a() {}\nfn beta() {}".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.set_lens_lines(doc, Some(std::sync::Arc::new(vec![1])));
        let span = ChangeSpan {
            start: 2,
            end: 2,
            style: "added",
        };
        minimap.render(doc, &ed, 240., 2, &[span], &[]);
        let map = minimap.map.get_untracked().unwrap();
        assert_eq!(map.rows, 3);
        minimap.cache.with_untracked(|cache| {
            assert!(cache.samples[1].blank && cache.samples[1].runs.is_empty());
            assert_eq!(cache.samples[2].line, 2);
            assert!(cache.samples[2].runs.contains(&(6, 8, 12)));
        });
        let markers = minimap.markers.get_untracked();
        assert_eq!(markers[0].runs.len(), 1);
        assert_eq!(markers[0].runs[0].y, map.y(2));
        ed.set_lens_lines(doc, Some(std::sync::Arc::new(vec![0])));
        minimap.render(doc, &ed, 240., 2, &[], &[]);
        minimap.cache.with_untracked(|cache| {
            assert!(cache.samples[0].blank && cache.samples[0].runs.is_empty());
            assert_eq!(cache.samples[1].line, 1);
            assert!(cache.samples[1].runs.contains(&(6, 8, 9)));
        });
    }

    #[test]
    fn zones_are_blank_and_moving_a_zone_updates_the_cached_marker_lanes() {
        use devet_editor::kernel::ViewZone;
        let app = glory::App::memory();
        let map = Minimap::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), "alpha\nbeta\ngamma".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        let change = ChangeSpan {
            start: 2,
            end: 2,
            style: "added",
        };
        for (line, blank, source) in [(0, 1..4, 4), (1, 2..5, 1)] {
            ed.set_view_zones(
                doc,
                &[ViewZone {
                    id: 7,
                    line,
                    before: false,
                    rows: 3,
                }],
            );
            map.render(doc, &ed, 240., 2, std::slice::from_ref(&change), &[]);
            let projection = map.map.get_untracked().unwrap();
            assert_eq!(projection.rows, 6);
            map.cache.with_untracked(|cache| {
                for i in blank {
                    assert!(cache.samples[i].blank && cache.samples[i].runs.is_empty());
                }
                assert_eq!(cache.samples[source].line, 2);
                assert!(!cache.samples[source].runs.is_empty());
            });
            let marks = map.markers.get_untracked();
            assert_eq!(marks[0].runs.len(), 1);
            assert_eq!(marks[0].runs[0].y, projection.y(source));
        }
        ed.set_view_zones(
            doc,
            &[ViewZone {
                id: 7,
                line: 0,
                before: false,
                rows: 9,
            }],
        );
        map.render(
            doc,
            &ed,
            TOP * 2. + 4.,
            1,
            std::slice::from_ref(&change),
            &[],
        );
        map.cache.with_untracked(|cache| {
            assert_eq!(cache.samples.len(), 2);
            assert_eq!(cache.samples[0].line, 1);
            assert_eq!(cache.samples[1].line, 2);
            assert!(cache.samples.iter().all(|s| !s.blank && !s.runs.is_empty()));
        });
    }

    #[test]
    fn folded_lines_keep_both_lanes_and_wrap_updates_projection() {
        let app = glory::App::memory();
        let minimap = Minimap::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open(
            "sample.rs".into(),
            "fn work() {\n  first\n  second\n}\nvery long tail line".into(),
        );
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.resync(doc);
        minimap.render(doc, &ed, 400., 2, &[], &[]);
        assert!(ed.fold_at(doc, 0, "fold"));
        let change = ChangeSpan {
            start: 2,
            end: 2,
            style: "added",
        };
        let issue = Diagnostic {
            line: 3,
            column: 1,
            end_line: 3,
            end_column: 4,
            severity: 1,
            message: "test".into(),
            source: "test".into(),
        };
        minimap.render(doc, &ed, 400., 2, &[change], &[issue]);
        let map = minimap.map.get_untracked().unwrap();
        assert!(map.rows < doc.line_count());
        let marks = minimap.markers.get_untracked();
        assert_eq!(marks.len(), 2);
        assert!(marks.iter().all(|layer| layer.runs[0].y == map.y(0)));
        ed.set_wrap(doc, Some(8));
        minimap.render(doc, &ed, 400., 2, &[], &[]);
        assert!(minimap.map.get_untracked().unwrap().rows > map.rows);
        assert!(minimap.markers.get_untracked().is_empty());
    }

    #[test]
    fn tab_width_updates_minimap_stroke_columns() {
        use devet_editor::kernel::IndentOptions;

        let app = glory::App::memory();
        let minimap = Minimap::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("main.go".into(), "\tfmt.Println()\n".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.resync(doc);

        minimap.render(doc, &ed, 240., 2, &[], &[]);
        let start_4 = minimap.code.get_untracked()[0].runs[0].start;
        assert_eq!(start_4, 5 + 4);

        ed.set_indent_options(IndentOptions::new(8, false));
        minimap.render(doc, &ed, 240., 2, &[], &[]);
        let start_8 = minimap.code.get_untracked()[0].runs[0].start;
        assert_eq!(start_8, 5 + 8);
    }
}
