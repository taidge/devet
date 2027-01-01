//! Short-lived symbol navigation decoration.
use super::*;
use crate::{lsp::navigation::Range as LspRange, viewport::SymbolMark};
use std::time::{Duration, Instant};

const DURATION: Duration = Duration::from_millis(350);

pub(super) struct Flash {
    mark: SymbolMark,
    token: u64,
    // Dropping this handle cancels a still-waiting timer. The token also
    // protects a replacement when an earlier timeout is already in the bus.
    _cancel: mpsc::Sender<()>,
}

fn target(
    doc: &Document,
    ed: &mut Editor,
    start: (usize, usize),
    end: (usize, usize),
) -> Option<SymbolMark> {
    if start > end {
        return None;
    }
    let range = LspRange {
        start: (start.0.checked_sub(1)?, start.1.checked_sub(1)?),
        end: (end.0.checked_sub(1)?, end.1.checked_sub(1)?),
    };
    if !ed.folds().current(doc) {
        ed.resync(doc);
    }
    // Same UTF-16, grapheme and line-end validation as document highlights.
    let decode = highlights::byte_ranges(doc, ed, std::iter::once(&range));
    Some(SymbolMark {
        doc: doc.id,
        revision: doc.revision,
        bytes: decode(&range)?,
    })
}

impl App {
    pub(super) fn flash_symbol(&mut self, start: (usize, usize), end: (usize, usize)) {
        self.services.symbol_flash = None;
        let Some(mark) = self
            .active()
            .and_then(|(doc, ed)| target(doc, ed, start, end))
        else {
            return;
        };
        let token = self.services.next();
        let bus = self.bus.clone();
        let deadline = Instant::now() + DURATION;
        let (cancel, timer) = mpsc::channel();
        if thread::Builder::new()
            .name("devet-symbol-flash".into())
            .spawn(move || {
                let wait = deadline.saturating_duration_since(Instant::now());
                if timer.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Timeout) {
                    bus.post(Message::SymbolFlash(token));
                }
            })
            .is_ok()
        {
            self.services.symbol_flash = Some(Flash {
                mark,
                token,
                _cancel: cancel,
            });
        }
    }

    pub(in crate::app) fn sync_symbol_flash(&mut self) {
        let active = self.tabs.active;
        let peer = self.panes.other;
        let flash = &mut self.services.symbol_flash;
        if let Some(Flash { mark, .. }) = flash.as_ref()
            && ((active != Some(mark.doc) && peer != Some(mark.doc))
                || !self
                    .tabs
                    .docs
                    .iter()
                    .any(|d| d.id == mark.doc && d.revision == mark.revision))
        {
            *flash = None;
        }
        // A split may have two independent views of the same document.
        for (view, id) in [(self.ui.viewport, active), (self.ui.peer, peer)] {
            view.symbol_mark(
                flash
                    .as_ref()
                    .filter(|f| Some(f.mark.doc) == id)
                    .map(|f| f.mark.clone()),
            );
        }
    }

    pub(in crate::app) fn expire_symbol_flash(&mut self, token: u64) -> bool {
        if self
            .services
            .symbol_flash
            .as_ref()
            .is_some_and(|f| f.token == token)
        {
            self.services.symbol_flash = None;
            // Do not refresh an unrelated picker or recompute LSP overlays
            // merely to retire a passive decoration.
            self.ui.viewport.clear_symbol_mark();
            self.ui.peer.clear_symbol_mark();
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_based_utf16_ranges_cannot_split_a_surrogate_or_combining_cluster() {
        let mut tabs = Tabs::default();
        tabs.open("a.txt".into(), "😀e\u{301}z\n中".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        let mark = target(doc, &mut ed, (1, 3), (2, 2)).unwrap();
        assert_eq!(&doc.text[mark.bytes], "e\u{301}z\n中");
        for (start, end) in [
            ((0, 1), (1, 3)),
            ((1, 0), (1, 3)),
            ((1, 2), (1, 3)),
            ((1, 3), (1, 4)),
            ((1, 5), (1, 3)),
            ((1, 6), (1, 7)),
            ((1, 1), (3, 1)),
        ] {
            assert!(target(doc, &mut ed, start, end).is_none());
        }
    }

    fn fixture(win: &WindowApp, root: &Path) -> App {
        let mut app = create(win, root);
        app.bounds = Rect {
            x: 0.,
            y: 0.,
            width: 720.,
            height: 432.,
        };
        app.tabs.open(root.join("symbol.txt"), "a界b\nxy".into());
        app.show(Some((1, 2)));
        app
    }

    #[test]
    fn split_mirrors_share_the_flash_and_late_timeouts_cannot_erase_a_new_target() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = fixture(&win, root.path());
        app.cmd("split").unwrap();
        app.flash_symbol((1, 2), (2, 2));
        let old = app.services.symbol_flash.as_ref().unwrap().token;
        app.render(false);
        for view in [app.ui.viewport, app.ui.peer] {
            assert_eq!(view.painted_symbol(), [(1, 1, 4), (2, 0, 1)]);
        }
        app.tabs
            .open(root.path().join("other.txt"), "a界b\nxy".into());
        app.show(Some((1, 1)));
        assert!(app.ui.viewport.painted_symbol().is_empty());
        assert_eq!(app.ui.peer.painted_symbol(), [(1, 1, 4), (2, 0, 1)]);
        app.flash_symbol((2, 1), (2, 3));
        app.render(false);
        let new = app.services.symbol_flash.as_ref().unwrap().token;
        assert_ne!(new, old);
        assert!(!app.expire_symbol_flash(old));
        assert_eq!(app.ui.viewport.painted_symbol(), [(2, 0, 2)]);
        assert!(app.ui.peer.painted_symbol().is_empty());
        assert!(app.expire_symbol_flash(new));
        assert!(!app.expire_symbol_flash(new));
        assert!(app.ui.viewport.painted_symbol().is_empty());
        assert!(app.services.symbol_flash.is_none());
        let (doc, ed) = app.active().unwrap();
        assert_eq!((ed.head, ed.anchor), (0, 0));
        assert!(!doc.dirty());
    }

    #[test]
    fn invalid_jumps_edits_and_switching_documents_clear_a_visible_mark() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = fixture(&win, root.path());
        for step in 0..3 {
            app.flash_symbol((1, 2), (1, 3));
            app.render(false);
            assert_eq!(app.ui.viewport.painted_symbol(), [(1, 1, 3)]);
            match step {
                0 => app.flash_symbol((1, 2), (90, 3)),
                1 => {
                    let (doc, ed) = app.active().unwrap();
                    ed.set_head(doc.text.len(), false);
                    ed.insert(doc, "!");
                }
                _ => {
                    app.tabs
                        .open(root.path().join("switch.txt"), "a界b\nxy".into());
                    app.show(None);
                }
            }
            app.render(false);
            assert!(app.ui.viewport.painted_symbol().is_empty());
            assert!(app.services.symbol_flash.is_none());
        }
    }

    #[test]
    fn timer_retires_the_painted_mark_without_user_input() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = fixture(&win, root.path());
        app.flash_symbol((1, 1), (1, 2));
        app.render(false);
        assert_eq!(app.ui.viewport.painted_symbol(), [(1, 0, 1)]);
        let timeout = Instant::now() + Duration::from_secs(5);
        while app.services.symbol_flash.is_some() {
            assert!(Instant::now() < timeout, "missing symbol timeout");
            thread::sleep(Duration::from_millis(10));
            app.poll();
        }
        assert!(app.ui.viewport.painted_symbol().is_empty());
    }
}
