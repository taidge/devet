//! Intercept only the editor commands. Apace owns window lifecycle, layout,
//! text fields, IME activation, pointer routing for controls and presentation.
use super::panel::MouseCapture;
use super::*;
use crate::kernel::{Motion, MouseSelection};
use crate::terminal::mouse::{Button, Modifiers};
use crate::terminal_metrics::Wheel;
use std::time::{Duration, Instant};
use wingy::{
    application::ApplicationHandler,
    event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::ActiveEventLoop,
    keyboard::{Key, KeyCode, ModifiersState, NamedKey as K, PhysicalKey},
    window::WindowId,
};

fn quick_terminal_shortcut(key: &Key, ctrl: bool, shift: bool, alt: bool) -> Option<QuickOp> {
    if alt {
        return None;
    }
    match key {
        Key::Named(K::Enter) if ctrl && !shift => Some(QuickOp::Background),
        Key::Named(K::F2) if !ctrl && !shift => Some(QuickOp::Rename),
        Key::Named(K::Delete) if ctrl && shift => Some(QuickOp::Kill),
        Key::Named(K::Enter) if !ctrl && !shift => Some(QuickOp::Open),
        _ => None,
    }
}

fn automatic_completion(doc: &Document, ed: &Editor, text: &str, visible: bool) -> bool {
    ed.selection_count() == 1
        && (text == "."
            || (text == ":" && doc.text[..ed.head].ends_with("::"))
            || (visible && text.chars().all(|c| c.is_alphanumeric() || c == '_')))
}

fn recent_command_shortcut(
    mode: &str,
    key: &Key,
    physical: PhysicalKey,
    mods: ModifiersState,
) -> Option<RecentOp> {
    if mode != "termRecentCommand" || mods.alt_key() || !(mods.control_key() || mods.meta_key()) {
        return None;
    }
    if physical == PhysicalKey::Code(KeyCode::KeyH)
        || matches!(key, Key::Character(ch) if ch.eq_ignore_ascii_case("h"))
    {
        return Some(if mods.shift_key() {
            RecentOp::ChooseFile
        } else {
            RecentOp::ShellFile
        });
    }
    (*key == K::Enter && !mods.shift_key()).then_some(RecentOp::Output)
}

fn watch_key(key: &Key, mods: ModifiersState) -> Option<&'static str> {
    if mods.is_empty() && matches!(key,Key::Character(s) if s.as_str()==" ") {
        return Some("enter");
    }
    let Key::Named(key) = key else {
        return None;
    };
    let ctrl = mods.control_key() || mods.meta_key();
    let alt = mods.alt_key();
    let shift = mods.shift_key();
    Some(match (*key, ctrl, alt, shift) {
        (K::F10, false, false, true) | (K::ContextMenu, false, false, false) => "menu",
        (K::ArrowUp, false, true, false) => "moveUp",
        (K::ArrowDown, false, true, false) => "moveDown",
        (K::Enter, true, false, false) => "more",
        (K::Backspace, true, false, false) if cfg!(target_os = "macos") && mods.meta_key() => {
            "remove"
        }
        (_, true, _, _) | (_, _, true, _) | (_, _, _, true) => return None,
        (K::F2, ..) => "rename",
        (K::Delete, ..) => "remove",
        (K::Insert, ..) => "add",
        (K::ArrowUp, ..) => "up",
        (K::ArrowDown, ..) => "down",
        (K::Home, ..) => "first",
        (K::End, ..) => "last",
        (K::PageUp, ..) => "pageUp",
        (K::PageDown, ..) => "pageDown",
        (K::ArrowLeft, ..) => "left",
        (K::ArrowRight, ..) => "right",
        (K::Enter, ..) => "enter",
        (K::Escape, ..) => "escape",
        _ => return None,
    })
}

fn search_editor_shortcut(
    event: &KeyEvent,
    mods: ModifiersState,
    focus: Focus,
) -> Option<&'static str> {
    let primary = mods.control_key() || mods.meta_key();
    let shift = mods.shift_key();
    let alt = mods.alt_key();
    let code = event.physical_key;
    let key = &event.logical_key;
    if matches!(
        focus,
        Focus::Search | Focus::SearchReplace | Focus::Include | Focus::Exclude
    ) {
        return (*key == K::Enter && ((primary && shift && !alt) || (!primary && !shift && alt)))
            .then_some("search.action.openInEditor");
    }
    if !matches!(
        focus,
        Focus::Code
            | Focus::EditorQuery
            | Focus::EditorContext
            | Focus::EditorInclude
            | Focus::EditorExclude
    ) {
        return None;
    }
    if !primary && !alt && *key == K::F4 {
        return Some(if shift {
            "searchEditor.previous"
        } else {
            "searchEditor.next"
        });
    }
    if primary && shift && !alt {
        return match code {
            PhysicalKey::Code(KeyCode::KeyF) => Some("searchEditor.focusQuery"),
            PhysicalKey::Code(KeyCode::KeyJ) => Some("searchEditor.details"),
            PhysicalKey::Code(KeyCode::KeyL) => Some("selectAllSearchEditorMatches"),
            PhysicalKey::Code(KeyCode::KeyR) => Some("rerunSearchEditorSearch"),
            _ if *key == K::Backspace => Some("search.searchEditor.action.deleteFileResults"),
            _ => None,
        };
    }
    if !primary && !shift && alt {
        return match code {
            PhysicalKey::Code(KeyCode::Equal | KeyCode::NumpadAdd) => {
                Some("searchEditor.moreContext")
            }
            PhysicalKey::Code(KeyCode::Minus | KeyCode::NumpadSubtract) => {
                Some("searchEditor.lessContext")
            }
            PhysicalKey::Code(KeyCode::KeyC) => Some("searchEditor.case"),
            PhysicalKey::Code(KeyCode::KeyW) => Some("searchEditor.word"),
            PhysicalKey::Code(KeyCode::KeyR) => Some("searchEditor.regex"),
            PhysicalKey::Code(KeyCode::KeyL) => Some("searchEditor.toggleContext"),
            _ => None,
        };
    }
    if !shift && !alt && *key == K::Enter && !(focus == Focus::EditorQuery && primary) {
        return Some(if focus != Focus::Code {
            "rerunSearchEditorSearch"
        } else if primary {
            "searchEditor.openSide"
        } else {
            "searchEditor.open"
        });
    }
    if !shift && !alt && !primary && focus != Focus::Code {
        return match key {
            Key::Named(K::ArrowUp) if focus == Focus::EditorContext => {
                Some("searchEditor.moreContext")
            }
            Key::Named(K::ArrowDown) if focus == Focus::EditorContext => {
                Some("searchEditor.lessContext")
            }
            Key::Named(K::ArrowUp) => Some("searchEditor.historyPrevious"),
            Key::Named(K::ArrowDown) => Some("searchEditor.historyNext"),
            _ => None,
        };
    }
    None
}

fn search_editor_tab(focus: Focus, details: bool, back: bool) -> Focus {
    use Focus::{EditorContext, EditorExclude, EditorInclude, EditorQuery};
    match (focus, back) {
        (EditorQuery, true) => EditorQuery,
        (EditorQuery, false) | (EditorInclude, true) => EditorContext,
        (EditorContext, true) => EditorQuery,
        (EditorContext, false) if details => EditorInclude,
        (EditorInclude, false) => EditorExclude,
        (EditorExclude, true) => EditorInclude,
        _ => Focus::Code,
    }
}

fn watch_repeatable(cmd: &str) -> bool {
    matches!(
        cmd,
        "up" | "down" | "first" | "last" | "pageUp" | "pageDown"
    )
}

fn explorer_key(event: &KeyEvent, mods: ModifiersState, prefix: bool) -> Option<&'static str> {
    let primary = mods.control_key() || mods.meta_key();
    let shift = mods.shift_key();
    let letter = |code, ascii: &str| {
        event.physical_key == PhysicalKey::Code(code)
            || matches!(&event.logical_key, Key::Character(s) if s.eq_ignore_ascii_case(ascii))
    };
    if mods.alt_key() {
        if !primary && shift && letter(KeyCode::KeyF, "f") {
            return Some("findInFolder");
        }
        return (primary && !shift && letter(KeyCode::KeyC, "c")).then_some("copy");
    }
    if prefix && !primary && !shift && letter(KeyCode::KeyP, "p") {
        return Some("relative");
    }
    if primary && letter(KeyCode::KeyZ, "z") {
        return Some(if shift {
            "explorer.redo"
        } else {
            "explorer.undo"
        });
    }
    if mods.control_key() && !shift && letter(KeyCode::KeyY, "y") {
        return Some("explorer.redo");
    }
    if primary && !shift {
        if letter(KeyCode::KeyK, "k") {
            return Some("prefix");
        }
        if letter(KeyCode::KeyA, "a") {
            return Some("all");
        }
    }
    if event.physical_key == PhysicalKey::Code(KeyCode::Space)
        || matches!(&event.logical_key, Key::Character(s) if s.as_str() == " ")
    {
        return Some("space");
    }
    Some(match &event.logical_key {
        Key::Named(K::ArrowUp) => "up",
        Key::Named(K::ArrowDown) => "down",
        Key::Named(K::ArrowLeft) => "left",
        Key::Named(K::ArrowRight) => "right",
        Key::Named(K::Home) => "home",
        Key::Named(K::End) => "end",
        Key::Named(K::Enter) if !primary && !shift => "open",
        Key::Named(K::Escape) if !primary && !shift => "escape",
        Key::Named(K::ContextMenu) if !primary && !shift => "menu",
        Key::Named(K::F10) if shift && !primary => "menu",
        _ => return None,
    })
}

pub(super) fn overview_key(
    key: &Key,
    mods: ModifiersState,
    filtering: bool,
) -> Option<&'static str> {
    let ctrl = mods.control_key() || mods.meta_key();
    let tree = !filtering || mods.alt_key();
    Some(match key {
        Key::Named(K::Escape) => "gitOverviewEscape",
        Key::Named(K::Enter) if mods.alt_key() => "gitOverviewManage",
        Key::Named(K::Enter) if ctrl => "gitOverviewToggle",
        Key::Named(K::Enter) if mods.shift_key() => "gitOverviewRange",
        Key::Named(K::Enter) => "gitOverviewOpen",
        Key::Named(K::ArrowUp) if mods.shift_key() => "gitOverviewRangeUp",
        Key::Named(K::ArrowDown) if mods.shift_key() => "gitOverviewRangeDown",
        Key::Named(K::ArrowUp) => "gitOverviewUp",
        Key::Named(K::ArrowDown) => "gitOverviewDown",
        Key::Named(K::ArrowLeft) if tree => "gitOverviewLeft",
        Key::Named(K::ArrowRight) if tree => "gitOverviewRight",
        Key::Named(K::PageUp) => "gitOverviewPageUp",
        Key::Named(K::PageDown) => "gitOverviewPageDown",
        Key::Named(K::Home) if tree || ctrl => "gitOverviewFirst",
        Key::Named(K::End) if tree || ctrl => "gitOverviewLast",
        _ => return None,
    })
}

pub(super) fn artifact_key(
    key: &Key,
    mods: ModifiersState,
    filtering: bool,
) -> Option<&'static str> {
    let ctrl = mods.control_key() || mods.meta_key();
    let tree = !filtering || mods.alt_key();
    Some(match key {
        Key::Named(K::Escape) => "gitRefsEscape",
        Key::Named(K::Enter) if ctrl => "gitRefsSwitch",
        Key::Named(K::Enter) => "gitRefsOpen",
        Key::Named(K::ArrowUp) => "gitRefsUp",
        Key::Named(K::ArrowDown) => "gitRefsDown",
        Key::Named(K::ArrowLeft) if tree => "gitRefsLeft",
        Key::Named(K::ArrowRight) if tree => "gitRefsRight",
        Key::Named(K::PageUp) => "gitRefsPageUp",
        Key::Named(K::PageDown) => "gitRefsPageDown",
        Key::Named(K::Home) if tree || ctrl => "gitRefsFirst",
        Key::Named(K::End) if tree || ctrl => "gitRefsLast",
        _ => return None,
    })
}

pub(super) fn outline_key(key: &Key, mods: ModifiersState) -> Option<&'static str> {
    let ctrl = mods.control_key() || mods.meta_key();
    let alt = mods.alt_key();
    let shift = mods.shift_key();
    Some(match key {
        Key::Named(K::Escape) => "outlineEscape",
        Key::Named(K::ArrowDown) => "outlineDown",
        Key::Named(K::ArrowUp) => "outlineUp",
        Key::Named(K::PageUp) => "outlinePageUp",
        Key::Named(K::PageDown) => "outlinePageDown",
        Key::Named(K::Home) if ctrl => "outlineFirst",
        Key::Named(K::End) if ctrl => "outlineLast",
        Key::Named(K::ArrowLeft) if alt && shift => "outlineDeep",
        Key::Named(K::ArrowLeft) if alt => "outlineLeft",
        Key::Named(K::ArrowRight) if alt => "outlineRight",
        Key::Named(K::Enter) if ctrl => "outlineSide",
        Key::Named(K::Enter) => "outlineOpen",
        Key::Named(K::F3) if shift => "outlinePrevMatch",
        Key::Named(K::F3) => "outlineNextMatch",
        Key::Character(c) if ctrl && !shift && c.eq_ignore_ascii_case("f") => "outlineFocus",
        _ => return None,
    })
}

pub(super) fn problem_key(
    key: &Key,
    physical: PhysicalKey,
    mods: ModifiersState,
    name: &str,
) -> Option<&'static str> {
    let ctrl = mods.control_key() || mods.meta_key();
    let shift = mods.shift_key();
    Some(match key {
        Key::Named(K::Escape) => "problemEscape",
        Key::Named(K::ArrowDown) => "problemDown",
        Key::Named(K::ArrowUp) => "problemUp",
        Key::Named(K::PageDown) => "problemPageDown",
        Key::Named(K::PageUp) => "problemPageUp",
        Key::Named(K::Home) if ctrl => "problemFirst",
        Key::Named(K::End) if ctrl => "problemLast",
        Key::Named(K::Enter) if ctrl => "problemSide",
        Key::Named(K::Enter) => "problemOpen",
        Key::Named(K::ArrowRight) if mods.alt_key() => "problemExpand",
        Key::Named(K::ArrowLeft) if mods.alt_key() => "problemFold",
        Key::Named(K::F8) => {
            if shift {
                "prevProblem"
            } else {
                "nextProblem"
            }
        }
        _ if ctrl && physical == PhysicalKey::Code(KeyCode::Period) => "problemFix",
        _ if ctrl && shift && name == "p" => "commands",
        _ if ctrl && name == "f" => "problemFocus",
        _ => return None,
    })
}

impl App {
    pub(super) fn rectangle_command(&mut self, cmd: &str) -> Result<(), String> {
        if self.diff_open() {
            return Err("Close the read-only diff first".into());
        }
        let (dx, dy) = match cmd {
            "boxUp" => (0, -1),
            "boxDown" => (0, 1),
            "boxLeft" => (-1, 0),
            "boxRight" => (1, 0),
            _ => return Err("Unknown rectangle command".into()),
        };
        self.focus(Focus::Code);
        let doc = self.tabs.current().ok_or("Open a document first")?;
        let ed = self.editors.entry(doc.id).or_default();
        self.rectangles[self.panes.right as usize].extend(ed, doc, dx, dy);
        self.render(true);
        Ok(())
    }

    fn gutter_at(&mut self, peer: bool, x: f64, y: f64) -> bool {
        let (r, vp) = if peer {
            (self.panes.bounds, self.ui.peer)
        } else {
            (self.bounds, self.ui.viewport)
        };
        if let Some(mark) = vp.inline_point_at(x - r.x, y - r.y) {
            if let Err(error) = self.open_source_gutter(peer, mark.line, Some(mark.column), x, y) {
                self.status(error);
            }
            return true;
        }
        let Some(line) = vp.gutter_line(x - r.x, y - r.y) else {
            return false;
        };
        if let Err(error) = self.open_gutter(peer, line, x, y) {
            self.status(error);
        }
        true
    }

    fn gutter_at_caret(&mut self) -> Result<(), String> {
        let r = self.bounds;
        let (doc, ed) = self.active().ok_or("Open a source file first")?;
        let line = ed.cursor(doc).0;
        let row = ed.row_at(doc, ed.head).saturating_sub(ed.top);
        let y = (viewport::TOP + (row as f64 + 0.5) * viewport::LINE).min((r.height - 1.).max(0.));
        self.open_gutter(false, line, r.x + 40., r.y + y)?;
        Ok(())
    }

    fn pinned_click(&mut self, x: f64, y: f64) -> bool {
        let Some(line) = self.ui.viewport.pinned(y) else {
            return false;
        };
        if viewport::break_margin(x) {
            if let Some(path) = self.tabs.current().and_then(|d| d.path.clone()) {
                if let Err(error) = self.toggle_point(path, line + 1) {
                    self.status(error);
                }
            } else {
                self.status("Save the file before setting a breakpoint");
            }
        } else if viewport::fold_margin(x)
            && self.active().is_some_and(|(doc, ed)| {
                ed.folds().marker(line).is_some() && ed.fold_at(doc, line, "fold")
            })
        {
            if let Some((doc, ed)) = self.active()
                && let Some(byte) = ed.folds().start(line)
            {
                ed.top = ed.row_at(doc, byte);
            }
            self.render(false);
        } else {
            self.jump_to_line(line, 1);
        }
        true
    }

    pub(in crate::app) fn multi_cmd(&mut self, cmd: &str) -> Result<(), String> {
        if self.diff_open() {
            return Err("Close the read-only diff first".into());
        }
        self.hide_suggestions();
        self.focus(Focus::Code);
        let (doc, ed) = self.active().ok_or("Open a document first")?;
        match cmd {
            "multiAbove" | "multiBelow" => ed.add_vertical(doc, cmd == "multiAbove"),
            "multiNext" | "multiAll" => ed.select_occurrences(doc, cmd == "multiAll")?,
            "multiClear" => ed.clear_secondary(),
            _ => return Err("Unknown multi-cursor command".into()),
        }
        let count = ed.selection_count();
        self.status(if count == 1 {
            "Ready".into()
        } else {
            format!("{count} selections")
        });
        self.render(true);
        Ok(())
    }
}

struct Clicks<T = (u64, u64, bool)> {
    last: Option<(Instant, T, (f64, f64), u8)>,
}

impl<T> Default for Clicks<T> {
    fn default() -> Self {
        Self { last: None }
    }
}

impl<T: Copy + Eq> Clicks<T> {
    fn next(&mut self, at: Instant, doc: T, point: (f64, f64)) -> u8 {
        let clicks = match self.last {
            Some((when, id, origin, count))
                if id == doc
                    && count < 3
                    && at.saturating_duration_since(when) <= Duration::from_millis(500)
                    && (origin.0 - point.0).abs() <= 4.
                    && (origin.1 - point.1).abs() <= 4. =>
            {
                count + 1
            }
            _ => 1,
        };
        self.last = Some((at, doc, point, clicks));
        clicks
    }
}

fn terminal_button(button: MouseButton) -> Option<Button> {
    match button {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Right => Some(Button::Right),
        _ => None,
    }
}

fn terminal_modifiers(mods: ModifiersState) -> Modifiers {
    Modifiers {
        shift: mods.shift_key(),
        alt: mods.alt_key(),
        control: mods.control_key(),
    }
}

fn link_modifier(mods: ModifiersState) -> bool {
    (mods.control_key() || mods.meta_key()) && !mods.alt_key() && !mods.shift_key()
}

fn terminal_scroll_shortcut(key: &Key, mods: ModifiersState) -> Option<&'static str> {
    use ModifiersState as M;
    let primary = if cfg!(target_os = "macos") {
        M::META
    } else {
        M::CONTROL
    };
    let page_line = cfg!(any(windows, target_os = "macos"));
    let edge = if page_line { primary } else { M::SHIFT };
    match key {
        Key::Named(K::PageUp) if mods == M::SHIFT => Some("termScrollUpPage"),
        Key::Named(K::PageDown) if mods == M::SHIFT => Some("termScrollDownPage"),
        Key::Named(K::Home) if mods == edge => Some("termScrollToTop"),
        Key::Named(K::End) if mods == edge => Some("termScrollToBottom"),
        Key::Named(K::PageUp) if page_line && mods == primary | M::ALT => Some("termScrollUp"),
        Key::Named(K::PageDown) if page_line && mods == primary | M::ALT => Some("termScrollDown"),
        Key::Named(K::ArrowUp) if !page_line && mods == primary | M::SHIFT => Some("termScrollUp"),
        Key::Named(K::ArrowDown) if !page_line && mods == primary | M::SHIFT => {
            Some("termScrollDown")
        }
        _ => None,
    }
}

fn terminal_selection_shortcut(
    key: PhysicalKey,
    mods: ModifiersState,
    selected: bool,
    windows: bool,
) -> Option<&'static str> {
    if mods.alt_key() || !(mods.control_key() || mods.meta_key()) {
        return None;
    }
    match key {
        PhysicalKey::Code(KeyCode::KeyL) if mods.shift_key() => Some("termSelectAll"),
        PhysicalKey::Code(KeyCode::KeyC) if mods.shift_key() => Some("termCopySelection"),
        PhysicalKey::Code(KeyCode::KeyC) if windows && mods.control_key() && selected => {
            Some("termCopyAndClear")
        }
        _ => None,
    }
}

fn terminal_delta(delta: &MouseScrollDelta, scale: f64) -> Option<Wheel> {
    terminal_axis(delta, scale, false)
}

fn terminal_axis(delta: &MouseScrollDelta, scale: f64, horizontal: bool) -> Option<Wheel> {
    match delta {
        MouseScrollDelta::LineDelta(x, y) => {
            let lines = f64::from(if horizontal { *x } else { *y });
            (lines.is_finite() && lines != 0.).then_some(Wheel::Lines(lines))
        }
        MouseScrollDelta::PixelDelta(p) if scale.is_finite() && scale > 0. => {
            let pixels = (if horizontal { p.x } else { p.y }) / scale;
            (pixels.is_finite() && pixels != 0.).then_some(Wheel::Pixels(pixels))
        }
        _ => None,
    }
}

#[path = "explorer_drag.rs"]
mod explorer_drag;
#[path = "desktop_windows.rs"]
mod windows;
pub(super) use windows::Desktop;

#[path = "definition_native.rs"]
mod definition_native;
#[path = "peek_drag_native.rs"]
mod peek_drag_native;
#[path = "reference_input_native.rs"]
mod reference_input_native;
#[path = "reference_native.rs"]
mod reference_native;
#[path = "text_drag_native.rs"]
mod text_drag_native;
struct WindowHost {
    definition: definition_native::Gesture,
    text_drag: Option<text_drag_native::Gesture>,
    peek_drag: Option<peek_drag_native::Gesture>,
    app: App,
    id: Option<WindowId>,
    mods: ModifiersState,
    explorer_prefix: Option<Instant>,
    reference_prefix: Option<Instant>,
    reference_input: reference_input_native::Input,
    explorer_drag: Option<explorer_drag::Gesture>,
    drag: bool,
    map_drag: bool,
    term_drag: bool,
    // Consume the release even if a tab change invalidates the drag.
    slider_press: bool,
    term_capture: Option<MouseCapture>,
    suggest_accept_key: Option<PhysicalKey>,
    selection_scroll: f64,
    palette_preedit: bool,
    palette_ime_click: bool,
    column_anchor: Option<(usize, usize)>,
    clicks: Clicks,
    search_press: Option<usize>,
    term_clicks: Clicks,
    unit: Option<MouseSelection>,
    pointer: (f64, f64),
    clipboard: Option<arboard::Clipboard>,
    copied_parts: Vec<String>,
}

impl WindowHost {
    fn new(app: App) -> Self {
        Self {
            definition: definition_native::Gesture::default(),
            text_drag: None,
            peek_drag: None,
            app,
            id: None,
            mods: ModifiersState::default(),
            explorer_prefix: None,
            reference_prefix: None,
            reference_input: Default::default(),
            explorer_drag: None,
            drag: false,
            map_drag: false,
            term_drag: false,
            slider_press: false,
            term_capture: None,
            suggest_accept_key: None,
            selection_scroll: 0.,
            palette_preedit: false,
            palette_ime_click: false,
            column_anchor: None,
            clicks: Default::default(),
            search_press: None,
            term_clicks: Default::default(),
            unit: None,
            pointer: (0., 0.),
            clipboard: None,
            copied_parts: vec![],
        }
    }

    fn update_appearance(&mut self, appearance: host_theme::Host) -> bool {
        if self.app.quit || self.app.host_theme == appearance {
            return false;
        }
        self.app.host_appearance_changed(appearance);
        true
    }

    fn command(&mut self, name: &str) {
        if let Err(e) = self.app.act(Action::Cmd(name.to_owned())) {
            self.app.status(e);
        }
    }

    fn clipboard(&mut self, cmd: &str) -> Result<(), String> {
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
        }
        let clipboard = self.clipboard.as_mut().unwrap();
        if self.app.snapshot_open() {
            if cmd == "c"
                && let Some(text) = self.app.merge_selected()
            {
                clipboard
                    .set_text(text.to_owned())
                    .map_err(|e| e.to_string())?;
                self.copied_parts.clear();
            }
            return Ok(());
        }
        if self.app.merge_editing() {
            if cmd == "v" {
                let text = clipboard.get_text().map_err(|e| e.to_string())?;
                return self.app.merge_input("insert", &text, false, false);
            }
            if let Some(text) = self.app.merge_selected() {
                clipboard
                    .set_text(text.to_owned())
                    .map_err(|e| e.to_string())?;
                self.copied_parts.clear();
                if cmd == "x" {
                    self.app.merge_input("cut", "", false, false)?;
                }
            }
            return Ok(());
        }
        let Some((doc, ed)) = self.app.active() else {
            return Ok(());
        };
        if cmd == "v" {
            let text = clipboard.get_text().map_err(|e| e.to_string())?;
            if text.len() > 2 * 1024 * 1024 || text.contains('\0') {
                return Err("Clipboard text is too large or contains NUL".into());
            }
            ed.paste(
                doc,
                &text,
                &self.copied_parts,
                workspace::MAX_BYTES as usize,
            )?;
        } else {
            let Some(parts) = ed.clipboard_parts(doc) else {
                return Ok(());
            };
            clipboard
                .set_text(parts.join("\n"))
                .map_err(|e| e.to_string())?;
            self.copied_parts = if parts.len() > 1 { parts } else { vec![] };
            if cmd == "x" {
                ed.insert(doc, "");
            } else {
                return Ok(());
            }
        }
        self.app.edited();
        Ok(())
    }

    fn terminal_key(&mut self, event: &KeyEvent, ctrl: bool, shift: bool, name: &str) -> bool {
        if event.logical_key == K::Escape && self.app.clear_term_selection() {
            return true;
        }
        if let Some(cmd) = terminal_selection_shortcut(
            event.physical_key,
            self.mods,
            self.app.bottom.has_selection(),
            cfg!(windows),
        ) {
            if !event.repeat {
                self.finish_terminal_gesture();
                self.command(cmd);
                if cmd != "termSelectAll" {
                    self.copied_parts.clear();
                }
            }
            return true;
        }
        // A held Windows copy chord must not turn into an interrupt after
        // its initial press successfully clears the selected range.
        if cfg!(windows)
            && event.repeat
            && ctrl
            && !self.mods.alt_key()
            && event.physical_key == PhysicalKey::Code(KeyCode::KeyC)
        {
            return true;
        }
        if self.app.term_exited() && event.logical_key == K::Enter {
            self.command("restartTerm");
            return true;
        }
        if ctrl && shift && !self.mods.alt_key() && name == "v" {
            if !event.repeat {
                self.finish_terminal_gesture();
                self.command("termPaste");
            }
            return true;
        }
        if let Some(cmd) = terminal_scroll_shortcut(&event.logical_key, self.mods)
            && self
                .app
                .bottom
                .term()
                .is_some_and(|t| !t.mouse_state().alternate())
        {
            self.finish_terminal_gesture();
            self.command(cmd);
            return true;
        }
        let app_cursor = self
            .app
            .bottom
            .term()
            .is_some_and(|t| t.application_cursor());
        if let Some(bytes) = terminal_key_bytes(
            &event.logical_key,
            event.text.as_deref(),
            ctrl,
            shift,
            self.mods.alt_key(),
            app_cursor,
        ) {
            self.app.term_write(&bytes);
            return true;
        }
        false
    }

    fn merge_key(&mut self, event: &KeyEvent, ctrl: bool, shift: bool) -> bool {
        let alt = self.mods.alt_key();
        let editing = self.app.merge_editing();
        if alt
            && !ctrl
            && !shift
            && let Some(side) = self.app.merge_input_side()
        {
            let cmd = match event.physical_key {
                PhysicalKey::Code(KeyCode::KeyI) => Some(if side == 0 {
                    "mergeIgnoreCurrent"
                } else {
                    "mergeIgnoreIncoming"
                }),
                PhysicalKey::Code(KeyCode::KeyR) => Some(if side == 0 {
                    "mergeRemoveCurrent"
                } else {
                    "mergeRemoveIncoming"
                }),
                _ => None,
            };
            if let Some(cmd) = cmd {
                if !event.repeat {
                    self.command(cmd);
                }
                return true;
            }
        }
        if let Some(side) = self.app.merge_input_side()
            && !alt
            && !ctrl
        {
            if event.logical_key == K::Enter {
                self.command(if side == 0 {
                    "mergeOpenCurrent"
                } else {
                    "mergeOpenIncoming"
                });
                return true;
            }
            if event.logical_key == K::Escape {
                self.command("mergeFocusResult");
                return true;
            }
        }
        let cmd = match event.physical_key {
            PhysicalKey::Code(KeyCode::F6) if alt && !ctrl => Some("mergeToggleInput"),
            PhysicalKey::Code(KeyCode::KeyL) if ctrl && !alt => Some("mergeSelect"),
            PhysicalKey::Code(KeyCode::F2) if !ctrl && !alt => Some("mergeEdit"),
            PhysicalKey::Code(KeyCode::F7) if !ctrl && !alt => Some(if shift {
                "mergePrevUnresolved"
            } else {
                "mergeNextUnresolved"
            }),
            PhysicalKey::Code(KeyCode::Escape) if editing => Some("mergeEdit"),
            _ => None,
        };
        if let Some(cmd) = cmd {
            if !event.repeat {
                self.command(cmd);
            }
            return true;
        }
        if !editing {
            return false;
        }
        if ctrl && !alt {
            let clip = match event.physical_key {
                PhysicalKey::Code(KeyCode::KeyX) => Some("x"),
                PhysicalKey::Code(KeyCode::KeyC) => Some("c"),
                PhysicalKey::Code(KeyCode::KeyV) => Some("v"),
                _ => None,
            };
            if let Some(op) = clip {
                if let Err(e) = self.clipboard(op) {
                    self.app.status(e);
                }
                return true;
            }
        }
        let text = event.text.as_deref().unwrap_or_default();
        let key = match event.logical_key {
            _ if !text.is_empty() && ctrl == alt && !text.chars().any(char::is_control) => "insert",
            _ if alt => return false,
            _ if ctrl && event.physical_key == PhysicalKey::Code(KeyCode::KeyA) => "selectAll",
            Key::Named(K::ArrowLeft) => "left",
            Key::Named(K::ArrowRight) => "right",
            Key::Named(K::ArrowUp) => "up",
            Key::Named(K::ArrowDown) => "down",
            Key::Named(K::Home) => "home",
            Key::Named(K::End) => "end",
            Key::Named(K::PageUp) => "pageUp",
            Key::Named(K::PageDown) => "pageDown",
            Key::Named(K::Enter) if !ctrl => "enter",
            Key::Named(K::Tab) if !ctrl => "tab",
            Key::Named(K::Backspace) => "backspace",
            Key::Named(K::Delete) => "delete",
            _ => return false,
        };
        if let Err(error) =
            self.app
                .merge_input(key, if key == "insert" { text } else { "" }, ctrl, shift)
        {
            self.app.status(error);
        }
        true
    }

    fn snapshot_key(&mut self, event: &KeyEvent, ctrl: bool, shift: bool) -> bool {
        let searching = self.app.focus == Focus::SnapshotFind;
        let alt = self.mods.alt_key();
        let cmd = match event.physical_key {
            PhysicalKey::Code(KeyCode::KeyF) if ctrl && !shift && !alt => "find",
            PhysicalKey::Code(KeyCode::KeyG) if ctrl && !shift && !alt => "goto",
            PhysicalKey::Code(KeyCode::KeyC) if alt && !ctrl => "snapshotCase",
            PhysicalKey::Code(KeyCode::F3) => {
                if shift {
                    "previousMatch"
                } else {
                    "match"
                }
            }
            PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter) if searching => {
                if shift {
                    "previousMatch"
                } else {
                    "match"
                }
            }
            PhysicalKey::Code(KeyCode::Escape) if searching => "snapshotFocus",
            PhysicalKey::Code(KeyCode::PageUp) if alt && self.app.standalone_snapshot_open() => {
                "snapshotPrevPage"
            }
            PhysicalKey::Code(KeyCode::PageDown) if alt && self.app.standalone_snapshot_open() => {
                "snapshotNextPage"
            }
            _ => "",
        };
        if !cmd.is_empty() {
            if !event.repeat {
                if let Err(error) = self.app.snapshot_cmd(cmd) {
                    self.app.status(error);
                }
            }
            return true;
        }
        if searching || alt {
            return false;
        }
        if ctrl && event.physical_key == PhysicalKey::Code(KeyCode::KeyC) {
            if let Err(e) = self.clipboard("c") {
                self.app.status(e);
            }
            return true;
        }
        let key = match event.logical_key {
            _ if ctrl && event.physical_key == PhysicalKey::Code(KeyCode::KeyA) => "selectAll",
            _ if ctrl && event.physical_key == PhysicalKey::Code(KeyCode::KeyL) => "selectLine",
            Key::Named(K::ArrowLeft) => "left",
            Key::Named(K::ArrowRight) => "right",
            Key::Named(K::ArrowUp) => "up",
            Key::Named(K::ArrowDown) => "down",
            Key::Named(K::Home) => "home",
            Key::Named(K::End) => "end",
            Key::Named(K::PageUp) => "pageUp",
            Key::Named(K::PageDown) => "pageDown",
            _ => return false,
        };
        self.app.snapshot_navigate(key, ctrl, shift);
        true
    }

    // The source editor and both embedded editors share the candidate list.
    // An embedded Escape must also cancel an in-flight request before closing
    // the preview itself, even when the first results have not arrived.
    fn completion_key(&mut self, event: &KeyEvent, embedded: bool) -> bool {
        if event.logical_key == K::Escape {
            self.app.hide_suggestions();
            self.app.status("Ready");
            return true;
        }
        if !self.app.suggesting() {
            return false;
        }
        match event.logical_key {
            Key::Named(K::ArrowDown | K::ArrowUp) => {
                self.app.cycle(if event.logical_key == K::ArrowDown {
                    1
                } else {
                    -1
                });
            }
            Key::Named(K::Enter | K::Tab) => {
                if embedded {
                    self.suggest_accept_key = Some(event.physical_key);
                }
                self.app.choose_suggestion(None);
            }
            _ => return false,
        }
        true
    }

    fn key(&mut self, event: &KeyEvent) -> bool {
        if event.state != ElementState::Pressed
            || self.app.focus != Focus::Code
            || !self.app.ui.palette.with_untracked(String::is_empty)
            || self.app.process_open()
        {
            return self.dispatch_key(event);
        }
        // Capture once around all routes, including commands, navigation,
        // snippet operations and edits handled by a source preview.
        let before = self.app.signature_before_input();
        let handled = self.dispatch_key(event);
        let ctrl = self.mods.control_key() || self.mods.meta_key();
        let typed = event.text.as_deref().filter(|s| {
            ctrl == self.mods.alt_key() && !s.is_empty() && !s.chars().any(char::is_control)
        });
        self.app.signature_after_input(before, typed);
        handled
    }

    fn dispatch_key(&mut self, event: &KeyEvent) -> bool {
        if self.definition_key(event) {
            return true;
        }
        // Holding Enter across a suggestion or reference activation must
        // not execute the inserted command or type into the opened editor.
        if self.suggest_accept_key == Some(event.physical_key) {
            if event.state == ElementState::Released || !event.repeat {
                self.suggest_accept_key = None;
            } else {
                return true;
            }
        }
        if event.state != ElementState::Pressed {
            return false;
        }
        self.clicks.last = None;
        self.term_clicks.last = None;
        if self.text_drag.is_some()
            && !matches!(
                &event.logical_key,
                Key::Named(K::Alt | K::Control | K::Meta | K::Shift)
            )
        {
            self.cancel_text_drag();
            if event.logical_key == K::Escape {
                return true;
            }
        }
        if self.explorer_drag.is_some() {
            if event.logical_key == K::Escape {
                self.cancel_explorer_drag();
                return true;
            }
            if !matches!(
                &event.logical_key,
                Key::Named(K::Alt | K::Control | K::Meta | K::Shift)
            ) {
                self.cancel_explorer_drag();
            }
        } else {
            set(self.app.ui.tree_suppress, false);
        }
        let prefix = self
            .explorer_prefix
            .take()
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3));
        let reference_chord = !matches!(
            &event.logical_key,
            Key::Named(K::Alt | K::Control | K::Meta | K::Shift)
        ) && self
            .reference_prefix
            .take()
            .is_some_and(|time| time.elapsed() < Duration::from_secs(3));
        if self.app.process_open() {
            return self
                .app
                .process_key(&event.logical_key, self.mods, event.repeat);
        }
        if self.app.focus == Focus::Code
            && self.app.bindings.active()
            && !self.app.diff_open()
            && !self.app.suggesting()
            && !self.app.embedded_suggestion_active()
            && !self.reference_list_input()
            && self.app.ui.palette.get_untracked().is_empty()
            && let PhysicalKey::Code(code) = event.physical_key
            && self.app.user_shortcut(
                code,
                self.mods.control_key() || self.mods.meta_key(),
                self.mods.alt_key(),
                self.mods.shift_key(),
            )
        {
            return true;
        }
        if self.signature_key(event) {
            return true;
        }
        // Reference and hierarchy source views share the Code focus target.
        // Dispatch before shortcuts or filters that act on the outer document.
        if self.embedded_editor_key(event, reference_chord) {
            return true;
        }
        if event.logical_key == K::Escape
            && self.app.ui.palette.with_untracked(String::is_empty)
            && self.app.ui.gutter.with_untracked(Option::is_none)
            && (self.app.close_marker() || self.app.close_test_peek())
        {
            return true;
        }
        if event.logical_key == K::Escape && self.app.cancel_link() {
            return true;
        }
        if !matches!(
            &event.logical_key,
            Key::Named(K::Alt | K::Meta | K::Control)
        ) && self.app.dismiss_hover()
            && event.logical_key == K::Escape
        {
            return true;
        }
        if self.app.ui.palette.get_untracked() == "review" {
            self.app.review_key(&event.logical_key, event.repeat);
            return true;
        }
        if self.app.ui.palette.get_untracked() == "termHistoryOutput" {
            self.app
                .terminal_output_key(&event.logical_key, event.repeat);
            return true;
        }
        if self.app.terminal_recent_readonly() {
            self.app
                .terminal_recent_page_key(&event.logical_key, event.repeat);
            return true;
        }
        let ctrl = self.mods.control_key() || self.mods.meta_key();
        let shift = self.mods.shift_key();
        if self.app.ui.palette.with_untracked(String::is_empty) {
            if !ctrl
                && !shift
                && self.mods.alt_key()
                && event.physical_key == PhysicalKey::Code(KeyCode::KeyL)
                && matches!(self.app.focus, Focus::Find | Focus::Replace | Focus::Code)
                && self
                    .app
                    .ui
                    .find_mode
                    .with_untracked(|mode| matches!(mode.as_str(), "find" | "replace"))
                && self.app.tabs.active.is_some()
                && self.app.terminal_editor_id().is_none()
                && !self
                    .app
                    .ui
                    .layout
                    .with_untracked(|layout| layout.contains("diffing"))
            {
                if !event.repeat {
                    self.command("toggleFindInSelection");
                }
                return true;
            }
            // Let the native multiline field insert at its own IME caret,
            // without falling through to the generic Find/Replace Enter.
            if self.app.focus == Focus::EditorQuery
                && self.app.is_search_editor()
                && event.logical_key == K::Enter
                && !self.mods.alt_key()
                && (ctrl || shift)
            {
                return false;
            }
            if self.search_editor_key(event) {
                return true;
            }
            if self.app.focus == Focus::Explorer
                && self.app.panel == "explorer"
                && let Some(key) = explorer_key(event, self.mods, prefix)
            {
                if matches!(key, "explorer.undo" | "explorer.redo") {
                    if !event.repeat {
                        self.command(if key == "explorer.undo" {
                            "undo"
                        } else {
                            "redo"
                        });
                    }
                } else if key == "prefix" {
                    self.explorer_prefix = Some(Instant::now());
                    self.app.status("Ctrl+K · P to copy relative paths");
                } else if prefix && key == "escape" {
                    self.app.status("Key sequence cancelled");
                } else if (!event.repeat
                    || matches!(key, "up" | "down" | "left" | "right" | "home" | "end"))
                    && let Err(error) = self
                        .app
                        .act(Action::File(FileAction::Key(key, ctrl, shift)))
                {
                    self.app.status(error);
                }
                return true;
            }
            if !ctrl
                && !shift
                && self.mods.alt_key()
                && event.physical_key == PhysicalKey::Code(KeyCode::KeyW)
                && matches!(self.app.focus, Focus::Code | Focus::Watch | Focus::Diff)
            {
                if !event.repeat {
                    self.command("debugWatchFocus");
                }
                return true;
            }
            if self.app.focus == Focus::Watch {
                if !self.app.watch_visible() {
                    // A collapsed tree no longer owns input. Never replay the
                    // first key (especially Delete) against the editor.
                    self.app.focus(if self.app.diff_open() {
                        Focus::Diff
                    } else {
                        Focus::Code
                    });
                    return true;
                }
                if let Some(cmd) = watch_key(&event.logical_key, self.mods) {
                    if (!event.repeat || watch_repeatable(cmd))
                        && let Err(e) = self.app.watch_input(cmd)
                    {
                        self.app.status(e);
                    }
                    return true;
                }
            }
        }
        if self.app.focus == Focus::Terminal
            && self.app.ui.palette.with_untracked(String::is_empty)
            && !ctrl
            && !self.mods.alt_key()
            && (event.logical_key == K::ContextMenu || shift && event.logical_key == K::F10)
        {
            if !event.repeat {
                self.finish_terminal_gesture();
                self.app.terminal_menu_at_cursor();
            }
            return true;
        }
        if self.app.focus == Focus::Code
            && self.app.tabs.active.is_some()
            && !self.app.diff_open()
            && self.app.ui.palette.with_untracked(String::is_empty)
            && !ctrl
            && !self.mods.alt_key()
            && (event.logical_key == K::ContextMenu || shift && event.logical_key == K::F10)
        {
            if !event.repeat
                && let Err(error) = self.app.gutter_at_caret()
            {
                self.app.status(error);
            }
            return true;
        }
        if self.app.panel == "scm"
            && self.app.ui.scm.history.get_untracked()
            && self.app.ui.palette.with_untracked(String::is_empty)
            && !ctrl
            && !self.mods.alt_key()
            && (event.logical_key == K::ContextMenu || shift && event.logical_key == K::F10)
        {
            return false;
        }
        if self.reference_key(event, reference_chord) {
            return true;
        }
        let name = match &event.logical_key {
            Key::Character(s) => s.to_ascii_lowercase().to_string(),
            Key::Named(K::Tab) => "tab".to_string(),
            _ => String::new(),
        };
        if ctrl
            && !shift
            && !self.mods.alt_key()
            && name == "w"
            && event.repeat
            && (self.app.focused_editor_terminal().is_some() || self.app.focus == Focus::Code)
        {
            return true;
        }
        if ctrl && event.physical_key == PhysicalKey::Code(KeyCode::Backquote) {
            self.command(if shift { "newTerm" } else { "terminal" });
            return true;
        }
        if self.app.ui.palette.get_untracked().is_empty() {
            if ctrl
                && !shift
                && self.mods.alt_key()
                && event.physical_key == PhysicalKey::Code(KeyCode::KeyY)
            {
                if !event.repeat {
                    self.command("debugConsoleShow");
                }
                return true;
            }
            if matches!(
                self.app.focus,
                Focus::Console | Focus::ConsoleFind | Focus::ConsoleFilter
            ) && self.app.console_visible()
                && !matches!(
                    event.logical_key,
                    Key::Named(K::F5 | K::F6 | K::F9 | K::F10 | K::F11)
                )
                && !(ctrl && shift && matches!(name.as_str(), "p" | "d"))
            {
                if ctrl
                    && self.mods.alt_key()
                    && !shift
                    && event.physical_key == PhysicalKey::Code(KeyCode::KeyF)
                {
                    if !event.repeat {
                        self.command("debugConsoleFilter");
                    }
                    return true;
                }
                if self.app.focus == Focus::Console
                    && ctrl
                    && !shift
                    && !self.mods.alt_key()
                    && event.physical_key == PhysicalKey::Code(KeyCode::Space)
                {
                    if !event.repeat {
                        self.app.request_console_suggestions(true);
                    }
                    return true;
                }
                return self
                    .app
                    .console_key(&event.logical_key, self.mods, event.repeat);
            }
        }
        if self.app.focus == Focus::Inlay && self.app.ui.palette.get_untracked().is_empty() {
            let cmd = match event.logical_key {
                Key::Named(K::Escape) => "inlayClose",
                Key::Named(K::ArrowDown) => "inlayNext",
                Key::Named(K::ArrowUp) => "inlayPrev",
                Key::Named(K::Home) => "inlayFirst",
                Key::Named(K::End) => "inlayLast",
                Key::Named(K::Enter) if ctrl => "inlayApply",
                Key::Named(K::Enter) => "inlayJump",
                Key::Named(K::F12) => "inlayOpen",
                _ if ctrl && shift && name == "i" => "inlayClose",
                _ if ctrl && shift && name == "p" => "commands",
                _ => return false,
            };
            self.command(cmd);
            return true;
        }
        if self.app.focus == Focus::Hierarchy && self.app.ui.palette.get_untracked().is_empty() {
            let cmd = match event.logical_key {
                Key::Named(K::Escape) => "hierarchyClose",
                Key::Named(K::ArrowDown) => "hierarchyDown",
                Key::Named(K::ArrowUp) => "hierarchyUp",
                Key::Named(K::ArrowLeft) => "hierarchyLeft",
                Key::Named(K::ArrowRight) => "hierarchyRight",
                Key::Named(K::Home) => "hierarchyFirst",
                Key::Named(K::End) => "hierarchyLast",
                Key::Named(K::Enter) if shift => "hierarchyRefocus",
                Key::Named(K::Enter) if ctrl => "hierarchyDefinition",
                Key::Named(K::Enter) => "hierarchyOpen",
                Key::Named(K::F12) => "hierarchyDefinition",
                Key::Named(K::F4) => {
                    if shift {
                        "hierarchyPrevSite"
                    } else {
                        "hierarchyNextSite"
                    }
                }
                Key::Named(K::Tab) => "hierarchySwitch",
                _ if self.mods.alt_key()
                    && shift
                    && event.physical_key == PhysicalKey::Code(KeyCode::KeyH) =>
                {
                    "hierarchySwitch"
                }
                _ if event.physical_key == PhysicalKey::Code(KeyCode::Space) => "hierarchyToggle",
                _ if ctrl && shift && name == "p" => "commands",
                _ => return false,
            };
            self.command(cmd);
            return true;
        }
        // The command picker owns Ctrl+Shift+H while it is open. Dispatch
        // before the global Replace in Files accelerator consumes the chord.
        if self.app.terminal_recent_open()
            && let Some(op) = self.app.ui.palette.with_untracked(|mode| {
                recent_command_shortcut(mode, &event.logical_key, event.physical_key, self.mods)
            })
        {
            if !event.repeat
                && let Err(e) = self.app.terminal_recent_shortcut(op)
            {
                self.app.status(e);
            }
            return true;
        }
        if ctrl
            && shift
            && !self.mods.alt_key()
            && event.physical_key == PhysicalKey::Code(KeyCode::KeyH)
        {
            self.command("replaceFiles");
            return true;
        }
        if ctrl && shift && !self.mods.alt_key() && name == "x" && !self.app.auxiliary {
            if !event.repeat {
                self.command("workbench.view.extensions");
            }
            return true;
        }
        if ctrl && shift && name == "m" {
            self.command("problems");
            return true;
        }
        if self.app.ui.palette.get_untracked().is_empty() {
            if ctrl
                && shift
                && !self.mods.alt_key()
                && event.physical_key == PhysicalKey::Code(KeyCode::KeyY)
            {
                if !event.repeat {
                    self.command("outlineFocus");
                }
                return true;
            }
            if self.app.focus == Focus::Overview
                && self.app.panel == "scm"
                && self.app.ui.scm.overview.open.get_untracked()
                && let Some(cmd) = overview_key(
                    &event.logical_key,
                    self.mods,
                    self.app
                        .ui
                        .scm
                        .overview
                        .query
                        .with_untracked(|s| !s.is_empty()),
                )
            {
                if !event.repeat || !matches!(event.logical_key, Key::Named(K::Escape | K::Enter)) {
                    self.command(cmd);
                }
                return true;
            }
            if self.app.focus == Focus::Refs
                && self.app.panel == "scm"
                && self.app.ui.scm.artifacts.open.get_untracked()
                && let Some(cmd) = artifact_key(
                    &event.logical_key,
                    self.mods,
                    self.app
                        .ui
                        .scm
                        .artifacts
                        .query
                        .with_untracked(|s| !s.is_empty()),
                )
            {
                if !event.repeat
                    || !matches!(cmd, "gitRefsSwitch" | "gitRefsOpen" | "gitRefsEscape")
                {
                    self.command(cmd);
                }
                return true;
            }
            if self.app.focus == Focus::Outline
                && self.app.panel == "explorer"
                && self.app.outline.options.open
                && let Some(cmd) = outline_key(&event.logical_key, self.mods)
            {
                if !event.repeat || !matches!(cmd, "outlineOpen" | "outlineSide" | "outlineEscape")
                {
                    self.command(cmd);
                }
                return true;
            }
        }
        if self.app.focus == Focus::Problems
            && self.app.ui.tools.panel_kind.get_untracked() == "problems"
            && self.app.ui.palette.get_untracked().is_empty()
        {
            let Some(command) =
                problem_key(&event.logical_key, event.physical_key, self.mods, &name)
            else {
                return false;
            };
            if !event.repeat || !matches!(command, "problemOpen" | "problemSide" | "problemFix") {
                self.command(command)
            }
            return true;
        }
        if ctrl
            && shift
            && !self.mods.alt_key()
            && event.physical_key == PhysicalKey::Code(KeyCode::Digit5)
            && self.app.ui.palette.get_untracked().is_empty()
        {
            if !event.repeat {
                self.command("splitTerm");
            }
            return true;
        }
        if matches!(self.app.focus, Focus::Terminal | Focus::TermFind) {
            let searching = self.app.focus == Focus::TermFind;
            if self.app.bottom.side() >= panel::EDITOR_SIDE && ctrl && !self.mods.alt_key() {
                if !shift && name == "w" {
                    if !event.repeat {
                        self.finish_terminal_gesture();
                        self.command("close");
                    }
                    return true;
                }
                if name == "tab" {
                    self.finish_terminal_gesture();
                    self.command(if shift { "prev" } else { "next" });
                    return true;
                }
            }
            if !searching
                && !shift
                && !self.mods.alt_key()
                && self.term_capture.is_none()
                && !self.term_drag
            {
                // A translated key event can carry a period without a US
                // period scan code. Keep both layouts and physical keys usable.
                if ctrl
                    && (event.physical_key == PhysicalKey::Code(KeyCode::Period)
                        || name == "."
                        || matches!(&event.key_without_modifiers, Key::Character(c) if c == "."))
                {
                    if !event.repeat {
                        self.command("termShowQuickFixes");
                    }
                    return true;
                }
                if ctrl
                    && event.physical_key == PhysicalKey::Code(KeyCode::Space)
                    && self.app.term_suggest_shortcut(event.repeat)
                {
                    return true;
                }
                if !ctrl && self.app.term_suggest_key(&event.logical_key, event.repeat) {
                    if matches!(event.logical_key, Key::Named(K::Tab | K::Enter)) {
                        self.suggest_accept_key = Some(event.physical_key);
                    }
                    return true;
                }
            }
            if ctrl
                && !self.mods.alt_key()
                && shift
                && event.physical_key == PhysicalKey::Code(KeyCode::KeyR)
            {
                if !event.repeat {
                    self.command("termHistory");
                }
                return true;
            }
            if ctrl
                && !shift
                && !self.mods.alt_key()
                && event.physical_key == PhysicalKey::Code(KeyCode::KeyF)
            {
                self.command("termFind");
                return true;
            }
            if ctrl
                && !shift
                && !self.mods.alt_key()
                && matches!(event.logical_key, Key::Named(K::ArrowUp | K::ArrowDown))
            {
                self.command(if event.logical_key == K::ArrowUp {
                    "termMarkPrev"
                } else {
                    "termMarkNext"
                });
                return true;
            }
            if !searching
                && self.app.ui.tools.find.open.get_untracked()
                && event.logical_key == K::F3
            {
                self.command(if shift { "termPrev" } else { "termNext" });
                return true;
            }
            if searching {
                let action = match event.logical_key {
                    Key::Named(K::Escape) => Some("termFindClose"),
                    Key::Named(K::Enter) if ctrl && !shift && !self.mods.alt_key() => {
                        Some("termOpenMatch")
                    }
                    Key::Named(K::Enter | K::F3) => {
                        Some(if shift { "termPrev" } else { "termNext" })
                    }
                    _ if !ctrl && self.mods.alt_key() => match event.physical_key {
                        PhysicalKey::Code(KeyCode::KeyC) => Some("termCase"),
                        PhysicalKey::Code(KeyCode::KeyW) => Some("termWord"),
                        PhysicalKey::Code(KeyCode::KeyR) => Some("termRegex"),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(action) = action {
                    self.command(action);
                    return true;
                }
            } else if self.app.ui.tools.find.open.get_untracked() && event.logical_key == K::Escape
            {
                if !self.app.clear_term_selection() {
                    self.command("termFindClose");
                }
                return true;
            }
            if self.app.bottom.split()
                && self.mods.alt_key()
                && !ctrl
                && !shift
                && matches!(event.logical_key, Key::Named(K::ArrowLeft | K::ArrowRight))
            {
                self.command(if event.logical_key == K::ArrowLeft {
                    "leftTerm"
                } else {
                    "rightTerm"
                });
                return true;
            }
            if ctrl
                && !shift
                && !self.mods.alt_key()
                && matches!(event.logical_key, Key::Named(K::PageUp | K::PageDown))
            {
                self.command(if event.logical_key == K::PageUp {
                    "prevTerm"
                } else {
                    "nextTerm"
                });
                return true;
            }
            if self.app.auxiliary && ctrl && !shift && !self.mods.alt_key() && name == "p" {
                if !event.repeat {
                    self.command("termQuick");
                }
                return true;
            }
            if ctrl && shift && name == "p" {
                self.command("commands");
                return true;
            }
            return if searching {
                false
            } else {
                self.terminal_key(event, ctrl, shift, &name)
            };
        }
        let palette = !self.app.ui.palette.get_untracked().is_empty();
        if palette
            && self
                .app
                .ui
                .palette
                .with_untracked(|p| matches!(p.as_str(), "codeActions" | "rename"))
            && shift
            && !ctrl
            && !self.mods.alt_key()
            && event.logical_key == K::Enter
            && !self.palette_preedit
        {
            if !event.repeat {
                self.suggest_accept_key = Some(event.physical_key);
                let action = self.app.ui.choices.with_untracked(|items| {
                    items.get(self.app.choice).and_then(ui::refactor_preview)
                });
                if let Some((cmd, _)) = action
                    && let Err(error) = self.app.act(Action::Cmd(cmd))
                {
                    self.app.status(error);
                }
            }
            return true;
        }
        if palette && self.app.terminal_quick_open() {
            if self.palette_preedit {
                return false;
            }
            if let Some(op) =
                quick_terminal_shortcut(&event.logical_key, ctrl, shift, self.mods.alt_key())
            {
                if !event.repeat {
                    // A held Enter must not submit a command to the newly focused shell.
                    self.suggest_accept_key = Some(event.physical_key);
                    if let Err(error) = self.app.terminal_quick_key(op) {
                        self.app.status(error);
                    }
                }
                return true;
            }
            if matches!(event.logical_key, Key::Named(K::Enter)) {
                return true;
            }
        }
        if palette && self.app.terminal_recent_open() {
            if event.repeat && matches!(event.logical_key, Key::Named(K::Enter | K::Escape)) {
                return true;
            }
            let mode = self.app.ui.palette.get_untracked();
            if !self.mods.alt_key() && mode != "termRecentEdit" {
                let op = if ctrl && !shift && name == "f" {
                    Some(RecentOp::Fuzzy)
                } else if ctrl && !shift && name == "p" {
                    Some(RecentOp::Pin)
                } else if !ctrl && shift && event.logical_key == K::Delete {
                    Some(RecentOp::Remove)
                } else {
                    None
                };
                if let Some(op) = op {
                    if !event.repeat
                        && let Err(e) = self.app.terminal_recent_shortcut(op)
                    {
                        self.app.status(e);
                    }
                    return true;
                }
            }
        }
        if palette
            && ctrl
            && !shift
            && !self.mods.alt_key()
            && event.logical_key == K::Enter
            && self.app.ui.palette.get_untracked() == "termHistory"
        {
            if !event.repeat {
                self.command("termHistoryOutput");
            }
            return true;
        }
        if !palette
            && self.app.snapshot_open()
            && matches!(
                self.app.focus,
                Focus::SnapshotFind | Focus::Diff | Focus::Code
            )
            && self.snapshot_key(event, ctrl, shift)
        {
            return true;
        }
        if palette
            && ctrl
            && event.logical_key == K::Enter
            && self.app.ui.palette.get_untracked() == "gitHistoryRefs"
        {
            if !event.repeat
                && let Err(error) = self.app.apply_history_refs()
            {
                self.app.status(error);
            }
            return true;
        }
        if palette
            && ctrl
            && event.logical_key == K::Enter
            && self.app.ui.palette.get_untracked() == "crumbFiles"
        {
            let selected = self
                .app
                .ui
                .choices
                .with_untracked(|items| items.get(self.app.choice).map(|i| i.action.clone()));
            if let Some(Action::Cmd(cmd)) = selected {
                self.command(&cmd.replacen("crumb:pick:", "crumb:side:", 1));
            }
            return true;
        }
        if palette
            && matches!(
                self.app.ui.palette.get_untracked().as_str(),
                "crumbFiles" | "crumbSymbols"
            )
            && (ctrl || self.app.ui.filter.with_untracked(String::is_empty))
            && matches!(event.logical_key, Key::Named(K::ArrowLeft | K::ArrowRight))
        {
            if let Err(error) = self.app.shift_crumb(event.logical_key == K::ArrowLeft) {
                self.app.status(error);
            }
            return true;
        }
        if self.app.merge_visible()
            && !palette
            && matches!(self.app.focus, Focus::Diff | Focus::Code)
            && ctrl
            && !self.mods.alt_key()
        {
            let cmd = match event.physical_key {
                PhysicalKey::Code(KeyCode::KeyZ) if shift => Some("mergeRedo"),
                PhysicalKey::Code(KeyCode::KeyZ) => Some("mergeUndo"),
                PhysicalKey::Code(KeyCode::KeyY) => Some("mergeRedo"),
                PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter) => Some("mergeApply"),
                _ => None,
            };
            if let Some(cmd) = cmd {
                if !event.repeat {
                    self.command(cmd);
                }
                return true;
            }
        }
        if !palette
            && self.app.merge_visible()
            && matches!(self.app.focus, Focus::Diff | Focus::Code)
            && self.merge_key(event, ctrl, shift)
        {
            return true;
        }
        if !palette
            && self.app.diff_open()
            && self.mods.alt_key()
            && !ctrl
            && !shift
            && matches!(event.logical_key, Key::Named(K::PageUp | K::PageDown))
        {
            self.command(
                match (self.app.merge_open(), event.logical_key == K::PageUp) {
                    (true, true) => "mergePrev",
                    (true, false) => "mergeNext",
                    (false, true) => "gitDiffPrev",
                    (false, false) => "gitDiffNext",
                },
            );
            return true;
        }
        if !palette && !self.app.diff_open() && event.logical_key == K::F3 {
            self.command(if self.mods.alt_key() {
                if shift { "prevChange" } else { "nextChange" }
            } else if self.app.ui.needle.get_untracked().is_empty() {
                "find"
            } else if shift {
                "previousMatch"
            } else {
                "match"
            });
            return true;
        }
        if !palette {
            let cmd = match event.logical_key {
                Key::Named(K::F5) if ctrl && shift && !self.mods.alt_key() => Some("debugRestart"),
                Key::Named(K::F5) if shift => Some("debugStop"),
                Key::Named(K::F5) => Some("debugStart"),
                Key::Named(K::F6) => Some("debugPause"),
                Key::Named(K::F9) if shift && !ctrl && !self.mods.alt_key() => Some("debugInline"),
                Key::Named(K::F9) => Some("debugBreak"),
                Key::Named(K::F10) if ctrl && !shift && !self.mods.alt_key() => {
                    Some("debugRunToCursor")
                }
                Key::Named(K::F10) => Some("debugNext"),
                Key::Named(K::F11) if ctrl && !shift && !self.mods.alt_key() => {
                    Some("debugStepIntoTarget")
                }
                Key::Named(K::F11) if shift => Some("debugOut"),
                Key::Named(K::F11) => Some("debugIn"),
                _ if ctrl && shift && name == "d" => Some("debug"),
                _ => None,
            };
            if let Some(cmd) = cmd {
                if !event.repeat {
                    self.command(cmd);
                }
                return true;
            }
        }
        if !palette
            && !ctrl
            && !shift
            && matches!(event.logical_key, Key::Named(K::ArrowUp | K::ArrowDown))
            && self
                .app
                .commit_message_key(event.logical_key == K::ArrowUp, self.mods.alt_key())
        {
            return true;
        }
        if self.app.focus == Focus::Commit && event.logical_key == K::Enter {
            if ctrl {
                self.command("gitCommit");
            }
            return true;
        }
        if self.app.diff_open()
            && !palette
            && (event.logical_key == K::Escape || (ctrl && name == "w"))
        {
            self.command("closeDiff");
            return true;
        }
        if ctrl && !self.mods.alt_key() && !palette {
            let cmd = match event.physical_key {
                PhysicalKey::Code(KeyCode::Backslash) => Some(if shift { "join" } else { "split" }),
                PhysicalKey::Code(KeyCode::Digit1) => Some("leftPane"),
                PhysicalKey::Code(KeyCode::Digit2) => Some("rightPane"),
                PhysicalKey::Code(KeyCode::BracketLeft) if shift => Some("fold"),
                PhysicalKey::Code(KeyCode::BracketRight) if shift => Some("unfold"),
                _ => None,
            };
            if let Some(cmd) = cmd {
                self.command(cmd);
                return true;
            }
        }
        if event.logical_key == K::F8 {
            self.command(match (self.mods.alt_key(), shift) {
                (true, true) => "editor.action.marker.prev",
                (true, false) => "editor.action.marker.next",
                (false, true) => "prevProblem",
                (false, false) => "nextProblem",
            });
            return true;
        }
        if !ctrl && !shift && self.mods.alt_key() && event.logical_key == K::ArrowLeft {
            self.command("back");
            return true;
        }
        let reference_list = self.reference_list_input();
        if self.app.focus == Focus::Code && !self.app.diff_open() && !reference_list {
            // Numpad navigation and remote keyboards may carry a different
            // physical scancode for the same logical arrow.
            if !ctrl
                && shift
                && self.mods.alt_key()
                && matches!(event.logical_key, Key::Named(K::ArrowLeft | K::ArrowRight))
            {
                self.command(if event.logical_key == K::ArrowLeft {
                    "shrinkSelection"
                } else {
                    "expandSelection"
                });
                return true;
            }
            if shift
                && ((ctrl && self.mods.alt_key())
                    || (!ctrl && !self.mods.alt_key() && self.app.column_selection_enabled()))
            {
                let cmd = match event.logical_key {
                    Key::Named(K::ArrowUp) => Some("boxUp"),
                    Key::Named(K::ArrowDown) => Some("boxDown"),
                    Key::Named(K::ArrowLeft) => Some("boxLeft"),
                    Key::Named(K::ArrowRight) => Some("boxRight"),
                    _ => None,
                };
                if let Some(cmd) = cmd {
                    self.command(cmd);
                    return true;
                }
            }
            let edit = match event.physical_key {
                PhysicalKey::Code(KeyCode::KeyO) if ctrl && self.mods.alt_key() && !shift => {
                    Some("openLink")
                }
                PhysicalKey::Code(KeyCode::KeyU) if ctrl && self.mods.alt_key() && !shift => {
                    Some("documentLinks")
                }
                PhysicalKey::Code(KeyCode::KeyH) if shift && self.mods.alt_key() && !ctrl => {
                    Some("callHierarchy")
                }
                PhysicalKey::Code(KeyCode::KeyL) if shift && self.mods.alt_key() && !ctrl => {
                    Some("showCodeLens")
                }
                PhysicalKey::Code(KeyCode::KeyT) if shift && self.mods.alt_key() && !ctrl => {
                    Some("typeHierarchy")
                }
                PhysicalKey::Code(KeyCode::F7) if !self.mods.alt_key() && !ctrl => Some(if shift {
                    "highlightPrev"
                } else {
                    "highlightNext"
                }),
                PhysicalKey::Code(KeyCode::Semicolon) if ctrl && shift && !self.mods.alt_key() => {
                    Some("breadcrumbs")
                }
                PhysicalKey::Code(KeyCode::KeyI) if ctrl && self.mods.alt_key() && !shift => {
                    Some("insertSnippet")
                }
                PhysicalKey::Code(KeyCode::KeyI) if ctrl && shift && !self.mods.alt_key() => {
                    Some("inlayBrowse")
                }
                PhysicalKey::Code(KeyCode::KeyZ) if self.mods.alt_key() && !shift && !ctrl => {
                    Some("toggleWordWrap")
                }
                PhysicalKey::Code(KeyCode::Period) if ctrl && !shift && !self.mods.alt_key() => {
                    Some("codeActions")
                }
                PhysicalKey::Code(KeyCode::F1) if !ctrl && !shift && !self.mods.alt_key() => {
                    Some("hover")
                }
                PhysicalKey::Code(KeyCode::ArrowUp) if ctrl && self.mods.alt_key() && !shift => {
                    Some("multiAbove")
                }
                PhysicalKey::Code(KeyCode::ArrowDown) if ctrl && self.mods.alt_key() && !shift => {
                    Some("multiBelow")
                }
                PhysicalKey::Code(KeyCode::KeyD) if ctrl && !shift && !self.mods.alt_key() => {
                    Some("multiNext")
                }
                PhysicalKey::Code(KeyCode::KeyL) if ctrl && shift && !self.mods.alt_key() => {
                    Some("multiAll")
                }
                PhysicalKey::Code(KeyCode::KeyF) if self.mods.alt_key() && shift && !ctrl => {
                    Some("format")
                }
                PhysicalKey::Code(KeyCode::Period) if ctrl && shift && !self.mods.alt_key() => {
                    Some("symbols")
                }
                PhysicalKey::Code(KeyCode::ArrowUp) if self.mods.alt_key() && !ctrl => {
                    Some(if shift { "copyUp" } else { "lineUp" })
                }
                PhysicalKey::Code(KeyCode::ArrowDown) if self.mods.alt_key() && !ctrl => {
                    Some(if shift { "copyDown" } else { "lineDown" })
                }
                PhysicalKey::Code(KeyCode::Slash) if ctrl => Some("comment"),
                PhysicalKey::Code(KeyCode::KeyK) if ctrl && shift => Some("deleteLine"),
                PhysicalKey::Code(KeyCode::KeyL) if ctrl => Some("selectLine"),
                PhysicalKey::Code(KeyCode::KeyM) if ctrl => Some("matchBracket"),
                _ => None,
            };
            if let Some(cmd) = edit {
                self.command(cmd);
                return true;
            }
            if event.logical_key == K::F2 {
                self.command(if ctrl && shift && !self.mods.alt_key() {
                    "linkedEditing"
                } else {
                    "rename"
                });
                return true;
            }
            if ctrl
                && !self.mods.alt_key()
                && (event.physical_key == PhysicalKey::Code(KeyCode::Space)
                    || name == " "
                    || (!shift && name == "j"))
            {
                self.command("complete");
                return true;
            }
            if self.app.suggesting() && self.completion_key(event, false) {
                return true;
            }
            if event.logical_key == K::Escape && self.app.cancel_range_action() {
                return true;
            }
            if !ctrl && self.app.active().is_some_and(|(d, e)| e.snippet_active(d)) {
                let cmd = match event.physical_key {
                    PhysicalKey::Code(KeyCode::Tab) if !self.mods.alt_key() => {
                        Some(if shift { "snippetPrev" } else { "snippetNext" })
                    }
                    PhysicalKey::Code(KeyCode::Escape) => Some("snippetCancel"),
                    PhysicalKey::Code(KeyCode::BracketRight) if self.mods.alt_key() => {
                        Some("snippetChoice")
                    }
                    PhysicalKey::Code(KeyCode::BracketLeft) if self.mods.alt_key() => {
                        Some("snippetChoicePrev")
                    }
                    _ => None,
                };
                if let Some(cmd) = cmd {
                    self.command(cmd);
                    return true;
                }
            }
        }
        if ctrl && !self.mods.alt_key() {
            let cmd = match (name.as_str(), shift) {
                ("n", false) => "new",
                ("r", false) => "recent",
                ("o", false) => "open",
                ("o", true) => "folder",
                ("s", false) => "save",
                ("s", true) => "saveAs",
                ("p", true) => "commands",
                ("p", false) => "quick",
                ("f", true) => "search",
                ("f", false) => "find",
                ("h", _) => "replace",
                ("g", true) => "scm",
                ("g", false) => "goto",
                ("e", true) => "explorer",
                ("b", true) => "taskBuild",
                ("b", false) => "sidebar",
                ("t", false) => "workspaceSymbols",
                ("w", _) => "close",
                ("tab", false) => "next",
                ("tab", true) => "prev",
                _ => "",
            };
            if !cmd.is_empty() {
                self.command(cmd);
                return true;
            }
            if self.app.focus == Focus::Code && !self.app.diff_open() && !reference_list {
                match name.as_str() {
                    "a" => {
                        self.app.hide_suggestions();
                        if let Some((doc, ed)) = self.app.active() {
                            ed.select_all(doc);
                            self.app.render(true);
                        }
                        return true;
                    }
                    "c" | "v" | "x" => {
                        if let Err(e) = self.clipboard(&name) {
                            self.app.status(e);
                        }
                        return true;
                    }
                    "z" | "y" => {
                        self.command(if name == "y" || shift { "redo" } else { "undo" });
                        return true;
                    }
                    _ => {}
                }
            }
        }
        if event.logical_key == K::Escape {
            if self.app.focus == Focus::Code
                && let Some((_, ed)) = self.app.active()
            {
                if ed.selection_count() > 1 {
                    self.command("multiClear");
                    return true;
                }
                ed.set_head(ed.head, false);
            }
            self.command("dismiss");
            return true;
        }
        if !self.app.ui.palette.get_untracked().is_empty() {
            let count = self.app.ui.choices.with_untracked(Vec::len);
            match event.logical_key {
                _ if self.app.terminal_decorations_open()
                    && (event.physical_key == PhysicalKey::Code(KeyCode::Space)
                        || event.logical_key == K::Enter)
                    && !ctrl
                    && !self.mods.alt_key() =>
                {
                    if !event.repeat && count > 0 {
                        self.command("choose");
                    }
                    return true;
                }
                Key::Named(K::Enter) => {
                    if count > 0 {
                        self.command("choose");
                    }
                    return true;
                }
                Key::Named(K::ArrowUp | K::ArrowDown) if count > 0 => {
                    let delta = if event.logical_key == K::ArrowDown {
                        1
                    } else {
                        count - 1
                    };
                    self.app.choice = (self.app.choice + delta) % count;
                    self.app.choices();
                    return true;
                }
                _ => return false,
            }
        }
        if self.app.focus == Focus::Diff || (self.app.diff_open() && self.app.focus == Focus::Code)
        {
            return false;
        }
        if self.app.focus != Focus::Code {
            if matches!(
                self.app.focus,
                Focus::Search | Focus::SearchReplace | Focus::Include | Focus::Exclude
            ) {
                if !ctrl
                    && !shift
                    && !self.mods.alt_key()
                    && matches!(event.logical_key, Key::Named(K::ArrowUp | K::ArrowDown))
                {
                    self.app
                        .navigate_search_history(event.logical_key == K::ArrowUp);
                    return true;
                }
                if event.logical_key == K::Tab {
                    self.app.search_tab(shift);
                    return true;
                }
                if event.logical_key == K::Enter {
                    self.command(if self.app.focus == Focus::SearchReplace {
                        "previewFiles"
                    } else {
                        "searchRefresh"
                    });
                    return true;
                }
                return false;
            }
            if event.logical_key == K::Enter {
                self.command(if shift { "previousMatch" } else { "match" });
                return true;
            }
            if event.logical_key == K::Tab && self.app.ui.find_mode.get_untracked() == "replace" {
                self.app.focus(if self.app.focus == Focus::Replace {
                    Focus::Find
                } else {
                    Focus::Replace
                });
                return true;
            }
            return false;
        }
        if reference_list {
            // The reference tree shares Code's IME target but must never
            // forward text, deletion or navigation to the source document.
            return true;
        }
        let page = viewport::rows(self.app.bounds.height);
        let was_suggesting = self.app.suggesting();
        let Some((doc, ed)) = self.app.active() else {
            return false;
        };
        let motion = match event.logical_key {
            Key::Named(K::ArrowLeft) => Some(if ctrl { Motion::WordLeft } else { Motion::Left }),
            Key::Named(K::ArrowRight) => Some(if ctrl {
                Motion::WordRight
            } else {
                Motion::Right
            }),
            Key::Named(K::ArrowUp) => Some(Motion::Up),
            Key::Named(K::ArrowDown) => Some(Motion::Down),
            Key::Named(K::Home) => Some(if ctrl { Motion::Start } else { Motion::Home }),
            Key::Named(K::End) => Some(if ctrl { Motion::Finish } else { Motion::End }),
            Key::Named(K::PageUp) => Some(Motion::PageUp),
            Key::Named(K::PageDown) => Some(Motion::PageDown),
            _ => None,
        };
        if let Some(m) = motion {
            ed.move_cursor(doc, m, shift, page);
            self.app.hide_suggestions();
            self.app.render(true);
            return true;
        }
        match event.logical_key {
            Key::Named(K::Enter) => ed.newline(doc),
            Key::Named(K::Backspace) => ed.backspace(doc),
            Key::Named(K::Delete) => ed.delete(doc),
            Key::Named(K::Tab) => ed.indent(doc, shift),
            _ => {
                if let Some(s) = event.text.as_deref()
                    && !s.is_empty()
                    && !s.chars().any(char::is_control)
                    && (ctrl == self.mods.alt_key())
                {
                    let revision = doc.revision;
                    ed.type_text(doc, s);
                    if revision == doc.revision {
                        self.app.hide_suggestions();
                        self.app.render(true);
                        return true;
                    }
                } else {
                    return false;
                }
            }
        }
        let auto = event
            .text
            .as_deref()
            .is_some_and(|s| automatic_completion(doc, ed, s, was_suggesting));
        self.app.edited();
        if auto {
            self.app.suggest(true);
        }
        true
    }
    fn in_rect(&self, r: Rect) -> bool {
        let (x, y) = self.pointer;
        x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
    }
    fn terminal_side(&self) -> Option<usize> {
        if !self.app.any_terminal_visible() || !self.app.ui.palette.get_untracked().is_empty() {
            return None;
        }
        (0..panel::TERM_SIDES).find(|&i| {
            self.app.visible_terminal_index(i).is_some() && self.in_rect(self.app.bottom.bounds[i])
        })
    }
    fn finish_terminal_gesture(&mut self) {
        self.slider_press = false;
        self.app.end_terminal_slider_drag();
        if let Some(capture) = self.term_capture.take() {
            self.app
                .cancel_term_mouse(capture, self.pointer, terminal_modifiers(self.mods));
        }
        if std::mem::take(&mut self.term_drag) {
            self.app.finish_term_selection();
        }
        self.selection_scroll = 0.;
    }

    fn release_obscured_terminal(&mut self) {
        if self.term_drag && !self.app.bottom.selecting() {
            self.term_drag = false;
            self.selection_scroll = 0.;
            self.term_clicks.last = None;
        }
        if (self.term_capture.is_some() || self.term_drag)
            && (self.app.focus != Focus::Terminal
                || !self.app.active_terminal_visible()
                || !self.app.ui.palette.get_untracked().is_empty()
                || self.app.process_open()
                || self.app.ui.tools.menu.with_untracked(Option::is_some)
                || self.app.ui.scm.history_menu.get_untracked().is_some()
                || self.app.ui.gutter.with_untracked(Option::is_some))
        {
            self.finish_terminal_gesture();
        }
    }

    fn terminal_press_or_release(&mut self, button: Button, state: ElementState) -> bool {
        // Optional timing diagnostics for desktop input issues. Do not log
        // coordinates, terminal contents, or keystrokes.
        #[cfg(debug_assertions)]
        if (self.term_drag || self.term_capture.is_some() || self.terminal_side().is_some())
            && std::env::var_os("DEVET_TRACE_TERMINAL_MOUSE").is_some()
        {
            let prior = self
                .term_clicks
                .last
                .map(|(t, _, _, n)| (n, t.elapsed().as_millis()));
            eprintln!("Terminal mouse {button:?} {state:?}, previous click (count, ms) {prior:?}");
        }
        if state == ElementState::Pressed
            && (button != Button::Left || self.terminal_side().is_none())
        {
            self.term_clicks.last = None;
        }
        // The press owns the complete gesture, even over the other terminal,
        // the editor, or the window margin. Ignore chorded mouse buttons.
        if let Some(capture) = self.term_capture {
            if state == ElementState::Released && capture.button == button {
                self.term_capture = None;
                self.app
                    .term_mouse_up(capture, self.pointer, terminal_modifiers(self.mods));
                self.selection_scroll = 0.;
            }
            return true;
        }
        if self.term_drag {
            if state == ElementState::Released && button == Button::Left {
                self.app.extend_term_selection(self.pointer);
                self.term_drag = false;
                self.selection_scroll = 0.;
                self.app.release_term_selection();
            }
            return true;
        }
        if state != ElementState::Pressed
            || self.drag
            || self.map_drag
            || self.over_popup()
            || self.app.over_hover(self.pointer)
        {
            return false;
        }
        let Some(side) = self.terminal_side() else {
            return false;
        };
        self.clicks.last = None;
        self.column_anchor = None;
        self.unit = None;
        self.app.dismiss_hover();
        self.app.hide_suggestions();
        if button == Button::Left && self.app.press_terminal_scrollbar(side, self.pointer) {
            self.term_clicks.last = None;
            self.slider_press = true;
            return true;
        }
        // Revalidate an existing target before looking up another one. PTY
        // output between hover and click must not silently redirect a link.
        if button == Button::Left
            && link_modifier(self.mods)
            && !self.app.over_terminal_sticky(side, self.pointer)
            && self.app.terminal_hint_hit(side, self.pointer).is_none()
            && (self.app.has_terminal_link(side)
                || self.app.hover_terminal_link(Some((side, self.pointer))))
        {
            self.term_clicks.last = None;
            if let Err(error) = self.app.follow_terminal_link(side, self.pointer) {
                self.app.status(error);
            }
            return true;
        }
        if let Some(capture) =
            self.app
                .term_mouse_down(side, self.pointer, button, terminal_modifiers(self.mods))
        {
            self.term_clicks.last = None;
            self.term_capture = Some(capture);
            return true;
        }
        if button == Button::Left {
            let Some(id) = self.app.bottom.session_id(side) else {
                return false;
            };
            let view = self.app.ui.tools.panes[side].link_view();
            // Cursor redraws can change the PTY revision between two clicks.
            // Only a move to a different viewport or session breaks the sequence.
            let clicks = self.term_clicks.next(
                Instant::now(),
                (id, view.top as u64, side == 1),
                self.pointer,
            );
            self.term_drag = true;
            self.app.start_term_selection(
                side,
                self.pointer,
                clicks,
                terminal_modifiers(self.mods),
            );
            return true;
        }
        false
    }

    fn over_popup(&self) -> bool {
        self.app.over_preview(self.pointer)
            || self.over_completions()
            || self.app.over_embedded_help(self.pointer)
    }

    fn over_completions(&self) -> bool {
        if !self.app.suggesting() {
            return false;
        }
        if self.app.embedded_suggestion_active() {
            return self
                .app
                .embedded_popup_bounds()
                .is_some_and(|r| self.in_rect(r));
        }
        if self.app.terminal_editor_id().is_some() {
            return false;
        }
        let mut r = self.app.ui.tools.popup_bounds.get_untracked();
        r.x += self.app.bounds.x;
        r.y += self.app.bounds.y;
        self.in_rect(r)
    }

    fn search_editor_key(&mut self, event: &KeyEvent) -> bool {
        let focus = self.app.focus;
        let sidebar = matches!(
            focus,
            Focus::Search | Focus::SearchReplace | Focus::Include | Focus::Exclude
        );
        if sidebar {
            if self.app.panel != "searching" {
                return false;
            }
        } else if !matches!(
            focus,
            Focus::Code
                | Focus::EditorQuery
                | Focus::EditorContext
                | Focus::EditorInclude
                | Focus::EditorExclude
        ) || self.app.diff_open()
            || self.app.terminal_editor_id().is_some()
            || !self.app.is_search_editor()
        {
            return false;
        }
        let bar = self.app.ui.search_editor;
        if !sidebar && focus != Focus::Code && !self.mods.alt_key() {
            let primary = self.mods.control_key() || self.mods.meta_key();
            let shift = self.mods.shift_key();
            if (!primary && event.logical_key == K::Tab)
                || (primary
                    && !shift
                    && matches!(event.logical_key, Key::Named(K::ArrowUp | K::ArrowDown)))
            {
                self.app.focus(search_editor_tab(
                    focus,
                    bar.details(),
                    shift || event.logical_key == K::ArrowUp,
                ));
                return true;
            }
        }
        if !sidebar && self.mods.is_empty() && event.logical_key == K::Escape {
            let running = bar.running();
            if running && !event.repeat {
                self.command("searchEditor.cancel");
            }
            if focus != Focus::Code {
                self.app.focus(Focus::Code);
                return true;
            }
            return running;
        }
        let Some(cmd) = search_editor_shortcut(event, self.mods, focus) else {
            return false;
        };
        if !event.repeat
            || matches!(
                cmd,
                "searchEditor.previous"
                    | "searchEditor.next"
                    | "searchEditor.moreContext"
                    | "searchEditor.lessContext"
                    | "searchEditor.historyPrevious"
                    | "searchEditor.historyNext"
            )
        {
            self.command(cmd);
        }
        true
    }

    // Wait for pointer-up so selection drags and clicks in a replaced result
    // document never follow a location. The existing click tracker invalidates
    // the count on movement, scrolling, keyboard input and focus changes.
    fn finish_search_click(&mut self) -> bool {
        let Some(byte) = self.search_press.take() else {
            return false;
        };
        let Some((_, (id, revision, right), origin, clicks)) = self.clicks.last else {
            return false;
        };
        let r = self.app.bounds;
        if !self.mods.is_empty()
            || self.app.focus != Focus::Code
            || !self.in_rect(r)
            || right != self.app.panes.right
            || !self.app.is_search_editor()
            || self.app.diff_open()
            || self.app.terminal_editor_id().is_some()
            || !self.app.ui.palette.with_untracked(String::is_empty)
            || (origin.0 - self.pointer.0).abs() > 4.
            || (origin.1 - self.pointer.1).abs() > 4.
        {
            return false;
        }
        let Some((doc, ed)) = self.app.active() else {
            return false;
        };
        if (doc.id, doc.revision) != (id, revision)
            || viewport::selection_byte(doc, ed, origin.0 - r.x, origin.1 - r.y) != byte
        {
            return false;
        }
        if self.app.search_editor_click(byte, clicks) {
            self.clicks.last = None;
            return true;
        }
        false
    }

    fn over_code(&self) -> bool {
        self.app.terminal_editor_id().is_none()
            && !self.app.diff_open()
            && self.app.tabs.active.is_some()
            && self.app.ui.palette.get_untracked().is_empty()
            && (self.in_rect(self.app.bounds) || self.over_peer())
    }

    fn over_peer(&self) -> bool {
        self.app.terminal_editor_id().is_none()
            && self.app.panes.other.is_some()
            && self.in_rect(self.app.panes.bounds)
    }

    fn place(&mut self, extend: bool) {
        let r = self.app.bounds;
        let (x, y) = (self.pointer.0 - r.x, self.pointer.1 - r.y);
        if self.app.ui.viewport.in_zone(y) {
            return;
        }
        let covered = self.app.ui.viewport.pinned(y).is_some();
        if let Some((doc, ed)) = self.app.active() {
            if y < 0. || covered {
                ed.top = ed.top.saturating_sub(1);
            }
            if let Some(unit) = &self.unit {
                let at = viewport::selection_byte(doc, ed, x, y);
                unit.drag(ed, doc, at);
            } else if let Some(from) = self.column_anchor {
                let to = viewport::column_point(ed, x, y);
                ed.column_select(doc, from, to);
            } else {
                let byte = viewport::hit(doc, ed, x, y);
                ed.set_head_on_row(doc, byte, viewport::row_under(ed, y), extend);
            }
            self.app.render(true);
        }
    }

    fn update_hot_link(&mut self) -> bool {
        let held = link_modifier(self.mods) && self.term_capture.is_none();
        let terminal = if self.term_capture.is_none()
            && !self.slider_press
            && !self.drag
            && !self.map_drag
            && !self.term_drag
            && !self.over_popup()
            && !self.app.process_open()
            && self.app.ui.tools.menu.with_untracked(Option::is_none)
            && !self.app.over_hover(self.pointer)
            && self.app.ui.scm.history_menu.get_untracked().is_none()
            && !self.app.ui.gutter.with_untracked(Option::is_some)
        {
            self.terminal_side().map(|side| (side, self.pointer))
        } else {
            None
        };
        let over_bar = self.app.hover_terminal_scrollbar(terminal);
        let terminal = terminal.filter(|&(side, point)| {
            !over_bar && self.app.terminal_hint_hit(side, point).is_none()
        });
        let sticky = terminal.filter(|&(side, point)| self.app.over_terminal_sticky(side, point));
        self.app.hover_terminal_sticky(sticky.map(|(side, _)| side));
        self.app
            .hover_terminal_guide(terminal.filter(|_| sticky.is_none()));
        self.app
            .hover_terminal_link(terminal.filter(|_| held && sticky.is_none()));
        let point = (self.definition_idle()
            && self.over_code()
            && !self.over_popup()
            && !self.app.over_hover(self.pointer)
            && self.editor_modifiers(self.over_peer()).0)
            .then(|| {
                let peer = self.over_peer();
                let r = if peer {
                    self.app.panes.bounds
                } else {
                    self.app.bounds
                };
                (peer, self.pointer.0 - r.x, self.pointer.1 - r.y)
            });
        self.app.hot_link(point);
        over_bar
    }

    fn intercept_slider(&mut self, event: &WindowEvent, scale: f64) -> bool {
        if !self.slider_press {
            return false;
        }
        match event {
            WindowEvent::PointerMoved { position, .. } => {
                self.pointer = (position.x / scale, position.y / scale);
                self.app.drag_terminal_slider(self.pointer);
                true
            }
            WindowEvent::PointerButton {
                state,
                position,
                button,
                ..
            } => {
                if button.clone().mouse_button() == Some(MouseButton::Left) {
                    // A fresh press can follow a release outside the window.
                    self.slider_press = false;
                    self.pointer = (position.x / scale, position.y / scale);
                    if *state == ElementState::Released && self.app.terminal_slider_dragging() {
                        self.app.drag_terminal_slider(self.pointer);
                    }
                    self.app.end_terminal_slider_drag();
                    self.update_hot_link();
                    return *state == ElementState::Released;
                }
                true
            }
            WindowEvent::MouseWheel { .. } => true,
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                self.app.end_terminal_slider_drag();
                event.logical_key == K::Escape
            }
            _ => false,
        }
    }

    fn intercept(&mut self, event: &WindowEvent, scale: f64) -> bool {
        // Wingy replays held keys when a window gains focus on Windows
        // and X11. Those presses can carry text, but are not new input.
        // Let releases through to clear held-key state on focus loss.
        if let WindowEvent::KeyboardInput {
            event,
            is_synthetic: true,
            ..
        } = event
            && event.state == ElementState::Pressed
        {
            return true;
        }
        if let WindowEvent::Ime(Ime::Commit(text)) = event
            && self.app.focus == Focus::Code
            && self.app.ui.palette.with_untracked(String::is_empty)
            && !text.is_empty()
        {
            let before = self.app.signature_before_input();
            let handled = self.dispatch_input(event, scale);
            self.app.signature_after_input(before, Some(text));
            return handled;
        }
        self.dispatch_input(event, scale)
    }

    fn dispatch_input(&mut self, event: &WindowEvent, scale: f64) -> bool {
        if let WindowEvent::PointerButton {
            state: ElementState::Pressed,
            position,
            ..
        } = event
            && self.app.signature_active()
            && !self
                .app
                .over_embedded_help((position.x / scale, position.y / scale))
        {
            self.app.dismiss_embedded_help();
        }
        if self.intercept_definition(event, scale) {
            return true;
        }
        // Glory owns normal clicks. An Explorer drag suppresses just the
        // resulting activation, while still forwarding the button release.
        if let WindowEvent::PointerButton {
            state: ElementState::Pressed,
            button,
            ..
        } = event
        {
            self.explorer_prefix = None;
            self.reference_prefix = None;
            self.search_press = None;
            let primary = button.clone().mouse_button() == Some(MouseButton::Left)
                && self.app.panel == "explorer"
                && self.app.ui.palette.with_untracked(String::is_empty);
            self.app.ui.explorer_modifiers(
                primary && (self.mods.control_key() || self.mods.meta_key()),
                primary && self.mods.shift_key(),
            );
        }
        if let WindowEvent::Focused(focused) = event {
            self.app.terminal_window_focus(*focused);
        }
        self.release_obscured_terminal();
        if self.intercept_peek_drag(event, scale) {
            return true;
        }
        if self.intercept_embedded_selection(event, scale) {
            return true;
        }
        if self.intercept_text_drag(event, scale) {
            return true;
        }
        if let Some(handled) = self.explorer_pointer(event, scale) {
            return handled;
        }
        // Route pointer events above either the editor or a live terminal to
        // Sapid. An existing drag still belongs to the original grid.
        if !self.term_drag
            && self.term_capture.is_none()
            && !self.drag
            && !self.map_drag
            && !self.slider_press
            && !self.app.terminal_slider_dragging()
        {
            let point = match event {
                WindowEvent::PointerButton { position, .. }
                | WindowEvent::PointerMoved { position, .. } => {
                    Some((position.x / scale, position.y / scale))
                }
                WindowEvent::MouseWheel { .. } => Some(self.pointer),
                _ => None,
            };
            if let Some(p) = point
                && self.app.ui.notices.contains(p)
            {
                self.pointer = p;
                self.app.hover_terminal_link(None);
                self.app.hover_terminal_sticky(None);
                self.app.hover_terminal_scrollbar(None);
                self.app.hover_terminal_guide(None);
                self.app.hot_link(None);
                return false;
            }
        }
        if self.intercept_slider(event, scale) {
            return true;
        }
        if matches!(
            event,
            WindowEvent::Focused(false) | WindowEvent::SurfaceResized(_)
        ) {
            self.app.end_terminal_slider_drag();
            self.app.hide_term_suggest();
            self.suggest_accept_key = None;
        }
        if let WindowEvent::Ime(Ime::Preedit(text, _)) = event
            && !text.is_empty()
        {
            self.app.hide_term_suggest();
        }
        if !self.term_drag && self.term_capture.is_none() {
            if let WindowEvent::PointerButton { position, .. }
            | WindowEvent::PointerMoved { position, .. } = event
            {
                self.pointer = (position.x / scale, position.y / scale);
            }
            let over = self.app.ui.term_suggest.with_untracked(|popup| {
                popup
                    .as_ref()
                    .is_some_and(|popup| self.in_rect(popup.bounds))
            });
            match event {
                WindowEvent::PointerMoved { .. } | WindowEvent::PointerButton { .. } if over => {
                    self.leave_definition();
                    // The popup can extend over the editor. Let Glory deliver
                    // both halves of the click to the Sapid candidate button.
                    self.app.hover_terminal_link(None);
                    self.app.hover_terminal_sticky(None);
                    self.app.hover_terminal_scrollbar(None);
                    self.app.hover_terminal_guide(None);
                    return false;
                }
                WindowEvent::MouseWheel { delta, .. } if over => {
                    let steps = match delta {
                        MouseScrollDelta::LineDelta(_, y) => *y as isize,
                        MouseScrollDelta::PixelDelta(p) => (p.y / scale / 20.).round() as isize,
                        _ => 0,
                    };
                    if steps != 0 {
                        self.app.move_term_suggest(-steps.clamp(-12, 12));
                    }
                    return true;
                }
                WindowEvent::PointerButton {
                    state: ElementState::Pressed,
                    ..
                }
                | WindowEvent::MouseWheel { .. } => self.app.hide_term_suggest(),
                _ => {}
            }
        }
        // Clicking a result moves focus out of the filter. Cancelling an
        // uncommitted IME string on blur can replace the entire list under
        // the pointer before release. Never execute that replacement row.
        if !self
            .app
            .ui
            .palette
            .with_untracked(|mode| matches!(mode.as_str(), "commands" | "quick" | "termQuick"))
        {
            self.palette_preedit = false;
        }
        match event {
            WindowEvent::Ime(Ime::Preedit(text, _)) => {
                self.palette_preedit = !text.is_empty()
                    && self.app.focus == Focus::Palette
                    && self.app.ui.palette.with_untracked(|mode| {
                        matches!(mode.as_str(), "commands" | "quick" | "termQuick")
                    });
            }
            WindowEvent::Ime(Ime::Commit(_) | Ime::Disabled) => self.palette_preedit = false,
            WindowEvent::Focused(false) => {
                self.palette_preedit = false;
                self.palette_ime_click = false;
            }
            WindowEvent::PointerButton { state, button, .. }
                if button.clone().mouse_button() == Some(MouseButton::Left) =>
            {
                if *state == ElementState::Pressed {
                    self.palette_ime_click = self.palette_preedit;
                    if self.palette_ime_click {
                        self.app
                            .status("Finish composing the filter before choosing an item");
                        return true;
                    }
                } else if std::mem::take(&mut self.palette_ime_click) {
                    return true;
                }
            }
            _ => {}
        }
        // Sapid's floating menu can extend over the editor and terminal.
        // Let Glory dispatch to it before the workbench handles raw input.
        if (self.app.ui.scm.history_menu.get_untracked().is_some()
            || self.app.ui.tools.menu.with_untracked(Option::is_some)
            || self.app.ui.gutter.with_untracked(Option::is_some))
            && matches!(
                event,
                WindowEvent::KeyboardInput { .. }
                    | WindowEvent::PointerMoved { .. }
                    | WindowEvent::PointerButton { .. }
                    | WindowEvent::MouseWheel { .. }
                    | WindowEvent::Ime(_)
            )
        {
            self.drag = false;
            self.map_drag = false;
            self.clicks.last = None;
            return false;
        }
        if self.app.process_open()
            && matches!(
                event,
                WindowEvent::PointerMoved { .. }
                    | WindowEvent::PointerButton { .. }
                    | WindowEvent::MouseWheel { .. }
                    | WindowEvent::Ime(_)
            )
        {
            // Let the native overlay handle scrolling, text input and clicks.
            self.drag = false;
            self.map_drag = false;
            return false;
        }
        if matches!(
            event,
            WindowEvent::PointerLeft { .. }
                | WindowEvent::Focused(false)
                | WindowEvent::Ime(_)
                | WindowEvent::SurfaceResized(_)
        ) {
            // Switching the IME target can enqueue focus changes and an
            // empty preedit/commit between presses, without any typing.
            if !matches!(event, WindowEvent::Ime(Ime::Disabled | Ime::Enabled))
                && !matches!(event, WindowEvent::Ime(Ime::Preedit(s, _) | Ime::Commit(s)) if s.is_empty())
            {
                self.term_clicks.last = None;
            }
            self.app.hot_link(None);
            self.app.hover_terminal_link(None);
            self.app.hover_terminal_sticky(None);
            self.app.hover_terminal_guide(None);
            if !matches!(event, WindowEvent::Ime(_)) {
                self.app.hover_terminal_scrollbar(None);
            }
            self.app.dismiss_hover();
        }
        if matches!(event, WindowEvent::MouseWheel { .. }) {
            self.term_clicks.last = None;
            self.app.hot_link(None);
            self.app.clear_terminal_hint();
        }
        // The help surface can overlap both its own source and the parent
        // editor. Leave both halves of a click and native scrolling to Glory.
        if matches!(
            event,
            WindowEvent::PointerButton { .. } | WindowEvent::MouseWheel { .. }
        ) && !self.drag
            && !self.map_drag
            && !self.term_drag
            && self.term_capture.is_none()
            && !self.slider_press
            && !self.over_completions()
            && self.app.over_embedded_help(self.pointer)
        {
            return false;
        }
        if self.embedded_editor_input(event, scale) {
            return true;
        }
        if let WindowEvent::PointerButton {
            state,
            position,
            button,
            ..
        } = event
            && let Some(button) = button.clone().mouse_button().and_then(terminal_button)
        {
            self.pointer = (position.x / scale, position.y / scale);
            if self.terminal_press_or_release(button, *state) {
                return true;
            }
        }
        match event {
            WindowEvent::ModifiersChanged(m) => {
                let previous = self.mods;
                self.mods = m.state();
                self.definition_modifiers(previous);
                self.app.ui.merge.shift(self.mods.shift_key());
                self.app.ui.snapshot.shift(self.mods.shift_key());
                self.app.overview_modifiers(
                    self.mods.control_key() || self.mods.meta_key(),
                    self.mods.shift_key(),
                );
                self.app.hover_alt(self.mods.alt_key());
                if self.text_drag.is_some() {
                    self.update_text_drag();
                    return true;
                }
                if self.explorer_drag.is_some() {
                    self.update_explorer_drag();
                } else if self.peek_drag.is_none() {
                    self.update_hot_link();
                }
            }
            WindowEvent::Focused(true) => {
                self.app.check_disk();
            }
            WindowEvent::Focused(false) => {
                self.app.ui.debug.cancel_watch_drag();
                self.app.dismiss_embedded_help();
                if self.app.embedded_suggestion_active() {
                    self.app.hide_suggestions();
                }
                self.explorer_prefix = None;
                self.reference_prefix = None;
                self.app.ui.explorer_modifiers(false, false);
                self.app.close_gutter();
                self.app.close_terminal_menu();
                self.clicks.last = None;
                self.unit = None;
                self.drag = false;
                self.map_drag = false;
                self.finish_terminal_gesture();
                self.column_anchor = None;
                self.mods = ModifiersState::default();
                self.app.ui.merge.shift(false);
                self.app.ui.snapshot.shift(false);
                self.app.overview_modifiers(false, false);
                self.app.hover_alt(false);
            }
            WindowEvent::PointerLeft { .. } => {
                // Only end a mouse hover. Keyboard help survives pointer exit.
                self.app.embedded_hover_move((-1., -1.));
            }
            WindowEvent::KeyboardInput { event, .. } => return self.key(event),
            WindowEvent::Ime(Ime::Commit(s))
                if self.app.merge_editing()
                    && matches!(self.app.focus, Focus::Diff | Focus::Code)
                    && self.app.ui.palette.get_untracked().is_empty() =>
            {
                if !s.is_empty()
                    && let Err(e) = self.app.merge_input("insert", s, false, false)
                {
                    self.app.status(e);
                }
                return true;
            }
            WindowEvent::Ime(Ime::Commit(s)) if self.app.focus == Focus::Terminal => {
                if !s.is_empty() {
                    self.app.term_write(s.as_bytes());
                }
                return true;
            }
            WindowEvent::Ime(Ime::Commit(_)) if self.reference_list_input() => return true,
            WindowEvent::Ime(Ime::Commit(s))
                if self.app.focus == Focus::Code && !self.app.diff_open() =>
            {
                if let Some((doc, ed)) = self.app.active() {
                    ed.insert(doc, s);
                    self.app.edited();
                }
                return true;
            }
            WindowEvent::PointerMoved { position, .. } => {
                self.pointer = (position.x / scale, position.y / scale);
                if let Some(capture) = self.term_capture {
                    self.app.term_mouse_move(
                        capture.side,
                        self.pointer,
                        terminal_modifiers(self.mods),
                        Some(capture),
                    );
                    return true;
                }
                let over_bar = self.update_hot_link();
                if self.map_drag {
                    self.app.minimap_scroll(self.pointer.1);
                    return true;
                }
                if self.term_drag {
                    if let Some((_, _, p, _)) = self.term_clicks.last
                        && ((p.0 - self.pointer.0).abs() > 4. || (p.1 - self.pointer.1).abs() > 4.)
                    {
                        self.term_clicks.last = None;
                    }
                    self.app.extend_term_selection(self.pointer);
                    return true;
                }
                if self.drag {
                    if let Some((_, _, p, _)) = self.clicks.last
                        && ((p.0 - self.pointer.0).abs() > 4. || (p.1 - self.pointer.1).abs() > 4.)
                    {
                        self.clicks.last = None;
                    }
                    self.place(true);
                    return true;
                }
                if self.app.signature_active() && self.app.over_embedded_help(self.pointer) {
                    self.leave_definition();
                    return false;
                }
                let preview_hover = if self.over_completions()
                    || self.app.over_hover(self.pointer)
                    || !self.app.ui.palette.with_untracked(String::is_empty)
                {
                    self.app.embedded_hover_move((-1., -1.));
                    false
                } else {
                    self.app.embedded_hover_move(self.pointer)
                };
                if preview_hover {
                    self.leave_definition();
                    self.app.dismiss_hover();
                    return false;
                }
                if let Some(side) = self.terminal_side()
                    && !over_bar
                    && !self.over_popup()
                    && !self.app.over_hover(self.pointer)
                {
                    self.app.term_mouse_move(
                        side,
                        self.pointer,
                        terminal_modifiers(self.mods),
                        None,
                    );
                }
                if self.over_code() && !self.over_popup() {
                    let (r, vp) = if self.over_peer() {
                        (self.app.panes.bounds, self.app.ui.peer)
                    } else {
                        (self.app.bounds, self.app.ui.viewport)
                    };
                    if vp.test_at(self.pointer.0 - r.x, self.pointer.1 - r.y) {
                        self.leave_definition();
                        self.app.dismiss_hover();
                    } else if !self.definition_hover() {
                        self.app.hover_move(self.over_peer(), self.pointer);
                    }
                } else {
                    self.app.dismiss_hover();
                }
            }
            WindowEvent::PointerButton {
                state: ElementState::Pressed,
                position,
                button,
                ..
            } if button.clone().mouse_button() == Some(MouseButton::Right) => {
                self.pointer = (position.x / scale, position.y / scale);
                let peer = self.over_peer();
                if self.over_code()
                    && !self.over_popup()
                    && !self.app.over_hover(self.pointer)
                    && self.app.gutter_at(peer, self.pointer.0, self.pointer.1)
                {
                    self.drag = false;
                    self.map_drag = false;
                    self.clicks.last = None;
                    self.column_anchor = None;
                    self.unit = None;
                    return true;
                }
            }
            WindowEvent::PointerButton {
                state,
                position,
                button,
                ..
            } if button.clone().mouse_button() == Some(MouseButton::Left) => {
                self.pointer = (position.x / scale, position.y / scale);
                self.column_anchor = None;
                self.unit = None;
                if self.app.over_hover(self.pointer) {
                    return false;
                }
                self.app.dismiss_hover();
                if *state == ElementState::Released {
                    if std::mem::take(&mut self.map_drag) {
                        return true;
                    }
                    let dragging = std::mem::take(&mut self.drag);
                    if dragging && self.finish_search_click() {
                        return true;
                    }
                    return dragging;
                }
                if self.over_completions() {
                    return false;
                }
                if self.begin_peek_drag(scale) {
                    return true;
                }
                if self.app.over_preview(self.pointer) {
                    return false;
                }
                if self.over_code() {
                    self.app.hide_suggestions();
                    let peer = self.over_peer();
                    let (r, vp) = if peer {
                        (self.app.panes.bounds, self.app.ui.peer)
                    } else {
                        (self.app.bounds, self.app.ui.viewport)
                    };
                    if vp.test_at(self.pointer.0 - r.x, self.pointer.1 - r.y) {
                        self.clicks.last = None;
                        return false;
                    }
                    // Hit-test the allocation that received the press. A
                    // test preview stays open while navigating the source.
                    if let Some(mark) =
                        vp.inline_point_at(self.pointer.0 - r.x, self.pointer.1 - r.y)
                    {
                        self.clicks.last = None;
                        if let Err(error) = self.app.press_inline(peer, mark) {
                            self.app.status(error);
                        }
                        return true;
                    }
                    if self.over_peer() {
                        self.app.focus_pane(!self.app.panes.right);
                    }
                    self.app.focus(Focus::Code);
                    let r = self.app.bounds;
                    if self.app.ui.viewport.map_at(r.width, self.pointer.0 - r.x) {
                        self.map_drag = true;
                        self.app.minimap_scroll(self.pointer.1);
                        return true;
                    }
                    let (x, y) = (self.pointer.0 - r.x, self.pointer.1 - r.y);
                    if self.app.pinned_click(x, y) {
                        self.clicks.last = None;
                        return true;
                    }
                    if self.app.ui.viewport.is_lens(y) {
                        self.clicks.last = None;
                        return false;
                    }
                    if let Some((doc, ed)) = self.app.active()
                        && let Some(line) =
                            viewport::break_hit(doc, ed, self.pointer.0 - r.x, self.pointer.1 - r.y)
                    {
                        let path = doc.path.clone();
                        if let Some(path) = path {
                            if let Err(e) = self.app.toggle_point(path, line) {
                                self.app.status(e);
                            }
                        } else {
                            self.app.status("Save the file before setting a breakpoint");
                        }
                        return true;
                    }
                    if let Some((doc, ed)) = self.app.active()
                        && viewport::fold_hit(doc, ed, self.pointer.0 - r.x, self.pointer.1 - r.y)
                    {
                        self.app.render(false);
                        return true;
                    }
                    if self.mods.alt_key() && self.mods.shift_key() {
                        if let Some((_, ed)) = self.app.active() {
                            self.column_anchor = Some(viewport::column_point(
                                ed,
                                self.pointer.0 - r.x,
                                self.pointer.1 - r.y,
                            ));
                            self.drag = true;
                            self.place(false);
                        }
                        return true;
                    }
                    let (link, multi) = self.editor_modifiers(false);
                    if multi && !link {
                        self.drag = false;
                        if let Some((doc, ed)) = self.app.active() {
                            let at =
                                viewport::hit(doc, ed, self.pointer.0 - r.x, self.pointer.1 - r.y);
                            ed.toggle_cursor(doc, at);
                            self.app.render(true);
                        }
                        return true;
                    }
                    self.drag = true;
                    let right = self.app.panes.right;
                    let part = self
                        .app
                        .active()
                        .and_then(|(d, e)| viewport::inlay_at(d, e, x, y));
                    if link && let Some(key) = part {
                        self.drag = false;
                        self.clicks.last = None;
                        if let Err(error) = self.app.inlay_gesture(key, "open") {
                            self.app.status(error);
                        }
                        return true;
                    }
                    if link && self.app.link_click(x, y) {
                        self.drag = false;
                        self.clicks.last = None;
                        return true;
                    }
                    let search_result = self.mods.is_empty() && self.app.is_search_editor();
                    if !link && let Some((doc, ed)) = self.app.active() {
                        let clicks = if viewport::line_margin(x) && y >= viewport::TOP {
                            self.clicks.last = None;
                            3
                        } else {
                            self.clicks.next(
                                Instant::now(),
                                (doc.id, doc.revision, right),
                                self.pointer,
                            )
                        };
                        if search_result
                            && clicks <= 2
                            && part.is_none()
                            && x >= viewport::x(0)
                            && y >= viewport::TOP
                            && viewport::row_under(ed, y) < ed.row_count(doc)
                        {
                            self.search_press = Some(viewport::selection_byte(doc, ed, x, y));
                        }
                        if clicks >= 2 {
                            if clicks == 2
                                && let Some(key) = part
                            {
                                self.drag = false;
                                self.clicks.last = None;
                                if let Err(error) = self.app.inlay_gesture(key, "apply") {
                                    self.app.status(error);
                                }
                                return true;
                            }
                            let at = viewport::selection_byte(doc, ed, x, y);
                            self.unit = Some(MouseSelection::begin(
                                ed,
                                doc,
                                at,
                                clicks,
                                self.mods.shift_key(),
                            ));
                            self.app.render(true);
                            return true;
                        }
                    }
                    if link && self.begin_definition_press() {
                        // Inside a selection this is also a potential copy drag.
                        // TextDrag owns movement; a stationary release is a link.
                        self.begin_text_drag();
                        return true;
                    }
                    if part.is_none() && self.begin_text_drag() {
                        return true;
                    }
                    if self.mods.is_empty()
                        && self.app.column_selection_enabled()
                        && let Some((_, ed)) = self.app.active()
                    {
                        self.column_anchor = Some(viewport::column_point(ed, x, y));
                    }
                    self.place(self.mods.shift_key());
                    return true;
                }
            }
            WindowEvent::MouseWheel { delta, .. } if self.term_drag => {
                // Keep trackpad fractions local to this selection. A wheel
                // during a drag must not scroll the neighboring PTY.
                let Some(wheel) = terminal_delta(delta, scale) else {
                    return true;
                };
                self.selection_scroll += self.app.terminal_scroll_lines(wheel, self.mods.alt_key());
                let lines = self.selection_scroll.clamp(-100., 100.) as isize;
                self.selection_scroll = self.selection_scroll.fract();
                if lines != 0 {
                    self.app.scroll_term_selection(lines, self.pointer);
                }
                return true;
            }
            WindowEvent::MouseWheel { delta, .. }
                if self.term_capture.is_none() && self.over_completions() =>
            {
                let steps = match delta {
                    MouseScrollDelta::LineDelta(_, y) => *y as isize,
                    MouseScrollDelta::PixelDelta(p) => (p.y / scale / 20.).round() as isize,
                    _ => 0,
                };
                self.app.cycle(-steps);
                return true;
            }
            WindowEvent::MouseWheel { .. }
                if self.term_capture.is_none() && self.app.over_preview(self.pointer) =>
            {
                // Let Glory scroll the details inside the preview.
                return false;
            }
            WindowEvent::MouseWheel { delta, .. }
                if self.term_capture.is_some() || self.terminal_side().is_some() =>
            {
                // Never retarget a queued drag-wheel event to a session
                // switched into the original pane after the press.
                let side = match self.term_capture {
                    Some(capture) => self
                        .app
                        .terminal_capture_current(capture)
                        .then_some(capture.side),
                    None => self.terminal_side(),
                };
                if let Some(side) = side {
                    let mods = terminal_modifiers(self.mods);
                    let platform = cfg!(target_os = "macos") && self.mods.meta_key();
                    if !self.app.terminal_zoom_modifier(mods, platform)
                        && let Some(dx) = terminal_axis(delta, scale, true)
                    {
                        self.app.terminal_horizontal_wheel(side, dx);
                    }
                    if let Some(wheel) = terminal_delta(delta, scale) {
                        self.app
                            .terminal_wheel(side, self.pointer, wheel, mods, platform);
                    }
                }
                return true;
            }
            WindowEvent::MouseWheel { delta, .. } if self.over_code() => {
                return self.scroll_code(delta, scale);
            }
            WindowEvent::CloseRequested => {
                self.command("exit");
                return !self.app.quit;
            }
            _ => {}
        }
        false
    }

    fn scroll_code(&mut self, delta: &MouseScrollDelta, scale: f64) -> bool {
        self.clicks.last = None;
        if self.app.over_hover(self.pointer) || self.app.over_preview(self.pointer) {
            return false;
        }
        self.app.dismiss_hover();
        self.app.hide_suggestions();
        let (mut x, mut y) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (f64::from(*x) * 3., f64::from(*y) * 3.),
            MouseScrollDelta::PixelDelta(p) => (p.x / scale / 9., p.y / scale / 24.),
            _ => return false,
        };
        if self.mods.shift_key() {
            std::mem::swap(&mut x, &mut y);
        }
        if self.over_peer() {
            self.app
                .scroll_peer(-x.round() as isize, -y.round() as isize);
        } else if let Some((doc, ed)) = self.app.active() {
            ed.top = ed.top.saturating_add_signed(-y.round() as isize);
            ed.left = ed
                .left
                .saturating_add_signed(-x.round() as isize)
                .min(doc.text.len() * 4);
            self.app.render(false);
        }
        true
    }
}

// Encode terminal input explicitly so editor shortcuts never consume shell
// control characters. Arrow mode is set by the foreground terminal program.
fn terminal_key_bytes(
    key: &Key,
    text: Option<&str>,
    ctrl: bool,
    shift: bool,
    alt: bool,
    app: bool,
) -> Option<Vec<u8>> {
    // Full-screen programs own modified navigation keys on the alternate
    // screen. Keep their xterm modifier bits when bypassing scrollback.
    if ctrl || shift || alt {
        let modifier = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
        let nav = match key {
            Key::Named(K::PageUp) => Some((5, '~')),
            Key::Named(K::PageDown) => Some((6, '~')),
            Key::Named(K::Home) => Some((1, 'H')),
            Key::Named(K::End) => Some((1, 'F')),
            Key::Named(K::ArrowUp) if ctrl && shift => Some((1, 'A')),
            Key::Named(K::ArrowDown) if ctrl && shift => Some((1, 'B')),
            _ => None,
        };
        if let Some((code, suffix)) = nav {
            return Some(format!("\x1b[{code};{modifier}{suffix}").into_bytes());
        }
    }
    let data = match key {
        Key::Named(K::Enter) => "\r",
        Key::Named(K::Backspace) => "\x7f",
        Key::Named(K::Escape) => "\x1b",
        Key::Named(K::Tab) if shift => "\x1b[Z",
        Key::Named(K::Tab) => "\t",
        Key::Named(K::Home) => "\x1b[H",
        Key::Named(K::End) => "\x1b[F",
        Key::Named(K::Delete) => "\x1b[3~",
        Key::Named(K::Insert) => "\x1b[2~",
        Key::Named(K::PageUp) => "\x1b[5~",
        Key::Named(K::PageDown) => "\x1b[6~",
        Key::Named(K::ArrowUp | K::ArrowDown | K::ArrowRight | K::ArrowLeft) => {
            let c = match key {
                Key::Named(K::ArrowUp) => "A",
                Key::Named(K::ArrowDown) => "B",
                Key::Named(K::ArrowRight) => "C",
                _ => "D",
            };
            let prefix = if ctrl {
                "\x1b[1;5"
            } else if shift {
                "\x1b[1;2"
            } else if app {
                "\x1bO"
            } else {
                "\x1b["
            };
            return Some(format!("{prefix}{c}").into_bytes());
        }
        Key::Character(s) if ctrl && s.as_str() == " " => "\0",
        Key::Character(s) if ctrl && !alt && s.len() == 1 => {
            let c = s.as_bytes()[0].to_ascii_uppercase();
            return (b'@'..=b'_').contains(&c).then(|| vec![c & 31]);
        }
        _ => text?,
    };
    let mut bytes = vec![];
    if alt && !ctrl {
        bytes.push(27);
    }
    bytes.extend_from_slice(data.as_bytes());
    Some(bytes)
}

#[cfg(test)]
#[path = "explorer_native_tests.rs"]
mod explorer_native_tests;

#[cfg(test)]
#[path = "search_editor_native_tests.rs"]
mod search_editor_native_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    #[ignore = "creates a Wingy event loop and two private ConPTYs"]
    fn terminal_native_click_sequence_survives_ime_focus_changes_and_resets_between_panes() {
        use wingy::{
            event::ButtonSource, event_loop::EventLoop,
            platform::windows::EventLoopBuilderExtWindows,
        };
        let dir = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let (app, rows) = panel::selection_tests::split(&window, dir.path());
        let event_loop = EventLoop::builder().with_any_thread(true).build().unwrap();
        let _shell = Shell::from_event_loop(event_loop);
        let mut desktop = WindowHost::new(app);
        let (tx, rx) = mpsc::channel();
        desktop.app.bottom.clipboard_sink = Some(Box::new(move |text, html| {
            tx.send((text, html)).unwrap();
            Ok(())
        }));
        std::fs::create_dir_all(dir.path().join(".vscode")).unwrap();
        std::fs::write(
            dir.path().join(".vscode/settings.json"),
            r#"{"terminal.integrated.copyOnSelection":true,"terminal.integrated.mouseWheelZoom":true,"workbench.experimental.modernUI":true}"#,
        )
        .unwrap();
        let click = |desktop: &mut WindowHost, side: usize| {
            let bounds = desktop.app.bottom.bounds[side];
            let x = bounds.x + 14. + 2.25 * (14. * 1126. / 2048.);
            let y = bounds.y + 7. + rows[side] as f64 * 20.;
            for state in [ElementState::Pressed, ElementState::Released] {
                assert!(desktop.intercept(
                    &WindowEvent::PointerButton {
                        device_id: None,
                        primary: true,
                        state,
                        position: (x * 1.5, y * 1.5).into(),
                        button: ButtonSource::Mouse(MouseButton::Left),
                        is_macos_activation_click: false,
                    },
                    1.5
                ));
                desktop.intercept(&WindowEvent::Ime(Ime::Disabled), 1.5);
                desktop.intercept(
                    &WindowEvent::Ime(Ime::Preedit(Default::default(), None)),
                    1.5,
                );
                desktop.intercept(&WindowEvent::Ime(Ime::Commit(Default::default())), 1.5);
                desktop.intercept(&WindowEvent::Ime(Ime::Enabled), 1.5);
            }
            assert!(!desktop.term_drag);
            desktop.app.term_selected_text()
        };
        assert_eq!(click(&mut desktop, 0), None);
        assert_eq!(click(&mut desktop, 0).as_deref(), Some("abcdef"));
        assert_eq!(click(&mut desktop, 0).as_deref(), Some("abcdef word\n"));
        assert_eq!(click(&mut desktop, 1), None);
        assert_eq!(click(&mut desktop, 1).as_deref(), Some("uvwxyz"));
        for expected in ["abcdef", "abcdef word\n", "uvwxyz"] {
            assert_eq!(rx.try_recv().unwrap(), (expected.to_string(), None));
        }
        desktop.command("termSelectAll");
        assert!(rx.try_recv().is_err());
        let text = desktop.app.term_selected_text().unwrap();
        assert!(text.contains("ARCHIVE-1") && !text.contains("ARCHIVE-0"));
        desktop.command("termClearSelection");
        assert_eq!(desktop.app.term_selected_text(), None);
        check_terminal_slider_capture(&mut desktop);
        let right = |state| WindowEvent::PointerButton {
            device_id: None,
            primary: true,
            state,
            position: (734., 124.).into(),
            button: ButtonSource::Mouse(MouseButton::Right),
            is_macos_activation_click: false,
        };
        assert!(desktop.intercept(&right(ElementState::Pressed), 1.));
        assert!(desktop.app.ui.tools.menu.get_untracked().is_none());
        desktop.intercept(&WindowEvent::Focused(false), 1.);
        assert!(desktop.app.ui.tools.menu.get_untracked().is_none());
        desktop.intercept(&WindowEvent::Focused(true), 1.);
        assert!(desktop.intercept(&right(ElementState::Pressed), 1.));
        assert!(desktop.intercept(&right(ElementState::Released), 1.));
        assert!(desktop.app.ui.tools.menu.get_untracked().is_some());
        assert!(rx.try_recv().is_err());
        desktop.app.close_terminal_menu();
        assert_eq!(desktop.app.terminal_bar(0).unwrap().track.width, 14.);
        desktop.app.reload_terminal_settings();
        assert_eq!(desktop.app.terminal_bar(0).unwrap().track.width, 10.);
        desktop.mods = ModifiersState::CONTROL;
        desktop.pointer = (734., 124.);
        let wheel = |delta| WindowEvent::MouseWheel {
            device_id: None,
            delta,
            phase: wingy::event::TouchPhase::Moved,
            source: wingy::event::ScrollSource::Unknown,
        };
        // 7.5 physical pixels at 150% DPI make one logical zoom step.
        for (dy, expected) in [(4.5, 14.), (3., 15.)] {
            assert!(desktop.intercept(&wheel(MouseScrollDelta::PixelDelta((0., dy).into())), 1.5));
            assert_eq!(desktop.app.bottom.metrics.font, expected);
        }
        assert!(desktop.intercept(&wheel(MouseScrollDelta::LineDelta(0., -3.)), 1.5));
        assert_eq!(desktop.app.bottom.metrics.font, 14.);
        desktop.app.focus(Focus::Terminal);
        for (code, text) in [(KeyCode::Period, ">"), (KeyCode::NumpadDecimal, ".")] {
            desktop.app.status("Ready");
            let key = KeyEvent {
                physical_key: PhysicalKey::Code(code),
                logical_key: Key::Character(text.into()),
                key_without_modifiers: Key::Character(text.into()),
                text: None,
                text_with_all_modifiers: None,
                location: wingy::keyboard::KeyLocation::Standard,
                state: ElementState::Pressed,
                repeat: false,
            };
            assert!(desktop.key(&key));
            assert!(
                desktop
                    .app
                    .ui
                    .status
                    .get_untracked()
                    .starts_with("No quick fixes")
            );
        }
        desktop.mods = ModifiersState::default();
        desktop.command("commands");
        let left = |state| WindowEvent::PointerButton {
            device_id: None,
            primary: true,
            state,
            position: (500., 245.).into(),
            button: ButtonSource::Mouse(MouseButton::Left),
            is_macos_activation_click: false,
        };
        desktop.intercept(&WindowEvent::Ime(Ime::Preedit("font".into(), None)), 1.);
        assert!(desktop.intercept(&left(ElementState::Pressed), 1.));
        desktop.intercept(&WindowEvent::Ime(Ime::Commit("font".into())), 1.);
        assert!(desktop.intercept(&left(ElementState::Released), 1.));
        assert!(!desktop.intercept(&left(ElementState::Pressed), 1.));
        assert!(!desktop.intercept(&left(ElementState::Released), 1.));
        desktop.app.kill_term();
    }

    // Share the real PTYs and the process's single Wingy event loop above.
    #[cfg(windows)]
    fn check_terminal_slider_capture(desktop: &mut WindowHost) {
        use wingy::event::{ButtonSource, PointerSource, ScrollSource, TouchPhase};
        let bar = desktop.app.terminal_bar(0).unwrap();
        let x = bar.slider.x + 2.;
        let y = bar.slider.y + bar.slider.height / 2.;
        let moved = |x: f64, y: f64| WindowEvent::PointerMoved {
            device_id: None,
            primary: true,
            source: PointerSource::Mouse,
            position: (x * 1.5, y * 1.5).into(),
        };
        let button = |state, x: f64, y: f64| WindowEvent::PointerButton {
            device_id: None,
            primary: true,
            state,
            button: ButtonSource::Mouse(MouseButton::Left),
            position: (x * 1.5, y * 1.5).into(),
            is_macos_activation_click: false,
        };
        let left = desktop.app.ui.tools.panes[0];
        desktop.intercept(&moved(x, y), 1.5);
        assert!(left.scrollbar().unwrap().hovered);
        assert!(desktop.intercept(&button(ElementState::Pressed, x, y), 1.5));
        assert!(desktop.slider_press && !desktop.term_drag && desktop.term_capture.is_none());
        assert!(left.scrollbar().unwrap().dragging);
        assert!(desktop.intercept(&moved(800., 10.), 1.5));
        assert_eq!(desktop.app.terminal_bar(0).unwrap().top, 0);
        assert!(desktop.intercept(
            &WindowEvent::MouseWheel {
                device_id: None,
                phase: TouchPhase::Moved,
                source: ScrollSource::Unknown,
                delta: MouseScrollDelta::LineDelta(0., 3.),
            },
            1.5
        ));
        assert_eq!(desktop.app.bottom.at(1).unwrap().mouse_state().offset, 0);
        assert!(desktop.intercept(&button(ElementState::Released, 800., 500.), 1.5));
        assert_eq!(desktop.app.bottom.at(0).unwrap().mouse_state().offset, 0);
        assert!(!desktop.slider_press && left.scrollbar().is_none());
        assert!(desktop.intercept(&button(ElementState::Pressed, x, y), 1.5));
        desktop.intercept(&WindowEvent::Focused(false), 1.5);
        assert!(!desktop.slider_press && left.scrollbar().is_none());
        desktop.intercept(&WindowEvent::Focused(true), 1.5);
        desktop.intercept(&moved(x, 10.), 1.5);
        assert_eq!(desktop.app.bottom.at(0).unwrap().mouse_state().offset, 0);
    }

    #[test]
    fn terminal_copy_and_clear_requires_a_windows_selection_and_leaves_ctrl_a_to_shell() {
        use ModifiersState as M;
        let c = PhysicalKey::Code(KeyCode::KeyC);
        let a = PhysicalKey::Code(KeyCode::KeyA);
        let ctrl = M::CONTROL;
        let shift = ctrl | M::SHIFT;
        assert_eq!(
            terminal_selection_shortcut(c, ctrl, true, true),
            Some("termCopyAndClear")
        );
        assert_eq!(terminal_selection_shortcut(c, ctrl, false, true), None);
        assert_eq!(terminal_selection_shortcut(c, ctrl, true, false), None);
        assert_eq!(
            terminal_selection_shortcut(c, ctrl | M::ALT, true, true),
            None
        );
        assert_eq!(terminal_selection_shortcut(c, M::META, true, true), None);
        for windows in [true, false] {
            assert_eq!(
                terminal_selection_shortcut(
                    PhysicalKey::Code(KeyCode::KeyL),
                    shift,
                    false,
                    windows
                ),
                Some("termSelectAll")
            );
            assert_eq!(
                terminal_selection_shortcut(c, shift, true, windows),
                Some("termCopySelection")
            );
            assert_eq!(terminal_selection_shortcut(a, ctrl, true, windows), None);
        }
        assert_eq!(
            terminal_key_bytes(&Key::Character("a".into()), None, true, false, false, false),
            Some(vec![1])
        );
        assert_eq!(
            terminal_key_bytes(&Key::Character("c".into()), None, true, false, false, false),
            Some(vec![3])
        );
    }

    #[test]
    fn terminal_selection_and_scroll_actions_are_discoverable_and_do_not_spawn_on_empty_panels() {
        let root = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, root.path());
        app.cmd("commands").unwrap();
        set(app.ui.filter, "Terminal:".into());
        app.choices();
        let choices = app.ui.choices.get_untracked();
        for name in [
            "termSelectAll",
            "termCopySelection",
            "termCopyAndClear",
            "termClearSelection",
            "termScrollUp",
            "termScrollDown",
            "termScrollUpPage",
            "termScrollDownPage",
            "termScrollToTop",
            "termScrollToBottom",
            "termSizeToContentWidth",
            "termRename",
            "termResetName",
            "termChangeColor",
            "termChangeIcon",
        ] {
            assert!(
                choices
                    .iter()
                    .any(|item| matches!(&item.action, Action::Cmd(s) if s == name))
            );
            let result = app.cmd(name);
            assert_eq!(result.is_ok(), name == "termClearSelection");
        }
        assert!(app.bottom.term().is_none());
    }

    #[test]
    fn scroll_chords_leave_shell_navigation_and_session_switching_available() {
        use ModifiersState as M;
        let key = |key, mods| terminal_scroll_shortcut(&Key::Named(key), mods);
        for (up, down, mods, prev, next) in [
            (
                K::PageUp,
                K::PageDown,
                M::SHIFT,
                "termScrollUpPage",
                "termScrollDownPage",
            ),
            (
                K::Home,
                K::End,
                if cfg!(windows) {
                    M::CONTROL
                } else if cfg!(target_os = "macos") {
                    M::META
                } else {
                    M::SHIFT
                },
                "termScrollToTop",
                "termScrollToBottom",
            ),
            if cfg!(windows) {
                (
                    K::PageUp,
                    K::PageDown,
                    M::CONTROL | M::ALT,
                    "termScrollUp",
                    "termScrollDown",
                )
            } else if cfg!(target_os = "macos") {
                (
                    K::PageUp,
                    K::PageDown,
                    M::META | M::ALT,
                    "termScrollUp",
                    "termScrollDown",
                )
            } else {
                (
                    K::ArrowUp,
                    K::ArrowDown,
                    M::CONTROL | M::SHIFT,
                    "termScrollUp",
                    "termScrollDown",
                )
            },
        ] {
            assert_eq!(key(up, mods), Some(prev));
            assert_eq!(key(down, mods), Some(next));
            assert_eq!(key(up, M::empty()), None);
            assert_eq!(key(down, M::empty()), None);
        }
        assert_eq!(key(K::PageUp, M::CONTROL), None);
        assert_eq!(key(K::PageDown, M::SHIFT | M::ALT), None);
        assert_eq!(key(K::ArrowUp, M::CONTROL), None);
        // Full-screen programs get the original navigation with modifiers.
        for (name, mods, expected) in [
            (K::PageUp, M::empty(), "\x1b[5~"),
            (K::PageDown, M::SHIFT, "\x1b[6;2~"),
            (K::Home, M::CONTROL, "\x1b[1;5H"),
            (K::End, M::SHIFT, "\x1b[1;2F"),
            (K::PageUp, M::CONTROL | M::ALT, "\x1b[5;7~"),
            (K::ArrowDown, M::CONTROL | M::SHIFT, "\x1b[1;6B"),
        ] {
            assert_eq!(
                terminal_key_bytes(
                    &Key::Named(name),
                    None,
                    mods.control_key(),
                    mods.shift_key(),
                    mods.alt_key(),
                    true
                )
                .unwrap(),
                expected.as_bytes()
            );
        }
    }

    #[test]
    fn terminal_buttons_and_modifiers_leave_shift_selection_and_link_chords_distinct() {
        use ModifiersState as Mods;
        assert_eq!(terminal_button(MouseButton::Left), Some(Button::Left));
        assert_eq!(terminal_button(MouseButton::Middle), Some(Button::Middle));
        assert_eq!(terminal_button(MouseButton::Right), Some(Button::Right));
        assert_eq!(terminal_button(MouseButton::Back), None);
        assert!(link_modifier(Mods::CONTROL));
        assert!(link_modifier(Mods::META));
        assert!(!link_modifier(Mods::CONTROL | Mods::SHIFT));
        assert!(!link_modifier(Mods::META | Mods::ALT));
        assert!(!link_modifier(Mods::empty()));
        assert_eq!(terminal_modifiers(Mods::META), Modifiers::default());
        assert_eq!(
            terminal_modifiers(Mods::CONTROL | Mods::ALT | Mods::SHIFT),
            Modifiers {
                control: true,
                alt: true,
                shift: true
            }
        );
    }

    #[test]
    fn terminal_scroll_preserves_fractional_lines_and_logical_pixel_units() {
        use wingy::dpi::PhysicalPosition;
        let pixels = |x, y| MouseScrollDelta::PixelDelta(PhysicalPosition::new(x, y));
        assert_eq!(
            terminal_delta(&MouseScrollDelta::LineDelta(5., 1.), 2.),
            Some(Wheel::Lines(1.))
        );
        assert_eq!(
            terminal_delta(&MouseScrollDelta::LineDelta(0., -0.25), 1.),
            Some(Wheel::Lines(-0.25))
        );
        assert_eq!(
            terminal_delta(&pixels(20., 10.), 2.),
            Some(Wheel::Pixels(5.))
        );
        assert_eq!(
            terminal_delta(&pixels(0., -30.), 1.5),
            Some(Wheel::Pixels(-20.))
        );
        assert_eq!(terminal_delta(&pixels(42., 0.), 1.), None);
        assert_eq!(
            terminal_axis(&pixels(-42., 8.), 1.5, true),
            Some(Wheel::Pixels(-28.))
        );
        assert_eq!(
            terminal_axis(&MouseScrollDelta::LineDelta(-3., 4.), 2., true),
            Some(Wheel::Lines(-3.))
        );
        assert_eq!(terminal_axis(&pixels(f64::NAN, 8.), 1., true), None);
        assert_eq!(terminal_axis(&pixels(13., 8.), 0., true), None);
        assert_eq!(terminal_delta(&pixels(0., f64::NAN), 1.), None);
        assert_eq!(terminal_delta(&pixels(0., 20.), 0.), None);
    }

    #[test]
    fn quick_terminal_shortcuts_leave_normal_text_edits_alone() {
        let key = |k, ctrl, shift| quick_terminal_shortcut(&Key::Named(k), ctrl, shift, false);
        assert_eq!(key(K::Enter, false, false), Some(QuickOp::Open));
        assert_eq!(key(K::Enter, true, false), Some(QuickOp::Background));
        assert_eq!(key(K::F2, false, false), Some(QuickOp::Rename));
        assert_eq!(key(K::Delete, true, true), Some(QuickOp::Kill));
        for (ctrl, shift) in [(false, false), (false, true), (true, false)] {
            assert_eq!(key(K::Delete, ctrl, shift), None);
        }
        assert_eq!(
            quick_terminal_shortcut(&Key::Named(K::Delete), true, true, true),
            None
        );
    }

    #[test]
    fn recent_history_shortcuts_are_local_to_the_command_list() {
        use ModifiersState as Mods;
        let h = |mode, mods| {
            recent_command_shortcut(
                mode,
                &Key::Character("H".into()),
                PhysicalKey::Code(KeyCode::KeyH),
                mods,
            )
        };
        let list = "termRecentCommand";
        let choose = Mods::CONTROL | Mods::SHIFT;
        assert_eq!(h(list, choose), Some(RecentOp::ChooseFile));
        assert_eq!(h(list, Mods::CONTROL), Some(RecentOp::ShellFile));
        assert_eq!(h(list, choose | Mods::ALT), None);
        assert_eq!(h(list, Mods::SHIFT), None);
        for mode in [
            "",
            "termRecentDirectory",
            "termRecentEdit",
            "termRecentSource",
        ] {
            assert_eq!(h(mode, choose), None);
        }
        let enter = |mods| {
            recent_command_shortcut(
                list,
                &Key::Named(K::Enter),
                PhysicalKey::Code(KeyCode::Enter),
                mods,
            )
        };
        assert_eq!(enter(Mods::CONTROL), Some(RecentOp::Output));
        assert_eq!(enter(choose), None);
    }

    #[test]
    fn watch_shortcuts_keep_destructive_operations_out_of_repeat_and_modified_keys() {
        use ModifiersState as Mods;
        let key = |k, mods| watch_key(&Key::Named(k), mods);
        for (k, cmd) in [
            (K::F2, "rename"),
            (K::Delete, "remove"),
            (K::Insert, "add"),
            (K::Enter, "enter"),
            (K::ContextMenu, "menu"),
            (K::Escape, "escape"),
        ] {
            assert_eq!(key(k, Mods::empty()), Some(cmd));
            assert!(!watch_repeatable(cmd));
        }
        for (k, cmd) in [
            (K::ArrowUp, "up"),
            (K::ArrowDown, "down"),
            (K::Home, "first"),
            (K::End, "last"),
            (K::PageUp, "pageUp"),
            (K::PageDown, "pageDown"),
        ] {
            assert_eq!(key(k, Mods::empty()), Some(cmd));
            assert!(watch_repeatable(cmd));
        }
        assert_eq!(key(K::F10, Mods::SHIFT), Some("menu"));
        assert_eq!(key(K::Enter, Mods::CONTROL), Some("more"));
        assert_eq!(key(K::ArrowUp, Mods::ALT), Some("moveUp"));
        assert_eq!(key(K::ArrowDown, Mods::ALT), Some("moveDown"));
        assert_eq!(key(K::F10, Mods::empty()), None);
        assert_eq!(key(K::Delete, Mods::SHIFT), None);
        assert_eq!(key(K::Delete, Mods::CONTROL), None);
        assert_eq!(
            watch_key(&Key::Character(" ".into()), Mods::empty()),
            Some("enter")
        );
        assert_eq!(key(K::F2, Mods::ALT), None);
        assert_eq!(watch_key(&Key::Character("x".into()), Mods::empty()), None);
    }

    #[test]
    fn click_sequence_expires_on_distance_view_timestamp_and_document_change() {
        let mut c = Clicks::default();
        let a = Instant::now();
        let source = (5, 0, false);
        assert_eq!(c.next(a, source, (60., 10.)), 1);
        assert_eq!(
            c.next(a + Duration::from_millis(120), source, (61., 10.)),
            2
        );
        assert_eq!(
            c.next(a + Duration::from_millis(300), source, (60., 12.)),
            3
        );
        let b = a + Duration::from_millis(410);
        assert_eq!(c.next(b, source, (60., 12.)), 1);
        assert_eq!(c.next(b, source, (66., 12.)), 1);
        assert_eq!(c.next(b, (5, 0, true), (66., 12.)), 1);
        assert_eq!(c.next(b, (5, 1, true), (66., 12.)), 1);
        assert_eq!(
            c.next(b + Duration::from_millis(600), (5, 1, true), (66., 12.)),
            1
        );
    }

    #[test]
    fn column_commands_edit_and_undo_in_one_operation() {
        let root = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, root.path());
        let text = "sun\nsea\nsky";
        app.tabs.open("sky.txt".into(), text.into());
        app.show(Some((1, 1)));
        for name in ["boxDown", "boxDown", "boxRight"] {
            app.act(Action::Cmd(name.into())).unwrap();
        }
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.selection_count(), 3);
        ed.insert(doc, "S");
        app.edited();
        assert_eq!(app.tabs.current().unwrap().text, "Sun\nSea\nSky");
        app.cmd("undo").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, text);
    }

    #[test]
    fn zone_input_dispatch_preserves_source_coordinates_below_a_preview() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let path = root.join("messages.txt");
        std::fs::write(&path, "hello\nsecond\nthird\nfourth\nlast\n").unwrap();
        let mut app = create(&win, &root);
        app.open(path.clone(), None).unwrap();
        app.jobs.problems.push(devet_tasks::matcher::Problem {
            path,
            line: 2,
            column: 2,
            message: "expected value".into(),
            severity: 1,
        });
        app.refresh_problems();
        app.cmd("nextProblem").unwrap();
        let r = app.bounds;
        let card = app.ui.marker[0].data.get_untracked().unwrap();
        let x = r.x + viewport::x(1) + 0.5;
        let mut host = WindowHost::new(app);
        let press = |host: &mut WindowHost, y: f64| {
            host.intercept(
                &WindowEvent::PointerButton {
                    device_id: None,
                    primary: true,
                    state: ElementState::Pressed,
                    position: (x * 1.5, (r.y + y) * 1.5).into(),
                    button: wingy::event::ButtonSource::Mouse(MouseButton::Left),
                    is_macos_activation_click: false,
                },
                1.5,
            )
        };
        assert!(!press(&mut host, card.bounds.y + 15.));
        assert!(!host.intercept(
            &WindowEvent::MouseWheel {
                device_id: None,
                delta: MouseScrollDelta::LineDelta(0., -1.),
                phase: wingy::event::TouchPhase::Moved,
                source: wingy::event::ScrollSource::Unknown,
            },
            1.5
        ));
        assert_eq!(host.app.location().unwrap().line, 2);
        assert!(press(&mut host, card.bounds.y + card.bounds.height + 4.));
        let location = host.app.location().unwrap();
        assert_eq!((location.line, location.column), (3, 2));
        assert!(host.app.ui.marker[0].data.get_untracked().is_none());
        assert_eq!(
            host.app.ui.viewport.line_anchor(3),
            Some(viewport::TOP + viewport::LINE * 2.)
        );
    }

    #[test]
    fn gutter_menu_distinguishes_the_pinned_line_from_the_keyboard_caret() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, root.path());
        let file = root.path().join("demo.rs");
        std::fs::write(
            &file,
            format!("fn head() {{\n{}}}\n", "    work();\n".repeat(70)),
        )
        .unwrap();
        app.open(file, Some((26, 3))).unwrap();
        app.active().unwrap().1.top = 15;
        app.render(false);
        let r = app.bounds;
        let y = r.y + viewport::TOP + 2.;
        assert!(!app.gutter_at(false, r.x + 68., y));
        assert!(app.gutter_at(false, r.x + 40., y));
        let pinned = app.ui.gutter.get_untracked().unwrap();
        assert_eq!(pinned.line, 1);
        assert_eq!((pinned.x, pinned.y), (r.x + 40., y));
        app.act(Action::Gutter(pinned.id, GutterAction::Add))
            .unwrap();
        app.gutter_at_caret().unwrap();
        let caret = app.ui.gutter.get_untracked().unwrap();
        assert_eq!(caret.line, 26);
        assert!(caret.y > y && caret.y < r.y + r.height);
        app.act(Action::Gutter(caret.id, GutterAction::Add))
            .unwrap();
        assert_eq!(app.saved_points()[Path::new("demo.rs")], [1, 26]);
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.cursor(doc), (26, 3));
        assert_eq!(ed.top, 15);
    }

    #[test]
    fn pinned_click_uses_original_header_for_jump_breakpoint_and_fold() {
        let root = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, root.path());
        let path = root.path().join("main.rs");
        std::fs::write(
            &path,
            format!("fn head() {{\n{}}}\n", "    call();\n".repeat(60)),
        )
        .unwrap();
        app.open(path.clone(), Some((24, 4))).unwrap();
        app.active().unwrap().1.top = 15;
        app.render(false);
        let y = viewport::TOP + 4.;
        assert_eq!(app.ui.viewport.pinned(y), Some(0));
        assert!(app.pinned_click(10., y));
        assert_eq!(app.saved_points()[Path::new("main.rs")], [1]);
        assert!(app.pinned_click(viewport::x(2), y));
        assert_eq!(app.active().unwrap().1.head, 0);
        app.cmd("back").unwrap();
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.cursor(doc), (24, 4));
        ed.top = 15;
        app.render(false);
        assert!(app.pinned_click(65., y));
        assert_eq!(app.active().unwrap().1.folds().marker(0), Some(60));
        assert!(app.ui.viewport.pinned(y).is_none());
    }

    #[test]
    fn palette_and_keyboard_share_multi_cursor_commands() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("x.rs");
        std::fs::write(&path, "one\none\none").unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, root.path());
        app.open(path, Some((1, 2))).unwrap();
        app.act(Action::Cmd("multiNext".into())).unwrap();
        app.act(Action::Cmd("multiNext".into())).unwrap();
        assert_eq!(app.active().unwrap().1.selection_count(), 2);
        app.act(Action::Cmd("multiAll".into())).unwrap();
        assert_eq!(app.active().unwrap().1.selection_count(), 3);
        app.act(Action::Cmd("multiClear".into())).unwrap();
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.selection_count(), 1);
        assert_eq!(ed.selected(doc), "one");
        ed.set_head(5, false);
        app.act(Action::Cmd("multiAbove".into())).unwrap();
        assert_eq!(app.active().unwrap().1.head, 1);
        app.act(Action::Cmd("multiClear".into())).unwrap();
        app.act(Action::Cmd("multiBelow".into())).unwrap();
        assert_eq!(app.active().unwrap().1.head, 5);
    }

    #[test]
    fn shell_interrupt_and_arrows_are_not_editor_shortcuts() {
        assert_eq!(
            terminal_key_bytes(
                &Key::Character("c".into()),
                Some("c"),
                true,
                false,
                false,
                false
            )
            .unwrap(),
            [3]
        );
        assert_eq!(
            terminal_key_bytes(&Key::Named(K::ArrowLeft), None, false, false, false, true).unwrap(),
            b"\x1bOD"
        );
        assert_eq!(
            terminal_key_bytes(&Key::Named(K::Enter), None, false, false, false, false).unwrap(),
            b"\r"
        );
    }
}
