//! Native Explorer drag capture. Sapid still owns activation and context menus.
use super::*;

const THRESHOLD: f64 = 5.;
const PADDING: f64 = 5.;
const ROW: f64 = 27.;
const PROJECT: f64 = 29.;

pub(super) struct Gesture {
    origin: (f64, f64),
    root: PathBuf,
    version: u64,
    index: u64,
    source: PathBuf,
    paths: Vec<PathBuf>,
}

impl Gesture {
    fn current(&self, app: &App) -> bool {
        self.root == app.root
            && self.index == app.index_version
            && self.version == app.ui.tree_version.get_untracked()
    }
}

#[derive(Debug, PartialEq)]
enum Hit {
    Root,
    Row(usize),
}

// Geometry is in logical window pixels. Include only the actual scrollport
// and project header, never the neighboring outline or scrollbar.
fn hit(rect: Rect, offset: f64, rows: usize, (x, y): (f64, f64)) -> Option<Hit> {
    if !(rect.width > 0.
        && rect.height > 0.
        && x >= rect.x
        && x < rect.x + rect.width
        && y >= rect.y - PROJECT
        && y < rect.y + rect.height)
    {
        return None;
    }
    if y < rect.y {
        return Some(Hit::Root);
    }
    if PADDING + rows as f64 * ROW > rect.height && x >= rect.x + rect.width - 14. {
        return None;
    }
    let local = y - rect.y + offset - PADDING;
    if local < 0. || local >= rows as f64 * ROW {
        return Some(Hit::Root);
    }
    Some(Hit::Row((local / ROW).floor() as usize))
}

fn destination(paths: &[PathBuf], folder: &Path, copy: bool) -> bool {
    // A batch may contain siblings already in this folder. The transaction
    // skips those moves, but a recursive drop invalidates the whole batch.
    !paths.iter().any(|source| folder.starts_with(source))
        && paths
            .iter()
            .any(|source| copy || source.parent() != Some(folder))
}

#[cfg(test)]
#[test]
fn tree_hit_respects_scroll_clip_padding_and_scrollbar() {
    let rect = Rect {
        x: 42.,
        y: 90.,
        width: 250.,
        height: 100.,
    };
    assert_eq!(hit(rect, 0., 6, (43., 89.)), Some(Hit::Root));
    assert_eq!(hit(rect, 0., 6, (43., 94.)), Some(Hit::Root));
    assert_eq!(hit(rect, 0., 6, (43., 95.)), Some(Hit::Row(0)));
    assert_eq!(hit(rect, 28., 6, (43., 94.)), Some(Hit::Row(1)));
    assert_eq!(hit(rect, 28., 6, (43., 189.)), Some(Hit::Row(4)));
    assert_eq!(hit(rect, 28., 6, (43., 190.)), None);
    assert_eq!(hit(rect, 0., 6, (285., 128.)), None);
    assert_eq!(hit(rect, 0., 1, (285., 128.)), Some(Hit::Root));
    assert_eq!(hit(rect, 0., 1, (292., 127.)), None);
    let folder = Path::new("root");
    let source = [folder.join("sub")];
    assert!(!destination(&source, folder, false));
    assert!(destination(&source, folder, true));
    assert!(!destination(&source, &folder.join("sub/nested"), true));
}

impl WindowHost {
    fn explorer_available(&self) -> bool {
        let ui = self.app.ui;
        self.app.panel == "explorer"
            && !self.app.auxiliary
            && !self.drag
            && !self.map_drag
            && !self.term_drag
            && !self.slider_press
            && self.term_capture.is_none()
            && !self.app.terminal_slider_dragging()
            && ui.palette.with_untracked(String::is_empty)
            && ui.tree_node.get_untracked().is_some()
            && ui.scm.history_menu.get_untracked().is_none()
            && ui.tools.menu.with_untracked(Option::is_none)
            && ui.gutter.with_untracked(Option::is_none)
            && !self.app.process_open()
    }

    fn explorer_at(&self) -> Option<(PathBuf, bool)> {
        let ui = self.app.ui;
        let rect = ui.tree_bounds.get_untracked()?;
        if ui.notices.contains(self.pointer)
            || self.app.over_hover(self.pointer)
            || ui
                .term_suggest
                .with_untracked(|v| v.as_ref().is_some_and(|s| self.in_rect(s.bounds)))
        {
            return None;
        }
        ui.tree.with_untracked(|rows| {
            match hit(
                rect,
                ui.tree_offset.get_untracked(),
                rows.len(),
                self.pointer,
            )? {
                Hit::Root => Some((self.app.root.clone(), true)),
                Hit::Row(i) => match &rows.get(i)?.action {
                    Action::Toggle(path) => Some((path.clone(), true)),
                    Action::Open(path, _) => Some((path.clone(), false)),
                    _ => None,
                },
            }
        })
    }

    pub(super) fn cancel_explorer_drag(&mut self) {
        if self.explorer_drag.take().is_some() {
            self.app.ui.explorer_modifiers(false, false);
            set(self.app.ui.tree_suppress, true);
            set(self.app.ui.tree_drop, None);
        }
    }

    pub(super) fn update_explorer_drag(&mut self) {
        let Some(drag) = &self.explorer_drag else {
            return;
        };
        if !drag.current(&self.app) || !self.explorer_available() {
            self.cancel_explorer_drag();
            return;
        }
        if drag.paths.is_empty() {
            let (x, y) = drag.origin;
            if (x - self.pointer.0).hypot(y - self.pointer.1) < THRESHOLD {
                return;
            }
            // Ordinary clicks never need to read workspace drag settings.
            let paths = self.app.drag_sources(&drag.source);
            if paths.is_empty() {
                self.cancel_explorer_drag();
                return;
            }
            set(self.app.ui.tree_suppress, true);
            self.app.ui.explorer_modifiers(false, false);
            self.explorer_drag.as_mut().unwrap().paths = paths;
        }
        let paths = &self.explorer_drag.as_ref().unwrap().paths;
        let copy = self.mods.alt_key() || self.mods.control_key() || self.mods.meta_key();
        let target = self.explorer_at().and_then(|(path, dir)| {
            let folder = if dir { path.as_path() } else { path.parent()? };
            destination(paths, folder, copy)
                .then(|| ((path != self.app.root).then_some(path), copy, paths.len()))
        });
        set(self.app.ui.tree_drop, target);
    }

    pub(super) fn explorer_pointer(&mut self, event: &WindowEvent, scale: f64) -> Option<bool> {
        let ui = self.app.ui;
        match event {
            WindowEvent::PointerLeft { .. }
            | WindowEvent::Focused(false)
            | WindowEvent::SurfaceResized(_) => self.cancel_explorer_drag(),
            WindowEvent::PointerButton {
                state: ElementState::Pressed,
                position,
                button,
                ..
            } => {
                self.cancel_explorer_drag();
                if button.clone().mouse_button() != Some(MouseButton::Left) {
                    return None;
                }
                set(ui.tree_suppress, false);
                if !self.explorer_available() {
                    return None;
                }
                self.pointer = (position.x / scale, position.y / scale);
                let (source, _) = self.explorer_at()?;
                if source != self.app.root {
                    self.explorer_drag = Some(Gesture {
                        origin: self.pointer,
                        root: self.app.root.clone(),
                        version: ui.tree_version.get_untracked(),
                        index: self.app.index_version,
                        source,
                        paths: vec![],
                    });
                }
            }
            WindowEvent::PointerMoved { position, .. } if self.explorer_drag.is_some() => {
                self.pointer = (position.x / scale, position.y / scale);
                self.update_explorer_drag();
                if ui.tree_suppress.get_untracked() {
                    return Some(true);
                }
            }
            WindowEvent::PointerButton {
                state: ElementState::Released,
                position,
                button,
                ..
            } if self.explorer_drag.is_some()
                && button.clone().mouse_button() == Some(MouseButton::Left) =>
            {
                self.pointer = (position.x / scale, position.y / scale);
                self.update_explorer_drag();
                let target = ui.tree_drop.get_untracked();
                set(ui.tree_drop, None);
                if let Some(drag) = self.explorer_drag.take()
                    && let Some((path, copy, _)) = target
                    && self.app.drag_sources(&drag.source) == drag.paths
                {
                    let path = path.unwrap_or(drag.root);
                    if let Err(error) = self.app.explorer_drop(drag.paths, path, copy) {
                        self.app.status(error);
                    }
                }
                // Forward release to clear the native captured button. Its
                // on_press checks tree_suppress before sending a click.
                return Some(false);
            }
            _ => {}
        }
        None
    }
}
