//! Each physical pane has its own breadcrumb chain. Menu rows capture concrete
//! destinations rather than indexes into a later LSP response.
use super::*;
use crate::language::Location;
use devet_editor::outline::{self, Symbol};
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(super) struct Navigation {
    views: [Trail; 2],
    menu: Menu,
}

#[derive(Default)]
struct Trail {
    stamp: (u64, u64),
    local: Option<Arc<Vec<Symbol>>>,
    symbols: Arc<Vec<Symbol>>,
    pieces: Vec<Piece>,
    epoch: u64,
}

#[derive(Clone, PartialEq)]
enum Piece {
    File(PathBuf),
    Folder(PathBuf),
    Scope(Option<usize>),
}

#[derive(Default)]
struct Menu {
    epoch: u64,
    stamp: (u64, u64),
    right: bool,
    piece: usize,
    rows: Vec<Row>,
}

struct Row {
    label: String,
    detail: String,
    icon: String,
    dest: Dest,
}

#[derive(Clone)]
enum Dest {
    Directory(PathBuf),
    Open(PathBuf),
    Position(usize),
}

fn kind(k: u32) -> &'static str {
    match k {
        2 => "module",
        3 => "namespace",
        5 => "class",
        6 => "method",
        7 => "property",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "fn",
        13 => "variable",
        14 => "constant",
        22 => "variant",
        23 => "struct",
        26 => "type",
        0 => "block",
        _ => "symbol",
    }
}

fn shorten(label: &str, budget: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    if label.width() <= budget {
        return label.to_owned();
    }
    let mut text = String::new();
    let mut cells = 0;
    for g in label.graphemes(true) {
        cells += g.width();
        if cells >= budget {
            break;
        }
        text.push_str(g);
    }
    text.push('…');
    text
}

// Fallback uses exactly the same regions as folding. No second language
// parser is needed when the server is absent or warming up.
fn local_scopes(doc: &Document, ed: &Editor) -> Vec<Symbol> {
    let mut symbols: Vec<Symbol> = vec![];
    let mut parent: Option<usize> = None;
    for (header, last) in ed.folds().regions().take(16384) {
        let Some(start) = ed.folds().start(header) else {
            continue;
        };
        let end = ed.folds().start(last + 1).unwrap_or(doc.text.len());
        let line = doc.text[start..].split('\n').next().unwrap_or("");
        let name = line.trim_start();
        if name.is_empty() || end <= start {
            continue;
        }
        while let Some(i) = parent {
            if symbols[i].range.end >= end {
                break;
            }
            parent = symbols[i].parent;
        }
        let target = start + line.len() - name.len();
        symbols.push(Symbol {
            detail: String::new(),
            name: shorten(name.trim_end(), 80),
            kind: 0,
            range: start..end,
            target,
            parent,
        });
        parent = Some(symbols.len() - 1);
    }
    symbols
}

impl Trail {
    fn sync(
        &mut self,
        doc: &Document,
        ed: &Editor,
        root: &Path,
        outline: Option<Arc<Vec<Symbol>>>,
    ) {
        let stamp = (doc.id, doc.revision);
        if self.stamp != stamp {
            self.local = None;
            self.stamp = stamp;
        }
        let symbols = outline.filter(|s| !s.is_empty()).unwrap_or_else(|| {
            self.local
                .get_or_insert_with(|| Arc::new(local_scopes(doc, ed)))
                .clone()
        });
        if !Arc::ptr_eq(&self.symbols, &symbols) {
            self.symbols = symbols;
            self.epoch = self.epoch.wrapping_add(1);
        }
        let mut pieces = vec![];
        if let Some(file) = doc.path.as_ref() {
            if let Ok(rel) = file.strip_prefix(root) {
                let mut dir = root.to_owned();
                if let Some(parent) = rel.parent() {
                    for component in parent.components() {
                        dir.push(component);
                        pieces.push(Piece::Folder(dir.clone()));
                    }
                }
            }
            pieces.push(Piece::File(file.clone()));
        }
        let path = outline::path(&self.symbols, ed.head);
        if path.is_empty() {
            pieces.push(Piece::Scope(None));
        } else {
            pieces.extend(path.into_iter().map(|i| Piece::Scope(Some(i))));
        }
        if pieces != self.pieces {
            self.epoch = self.epoch.wrapping_add(1);
            self.pieces = pieces;
        }
    }

    fn buttons(&self, doc: &Document, right: bool, width: f64, split: bool) -> Vec<Item> {
        let cells = ((width - if split { 46. } else { 24. }) / 8.).max(18.) as usize;
        let mut items = vec![];
        let mut left = cells;
        // Reserve room for the current file and innermost symbol in narrow panes.
        let file = self.pieces.iter().position(|p| matches!(p, Piece::File(_)));
        let last = self.pieces.len() - 1;
        let mut order = vec![last];
        if let Some(i) = file {
            order.push(i);
        }
        order.extend((0..last).rev().filter(|i| Some(*i) != file));
        for i in order {
            let (mut label, icon) = match &self.pieces[i] {
                Piece::File(p) => (name(p), "file"),
                Piece::Folder(p) => (name(p), "folder"),
                Piece::Scope(Some(j)) => (self.symbols[*j].name.clone(), "symbol"),
                Piece::Scope(None) => (
                    if file.is_none() {
                        doc.title.clone()
                    } else {
                        "…".into()
                    },
                    "symbol",
                ),
            };
            if doc.dirty() && (Some(i) == file || file.is_none() && i == last) {
                label.push_str(" •");
            }
            let detail = if icon == "symbol" {
                format!("Browse symbols · {label}")
            } else {
                format!("Browse siblings · {label}")
            };
            let budget = if i == last && file.is_some() {
                (cells / 2).saturating_sub(4)
            } else {
                left.saturating_sub(4)
            };
            if budget < 3 {
                break;
            }
            let label = shorten(&label, budget.min(40));
            left = left.saturating_sub(label.width() + 4);
            items.push(Item {
                label,
                icon: icon.into(),
                detail,
                depth: i,
                active: false,
                action: Action::Cmd(format!(
                    "crumb:{}:{}:{}:{i}",
                    right as usize, self.stamp.0, self.epoch
                )),
            });
        }
        items.sort_by_key(|item| item.depth);
        if let Some(first) = items.first_mut() {
            first.depth = 0;
        }
        items
    }
}

impl App {
    pub(super) fn outline_snapshot(&self) -> (Arc<Vec<Symbol>>, bool) {
        self.pane_symbols(false)
    }

    pub(super) fn pane_symbols(&self, peer: bool) -> (Arc<Vec<Symbol>>, bool) {
        let t = &self.crumbs.views[(self.panes.right ^ peer) as usize];
        (
            t.symbols.clone(),
            t.local.as_ref().is_some_and(|s| Arc::ptr_eq(s, &t.symbols)),
        )
    }

    pub(super) fn sync_crumbs(&mut self, peer: bool) {
        let right = self.panes.right ^ peer;
        let side = right as usize;
        let (id, view, width) = if peer {
            (self.panes.other, self.ui.peer, self.panes.bounds.width)
        } else {
            (self.tabs.active, self.ui.viewport, self.bounds.width)
        };
        let Some(id) = id else {
            set(self.ui.crumbs[side], vec![]);
            self.crumbs.views[side] = Trail::default();
            return;
        };
        let outline = self.outline_for(id);
        view.scopes(!self.sticky_hidden, outline.clone());
        let Some(doc) = self.tabs.docs.iter().find(|d| d.id == id) else {
            return;
        };
        let ed = if peer {
            self.panes.mirror_view().or_else(|| self.editors.get(&id))
        } else {
            self.editors.get(&id)
        };
        let Some(ed) = ed else { return };
        let trail = &mut self.crumbs.views[side];
        trail.sync(doc, ed, &self.root, outline);
        set(
            self.ui.crumbs[side],
            trail.buttons(doc, right, width, self.panes.other.is_some()),
        );
    }

    pub(super) fn start_crumbs(&mut self, files: bool) -> Result<(), String> {
        if self.diff_open() || self.tabs.active.is_none() {
            return Err("Open a text editor first".into());
        }
        self.sync_crumbs(false);
        let t = &self.crumbs.views[self.panes.right as usize];
        let i = if files {
            t.pieces
                .iter()
                .position(|p| matches!(p, Piece::File(_)))
                .ok_or("Save a file first")?
        } else {
            t.pieces
                .len()
                .checked_sub(1)
                .ok_or("No breadcrumb available")?
        };
        self.open_piece(i)
    }

    pub(super) fn shift_crumb(&mut self, back: bool) -> Result<(), String> {
        let n = self.crumbs.views[self.panes.right as usize].pieces.len();
        if n == 0 {
            return Err("No breadcrumbs available".into());
        }
        let i = self.crumbs.menu.piece;
        self.open_piece((i + if back { n - 1 } else { 1 }) % n)
    }

    fn open_piece(&mut self, index: usize) -> Result<(), String> {
        let t = &self.crumbs.views[self.panes.right as usize];
        let piece = t.pieces.get(index).ok_or("Breadcrumb expired")?;
        match piece {
            Piece::File(p) | Piece::Folder(p) => {
                let parent = p.parent().ok_or("No parent directory")?.to_owned();
                self.directory_menu(index, &parent)
            }
            Piece::Scope(selected) => {
                let doc = self.tabs.current().ok_or("No document")?;
                let ed = self.editors.get(&doc.id).ok_or("No editor")?;
                let mut rows = vec![];
                // Put the current scope and its siblings first. Descendants
                // and other containers stay searchable from this same list.
                let parent = selected.and_then(|i| t.symbols[i].parent);
                for (i, s) in t.symbols.iter().enumerate() {
                    let line = ed.folds().line_of(s.target);
                    let container = s.parent.map_or("", |p| t.symbols[p].name.as_str());
                    let detail = format!(
                        "{}   {}   Ln {}",
                        shorten(container, 30),
                        kind(s.kind),
                        line + 1
                    );
                    let rank = if *selected == Some(i) {
                        0
                    } else if s.parent == parent {
                        1
                    } else {
                        2
                    };
                    rows.push((
                        rank,
                        Row {
                            label: s.name.clone(),
                            detail,
                            icon: "symbol".into(),
                            dest: Dest::Position(s.target),
                        },
                    ));
                }
                rows.sort_by_key(|r| r.0);
                self.show_crumb_menu(
                    index,
                    "crumbSymbols",
                    rows.into_iter().map(|(_, r)| r).collect(),
                );
                Ok(())
            }
        }
    }

    fn directory_menu(&mut self, piece: usize, dir: &Path) -> Result<(), String> {
        let mut rows = vec![];
        if dir != self.root
            && dir.starts_with(&self.root)
            && let Some(parent) = dir.parent()
        {
            rows.push(Row {
                label: "..".into(),
                detail: relative(&self.root, dir),
                icon: "folder".into(),
                dest: Dest::Directory(parent.to_path_buf()),
            });
        }
        for e in workspace::list(dir)? {
            let label = name(&e.path);
            let (icon, dest) = if e.dir {
                ("folder", Dest::Directory(e.path))
            } else {
                (ui::icon(&label), Dest::Open(e.path))
            };
            let detail = if e.dir {
                "Folder".into()
            } else {
                relative(&self.root, dir)
            };
            rows.push(Row {
                label,
                detail,
                icon: icon.into(),
                dest,
            });
        }
        self.show_crumb_menu(piece, "crumbFiles", rows);
        Ok(())
    }

    fn show_crumb_menu(&mut self, piece: usize, mode: &str, rows: Vec<Row>) {
        let right = self.panes.right;
        self.crumbs.menu = Menu {
            epoch: self.crumbs.menu.epoch.wrapping_add(1),
            stamp: self.crumbs.views[right as usize].stamp,
            right,
            piece,
            rows,
        };
        set(self.ui.palette, mode.into());
        set(self.ui.filter, String::new());
        self.choice = 0;
        self.crumb_choices();
        self.focus(Focus::Palette);
    }

    pub(super) fn crumb_choices(&mut self) -> bool {
        if !matches!(
            self.ui.palette.get_untracked().as_str(),
            "crumbSymbols" | "crumbFiles"
        ) {
            return false;
        }
        let q = self.ui.filter.get_untracked().to_lowercase();
        let menu = &self.crumbs.menu;
        let mut items: Vec<_> = menu
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                q.is_empty()
                    || r.label.to_lowercase().contains(&q)
                    || r.detail.to_lowercase().contains(&q)
            })
            .take(100)
            .map(|(i, r)| Item {
                label: r.label.clone(),
                detail: r.detail.clone(),
                icon: r.icon.clone(),
                action: Action::Cmd(format!("crumb:pick:{}:{i}", menu.epoch)),
                active: false,
                depth: 0,
            })
            .collect();
        self.choice = self.choice.min(items.len().saturating_sub(1));
        if let Some(row) = items.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, items);
        true
    }

    pub(super) fn crumb_command(&mut self, cmd: &str) -> Result<(), String> {
        let expired = "Breadcrumb expired · Open it again";
        if self.diff_open() {
            return Err(expired.into());
        }
        let fields = cmd.split(':').collect::<Vec<_>>();
        match fields.as_slice() {
            ["crumb", "pick" | "side", epoch, i] => {
                let menu = &self.crumbs.menu;
                if epoch.parse::<u64>().ok() != Some(menu.epoch)
                    || self.panes.right != menu.right
                    || self.tabs.current().map(|d| (d.id, d.revision)) != Some(menu.stamp)
                {
                    return Err(expired.into());
                }
                let dest = menu
                    .rows
                    .get(i.parse::<usize>().map_err(|_| expired)?)
                    .ok_or(expired)?
                    .dest
                    .clone();
                let piece = menu.piece;
                self.crumbs.menu.rows.clear();
                match dest {
                    Dest::Directory(p) => self.directory_menu(piece, &p)?,
                    Dest::Open(path) => {
                        if fields[1] == "side" {
                            if self.panes.other.is_none() {
                                self.pane_command("split");
                            } else {
                                self.focus_pane(!self.panes.right);
                            }
                        }
                        self.navigate(Location {
                            path,
                            line: 1,
                            column: 1,
                        });
                    }
                    Dest::Position(target) => {
                        let (doc, ed) = self.active().ok_or(expired)?;
                        let line = ed.folds().line_of(target);
                        let start = ed.folds().start(line).ok_or(expired)?;
                        let column = doc
                            .text
                            .get(start..target)
                            .ok_or(expired)?
                            .encode_utf16()
                            .count()
                            + 1;
                        self.jump_to_line(line, column);
                    }
                }
            }
            ["crumb", side, id, epoch, i] => {
                let right = match *side {
                    "0" => false,
                    "1" => true,
                    _ => return Err(expired.into()),
                };
                let doc = if self.panes.right == right {
                    self.tabs.active
                } else {
                    self.panes.other
                };
                let t = &self.crumbs.views[right as usize];
                if doc.is_none()
                    || doc != id.parse::<u64>().ok()
                    || Some(t.epoch) != epoch.parse().ok()
                {
                    return Err(expired.into());
                }
                if right != self.panes.right {
                    self.focus_pane(right);
                }
                self.open_piece(i.parse::<usize>().map_err(|_| expired)?)?;
            }
            _ => return Err(expired.into()),
        }
        Ok(())
    }

    /// Zero-based physical line, one-based UTF-16 column. Saved files use
    /// the same Back history as definitions, diagnostics and references.
    pub(super) fn jump_to_line(&mut self, line: usize, column: usize) {
        if let Some(path) = self.tabs.current().and_then(|d| d.path.clone()) {
            self.navigate(Location {
                path,
                line: line + 1,
                column,
            });
        } else {
            self.show(Some((line + 1, column)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> &'static str {
        "mod maths {\n    fn first() {\n        let x = 3;\n    }\n    fn second() {\n        let z = 4;\n    }\n}\n"
    }

    fn choose(app: &mut App, q: &str) {
        app.act(Action::Filter(q.into())).unwrap();
        assert_eq!(app.ui.choices.get_untracked().len(), 1);
        app.act(Action::Cmd("choose".into())).unwrap();
    }

    #[test]
    fn local_breadcrumbs_open_symbols_return_and_reject_a_stale_jump() {
        let tmp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, tmp.path());
        let path = tmp.path().join("lib.rs");
        std::fs::write(&path, source()).unwrap();
        app.open(path, Some((3, 10))).unwrap();
        let buttons = app.ui.crumbs[0].get_untracked();
        assert!(buttons.iter().any(|b| b.label.contains("maths")));
        assert!(buttons.last().unwrap().label.contains("first"));
        app.act(buttons.last().unwrap().action.clone()).unwrap();
        choose(&mut app, "second");
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.cursor(doc), (5, 5));
        app.cmd("back").unwrap();
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.cursor(doc), (3, 10));
        app.cmd("breadcrumbs").unwrap();
        let action = app.ui.choices.get_untracked()[0].action.clone();
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "x");
        app.edited();
        assert!(app.act(action).is_err());
    }

    #[test]
    fn file_picker_traverses_directories_and_opens_to_the_other_pane() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let dir = root.join("src");
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        let a = dir.join("lib.rs");
        let b = dir.join("inner").join("other.rs");
        std::fs::write(&a, source()).unwrap();
        std::fs::write(&b, "fn other() {}\n").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.open(a.clone(), Some((1, 1))).unwrap();
        let first = app.tabs.active;
        app.cmd("breadcrumbs").unwrap();
        app.shift_crumb(true).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), "crumbFiles");
        choose(&mut app, "inner");
        let action = app
            .ui
            .choices
            .get_untracked()
            .into_iter()
            .find(|r| r.label == "other.rs")
            .unwrap()
            .action;
        let Action::Cmd(cmd) = action else { panic!() };
        app.act(Action::Cmd(cmd.replacen("crumb:pick:", "crumb:side:", 1)))
            .unwrap();
        assert_eq!(app.panes.other, first);
        assert_eq!(app.tabs.current().unwrap().path.as_ref(), Some(&b));
        assert!(app.panes.right);
        let left = app.ui.crumbs[0].get_untracked();
        app.act(
            left.iter()
                .find(|r| r.label == "lib.rs")
                .unwrap()
                .action
                .clone(),
        )
        .unwrap();
        assert_eq!(app.tabs.active, first);
        assert!(!app.panes.right);
        assert_eq!(app.ui.palette.get_untracked(), "crumbFiles");
    }

    #[test]
    fn same_document_split_keeps_separate_scope_chains_and_headers() {
        let tmp = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1380, 760, 1.).unwrap();
        let mut app = create(&win, tmp.path());
        let source = format!(
            "fn alpha() {{\n{}}}\nfn beta() {{\n{}}}\n",
            "    x();\n".repeat(50),
            "    y();\n".repeat(50)
        );
        app.tabs.open(tmp.path().join("file.rs"), source);
        app.show(Some((3, 1)));
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        app.cmd("split").unwrap();
        app.show(Some((70, 1)));
        app.active().unwrap().1.top = 60;
        app.peer_editor().unwrap().1.top = 1;
        app.render(false);
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        assert!(
            app.ui.crumbs[0]
                .get_untracked()
                .last()
                .unwrap()
                .label
                .contains("alpha")
        );
        assert!(
            app.ui.crumbs[1]
                .get_untracked()
                .last()
                .unwrap()
                .label
                .contains("beta")
        );
        assert_eq!(app.ui.viewport.deepest_header(), Some(52));
        assert_eq!(app.ui.peer.deepest_header(), Some(0));
        app.focus_pane(false);
        assert_eq!(app.ui.viewport.deepest_header(), Some(0));
        assert_eq!(app.ui.peer.deepest_header(), Some(52));
        app.cmd("toggleSticky").unwrap();
        assert!(
            app.ui.viewport.deepest_header().is_none() && app.ui.peer.deepest_header().is_none()
        );
    }
}
