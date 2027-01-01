//! The peek never opens a tab or changes editor selections just to preview
//! a location. Read open document text first, otherwise use the files crate.
use super::*;

fn shortened(s: &str, limit: usize) -> String {
    let mut chars = s.chars();
    let mut label: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        label.push('…');
    }
    label
}

impl App {
    pub(super) fn refresh_hierarchy(&mut self) {
        let ui = self.ui.peek;
        let Some(peek) = self.services.hierarchy.as_mut() else {
            return;
        };
        let (title, switch, _) = direction(peek.direction);
        let root = peek.tree.as_ref().and_then(|t| t.item(0));
        let label = root.map_or_else(|| name(&peek.path), |item| shortened(&item.name, 55));
        set(ui.title, format!("{title} {label}"));
        set(ui.switch, format!("Show {switch}"));
        set(ui.ready, root.is_some());
        let Some(tree) = peek.tree.as_ref() else {
            set(ui.summary, String::new());
            set(ui.rows, vec![]);
            set(ui.location, relative(&self.root, &peek.path));
            ui.editor.clear();
            set(ui.multiple, false);
            set(
                ui.message,
                if peek.error.is_empty() {
                    "Preparing hierarchy…".into()
                } else {
                    shortened(&peek.error, 250)
                },
            );
            return;
        };
        let rows = tree.rows();
        let active = rows.iter().position(|r| r.id == peek.selected).unwrap_or(0);
        let summary = if !peek.pending.is_empty() {
            "Loading…".into()
        } else if let Some(error) = rows[active].error.as_ref() {
            format!("{} · Retry with Space", shortened(error, 70))
        } else if let Some(note) = rows[active].note.as_ref() {
            note.clone()
        } else {
            format!("{} symbols", rows.len())
        };
        set(ui.summary, summary);
        let rows = rows
            .into_iter()
            .map(|r| {
                let item = tree.item(r.id).unwrap();
                let mut detail = if r.busy {
                    "Loading…".to_owned()
                } else if let Some(error) = &r.error {
                    format!("Retry · {}", shortened(error, 120))
                } else if r.recursive {
                    "Recursive reference".into()
                } else if let Some(note) = r.note {
                    note
                } else if r.detail.is_empty() {
                    format!("{} · {}", name(&item.path), item.selection.start.0 + 1)
                } else {
                    shortened(&r.detail, 130)
                };
                if r.sites > 1 {
                    detail = format!("{} calls · {detail}", r.sites);
                }
                ui::HierarchyRow {
                    epoch: peek.epoch,
                    id: r.id,
                    name: shortened(&r.name, 128),
                    detail,
                    depth: r.depth,
                    active: r.id == peek.selected,
                    expanded: r.expanded,
                    busy: r.busy,
                    leaf: r.leaf,
                    deprecated: r.deprecated,
                    error: r.error.is_some(),
                }
            })
            .collect();
        set(ui.rows, rows);
        ui.scroll(&self.scope, active);
        let targets = tree.targets(peek.selected);
        set(ui.multiple, targets.len() > 1);
        set(ui.sites, format!("{} / {}", peek.site + 1, targets.len()));
        let Some(loc) = targets.get(peek.site).cloned() else {
            return;
        };
        if peek.target.as_ref() == Some(&loc)
            && peek.editor.as_ref().is_none_or(|e| {
                let sites = tree
                    .preview_ranges(peek.selected)
                    .map_or(0, |(_, s)| s.len());
                e.group == peek.selected
                    && e.ranges.len() == sites + tree.tracked_ranges(&loc.path).len()
            })
        {
            self.render_hierarchy_editor();
            return;
        }
        peek.target = Some(loc.clone());
        peek.ticket += 1;
        let (epoch, ticket) = (peek.epoch, peek.ticket);
        peek.preview_generation
            .store(ticket, std::sync::atomic::Ordering::Release);
        set(
            ui.location,
            format!(
                "{}  ·  {}:{}",
                relative(&self.root, &loc.path),
                loc.line,
                loc.column
            ),
        );
        let result = peek.bind(&mut self.tabs, None);
        let reading = matches!(result, Ok(false));
        if !matches!(result, Ok(true)) {
            peek.editor = None;
            ui.editor.clear();
        }
        set(
            ui.message,
            if reading {
                "Reading source…".into()
            } else {
                result.err().unwrap_or_default()
            },
        );
        if reading {
            let bus = self.bus.clone();
            // Coalesce rapid keyboard navigation before doing disk I/O.
            let latest = peek.preview_generation.clone();
            thread::spawn(move || {
                thread::sleep(std::time::Duration::from_millis(45));
                if latest.load(std::sync::atomic::Ordering::Acquire) != ticket {
                    return;
                }
                let data = workspace::read(&loc.path);
                bus.post(Message::HierarchyPreview(epoch, ticket, loc, data));
            });
        }
        self.measure_hierarchy();
        self.render_hierarchy_editor();
    }

    pub(in crate::app) fn hierarchy_preview(
        &mut self,
        epoch: u64,
        ticket: u64,
        loc: Location,
        source: Result<String, String>,
    ) {
        self.validate_hierarchy();
        let Some(peek) = self.services.hierarchy.as_ref() else {
            return;
        };
        if epoch != peek.epoch || ticket != peek.ticket || peek.target.as_ref() != Some(&loc) {
            return;
        }
        let peek = self.services.hierarchy.as_mut().unwrap();
        if peek
            .preview_generation
            .swap(0, std::sync::atomic::Ordering::AcqRel)
            != ticket
        {
            return;
        }
        let result = if self.tabs.find_path(&loc.path).is_some() {
            peek.bind(&mut self.tabs, None)
        } else {
            source.and_then(|raw| peek.bind(&mut self.tabs, Some(raw)))
        };
        set(
            self.ui.peek.message,
            result.err().map(|s| shortened(&s, 240)).unwrap_or_default(),
        );
        self.measure_hierarchy();
        self.render_hierarchy_editor();
    }
}
