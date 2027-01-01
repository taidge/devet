//! Pointer-driven hover, independent from keyboard navigation and the palette.
use super::*;
use serde_json::Value;
use std::time::Duration;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) const DELAY: Duration = Duration::from_millis(350);

#[derive(Default)]
pub(super) struct State {
    // One quiet-period timer per window. No thread is created per pointer event.
    timer: Option<mpsc::Sender<u64>>,
    serial: u64,
    anchor: Option<Anchor>,
    alt: bool,
    debugging: bool,
    problem: Option<crate::language::Diagnostic>,
}

#[derive(Clone, Copy, Debug)]
struct Anchor {
    definition: bool,
    inline: Option<(usize, u64)>,
    pause: Option<(u64, crate::dap::PausedAt)>,
    inlay: bool,
    part: Option<(u64, usize)>,
    peer: bool,
    doc: u64,
    revision: u64,
    byte: usize,
    line: usize,
    start: usize,
    point: (f64, f64),
    origin: (usize, usize),
    layout: (usize, u64),
}

pub(super) fn timer(bus: Bus, message: fn(u64) -> Message, delay: Duration) -> mpsc::Sender<u64> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        while let Ok(mut token) = rx.recv() {
            loop {
                match rx.recv_timeout(delay) {
                    Ok(next) => token = next,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        bus.post(message(token));
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    });
    tx
}

// Never render the server's Markdown as markup. Preserve code indentation,
// bound the work, and wrap text at display cells rather than bytes.
#[derive(Default)]
pub(super) struct Content {
    pub(super) lines: Vec<(usize, &'static str, String)>,
    longest: usize,
}

impl Content {
    pub(super) fn diagnostic(
        &mut self,
        diagnostic: Option<&crate::language::Diagnostic>,
        columns: usize,
    ) -> String {
        let mut title = String::new();
        if let Some(d) = diagnostic {
            let (label, kind) = match d.severity {
                1 => ("Error", "hover-error"),
                2 => ("Warning", "hover-warn"),
                _ => ("Info", "hover-doc"),
            };
            title.push_str(label);
            if !d.source.is_empty() {
                title.push_str("  ·  ");
                title.extend(d.source.chars().filter(|c| !c.is_control()).take(32));
            }
            self.append(&d.message, columns, kind);
        }
        title
    }
    pub(super) fn signature_rows(&mut self, rows: &[viewport::SignatureLine]) {
        for row in rows {
            let label = format!("{}{}{}", row.before, row.active, row.after);
            let width = label.width();
            self.push("hover-code", label, width, true);
        }
    }
    fn push(&mut self, kind: &'static str, line: String, width: usize, literal: bool) {
        if self.lines.len() < 100 && (literal || !line.trim().is_empty()) {
            self.longest = self.longest.max(width);
            self.lines.push((self.lines.len(), kind, line));
        }
    }

    pub(super) fn append(&mut self, text: &str, columns: usize, default: &'static str) {
        self.wrap(text, columns, default, false);
    }

    // Source excerpts are literal, even lines that look like Markdown
    // separators or code fences. Keep empty lines at their source positions.
    fn wrap(&mut self, text: &str, columns: usize, default: &'static str, literal: bool) {
        let mut code = false;
        let text = &text[..text.floor_char_boundary(16384)];
        for raw in text.split('\n').take(256) {
            if self.lines.len() >= 100 {
                break;
            }
            if !literal && raw.trim_start().starts_with("```") {
                code = !code;
                continue;
            }
            if !literal && raw.trim() == "---" {
                continue;
            }
            let kind = if code { "hover-code" } else { default };
            let (mut line, mut width) = (String::new(), 0);
            for g in raw.graphemes(true) {
                if self.lines.len() >= 100 {
                    return;
                }
                let g = if g == "\t" { "    " } else { g };
                if g.len() > 128 || g.chars().any(char::is_control) {
                    continue;
                }
                let cells = g.width();
                if width + cells > columns || line.len() >= 512 {
                    self.push(kind, std::mem::take(&mut line), width, literal);
                    width = 0;
                }
                width += cells;
                line.push_str(g);
            }
            self.push(kind, line, width, literal);
        }
    }

    pub(super) fn docs(&mut self, value: &Value, cols: usize) {
        let raw = &value["contents"];
        let entries = raw
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(raw));
        for item in entries.iter().take(32) {
            if let Some(s) = item.as_str().or_else(|| item["value"].as_str()) {
                self.append(
                    s,
                    cols,
                    if item["language"].is_string() {
                        "hover-code"
                    } else {
                        "hover-doc"
                    },
                );
            }
        }
    }
}

fn card_bounds(area: Rect, point: (f64, f64), text: &Content) -> Option<Rect> {
    let row_top =
        viewport::TOP + ((point.1 - viewport::TOP) / viewport::LINE).floor() * viewport::LINE;
    bounded_card(area.width, 0., area.height, point.0, row_top, text)
}

pub(super) fn bounded_card(
    width: f64,
    top: f64,
    end: f64,
    x: f64,
    row_top: f64,
    text: &Content,
) -> Option<Rect> {
    let bottom = row_top + viewport::LINE;
    let above = row_top - top - 3.;
    let below = end - bottom - 3.;
    let wanted = 41. + 20. * (text.lines.len().min(12) as f64);
    let available = width;
    let width = (32. + text.longest as f64 * 7.8)
        .clamp(260., 540.)
        .min(width - 10.);
    let upper = above >= wanted || above > below;
    let height = wanted.min(if upper { above } else { below });
    if width < 120. || height < 61. || text.lines.is_empty() {
        return None;
    }
    Some(Rect {
        x: (x - 18.).clamp(5., (available - width - 5.).max(5.)),
        y: if upper { row_top - height } else { bottom },
        width,
        height,
    })
}

impl App {
    fn hover_pane(&self, peer: bool) -> (Rect, viewport::Viewport) {
        if peer {
            (self.panes.bounds, self.ui.peer)
        } else {
            (self.bounds, self.ui.viewport)
        }
    }
    fn hover_enabled(&self) -> bool {
        self.focus == Focus::Code
            && !self.diff_open()
            && self.ui.palette.with_untracked(String::is_empty)
            && !self.suggesting()
            && !self.signature_active()
    }
    pub(super) fn over_hover(&self, point: (f64, f64)) -> bool {
        let Some(a) = self.hover.anchor else {
            return false;
        };
        let (r, view) = self.hover_pane(a.peer);
        let relative = (point.0 - r.x, point.1 - r.y);
        view.hover.contains(relative) || view.values.contains(relative)
    }
    pub(super) fn dismiss_hover(&mut self) -> bool {
        if self.hover.anchor.take().is_none() {
            return false;
        }
        self.hover.problem = None;
        self.cancel_pointer_hover();
        if std::mem::take(&mut self.hover.debugging) {
            self.cancel_debug_hover(self.hover.serial);
        }
        let visible = self.ui.viewport.hover.visible()
            || self.ui.peer.hover.visible()
            || self.ui.viewport.values.visible()
            || self.ui.peer.values.visible();
        self.ui.viewport.values.clear();
        self.ui.peer.values.clear();
        self.ui.viewport.hover.clear();
        self.ui.peer.hover.clear();
        visible
    }
    pub(super) fn clear_definition_hover(&mut self) -> bool {
        self.hover.anchor.is_some_and(|a| a.definition) && self.dismiss_hover()
    }

    pub(super) fn show_definition_hover(
        &mut self,
        peer: bool,
        point: (f64, f64),
        byte: usize,
        title: String,
        body: &str,
        code: bool,
    ) -> bool {
        let (r, view) = self.hover_pane(peer);
        if !self.hover_enabled()
            || !(0.0..r.width).contains(&point.0)
            || !(viewport::TOP..r.height).contains(&point.1)
            || view.map_at(r.width, point.0)
            || view.pinned(point.1).is_some()
            || view.is_lens(point.1)
            || view.in_zone(point.1)
            || body.is_empty()
        {
            return false;
        }
        // A keyboard request can be anchored after the last glyph. Do
        // not require a non-whitespace pointer hit at the caret.
        let Some((doc, ed)) = (if peer {
            self.peer_editor()
        } else {
            self.active().map(|(d, e)| (&*d, e))
        }) else {
            return false;
        };
        if !doc.text.is_char_boundary(byte) || !ed.folds().current(doc) {
            return false;
        }
        let line = ed.folds().line_of(byte);
        let Some(start) = ed.folds().start(line) else {
            return false;
        };
        if ed
            .screen_row(doc, viewport::row_under(ed, point.1))
            .is_none_or(|row| row.line != line)
        {
            return false;
        }
        let mut anchor = Anchor {
            definition: true,
            inline: None,
            pause: None,
            inlay: false,
            part: None,
            peer,
            doc: doc.id,
            revision: doc.revision,
            byte,
            line,
            start,
            point,
            origin: (ed.top, ed.left),
            layout: ed.layout_key(),
        };
        anchor.pause = self.debug_context(anchor.doc);
        let mut content = Content::default();
        let width = ((r.width - 44.) / 7.8).floor().clamp(10., 64.) as usize;
        content.wrap(
            body,
            width,
            if code { "hover-code" } else { "hover-doc" },
            true,
        );
        let Some(rect) = card_bounds(r, point, &content) else {
            return false;
        };
        let title: String = title
            .chars()
            .filter(|c| !c.is_control())
            .take(256)
            .collect();
        if title.trim().is_empty() {
            return false;
        }
        self.dismiss_hover();
        self.hover.serial = self.hover.serial.wrapping_add(1);
        self.hover.anchor = Some(anchor);
        view.hover.show(rect, title, content.lines);
        true
    }

    pub(super) fn validate_hover(&mut self) {
        let Some(a) = self.hover.anchor else {
            return;
        };
        let valid = self.hover_enabled()
            && a.pause == self.debug_context(a.doc)
            && a.inline
                .is_none_or(|n| self.hover_pane(a.peer).1.inline_at(a.point) == Some(n))
            && self.hover_pane(a.peer).1.pinned(a.point.1).is_none()
            && (if a.peer {
                self.peer_editor().is_some_and(|(d, e)| a.matches(d, e))
            } else {
                self.active().is_some_and(|(d, e)| a.matches(d, e))
            });
        if !valid {
            self.dismiss_hover();
        }
    }

    pub(super) fn hover_move(&mut self, peer: bool, point: (f64, f64)) {
        if !self.hover_enabled() || self.over_preview(point) {
            self.dismiss_hover();
            return;
        }
        if self.over_hover(point) {
            return;
        }
        let (r, view) = self.hover_pane(peer);
        let pos = (point.0 - r.x, point.1 - r.y);
        let inline = view.inline_at(pos);
        let target = if pos.0 < 0.
            || pos.0 >= r.width
            || pos.1 < 0.
            || pos.1 >= r.height
            || view.map_at(r.width, pos.0)
            || view.pinned(pos.1).is_some()
        {
            None
        } else if peer {
            self.peer_editor()
                .and_then(|(d, e)| Anchor::at(peer, pos, d, e, inline))
        } else {
            self.active()
                .and_then(|(d, e)| Anchor::at(peer, pos, d, e, inline))
        };
        if let (Some(old), Some(new)) = (self.hover.anchor, target)
            && old.peer == new.peer
            && old.doc == new.doc
            && old.revision == new.revision
            && old.layout == new.layout
            && old.origin == new.origin
            && old.byte == new.byte
            && old.inline == new.inline
            && old.inlay == new.inlay
            && old.part == new.part
        {
            return;
        }
        self.dismiss_hover();
        let Some(mut anchor) = target else {
            return;
        };
        anchor.pause = self.debug_context(anchor.doc);
        self.hover.serial = self.hover.serial.wrapping_add(1);
        self.hover.anchor = Some(anchor);
        let timer = self
            .hover
            .timer
            .get_or_insert_with(|| timer(self.bus.clone(), Message::HoverDue, DELAY));
        let _ = timer.send(self.hover.serial);
    }

    pub(super) fn hover_due(&mut self, token: u64) {
        if token != self.hover.serial || self.hover.anchor.is_some_and(|a| a.definition) {
            return;
        }
        self.validate_hover();
        let Some(a) = self.hover.anchor else {
            return;
        };
        if !a.inlay
            && !self.hover.alt
            && a.pause.is_some()
            && self.request_debug_hover(token, a.doc, a.byte, a.inline)
        {
            self.hover.debugging = true;
            return;
        }
        self.language_hover(token, a);
    }

    fn language_hover(&mut self, token: u64, a: Anchor) {
        if let Some((n, _)) = a.inline {
            let (r, view) = self.hover_pane(a.peer);
            let mut content = Content::default();
            let width = ((r.width - 44.) / 7.8).floor().clamp(10., 64.) as usize;
            for v in self.inline_details(a.doc, n) {
                content.append(&format!("{} = {}", v.name, v.value), width, "hover-code");
            }
            if let Some(rect) = card_bounds(r, a.point, &content) {
                view.hover.show(rect, "Paused frame".into(), content.lines);
            }
            return;
        }
        self.pointer_hover_result(token, Value::Null);
        if let Some(key) = a.part {
            self.request_hint_hover(a.doc, key, token);
        } else if !a.inlay && self.hover_link(a.doc, a.byte).is_none() {
            self.request_pointer_hover(a.doc, a.byte, token);
        }
    }

    pub(super) fn hover_alt(&mut self, pressed: bool) {
        if std::mem::replace(&mut self.hover.alt, pressed) == pressed {
            return;
        }
        if let Some(a) = self.hover.anchor
            && !a.definition
            && a.pause.is_some()
            && !a.inlay
        {
            self.dismiss_hover();
            self.hover.serial = self.hover.serial.wrapping_add(1);
            self.hover.anchor = Some(a);
            self.hover_due(self.hover.serial);
        }
    }

    pub(super) fn preview_search_source(
        &mut self,
        title: String,
        rows: &str,
    ) -> Result<(), String> {
        self.dismiss_hover();
        self.render(true);
        let (x, y) = self
            .ui
            .viewport
            .caret()
            .ok_or("Result is outside the visible area")?;
        let (doc, ed) = self.active().ok_or("Open a search editor")?;
        let mut a =
            Anchor::at(false, (x + 1., y + 3.), doc, ed, None).ok_or("No source at cursor")?;
        a.pause = self.debug_context(a.doc);
        let mut content = Content::default();
        let width = ((self.bounds.width - 44.) / 7.8).floor().clamp(10., 64.) as usize;
        content.append(rows, width, "hover-code");
        let rect = card_bounds(self.bounds, a.point, &content)
            .ok_or("Pane too small for source preview")?;
        self.hover.serial = self.hover.serial.wrapping_add(1);
        self.hover.anchor = Some(a);
        self.ui.viewport.hover.show(rect, title, content.lines);
        Ok(())
    }

    pub(super) fn show_value_at_cursor(&mut self) -> Result<(), String> {
        if !self.hover_enabled() {
            return Err("Focus a source editor first".into());
        }
        self.clear_definition_hover();
        self.render(true);
        let (x, y) = self.ui.viewport.caret().ok_or("Cursor is not visible")?;
        let (doc, ed) = self.active().ok_or("Open a source file first")?;
        let mut a = Anchor::at(false, (x + 1., y + 3.), doc, ed, None)
            .ok_or("Place the cursor on a variable")?;
        a.pause = self.debug_context(a.doc);
        if a.pause.is_none() {
            return Err("Open the source of the paused frame".into());
        }
        self.hover.serial = self.hover.serial.wrapping_add(1);
        if !self.request_debug_hover(self.hover.serial, a.doc, a.byte, None) {
            return Err("No debug value available here".into());
        }
        self.hover.anchor = Some(a);
        self.hover.debugging = true;
        Ok(())
    }

    pub(super) fn debug_hover_active(&self, token: u64) -> bool {
        self.hover.debugging && self.hover.serial == token && self.hover.anchor.is_some()
    }

    pub(super) fn refresh_debug_hover(&mut self) {
        self.validate_hover();
        let token = self.hover.serial;
        if !self.debug_hover_active(token) {
            return;
        }
        let Some(a) = self.hover.anchor else {
            return;
        };
        let (r, view) = self.hover_pane(a.peer);
        let Some(data) = self.hover_data(token) else {
            if view.values.visible() {
                self.dismiss_hover();
            }
            return;
        };
        if data.rows.is_empty() && !data.pending {
            view.values.clear();
            self.cancel_debug_hover(token);
            self.hover.debugging = false;
            self.language_hover(token, a);
            return;
        }
        let footers = data
            .rows
            .iter()
            .filter(|v| !v.tree.lazy && (v.tree.more || v.tree.loading || !v.tree.error.is_empty()))
            .count();
        let rows = (data.rows.len() + footers).clamp(1, 8);
        let top =
            viewport::TOP + ((a.point.1 - viewport::TOP) / viewport::LINE).floor() * viewport::LINE;
        let bottom = top + viewport::LINE;
        let wanted = 40. + 24. * rows as f64;
        let width = 424_f64.min(r.width - 10.);
        let above = top - 3.;
        let below = r.height - bottom - 3.;
        let upper = above >= wanted || above > below;
        let height = wanted.min(if upper { above } else { below });
        if width < 166. || height < 64. {
            self.dismiss_hover();
            return;
        }
        view.values.show(
            Rect {
                x: (a.point.0 - 24.).clamp(5., (r.width - width - 5.).max(5.)),
                y: if upper { top - height } else { bottom },
                width,
                height,
            },
            data.clone(),
        );
    }

    pub(super) fn retarget_hint_hover(&mut self, token: u64, old: (u64, usize), new: (u64, usize)) {
        if token == self.hover.serial
            && let Some(a) = &mut self.hover.anchor
            && a.part == Some(old)
        {
            a.part = Some(new);
        }
    }

    pub(super) fn preview_hover_problem(&mut self, token: &str) -> Result<(), String> {
        const GONE: &str = "The hovered problem changed. Hover it again.";
        self.validate_hover();
        let a = self.hover.anchor.ok_or(GONE)?;
        let view = self.hover_pane(a.peer).1;
        if token.parse::<u64>().ok() != Some(self.hover.serial)
            || view.hover.problem.get_untracked() != Some(self.hover.serial)
        {
            return Err(GONE.into());
        }
        let diagnostic = self.hover.problem.clone().ok_or(GONE)?;
        let doc = self
            .tabs
            .docs
            .iter()
            .find(|d| d.id == a.doc && d.revision == a.revision)
            .ok_or(GONE)?;
        let at = crate::language::Location {
            path: doc.path.clone().ok_or(GONE)?,
            line: a.line + 1,
            column: doc.text[a.start..a.byte].encode_utf16().count() + 1,
        };
        self.dismiss_hover();
        if a.peer {
            self.focus_pane(!self.panes.right);
        }
        self.preview_diagnostic(at, &diagnostic)
    }

    pub(super) fn pointer_hover_result(&mut self, token: u64, value: Value) {
        if token != self.hover.serial
            || self.hover.debugging
            || self.hover.anchor.is_some_and(|a| a.definition)
        {
            return;
        }
        self.validate_hover();
        let Some(a) = self.hover.anchor else {
            return;
        };
        let Some(doc) = self.tabs.docs.iter().find(|d| d.id == a.doc) else {
            return;
        };
        let (r, view) = self.hover_pane(a.peer);
        if a.inlay {
            let hint = if let Some(key) = a.part {
                self.hint_hover(a.doc, key)
            } else if a.peer {
                self.peer_editor()
                    .and_then(|(d, e)| e.inlays(d, a.byte, a.byte).first().cloned())
                    .map(|h| (h.label, h.tooltip, h.kind))
            } else {
                self.active()
                    .and_then(|(d, e)| e.inlays(d, a.byte, a.byte).first().cloned())
                    .map(|h| (h.label, h.tooltip, h.kind))
            };
            if let Some((label, tooltip, kind)) = hint {
                let mut content = Content::default();
                let width = ((r.width - 44.) / 7.8).floor().clamp(10., 64.) as usize;
                content.append(label.trim(), width, "hover-code");
                if tooltip.trim() != label.trim() {
                    content.append(&tooltip, width, "hover-doc");
                }
                if let Some(rect) = card_bounds(r, a.point, &content) {
                    let title = match kind {
                        1 => "Type hint",
                        2 => "Parameter hint",
                        _ => "Inlay hint",
                    };
                    view.hover.show(rect, title.into(), content.lines);
                }
            }
            return;
        }
        let col = doc.text[a.start..a.byte].encode_utf16().count() + 1;
        let mut content = Content::default();
        let columns = ((r.width - 44.) / 7.8).floor().clamp(10., 64.) as usize;
        let diagnostic = view.diagnostic_at(a.line + 1, col);
        let mut title = content.diagnostic(diagnostic.as_ref(), columns);
        if let Some(link) = self.hover_link(a.doc, a.byte) {
            if !title.is_empty() {
                title.push_str("   ·   ");
            }
            title.push_str("Ctrl+click to open link");
            if let Some(tooltip) = &link.tooltip {
                content.append(tooltip, columns, "hover-doc");
            }
            content.append(
                link.target
                    .as_deref()
                    .unwrap_or("Resolve destination on open"),
                columns,
                "hover-code",
            );
        }
        let before = content.lines.len();
        content.docs(&value, columns);
        if content.lines.len() > before {
            if !title.is_empty() {
                title.push_str("   ·   ");
            }
            title.push_str(&doc.language);
        }
        if let Some(rect) = card_bounds(r, a.point, &content) {
            title.push_str(&format!("    {}:{}", a.line + 1, col));
            set(view.hover.problem, diagnostic.as_ref().map(|_| token));
            self.hover.problem = diagnostic;
            view.hover.show(rect, title, content.lines);
        } else {
            view.hover.clear();
        }
    }
}

impl Anchor {
    fn at(
        peer: bool,
        point: (f64, f64),
        doc: &Document,
        ed: &Editor,
        inline: Option<(usize, u64)>,
    ) -> Option<Self> {
        let (byte, line, start, inlay) = if let Some((n, _)) = inline {
            let start = ed.folds().start(n - 1)?;
            (start, n - 1, start, false)
        } else {
            viewport::glyph_at(doc, ed, point.0, point.1)?
        };
        Some(Self {
            definition: false,
            pause: None,
            inline,
            inlay,
            part: if inlay {
                viewport::inlay_at(doc, ed, point.0, point.1)
            } else {
                None
            },
            peer,
            doc: doc.id,
            revision: doc.revision,
            byte,
            line,
            start,
            point,
            origin: (ed.top, ed.left),
            layout: ed.layout_key(),
        })
    }
    fn matches(&self, doc: &Document, ed: &Editor) -> bool {
        self.doc == doc.id
            && self.revision == doc.revision
            && self.origin == (ed.top, ed.left)
            && self.layout == ed.layout_key()
            && self.part.is_none_or(|key| {
                ed.inlays(doc, self.byte, self.byte)
                    .iter()
                    .any(|h| h.pieces.iter().any(|p| (p.id, p.part) == key))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::Diagnostic;
    use serde_json::json;

    #[test]
    fn literal_preview_keeps_fences_blank_rows_and_indentation_without_markup() {
        let mut content = Content::default();
        content.wrap(
            "```rust\r\n\tlet x = `fn`;\n\n---\n```\n[go](command:run)\0",
            40,
            "hover-code",
            true,
        );
        assert_eq!(
            content
                .lines
                .iter()
                .map(|(_, _, s)| s.as_str())
                .collect::<Vec<_>>(),
            [
                "```rust",
                "    let x = `fn`;",
                "",
                "---",
                "```",
                "[go](command:run)"
            ]
        );
        assert!(
            content
                .lines
                .iter()
                .all(|(_, kind, _)| *kind == "hover-code")
        );
        let mut plain = Content::default();
        plain.wrap("界e\u{301}界\n---", 3, "hover-doc", true);
        assert_eq!(plain.lines[0].2, "界e\u{301}");
        assert_eq!(plain.lines[1].2, "界");
        assert_eq!(plain.lines[2].2, "---");
        plain.wrap(&"\n".repeat(1000), 3, "hover-doc", true);
        assert_eq!(plain.lines.len(), 100);
    }

    #[test]
    fn definition_at_word_end_owns_only_its_preview_and_rejects_late_documentation() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        app.bounds = Rect {
            x: 42.,
            y: 60.,
            width: 640.,
            height: 380.,
        };
        let word = "界demo";
        app.tabs
            .open(dir.path().join("source.txt"), word.to_owned());
        app.show(Some((1, 6)));
        app.cmd("split").unwrap();
        let r = app.panes.bounds;
        let view = app.ui.peer;
        let point = (viewport::x(6), viewport::TOP);
        let mouse = (r.x + viewport::x(2) + 1., r.y + viewport::TOP + 2.);
        app.hover_move(true, mouse);
        let old = app.hover.serial;
        assert!(app.show_definition_hover(
            true,
            point,
            word.len(),
            "main.rs".into(),
            "fn demo() {\n\n}",
            true,
        ));
        assert!(view.hover.visible() && !app.ui.viewport.hover.visible());
        let token = app.hover.serial;
        assert_ne!(token, old);
        app.hover_due(old);
        app.pointer_hover_result(old, Value::Null);
        app.pointer_hover_result(token, Value::Null);
        assert!(view.hover.visible());
        assert!(app.clear_definition_hover());
        assert!(!view.hover.visible() && !app.clear_definition_hover());

        app.hover_move(true, mouse);
        app.pointer_hover_result(app.hover.serial, json!({"contents":"ordinary docs"}));
        assert!(view.hover.visible());
        assert!(!app.clear_definition_hover());
        assert!(view.hover.visible());
        for (pos, byte) in [(point, 1), (point, 99), ((f64::NAN, point.1), 0)] {
            assert!(!app.show_definition_hover(true, pos, byte, "bad".into(), "bad", false));
            assert!(view.hover.visible());
        }
        assert!(app.show_definition_hover(
            false,
            point,
            word.len(),
            "Locations".into(),
            "Two definitions",
            false,
        ));
        assert!(app.ui.viewport.hover.visible() && !view.hover.visible());
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "!");
        app.validate_hover();
        assert!(!app.ui.viewport.hover.visible());
    }

    #[test]
    fn native_definition_text_and_underline_use_the_active_link_color() {
        use devet_config::theme::Theme;
        use glory::prelude::*;
        let win = WindowApp::new();
        win.renderer().set_viewport(480, 180, 1.).unwrap();
        let settings = json!({"workbench.colorCustomizations":{
            "editorLink.activeForeground":"#ff4d21",
            "editor.foreground":"#aabbee",
            "editor.background":"#14181c"
        }});
        let theme = Arc::new(Theme::read(settings.as_object().unwrap()));
        let _sheet = workbench_theme::Sheet::new(&win, &theme);
        let v = viewport::Viewport::new(win.app().scope());
        v.set_theme(&theme, "plaintext".into());
        win.mount(
            view()
                .class("workbench")
                .fill(v.widget(Bus::for_ui_tests())),
        )
        .unwrap();
        let mut tabs = Tabs::default();
        tabs.open("link.txt".into(), "  MMMM  ".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        let paint = |ed: &mut Editor| {
            v.render(doc, ed, 480., 180., false, false, false);
            win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            let mut raster = glory::apace::Raster::new();
            raster.draw(win.renderer()).unwrap();
            raster.pixels().to_vec()
        };
        let before = paint(&mut ed);
        v.definition_link(Some(viewport::SymbolMark {
            doc: doc.id,
            revision: doc.revision,
            bytes: 2..6,
        }));
        let painted = paint(&mut ed);
        let tint = [255, 77, 33, 255];
        assert_eq!(v.test_ink("MMMM").unwrap().fg, Some(tint));
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let at = (y * 480 + x) * 4;
            painted[at..at + 4].try_into().unwrap()
        };
        let x = viewport::x(3) as usize;
        let top = viewport::TOP as usize;
        assert_eq!(pixel(x, top + 20), tint);
        assert_ne!(pixel(x, top + 21), tint);
        assert_ne!(pixel(viewport::x(1) as usize, top + 20), tint);
        assert!((top + 2..top + 19).any(|y| {
            (x..x + 15).any(|col| {
                let [r, g, b, _] = pixel(col, y);
                r > 190 && g < 115 && b < 90
            })
        }));
        v.definition_link(None);
        assert!(paint(&mut ed) == before);
        assert!(!doc.dirty());
    }

    #[test]
    fn bounded_content_preserves_unicode_and_is_not_interactive_markup() {
        let mut content = Content::default();
        content.docs(
            &json!({"contents":[
                {"language":"rust","value":"fn demo()"},
                {"kind":"markdown","value":"\u{0000}猫e\u{301}猫\n[link](command:test)"}
            ]}),
            4,
        );
        assert_eq!(content.lines[0].1, "hover-code");
        assert!(content.lines.iter().any(|l| l.2 == "猫e\u{301}"));
        assert!(
            content
                .lines
                .iter()
                .all(|l| l.2.width() <= 4 && !l.2.contains('\0'))
        );
        content.append(&"x\n".repeat(1000), 4, "hover-doc");
        assert_eq!(content.lines.len(), 100);
        for point in [(11., 15.), (188., 150.)] {
            let r = card_bounds(
                Rect {
                    x: 0.,
                    y: 0.,
                    width: 190.,
                    height: 170.,
                },
                point,
                &content,
            )
            .unwrap();
            assert!(r.x >= 0. && r.y >= 0. && r.x + r.width <= 190. && r.y + r.height <= 170.);
            assert!(point.1 < r.y || point.1 >= r.y + r.height);
        }
    }

    #[test]
    fn task_hover_opens_bound_preview_only_while_diagnostic_exists() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let path = root.join("script.txt");
        std::fs::write(&path, "todo next").unwrap();
        let mut app = create(&win, &root);
        app.bounds = Rect {
            x: 10.,
            y: 20.,
            width: 650.,
            height: 390.,
        };
        app.open(path.clone(), None).unwrap();
        app.jobs.problems.push(devet_tasks::matcher::Problem {
            path,
            line: 1,
            column: 2,
            message: "expected another word".into(),
            severity: 2,
        });
        app.refresh_problems();
        app.render(false);
        let pt = (
            app.bounds.x + viewport::x(1) + 1.,
            app.bounds.y + viewport::TOP + 5.,
        );
        app.hover_move(false, pt);
        app.hover_due(app.hover.serial);
        let token = app.ui.viewport.hover.problem.get_untracked().unwrap();
        let cmd = format!("problemHover:{token}");
        app.act(Action::Cmd(cmd.clone())).unwrap();
        let marker = app.ui.marker[0].data.get_untracked().unwrap();
        assert_eq!(marker.message, "expected another word");
        assert!(!app.ui.viewport.hover.visible());
        assert!(app.act(Action::Cmd(cmd)).is_err());
        app.close_marker();
        app.hover_move(false, pt);
        app.hover_due(app.hover.serial);
        let token = app.ui.viewport.hover.problem.get_untracked().unwrap();
        app.jobs.problems.clear();
        app.refresh_problems();
        assert!(
            app.act(Action::Cmd(format!("problemHover:{token}")))
                .is_err()
        );
        assert!(app.ui.marker[0].data.get_untracked().is_none());
    }

    #[test]
    fn link_hover_does_not_start_a_semantic_request_or_follow_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        app.tabs.open(
            dir.path().join("readme.md"),
            "https://example.invalid\n".into(),
        );
        app.show(None);
        let pt = (
            app.bounds.x + viewport::x(3),
            app.bounds.y + viewport::TOP + 5.,
        );
        app.hover_move(false, pt);
        let token = app.hover.serial;
        app.hover_due(token);
        assert!(app.ui.viewport.hover.visible());
        assert!(app.review.is_none());
        assert_eq!(app.active().unwrap().1.head, 0);
        app.cmd("toggleLinks").unwrap();
        app.dismiss_hover();
        app.hover_move(false, pt);
        app.hover_due(app.hover.serial);
        assert!(!app.ui.viewport.hover.visible());
    }

    #[test]
    fn hover_stays_in_its_pane_and_rejects_late_results_after_typing_or_leaving() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1260, 720, 1.).unwrap();
        let mut app = create(&win, dir.path());
        app.tabs.open(
            dir.path().join("test.rs"),
            "fn main() {\n    foo();\n}\n".into(),
        );
        app.show(None);
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        app.cmd("split").unwrap();
        let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        for _ in 0..4 {
            settle();
            app.poll();
        }
        let r = app.panes.bounds;
        let pt = (r.x + 114., r.y + 36.);
        let view = app.ui.peer;
        view.mark(&[Diagnostic {
            line: 2,
            column: 5,
            end_line: 2,
            end_column: 8,
            severity: 1,
            message: "cannot find foo".into(),
            source: "rustc".into(),
        }]);
        app.hover_move(true, pt);
        let first = app.hover.serial;
        assert_eq!(app.hover.anchor.unwrap().byte, 16);
        assert!(!view.hover.visible());
        app.hover_due(first);
        assert!(view.hover.visible());
        assert!(!app.ui.viewport.hover.visible());
        app.pointer_hover_result(first, json!({"contents":"fn foo()"}));
        settle();
        let (tx, rx) = mpsc::channel();
        app.scope
            .request(
                Query::Bounds(view.hover.node.get_untracked().unwrap()),
                move |v| {
                    if let Ok(QueryValue::Bounds(rect)) = v {
                        tx.send(rect).unwrap();
                    }
                },
            )
            .unwrap();
        settle();
        let rect = rx.try_recv().unwrap();
        assert!(
            rect.x >= r.x && rect.x + rect.width <= r.x + r.width + 1. && rect.height >= 80.,
            "{rect:?} {r:?}"
        );
        assert!(app.over_hover((rect.x + 5., rect.y + 5.)));
        assert!(app.panes.right);
        app.hover_move(true, (r.x + 5., r.y + 36.));
        app.pointer_hover_result(first, json!({"contents":"late"}));
        assert!(!view.hover.visible());
        app.hover_move(true, pt);
        let second = app.hover.serial;
        assert_ne!(first, second);
        app.hover_due(first);
        assert!(!view.hover.visible());
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "x");
        app.edited();
        app.pointer_hover_result(second, json!({"contents":"old version"}));
        assert!(!view.hover.visible());
        assert!(app.hover.anchor.is_none());
    }
}
