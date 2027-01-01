//! Local detection and provider-backed links share one index per document.
//! View coordinates remain private to each pane.
use super::*;
use crate::lsp::links as protocol;
use devet_editor::links::{self, Link};
use semantic::background_token;
use serde_json::Value;
use std::sync::Mutex;
#[path = "link_target.rs"]
mod target;
use target::Destination;
#[path = "link_actions.rs"]
mod actions;
pub(in crate::app) use actions::LinkReview;
pub(in crate::app) use target::{open_browser, web};
#[cfg(test)]
#[path = "link_tests.rs"]
mod tests;
#[cfg(test)]
pub(super) use tests::verify_clangd;

#[derive(Default)]
pub(super) struct State {
    files: HashMap<u64, Cache>,
    pending: Option<actions::Pending>,
    active: Option<(bool, u64, usize)>, // physical pane, list generation, index
    worker: Option<Worker>,
}

struct Cache {
    revision: u64,
    path: Option<PathBuf>,
    session: Option<u64>,
    listing: Option<u64>,
    scan: Option<u64>,
    local: Vec<Link>,
    provider: Vec<Link>,
    raw: Vec<Value>,
    generation: u64,
    displayed: viewport::LinkList,
}

impl Cache {
    fn new(doc: &Document) -> Self {
        Self {
            revision: doc.revision,
            path: doc.path.clone(),
            session: None,
            listing: None,
            scan: None,
            local: vec![],
            provider: vec![],
            raw: vec![],
            generation: background_token(),
            displayed: Arc::default(),
        }
    }
    fn matches(&self, doc: &Document) -> bool {
        self.revision == doc.revision && self.path == doc.path
    }
    fn rebuild(&mut self) {
        self.generation = background_token();
        self.displayed = Arc::new(links::merge(self.provider.clone(), self.local.clone()));
    }
    fn install(&mut self, doc: &Document, ed: &Editor, values: Vec<Value>, can_resolve: bool) {
        use crate::lsp::navigation::Range;
        let pos = |p: &Value| {
            (
                p["line"].as_u64().unwrap() as usize,
                p["character"].as_u64().unwrap() as usize,
            )
        };
        // The protocol decoder has validated the endpoints. Decode the unique
        // UTF-16 positions in source order, including multi-line ranges.
        let ranges: Vec<_> = values
            .iter()
            .map(|v| Range {
                start: pos(&v["range"]["start"]),
                end: pos(&v["range"]["end"]),
            })
            .collect();
        let decode = highlights::byte_ranges(doc, ed, ranges.iter());
        self.provider = values
            .iter()
            .enumerate()
            .filter_map(|(i, v)| {
                let span = decode(&ranges[i])?;
                let target = v["target"].as_str().map(str::to_owned);
                if span.is_empty() || target.is_none() && !can_resolve {
                    return None;
                }
                Some(Link {
                    span,
                    target,
                    tooltip: v["tooltip"].as_str().map(str::to_owned),
                    provider: Some(i),
                })
            })
            .collect();
        self.raw = values;
        self.rebuild();
    }
}

// Coalesce large buffers instead of creating one scanning thread per edit.
// Only the newest revision of each document is retained in the queue.
type Queue = Arc<Mutex<BTreeMap<u64, (u64, String)>>>;
struct Worker {
    queue: Queue,
    wake: mpsc::SyncSender<()>,
}
impl Worker {
    fn new(bus: Bus) -> Self {
        let queue = Queue::default();
        let work = queue.clone();
        let (wake, rx) = mpsc::sync_channel(1);
        thread::spawn(move || {
            while rx.recv().is_ok() {
                while rx
                    .recv_timeout(std::time::Duration::from_millis(100))
                    .is_ok()
                {}
                let tasks = std::mem::take(&mut *work.lock().unwrap());
                for (_, (token, text)) in tasks {
                    bus.post(Message::LinksScanned(token, links::scan(&text)));
                }
            }
        });
        Self { queue, wake }
    }
}

impl App {
    pub(in crate::app) fn sync_links(&mut self, peer: bool) {
        let view = if peer { self.ui.peer } else { self.ui.viewport };
        let id = if peer {
            self.panes.other
        } else {
            self.tabs.active
        };
        let Some(doc) = self
            .tabs
            .docs
            .iter()
            .find(|d| Some(d.id) == id && !self.links_hidden)
        else {
            view.links(None, None);
            return;
        };
        let id = doc.id;
        let state = &mut self.services.links;
        let cache = state.files.entry(id).or_insert_with(|| {
            let mut cache = Cache::new(doc);
            if doc.text.len() <= 32 * 1024 {
                cache.local = links::scan(&doc.text);
                cache.rebuild();
            } else {
                let token = background_token();
                let worker = state
                    .worker
                    .get_or_insert_with(|| Worker::new(self.bus.clone()));
                worker
                    .queue
                    .lock()
                    .unwrap()
                    .insert(id, (token, doc.text.clone()));
                let _ = worker.wake.try_send(());
                cache.scan = Some(token);
            }
            cache
        });
        if !cache.matches(doc) {
            view.links(None, None);
            return;
        }
        if let Some(file) = self.services.tracked.get(&id)
            && let Some(s) = self.services.servers.get(&file.language)
            && s.can_link
            && s.state == "Ready"
            && cache.session != Some(s.id)
            && file.revision == doc.revision
            && doc.path.as_ref() == Some(&file.path)
        {
            let token = background_token();
            cache.session = Some(s.id);
            cache.listing = Some(token);
            s.client.document_links(token, &file.path);
        }
        let active = state
            .active
            .filter(|&(right, generation, _)| {
                right == (self.panes.right ^ peer) && generation == cache.generation
            })
            .map(|a| a.2);
        view.links(
            (!cache.displayed.is_empty()).then(|| cache.displayed.clone()),
            active,
        )
    }

    pub(super) fn prune_document_links(&mut self) {
        let state = &mut self.services.links;
        state.files.retain(|id, c| {
            if self.tabs.docs.iter().any(|d| d.id == *id && c.matches(d)) {
                return true;
            }
            if let Some(token) = c.listing
                && let Some(s) = self
                    .services
                    .servers
                    .values()
                    .find(|s| Some(s.id) == c.session)
            {
                s.client.cancel(token);
            }
            if let Some(worker) = &state.worker {
                worker.queue.lock().unwrap().remove(id);
            }
            false
        });
        self.validate_link_request();
    }

    pub(in crate::app) fn clear_document_links(&mut self) {
        self.cancel_link_request();
        let links = &mut self.services.links;
        for c in links.files.values() {
            if let Some(token) = c.listing
                && let Some(s) = self
                    .services
                    .servers
                    .values()
                    .find(|s| Some(s.id) == c.session)
            {
                s.client.cancel(token);
            }
        }
        links.active = None;
        links.files.clear();
        if let Some(worker) = &links.worker {
            worker.queue.lock().unwrap().clear()
        }
        self.ui.viewport.links(None, None);
        self.ui.peer.links(None, None);
    }

    pub(super) fn stop_document_links(&mut self, session: u64) {
        if self
            .services
            .links
            .pending
            .as_ref()
            .is_some_and(|p| p.session == session)
        {
            self.cancel_link_request()
        }
        for c in self
            .services
            .links
            .files
            .values_mut()
            .filter(|f| f.session == Some(session))
        {
            c.session = None;
            c.listing = None;
            c.provider.clear();
            c.raw.clear();
            c.rebuild();
        }
        self.link_choices();
    }

    pub(in crate::app) fn links_scanned(&mut self, token: u64, links: Vec<Link>) {
        let Some((&id, c)) = self
            .services
            .links
            .files
            .iter_mut()
            .find(|(_, c)| c.scan == Some(token))
        else {
            return;
        };
        c.scan = None;
        c.local = links;
        c.rebuild();
        if Some(id) == self.tabs.active || Some(id) == self.panes.other {
            self.render(false);
            self.link_choices();
        }
    }

    pub(super) fn link_reply(
        &mut self,
        session: u64,
        token: u64,
        result: &Result<Value, String>,
    ) -> bool {
        if self
            .services
            .links
            .pending
            .as_ref()
            .is_some_and(|p| p.token == token && p.session == session)
        {
            if let Err(e) = self.resolved_link(result) {
                self.status(e)
            }
            return true;
        }
        let Some((&id, c)) = self
            .services
            .links
            .files
            .iter_mut()
            .find(|(_, c)| c.session == Some(session) && c.listing == Some(token))
        else {
            return false;
        };
        c.listing = None;
        if let Some(doc) = self.tabs.docs.iter().find(|d| d.id == id && c.matches(d))
            && let Some(s) = self.services.servers.values().find(|s| s.id == session)
            && let Ok(value) = result
            && let Ok(raw) = protocol::decode(value)
        {
            let ed = self.editors.entry(id).or_default();
            if !ed.folds().current(doc) {
                ed.resync(doc)
            }
            c.install(doc, ed, raw, s.can_resolve_link);
            if Some(id) == self.tabs.active || Some(id) == self.panes.other {
                self.render(false);
                self.link_choices();
            }
        }
        true
    }

    fn link_cache(&self) -> Result<&Cache, String> {
        if self.links_hidden {
            return Err("Document links are disabled".into());
        }
        let d = self.tabs.current().ok_or("Open a file first")?;
        self.services
            .links
            .files
            .get(&d.id)
            .filter(|c| c.matches(d))
            .ok_or_else(|| "Document links expired".into())
    }

    pub(in crate::app) fn show_links(&mut self) -> Result<(), String> {
        let cache = self.link_cache()?;
        if cache.displayed.is_empty() && cache.listing.is_none() && cache.scan.is_none() {
            return Err("No links in this document".into());
        }
        set(self.ui.palette, "documentLinks".into());
        set(self.ui.filter, String::new());
        self.choice = 0;
        self.link_choices();
        self.focus(Focus::Palette);
        Ok(())
    }

    pub(in crate::app) fn link_choices(&mut self) -> bool {
        if self.ui.palette.get_untracked() != "documentLinks" {
            return false;
        }
        let query = self.ui.filter.get_untracked().to_lowercase();
        let mut rows = vec![];
        if let (Some(d), Ok(c)) = (self.tabs.current(), self.link_cache())
            && let Some(ed) = self.editors.get(&d.id)
        {
            for (i, link) in c.displayed.iter().enumerate() {
                let source: String = d.text[link.span.clone()]
                    .chars()
                    .take(140)
                    .map(|ch| if ch.is_control() { ' ' } else { ch })
                    .collect();
                let target = link.target.as_deref().unwrap_or("Resolve on open");
                if !query.is_empty()
                    && !source.to_lowercase().contains(&query)
                    && !target.to_lowercase().contains(&query)
                    && !link
                        .tooltip
                        .as_deref()
                        .is_some_and(|t| t.to_lowercase().contains(&query))
                {
                    continue;
                }
                let line = ed.folds().line_of(link.span.start) + 1;
                let detail = if source == target {
                    format!("Ln {line}")
                } else {
                    format!(
                        "Ln {line}  ·  {}",
                        target.chars().take(80).collect::<String>()
                    )
                };
                rows.push(Item {
                    label: source,
                    detail,
                    action: Action::DocumentLink(c.generation, i),
                    icon: "symbol".into(),
                    active: false,
                    depth: 0,
                });
                if rows.len() >= 200 {
                    break;
                }
            }
        }
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(r) = rows.get_mut(self.choice) {
            r.active = true
        }
        set(self.ui.choices, rows);
        true
    }

    fn link_hit(&mut self, peer: bool, x: f64, y: f64) -> Option<(u64, usize)> {
        let (view, width) = if peer {
            (self.ui.peer, self.panes.bounds.width)
        } else {
            (self.ui.viewport, self.bounds.width)
        };
        if view.map_at(width, x) {
            return None;
        }
        let (doc, ed) = if peer {
            self.peer_editor()
        } else {
            self.active().map(|(d, e)| (&*d, e))
        }?;
        let index = view.link_at(doc, ed, x, y)?;
        let id = doc.id;
        let c = self.services.links.files.get(&id)?;
        Some((c.generation, index))
    }

    pub(in crate::app) fn hot_link(&mut self, point: Option<(bool, f64, f64)>) {
        let next = point.and_then(|(peer, x, y)| {
            let (serial, index) = self.link_hit(peer, x, y)?;
            Some((self.panes.right ^ peer, serial, index))
        });
        if next != self.services.links.active {
            self.services.links.active = next;
            self.render(false);
        }
    }

    pub(in crate::app) fn link_click(&mut self, x: f64, y: f64) -> bool {
        let Some((serial, index)) = self.link_hit(false, x, y) else {
            return false;
        };
        self.hot_link(None);
        if let Err(e) = self.open_link(serial, index) {
            self.status(e)
        }
        true
    }

    pub(in crate::app) fn hover_link(&self, doc: u64, byte: usize) -> Option<&Link> {
        let cache = self.services.links.files.get(&doc)?;
        let index = links::at(&cache.displayed, byte, false)?;
        cache.displayed.get(index)
    }
}
