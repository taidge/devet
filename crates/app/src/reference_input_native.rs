//! Shared native input for the reference peek and hierarchy source editors.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Surface {
    Reference,
    Hierarchy,
}

// Tickets are local to a hierarchy session. Neither component identifies a
// preview by itself, and neither should alias the reference card's token.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Reference { token: u64, right: bool },
    Hierarchy { epoch: u64, ticket: u64 },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    owner: Owner,
    doc: u64,
    revision: u64,
}

impl Surface {
    fn focused(app: &App) -> Option<Self> {
        if app.hierarchy_editing() {
            Some(Self::Hierarchy)
        } else {
            app.reference_editing().then_some(Self::Reference)
        }
    }

    fn at(app: &App, point: (f64, f64)) -> Option<Self> {
        if app.over_hierarchy_editor(point) {
            Some(Self::Hierarchy)
        } else {
            app.over_reference_editor(point).then_some(Self::Reference)
        }
    }

    fn model(self, app: &App) -> Option<(&Document, &Editor)> {
        match self {
            Self::Reference => app.reference_editor_model(),
            Self::Hierarchy => app.hierarchy_editor_model(),
        }
    }

    fn target(self, app: &App) -> Option<Target> {
        let (doc, _) = self.model(app)?;
        let owner = match self {
            Self::Reference => {
                let right = app.panes.right;
                let token = app.ui.references[right as usize]
                    .data
                    .with_untracked(|c| c.as_ref().map(|v| v.token))?;
                Owner::Reference { token, right }
            }
            Self::Hierarchy => {
                let (epoch, ticket) = app.hierarchy_editor_token()?;
                Owner::Hierarchy { epoch, ticket }
            }
        };
        Some(Target {
            owner,
            doc: doc.id,
            revision: doc.revision,
        })
    }

    fn rect(self, app: &App) -> Option<Rect> {
        match self {
            Self::Reference => app.reference_editor_rect(),
            Self::Hierarchy => app.hierarchy_editor_rect(),
        }
    }

    fn edit<R>(
        self,
        app: &mut App,
        action: impl FnOnce(&mut Document, &mut Editor) -> R,
    ) -> Option<R> {
        match self {
            Self::Reference => app.reference_edit(action),
            Self::Hierarchy => app.hierarchy_edit(action),
        }
    }

    fn scroll(self, app: &mut App, rows: isize, columns: isize) {
        match self {
            Self::Reference => app.reference_scroll(rows, columns),
            Self::Hierarchy => app.hierarchy_scroll(rows, columns),
        }
    }

    fn save(self, app: &mut App) -> Result<(), String> {
        match self {
            Self::Reference => app.save_reference_editor(),
            Self::Hierarchy => app.save_hierarchy_editor(),
        }
    }

    fn open(self, app: &mut App, side: bool) -> Result<(), String> {
        match self {
            Self::Reference => app.open_reference_cursor(side),
            Self::Hierarchy => app.open_hierarchy_cursor(side),
        }
    }
}

#[derive(Default)]
pub(super) struct Input {
    clicks: Clicks<Target>,
    drag: Option<(Target, (f64, f64))>,
    // A composition belongs to one preview, even if the next reference
    // happens to be in the same file. A late commit cannot edit the parent.
    composition: Option<Option<Target>>,
}

fn hierarchy_shortcut(key: &Key, mods: ModifiersState, chord: bool) -> Option<&'static str> {
    if mods.alt_key() {
        return None;
    }
    if chord && !mods.shift_key() && *key == K::F2 {
        return Some("hierarchyFocus");
    }
    if mods.control_key() || mods.meta_key() {
        return None;
    }
    match key {
        Key::Named(K::Escape) => Some("hierarchyClose"),
        Key::Named(K::F12) => Some("hierarchyDefinition"),
        Key::Named(K::F4) if mods.shift_key() => Some("hierarchyPrevSite"),
        Key::Named(K::F4) => Some("hierarchyNextSite"),
        _ => None,
    }
}

fn help_shortcut(key: &Key, physical: PhysicalKey, mods: ModifiersState) -> Option<&'static str> {
    if mods.alt_key() {
        return None;
    }
    let ctrl = mods.control_key() || mods.meta_key();
    if !ctrl && !mods.shift_key() && *key == K::F1 {
        return Some("hover");
    }
    if ctrl
        && mods.shift_key()
        && (physical == PhysicalKey::Code(KeyCode::Space)
            || matches!(key, Key::Character(s) if s.as_str() == " "))
    {
        return Some("signature");
    }
    None
}

impl WindowHost {
    pub(super) fn signature_key(&mut self, event: &KeyEvent) -> bool {
        if self.app.focus != Focus::Code || !self.app.ui.palette.with_untracked(String::is_empty) {
            return false;
        }
        let shortcut = help_shortcut(&event.logical_key, event.physical_key, self.mods);
        let cycle = self.mods.alt_key()
            && !self.mods.shift_key()
            && !self.mods.control_key()
            && !self.mods.meta_key()
            && matches!(event.logical_key, Key::Named(K::ArrowUp | K::ArrowDown));
        if shortcut.is_none() && !cycle && event.logical_key != K::Escape {
            return false;
        }
        let editor = Surface::focused(&self.app);
        if editor.is_none()
            && (self.app.diff_open()
                || self.reference_list_input()
                || self.app.terminal_editor_id().is_some()
                || self.app.tabs.active.is_none())
        {
            return false;
        }
        if let Some(cmd) = shortcut {
            if cmd == "hover" && editor.is_none() {
                return false;
            }
            self.reference_input.drag = None;
            self.reference_input.clicks.last = None;
            if !event.repeat && editor.is_none_or(|view| view.model(&self.app).is_some()) {
                if self.app.embedded_suggestion_active() || self.app.suggesting() {
                    self.app.hide_suggestions();
                }
                if let Err(error) = self.app.cmd(cmd) {
                    self.app.status(error);
                }
            }
            return true;
        }
        if (self.app.suggesting() || self.app.embedded_suggestion_active())
            && self.completion_key(event, editor.is_some())
        {
            return true;
        }
        if !self.app.signature_active() {
            return false;
        }
        self.reference_input.clicks.last = None;
        self.reference_input.drag = None;
        if cycle {
            // A pending request or a single overload still owns Alt+Arrow.
            // Falling through to the editor would move a line of code.
            self.app
                .cycle_embedded_signature(event.logical_key == K::ArrowDown);
        } else {
            self.app.dismiss_embedded_help();
        }
        true
    }

    fn paste_embedded(&mut self, surface: Surface, text: &str) -> Result<(), String> {
        if text.contains('\0') || text.len() > workspace::MAX_BYTES as usize {
            return Err("Clipboard text is too large or contains NUL".into());
        }
        let copied = &self.copied_parts;
        surface
            .edit(&mut self.app, |doc, ed| {
                ed.paste(doc, text, copied, workspace::MAX_BYTES as usize)
            })
            .ok_or("Source preview is not ready")?
    }

    fn embedded_clipboard(&mut self, surface: Surface, cmd: &str) -> Result<(), String> {
        let Some((doc, ed)) = surface.model(&self.app) else {
            return Err("Source preview is not ready".into());
        };
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
        }
        let clipboard = self.clipboard.as_mut().unwrap();
        if cmd == "v" {
            let text = clipboard.get_text().map_err(|e| e.to_string())?;
            return self.paste_embedded(surface, &text);
        }
        let Some(parts) = ed.clipboard_parts(doc) else {
            return Ok(());
        };
        clipboard
            .set_text(parts.join("\n"))
            .map_err(|e| e.to_string())?;
        self.copied_parts = if parts.len() > 1 { parts } else { vec![] };
        if cmd == "x" {
            surface.edit(&mut self.app, |d, e| e.insert(d, ""));
        }
        Ok(())
    }

    pub(super) fn embedded_editor_key(&mut self, event: &KeyEvent, chord: bool) -> bool {
        self.reference_input.clicks.last = None;
        if !self.app.ui.palette.with_untracked(String::is_empty) {
            return false;
        }
        let surface = Surface::focused(&self.app);
        let ctrl = self.mods.control_key() || self.mods.meta_key();
        let shift = self.mods.shift_key();
        let alt = self.mods.alt_key();
        let mut was_suggesting = false;
        if let Some(editor) = surface {
            self.reference_input.drag = None;
            if ctrl
                && !alt
                && !shift
                && (event.physical_key == PhysicalKey::Code(KeyCode::Space)
                    || matches!(&event.logical_key, Key::Character(s) if s.as_str() == " " || s.eq_ignore_ascii_case("j")))
            {
                if !event.repeat && editor.model(&self.app).is_some() {
                    self.app.dismiss_embedded_help();
                    self.app.suggest(false);
                }
                return true;
            }
            if self.app.embedded_suggestion_active() {
                was_suggesting = self.app.suggesting();
                if self.completion_key(event, true) {
                    return true;
                }
                // A modifier alone isn't a cursor change. Preserve the list
                // through Shift before typing another identifier character.
                if !matches!(
                    event.logical_key,
                    Key::Named(K::Alt | K::Control | K::Meta | K::Shift)
                ) {
                    self.app.hide_suggestions();
                }
            }
            if !matches!(
                event.logical_key,
                Key::Named(K::Alt | K::Control | K::Meta | K::Shift)
            ) && !self.app.signature_active()
                && self.app.dismiss_embedded_help()
                && event.logical_key == K::Escape
            {
                return true;
            }
            if !ctrl
                && !alt
                && matches!(event.logical_key, Key::Named(K::Tab | K::Escape))
                && editor
                    .model(&self.app)
                    .is_some_and(|(doc, ed)| ed.snippet_active(doc))
            {
                editor.edit(&mut self.app, |doc, ed| {
                    if event.logical_key == K::Escape {
                        ed.snippet_cancel();
                    } else {
                        ed.snippet_step(doc, shift);
                    }
                });
                return true;
            }
        } else if matches!(self.app.focus, Focus::Code | Focus::Hierarchy)
            && event.logical_key == K::Escape
            && self.app.dismiss_embedded_help()
        {
            // A pointer hover can appear before the preview gains focus.
            return true;
        }
        if surface == Some(Surface::Hierarchy) || self.app.focus == Focus::Hierarchy {
            if reference_native::starts_focus_chord(event, self.mods) {
                self.reference_input.drag = None;
                self.reference_prefix = Some(Instant::now());
                self.app.status("Ctrl+K · F2 to switch hierarchy focus");
                return true;
            }
            // Only intercept the shared focus chord in the tree. Its other
            // keys (including Tab) retain the panel's normal routing.
            if (surface.is_some() || (chord && event.logical_key == K::F2))
                && let Some(cmd) = hierarchy_shortcut(&event.logical_key, self.mods, chord)
            {
                self.reference_input.drag = None;
                if !event.repeat || matches!(cmd, "hierarchyPrevSite" | "hierarchyNextSite") {
                    self.command(cmd);
                }
                return true;
            }
        }
        let Some(surface) = surface else {
            return false;
        };
        let name = match &event.logical_key {
            Key::Character(s) => s.to_ascii_lowercase().to_string(),
            _ => String::new(),
        };
        if ctrl && !alt && name == "p" {
            if !event.repeat {
                self.command(if shift { "commands" } else { "quick" });
            }
            return true;
        }
        if surface == Surface::Reference
            && ((!ctrl
                && !alt
                && matches!(event.logical_key, Key::Named(K::F4 | K::F12 | K::Escape)))
                || (chord && event.logical_key == K::F2)
                || reference_native::starts_focus_chord(event, self.mods))
        {
            self.reference_key(event, chord);
            return true;
        }
        // Even while waiting for a new source or recovering from a failed
        // load, the active preview owns input. Do not fall through to Code.
        if surface.model(&self.app).is_none() {
            return true;
        }
        if ctrl && !alt {
            match name.as_str() {
                "c" | "x" | "v" => {
                    if !event.repeat
                        && let Err(e) = self.embedded_clipboard(surface, &name)
                    {
                        self.app.status(e);
                    }
                    return true;
                }
                "s" => {
                    if !event.repeat
                        && !shift
                        && let Err(e) = surface.save(&mut self.app)
                    {
                        self.app.status(e);
                    }
                    return true;
                }
                "a" | "y" | "z" => {
                    let origin = surface.model(&self.app).map(|(d, _)| d.id);
                    if name != "a" {
                        match self
                            .app
                            .offer_workspace_history(origin, name == "y" || shift)
                        {
                            Ok(true) => return true,
                            Err(e) => {
                                self.app.status(e);
                                return true;
                            }
                            Ok(false) => {}
                        }
                    }
                    surface.edit(&mut self.app, |doc, ed| match name.as_str() {
                        "a" => ed.select_all(doc),
                        "z" if !shift => ed.undo(doc),
                        _ => ed.redo(doc),
                    });
                    return true;
                }
                _ => {}
            }
        }
        let page = surface
            .rect(&self.app)
            .map_or(1, |r| viewport::rows(r.height));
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
        if let Some(motion) = motion {
            surface.edit(&mut self.app, |doc, ed| {
                ed.move_cursor(doc, motion, shift, page)
            });
        } else if !ctrl
            && !alt
            && matches!(
                event.logical_key,
                Key::Named(K::Tab | K::Backspace | K::Delete | K::Enter)
            )
        {
            surface.edit(&mut self.app, |doc, ed| match event.logical_key {
                Key::Named(K::Tab) => ed.indent(doc, shift),
                Key::Named(K::Backspace) => ed.backspace(doc),
                Key::Named(K::Delete) => ed.delete(doc),
                _ => ed.newline(doc),
            });
        } else if ctrl == alt
            && let Some(text) = event.text.as_deref()
            && !text.is_empty()
            && !text.chars().any(char::is_control)
        {
            let auto = surface.edit(&mut self.app, |doc, ed| {
                let before = doc.revision;
                ed.type_text(doc, text);
                doc.revision != before && automatic_completion(doc, ed, text, was_suggesting)
            });
            if auto == Some(true) && Surface::focused(&self.app) == Some(surface) {
                self.app.suggest(true);
            }
        }
        true
    }

    fn place_embedded(&mut self, surface: Surface, extend: bool) {
        let Some(r) = surface.rect(&self.app) else {
            return;
        };
        if extend {
            // Edge scrolling moves the embedded view alone. Keep the
            // anchored selection even if the pointer has left the card.
            let rows = if self.pointer.1 < r.y {
                -1
            } else if self.pointer.1 >= r.y + r.height {
                1
            } else {
                0
            };
            let columns = if self.pointer.0 < r.x {
                -2
            } else if self.pointer.0 >= r.x + r.width {
                2
            } else {
                0
            };
            if rows != 0 || columns != 0 {
                surface.scroll(&mut self.app, rows, columns);
            }
        }
        let x = (self.pointer.0 - r.x).clamp(0., (r.width - 1.).max(0.));
        let y = (self.pointer.1 - r.y).clamp(0., (r.height - 1.).max(0.));
        surface.edit(&mut self.app, |doc, ed| {
            let row = viewport::row_under(ed, y);
            let at = viewport::hit(doc, ed, x, y);
            ed.set_head_on_row(doc, at, row, extend);
        });
    }

    pub(super) fn intercept_embedded_selection(&mut self, event: &WindowEvent, scale: f64) -> bool {
        if matches!(
            event,
            WindowEvent::Focused(false)
                | WindowEvent::SurfaceResized(_)
                | WindowEvent::CloseRequested
        ) {
            self.reference_input.clicks.last = None;
            self.reference_input.drag = None;
            if self.reference_input.composition.is_some() {
                self.reference_input.composition = Some(None);
            }
        }
        let Some((target, previous)) = self.reference_input.drag else {
            return false;
        };
        let (position, release) = match event {
            WindowEvent::PointerMoved { position, .. } => (position, false),
            WindowEvent::PointerButton {
                position,
                state: ElementState::Released,
                button,
                ..
            } if button.clone().mouse_button() == Some(MouseButton::Left) => (position, true),
            WindowEvent::PointerButton {
                state: ElementState::Pressed,
                ..
            } => {
                self.reference_input.drag = None;
                return false;
            }
            WindowEvent::MouseWheel { .. } => return true,
            _ => return false,
        };
        self.pointer = (position.x / scale, position.y / scale);
        self.reference_input.drag = (!release).then_some((target, self.pointer));
        if let Some(surface) = Surface::focused(&self.app)
            && surface.target(&self.app) == Some(target)
            && self.app.ui.palette.with_untracked(String::is_empty)
            && !self.app.process_open()
        {
            if previous != self.pointer {
                self.place_embedded(surface, true);
            }
            if self
                .reference_input
                .clicks
                .last
                .is_some_and(|(_, _, p, _)| {
                    (p.0 - self.pointer.0).abs() > 4. || (p.1 - self.pointer.1).abs() > 4.
                })
            {
                self.reference_input.clicks.last = None;
            }
        } else {
            self.reference_input.drag = None;
            self.reference_input.clicks.last = None;
        }
        true
    }

    pub(super) fn embedded_editor_input(&mut self, event: &WindowEvent, scale: f64) -> bool {
        if !matches!(
            event,
            WindowEvent::Ime(_)
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::PointerButton {
                    state: ElementState::Pressed,
                    ..
                }
        ) {
            return false;
        }
        let editing = Surface::focused(&self.app)
            .filter(|_| self.app.ui.palette.with_untracked(String::is_empty));
        match event {
            WindowEvent::Ime(Ime::Preedit(text, _)) => {
                if !text.is_empty() {
                    if self.app.embedded_suggestion_active() {
                        self.app.hide_suggestions();
                    }
                    self.reference_input.composition =
                        editing.map(|surface| surface.target(&self.app));
                }
                return editing.is_some();
            }
            WindowEvent::Ime(Ime::Disabled) => {
                self.reference_input.composition = None;
                return false;
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                let owner = self.reference_input.composition.take();
                let Some(surface) = editing else {
                    return owner.is_some();
                };
                if !text.is_empty()
                    && !text.contains('\0')
                    && owner.is_none_or(|old| old.is_some() && old == surface.target(&self.app))
                {
                    if self.app.embedded_suggestion_active() {
                        self.app.hide_suggestions();
                    }
                    if !self.app.signature_active() {
                        self.app.dismiss_embedded_help();
                    }
                    surface.edit(&mut self.app, |doc, ed| ed.insert(doc, text));
                }
                return true;
            }
            _ => {}
        }
        if !self.app.ui.palette.with_untracked(String::is_empty)
            || self.map_drag
            || self.drag
            || self.term_drag
            || self.term_capture.is_some()
            || self.text_drag.is_some()
            || self.explorer_drag.is_some()
            || self.peek_drag.is_some()
            || self.slider_press
            || self.over_completions()
            || self.app.over_embedded_help(self.pointer)
        {
            return false;
        }
        if self.app.embedded_suggestion_active() {
            self.app.hide_suggestions();
        }
        if matches!(event, WindowEvent::PointerButton { .. })
            || Surface::at(&self.app, self.pointer).is_some()
        {
            self.app.dismiss_embedded_help();
        }
        match event {
            WindowEvent::PointerButton {
                position,
                state: ElementState::Pressed,
                button,
                ..
            } if button.clone().mouse_button() == Some(MouseButton::Left) => {
                self.pointer = (position.x / scale, position.y / scale);
                if self.app.over_hover(self.pointer) {
                    return false;
                }
                let surface = Surface::at(&self.app, self.pointer);
                // Sapid toolbar buttons toggle on release and need to see the
                // original focus. Only clear it here for a main editor press.
                if surface != Some(Surface::Hierarchy)
                    && self.app.ui.peek.editing.get_untracked()
                    && self.over_code()
                {
                    self.app.focus_hierarchy_editor(false);
                }
                let Some(surface) = surface else {
                    self.reference_input.clicks.last = None;
                    if self.app.reference_visible() && !self.app.over_preview(self.pointer) {
                        self.app.focus_reference_editor(false);
                    }
                    return false;
                };
                self.app.dismiss_hover();
                self.app.hot_link(None);
                self.clicks.last = None;
                let focused = match surface {
                    Surface::Reference => self.app.focus_reference_editor(true),
                    Surface::Hierarchy => self.app.focus_hierarchy_editor(true),
                };
                if !focused {
                    return true;
                }
                let Some(stamp) = surface.target(&self.app) else {
                    return true;
                };
                let count = self
                    .reference_input
                    .clicks
                    .next(Instant::now(), stamp, self.pointer);
                self.place_embedded(surface, self.mods.shift_key());
                if count == 2 {
                    self.reference_input.clicks.last = None;
                    let side =
                        self.mods.control_key() || self.mods.meta_key() || self.mods.alt_key();
                    if let Err(e) = surface.open(&mut self.app, side) {
                        self.app.status(e);
                    }
                } else {
                    self.reference_input.drag = Some((stamp, self.pointer));
                }
                true
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let Some(surface) = Surface::at(&self.app, self.pointer) else {
                    return false;
                };
                self.reference_input.clicks.last = None;
                let (mut x, mut y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (f64::from(*x) * 3., f64::from(*y) * 3.),
                    MouseScrollDelta::PixelDelta(p) => (
                        p.x / scale / (viewport::x(1) - viewport::x(0)),
                        p.y / scale / viewport::LINE,
                    ),
                    _ => return true,
                };
                if self.mods.shift_key() {
                    std::mem::swap(&mut x, &mut y);
                }
                surface.scroll(&mut self.app, -y.round() as isize, -x.round() as isize);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingy::event::{ButtonSource, PointerSource, ScrollSource, TouchPhase};
    use wingy::keyboard::ModifiersState as M;

    const SCALE: f64 = 1.5;

    fn fixture(test: impl FnOnce(&mut WindowHost)) {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut host = WindowHost::new(App::setup_reference_peek(&win, dir.path()));
        assert!(host.reference_list_input());
        test(&mut host);
    }

    fn key(host: &mut WindowHost, mods: M, key: Key, text: Option<&str>) {
        host.mods = mods;
        assert!(host.key(&KeyEvent {
            physical_key: PhysicalKey::Code(KeyCode::KeyA),
            key_without_modifiers: key.clone(),
            logical_key: key,
            text: text.map(Into::into),
            text_with_all_modifiers: text.map(Into::into),
            location: wingy::keyboard::KeyLocation::Standard,
            state: ElementState::Pressed,
            repeat: false,
        }));
    }

    fn cell(host: &WindowHost, column: usize, row: usize) -> (f64, f64) {
        let rect = host.app.reference_editor_rect().unwrap();
        let point = (
            rect.x + viewport::x(column) + 1.,
            rect.y + viewport::TOP + row as f64 * viewport::LINE + 2.,
        );
        assert!(host.app.over_reference_editor(point));
        point
    }

    fn button(host: &mut WindowHost, state: ElementState, (x, y): (f64, f64)) -> bool {
        host.intercept(
            &WindowEvent::PointerButton {
                device_id: None,
                primary: true,
                state,
                position: (x * SCALE, y * SCALE).into(),
                button: ButtonSource::Mouse(MouseButton::Left),
                is_macos_activation_click: false,
            },
            SCALE,
        )
    }

    fn drag(host: &mut WindowHost, (x, y): (f64, f64)) {
        assert!(host.intercept(
            &WindowEvent::PointerMoved {
                device_id: None,
                position: (x * SCALE, y * SCALE).into(),
                primary: true,
                source: PointerSource::Mouse,
            },
            SCALE
        ));
    }

    #[test]
    fn embedded_help_shortcuts_do_not_type_a_space_or_steal_completion_keys() {
        let space = PhysicalKey::Code(KeyCode::Space);
        let key_space = Key::Character(" ".into());
        assert_eq!(help_shortcut(&key_space, space, M::CONTROL), None);
        assert_eq!(
            help_shortcut(&key_space, space, M::CONTROL | M::SHIFT),
            Some("signature")
        );
        assert_eq!(
            help_shortcut(&key_space, space, M::META | M::SHIFT),
            Some("signature")
        );
        assert_eq!(
            help_shortcut(&key_space, space, M::CONTROL | M::ALT | M::SHIFT),
            None
        );
        let f1 = PhysicalKey::Code(KeyCode::F1);
        assert_eq!(
            help_shortcut(&Key::Named(K::F1), f1, M::empty()),
            Some("hover")
        );
        assert_eq!(help_shortcut(&Key::Named(K::F1), f1, M::SHIFT), None);
        fixture(|h| {
            assert!(h.app.focus_reference_editor(true));
            let before = h.app.reference_editor_model().unwrap().0.text.clone();
            key(h, M::empty(), Key::Named(K::F1), None);
            key(h, M::CONTROL | M::SHIFT, key_space, Some(" "));
            assert!(h.app.reference_editing());
            assert_eq!(h.app.reference_editor_model().unwrap().0.text, before);
        });
    }

    #[test]
    fn main_signature_owns_overload_keys_and_escape_without_moving_lines() {
        fixture(|h| {
            assert!(h.app.close_reference());
            let location = h.app.location();
            let before = h.app.tabs.current().unwrap().text.clone();
            key(
                h,
                M::CONTROL | M::SHIFT,
                Key::Character(" ".into()),
                Some(" "),
            );
            assert_eq!(h.app.tabs.current().unwrap().text, before);
            h.app.setup_embedded_help(true);
            for arrow in [K::ArrowDown, K::ArrowUp] {
                key(h, M::ALT, Key::Named(arrow), None);
                assert!(h.app.signature_active());
                assert!(h.app.embedded_help_bounds().is_some());
                assert_eq!(h.app.location(), location);
                assert_eq!(h.app.tabs.current().unwrap().text, before);
            }
            key(h, M::empty(), Key::Named(K::Escape), None);
            assert!(!h.app.signature_active());
            assert!(h.app.embedded_help_bounds().is_none());
            assert_eq!(h.app.location(), location);
        });
    }

    #[test]
    fn main_signature_is_an_overlay_and_only_outside_clicks_cancel_it() {
        fixture(|h| {
            assert!(h.app.close_reference());
            h.app.setup_embedded_help(true);
            let r = h.app.embedded_help_bounds().unwrap();
            let inside = (r.x + r.width / 2., r.y + r.height / 2.);
            let location = h.app.location();
            assert!(!h.intercept(
                &WindowEvent::PointerMoved {
                    device_id: None,
                    position: (inside.0 * SCALE, inside.1 * SCALE).into(),
                    primary: true,
                    source: PointerSource::Mouse,
                },
                SCALE,
            ));
            assert!(!button(h, ElementState::Pressed, inside));
            assert!(!button(h, ElementState::Released, inside));
            assert!(h.app.signature_active());
            assert_eq!(h.app.location(), location);
            let bounds = h.app.bounds;
            let outside = (bounds.x + viewport::x(3), bounds.y + bounds.height - 20.);
            assert!(!h.app.over_embedded_help(outside));
            button(h, ElementState::Pressed, outside);
            assert!(!h.app.signature_active());
            button(h, ElementState::Released, outside);
        });
    }

    #[test]
    fn keyboard_signature_survives_pointer_exit_and_esc_dismisses_it_before_the_preview() {
        fixture(|h| {
            assert!(h.app.focus_reference_editor(true));
            h.app.setup_embedded_help(true);
            let head = h.app.reference_editor_model().unwrap().1.head;
            let rect = h.app.bounds;
            let x = rect.x + viewport::x(2);
            let y = rect.y + viewport::TOP + 1.;
            let _ = h.intercept(
                &WindowEvent::PointerMoved {
                    device_id: None,
                    position: (x * SCALE, y * SCALE).into(),
                    primary: true,
                    source: PointerSource::Mouse,
                },
                SCALE,
            );
            assert!(h.app.embedded_help_bounds().is_some());
            key(h, M::ALT, Key::Named(K::ArrowDown), None);
            assert!(h.app.embedded_help_bounds().is_some());
            assert_eq!(h.app.reference_editor_model().unwrap().1.head, head);
            key(h, M::ALT, Key::Named(K::ArrowUp), None);
            assert!(h.app.embedded_help_bounds().is_some());
            assert_eq!(h.app.reference_editor_model().unwrap().1.head, head);
            key(h, M::empty(), Key::Named(K::Escape), None);
            assert!(h.app.embedded_help_bounds().is_none());
            assert!(h.app.reference_editing());
            key(h, M::empty(), Key::Named(K::Escape), None);
            assert!(!h.app.reference_visible());
        });
    }

    #[test]
    fn embedded_help_receives_click_and_wheel_instead_of_the_underlying_code() {
        for signature in [false, true] {
            fixture(|h| {
                assert!(h.app.focus_reference_editor(true));
                h.app.setup_embedded_help(signature);
                let help = h.app.embedded_help_bounds().unwrap();
                let p = (help.x + help.width / 2., help.y + help.height / 2.);
                let (_, ed) = h.app.reference_editor_model().unwrap();
                let before = (ed.head, ed.anchor, ed.top, ed.left);
                assert!(h.app.over_embedded_help(p));
                assert!(!button(h, ElementState::Pressed, p));
                assert!(!button(h, ElementState::Released, p));
                assert!(h.reference_input.drag.is_none());
                assert!(!h.intercept(
                    &WindowEvent::MouseWheel {
                        device_id: None,
                        delta: MouseScrollDelta::LineDelta(0., -1.),
                        phase: TouchPhase::Moved,
                        source: ScrollSource::Unknown,
                    },
                    SCALE,
                ));
                assert!(h.app.over_embedded_help(p));
                let (_, ed) = h.app.reference_editor_model().unwrap();
                assert_eq!((ed.head, ed.anchor, ed.top, ed.left), before);
            });
        }
    }

    #[test]
    fn completion_navigates_locally_and_accepts_enter_or_tab() {
        for accept in [K::Enter, K::Tab] {
            fixture(|h| {
                let outer = h.app.location();
                assert!(h.app.focus_reference_editor(true));
                h.app.setup_embedded_suggestions();
                let cursor = h.app.reference_editor_model().unwrap().1.head;
                key(h, M::empty(), Key::Named(K::ArrowDown), None);
                key(h, M::empty(), Key::Named(K::ArrowUp), None);
                key(h, M::empty(), Key::Named(K::ArrowUp), None);
                assert_eq!(h.app.reference_editor_model().unwrap().1.head, cursor);
                assert_eq!(h.app.location(), outer);
                key(h, M::empty(), Key::Named(accept), None);
                assert!(h.app.reference_editing());
                assert!(!h.app.embedded_suggestion_active());
                let (doc, ed) = h.app.reference_editor_model().unwrap();
                assert!(doc.text.starts_with("betahere goes"));
                assert_eq!(ed.head, 4);
            });
        }
    }

    #[test]
    fn completion_escape_focus_switch_and_ime_stay_local_to_the_preview() {
        fixture(|h| {
            assert!(h.app.focus_reference_editor(true));
            h.app.setup_embedded_suggestions();
            key(h, M::empty(), Key::Named(K::Escape), None);
            assert!(!h.app.embedded_suggestion_active());
            assert!(h.app.reference_editing());
            h.app.setup_embedded_suggestions();
            key(h, M::CONTROL, Key::Character("k".into()), None);
            key(h, M::empty(), Key::Named(K::F2), None);
            assert!(h.reference_list_input());
            assert!(!h.app.embedded_suggestion_active());
            key(h, M::empty(), Key::Named(K::Tab), None);
            h.app.setup_embedded_suggestions();
            assert!(h.intercept(&WindowEvent::Ime(Ime::Preedit("字".into(), None)), SCALE));
            assert!(!h.app.embedded_suggestion_active());
            assert!(h.intercept(&WindowEvent::Ime(Ime::Commit("字".into())), SCALE));
            assert!(
                h.app
                    .reference_editor_model()
                    .unwrap()
                    .0
                    .text
                    .starts_with("字here")
            );
        });
    }

    #[test]
    fn embedded_popup_gets_pointer_and_wheel_before_the_preview_underneath() {
        fixture(|h| {
            assert!(h.app.focus_reference_editor(true));
            h.app.setup_embedded_suggestions();
            let popup = h.app.embedded_popup_bounds().unwrap();
            let point = (popup.x + popup.width / 2., popup.y + popup.height / 2.);
            assert!(h.app.over_reference_editor(point));
            // Both halves of the click must reach the Sapid candidate button.
            assert!(!button(h, ElementState::Pressed, point));
            assert!(!button(h, ElementState::Released, point));
            assert!(h.reference_input.drag.is_none());
            assert!(h.over_completions());
            assert!(h.intercept(
                &WindowEvent::MouseWheel {
                    device_id: None,
                    delta: MouseScrollDelta::PixelDelta((0., -20. * SCALE).into()),
                    phase: TouchPhase::Moved,
                    source: ScrollSource::Unknown,
                },
                SCALE
            ));
            let (_, ed) = h.app.reference_editor_model().unwrap();
            assert_eq!((ed.head, ed.top), (0, 0));
            key(h, M::empty(), Key::Named(K::Enter), None);
            assert!(
                h.app
                    .reference_editor_model()
                    .unwrap()
                    .0
                    .text
                    .starts_with("beta")
            );
        });
    }

    #[test]
    fn preview_snippet_tabs_navigate_stops_and_escape_exits_snippet_first() {
        fixture(|h| {
            assert!(h.app.focus_reference_editor(true));
            h.app
                .reference_edit(|doc, ed| ed.insert_snippet(doc, "${1:first} + ${2:second}$0"))
                .unwrap()
                .unwrap();
            let selection = |host: &WindowHost| {
                let (doc, ed) = host.app.reference_editor_model().unwrap();
                ed.selected(doc).to_owned()
            };
            assert_eq!(selection(h), "first");
            key(h, M::empty(), Key::Named(K::Tab), None);
            assert_eq!(selection(h), "second");
            key(h, M::SHIFT, Key::Named(K::Tab), None);
            assert_eq!(selection(h), "first");
            key(h, M::empty(), Key::Named(K::Escape), None);
            let (doc, ed) = h.app.reference_editor_model().unwrap();
            assert!(!ed.snippet_active(doc));
            assert!(h.app.reference_editing());
            key(h, M::empty(), Key::Named(K::Escape), None);
            assert!(!h.app.reference_visible());
        });
    }

    #[test]
    fn preview_uses_primary_completion_triggers_and_ctrl_space_is_not_text() {
        fixture(|h| {
            assert!(h.app.focus_reference_editor(true));
            let before = h.app.reference_editor_model().unwrap().0.text.clone();
            key(h, M::CONTROL, Key::Character(" ".into()), Some(" "));
            assert_eq!(h.app.reference_editor_model().unwrap().0.text, before);
            let trigger = |host: &WindowHost, s, visible| {
                let (doc, ed) = host.app.reference_editor_model().unwrap();
                automatic_completion(doc, ed, s, visible)
            };
            assert!(trigger(h, ".", false));
            assert!(!trigger(h, "字_", false));
            assert!(trigger(h, "字_", true));
            assert!(!trigger(h, "(", true));
            key(h, M::empty(), Key::Character(":".into()), Some(":"));
            assert!(!trigger(h, ":", false));
            key(h, M::empty(), Key::Character(":".into()), Some(":"));
            assert!(trigger(h, ":", false));
        });
    }

    #[test]
    fn hierarchy_source_chord_navigation_and_local_indent_keys() {
        let cmd = |key, mods, chord| hierarchy_shortcut(&Key::Named(key), mods, chord);
        assert_eq!(cmd(K::F2, M::empty(), true), Some("hierarchyFocus"));
        assert_eq!(cmd(K::F2, M::CONTROL, true), Some("hierarchyFocus"));
        assert_eq!(cmd(K::F2, M::empty(), false), None);
        assert_eq!(cmd(K::F4, M::empty(), false), Some("hierarchyNextSite"));
        assert_eq!(cmd(K::F4, M::SHIFT, false), Some("hierarchyPrevSite"));
        assert_eq!(cmd(K::F4, M::ALT, false), None);
        assert_eq!(cmd(K::F12, M::empty(), false), Some("hierarchyDefinition"));
        assert_eq!(cmd(K::Escape, M::empty(), false), Some("hierarchyClose"));
        assert_eq!(cmd(K::Tab, M::empty(), false), None);
        assert_eq!(cmd(K::Tab, M::SHIFT, false), None);
        fixture(|h| {
            h.app.focus = Focus::Hierarchy;
            key(h, M::CONTROL, Key::Character("k".into()), None);
            assert!(h.reference_prefix.is_some());
            key(h, M::empty(), Key::Named(K::F2), None);
            assert!(h.reference_prefix.is_none());
            assert!(!h.app.reference_editing());
        });
    }

    #[test]
    fn panel_button_press_keeps_editor_focus_until_sapid_dispatches() {
        fixture(|h| {
            let bounds = h.app.bounds;
            set(h.app.ui.peek.editing, true);
            let panel = (bounds.x + 20., bounds.y + bounds.height + 12.);
            assert!(!h.embedded_editor_input(
                &WindowEvent::PointerButton {
                    device_id: None,
                    primary: true,
                    state: ElementState::Pressed,
                    position: (panel.0 * SCALE, panel.1 * SCALE).into(),
                    button: ButtonSource::Mouse(MouseButton::Left),
                    is_macos_activation_click: false,
                },
                SCALE
            ));
            assert!(h.app.ui.peek.editing.get_untracked());
            let code = (bounds.x + viewport::x(1), bounds.y + viewport::TOP + 1.);
            assert!(button(h, ElementState::Pressed, code));
            assert!(!h.app.ui.peek.editing.get_untracked());
        });
    }

    #[test]
    fn clicks_do_not_cross_hierarchy_sessions_or_site_tickets() {
        let mut clicks = Clicks::default();
        let now = Instant::now();
        let mut press = |epoch, ticket| {
            let target = Target {
                owner: Owner::Hierarchy { epoch, ticket },
                doc: 2,
                revision: 3,
            };
            clicks.next(now, target, (50., 5.))
        };
        assert_eq!(press(1, 2), 1);
        assert_eq!(press(2, 2), 1);
        assert_eq!(press(2, 3), 1);
        assert_eq!(press(2, 3), 2);
    }

    #[test]
    fn a_hierarchy_drag_and_late_ime_cannot_write_to_the_same_file_in_references() {
        fixture(|h| {
            key(h, M::empty(), Key::Named(K::Tab), None);
            let stamp = Surface::Reference.target(&h.app).unwrap();
            let Owner::Reference { token, .. } = stamp.owner else {
                unreachable!()
            };
            let stale = Target {
                owner: Owner::Hierarchy {
                    epoch: token,
                    ticket: token,
                },
                ..stamp
            };
            let (doc, ed) = h.app.reference_editor_model().unwrap();
            let before = (doc.text.clone(), ed.head, ed.anchor);
            let end = cell(h, 5, 0);
            h.reference_input.drag = Some((stale, cell(h, 1, 0)));
            drag(h, end);
            assert!(h.reference_input.drag.is_none());
            h.reference_input.composition = Some(Some(stale));
            assert!(h.intercept(&WindowEvent::Ime(Ime::Commit("字".into())), SCALE));
            let (doc, ed) = h.app.reference_editor_model().unwrap();
            assert_eq!((doc.text.clone(), ed.head, ed.anchor), before);
        });
    }

    #[test]
    fn embedded_navigation_indentation_undo_redo_save_and_late_ime() {
        fixture(|h| {
            let code = h.app.location().unwrap();
            let old = h.app.tabs.current().unwrap().text.clone();
            key(h, M::empty(), Key::Named(K::Tab), None);
            assert!(h.app.reference_editing());
            key(h, M::empty(), Key::Named(K::End), None);
            key(h, M::empty(), Key::Character("x".into()), Some("x"));
            let edit = h.app.reference_editor_model().unwrap().0.text.clone();
            assert!(edit.starts_with("here goesx\n"));
            assert_eq!(h.app.location(), Some(code.clone()));
            key(h, M::empty(), Key::Named(K::Tab), None);
            assert!(h.app.reference_editing());
            assert_ne!(h.app.reference_editor_model().unwrap().0.text, edit);
            key(h, M::CONTROL, Key::Character("z".into()), None);
            assert_eq!(h.app.reference_editor_model().unwrap().0.text, edit);
            key(h, M::CONTROL | M::SHIFT, Key::Character("z".into()), None);
            assert_ne!(h.app.reference_editor_model().unwrap().0.text, edit);
            key(h, M::CONTROL, Key::Character("z".into()), None);
            key(h, M::CONTROL, Key::Character("s".into()), None);
            assert_eq!(std::fs::read_to_string(&code.path).unwrap(), edit);
            assert_ne!(old, edit);
            assert!(h.intercept(&WindowEvent::Ime(Ime::Preedit("候".into(), None)), 1.));
            key(h, M::empty(), Key::Named(K::Escape), None);
            assert!(!h.app.reference_visible());
            assert!(h.intercept(&WindowEvent::Ime(Ime::Commit("候".into())), 1.));
            assert_eq!(h.app.tabs.current().unwrap().text, edit);
        });
    }

    #[test]
    fn selection_and_wheel_use_embedded_coordinates_then_an_outer_click_returns_focus() {
        fixture(|h| {
            let original = h.app.location();
            let start = cell(h, 1, 0);
            let end = cell(h, 4, 0);
            assert!(button(h, ElementState::Pressed, start));
            assert!(h.app.reference_editing());
            drag(h, end);
            assert!(button(h, ElementState::Released, end));
            let (doc, ed) = h.app.reference_editor_model().unwrap();
            assert_eq!(ed.selected(doc), "ere");
            assert_eq!(original, h.app.location());
            assert!(h.paste_embedded(Surface::Reference, "x\0").is_err());
            h.paste_embedded(Surface::Reference, "123").unwrap();
            assert!(
                h.app
                    .reference_editor_model()
                    .unwrap()
                    .0
                    .text
                    .starts_with("h123 goes")
            );
            assert!(h.intercept(&WindowEvent::Ime(Ime::Commit("字".into())), SCALE));
            assert!(
                h.app
                    .reference_editor_model()
                    .unwrap()
                    .0
                    .text
                    .starts_with("h123字 goes")
            );
            let before = h.app.active().unwrap().1.top;
            key(h, M::CONTROL, Key::Named(K::End), None);
            h.paste_embedded(Surface::Reference, &"source line\n".repeat(32))
                .unwrap();
            let top = h.app.reference_editor_model().unwrap().1.top;
            assert!(top > 0);
            h.mods = M::empty();
            h.pointer = cell(h, 1, 0);
            assert!(h.intercept(
                &WindowEvent::MouseWheel {
                    device_id: None,
                    delta: MouseScrollDelta::LineDelta(0., 1.),
                    phase: TouchPhase::Moved,
                    source: ScrollSource::Unknown,
                },
                SCALE
            ));
            assert_eq!(h.app.reference_editor_model().unwrap().1.top, top - 3);
            assert_eq!(h.app.active().unwrap().1.top, before);
            let r = h.app.bounds;
            let outside = (r.x + viewport::x(1) + 1., r.y + viewport::TOP + 1.);
            assert!(button(h, ElementState::Pressed, outside));
            assert!(button(h, ElementState::Released, outside));
            assert!(!h.app.reference_editing() && !h.app.reference_tree_focused());
        });
    }

    #[test]
    fn double_press_opens_the_reference_and_modifiers_choose_the_other_group() {
        for modifier in [M::empty(), M::CONTROL, M::ALT, M::META] {
            fixture(|h| {
                let point = cell(h, 3, 0);
                h.mods = modifier;
                assert!(button(h, ElementState::Pressed, point));
                assert!(button(h, ElementState::Released, point));
                assert!(h.app.reference_editing());
                assert!(button(h, ElementState::Pressed, point));
                assert_eq!(h.app.panes.other.is_some(), !modifier.is_empty());
                assert_eq!(h.app.reference_visible(), !modifier.is_empty());
                assert!(h.reference_input.drag.is_none());
            });
        }
    }

    #[test]
    fn replacing_the_preview_invalidates_an_active_drag() {
        fixture(|h| {
            let start = cell(h, 1, 0);
            let end = cell(h, 5, 0);
            assert!(button(h, ElementState::Pressed, start));
            assert!(h.app.close_reference());
            let code = h.app.location();
            drag(h, end);
            assert!(h.reference_input.drag.is_none());
            assert_eq!(h.app.location(), code);
        });
    }
}
