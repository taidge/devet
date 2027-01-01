//! Resolve at most one interactive hint at a time. A response may update a
//! matching cache entry, but can act only on the pane and version that asked.
use super::*;
use crate::lsp::inlay as protocol;
#[path = "inlay_browser.rs"]
mod browser;
#[cfg(test)]
#[path = "inlay_action_tests.rs"]
mod tests;

type Key = (u64, usize);
#[derive(Clone, Copy, PartialEq, Eq)]
enum Intent {
    Inspect,
    Hover(u64),
    Apply,
    Open,
}

struct Pending {
    session: u64,
    token: u64,
    doc: u64,
    key: Key,
    intent: Intent,
    right: bool,
    head: usize,
    anchor: usize,
    in_browser: bool,
}

struct Browser {
    doc: u64,
    revision: u64,
    right: bool,
    prior: String,
    selected: Option<Key>,
}

#[derive(Default)]
pub(in crate::app::services) struct State {
    browser: Option<Browser>,
    pending: Option<Pending>,
}

impl Cache {
    fn entry(&self, key: Key) -> Option<&Entry> {
        self.recent
            .iter()
            .flat_map(|p| &p.hints)
            .find(|h| h.id == key.0 && key.1 < h.parts.len())
    }

    fn finish(&mut self, key: Key, result: &Result<Value, String>) -> Result<Key, String> {
        let entry = self
            .recent
            .iter_mut()
            .flat_map(|p| &mut p.hints)
            .find(|e| e.id == key.0)
            .ok_or("Hint page changed")?;
        let merged = result
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|r| protocol::resolved(&entry.raw, r))
            .and_then(|raw| hint(&raw, entry.byte).ok_or_else(|| "Empty inlay label".to_owned()));
        let mut next = match merged {
            Ok(entry) => entry,
            Err(error) => {
                entry.error = Some(error.chars().take(240).collect());
                return Err(error);
            }
        };
        let same = entry
            .parts
            .iter()
            .map(|p| &p.label)
            .eq(next.parts.iter().map(|p| &p.label));
        let part = if same {
            next.id = entry.id;
            for piece in &mut next.display.pieces {
                piece.id = entry.id;
            }
            key.1
        } else {
            // For a formerly flat label, prefer the first newly available link.
            next.preferred_part()
        };
        let new_key = (next.id, part);
        next.resolved = true;
        self.originals
            .push_back((next.id, std::mem::take(&mut entry.raw)));
        *entry = next;
        if self.originals.len() > 64
            && let Some((id, raw)) = self.originals.pop_front()
            && let Some(old) = self
                .recent
                .iter_mut()
                .flat_map(|p| &mut p.hints)
                .find(|h| h.id == id)
            && let Some(initial) = hint(&raw, old.byte)
        {
            *old = initial;
        }
        self.merge();
        Ok(new_key)
    }
}

impl Entry {
    fn preferred_part(&self) -> usize {
        self.parts
            .iter()
            .position(Part::actionable)
            .or_else(|| {
                self.parts
                    .iter()
                    .position(|p| p.label.chars().any(char::is_alphanumeric))
            })
            .unwrap_or(0)
    }
    fn editable(&self) -> bool {
        self.raw["textEdits"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    }
    fn description(&self, part: usize) -> String {
        let mut result = String::new();
        append_tooltip(&mut result, &self.raw["tooltip"]);
        let info = &self.parts[part];
        if !info.tooltip.is_empty() && result != info.tooltip {
            if !result.is_empty() {
                result.push('\n');
            }
            result.push_str(&info.tooltip);
        }
        if let Some(cmd) = &info.command
            && info.local_command().is_none()
            && info.target.is_none()
        {
            result.push_str(&format!("\nUnsupported server command · {cmd}"));
        }
        if result.is_empty() {
            result = self.full_label();
        }
        result
    }
    fn full_label(&self) -> String {
        self.parts
            .iter()
            .map(|p| p.label.as_str())
            .collect::<String>()
            .trim()
            .to_owned()
    }
    fn location(&self, path: PathBuf) -> Location {
        Location {
            path,
            line: self.line,
            column: self.column,
        }
    }
}

impl App {
    fn hint_cache(&self, id: u64) -> Option<&Cache> {
        if self.inlays_hidden || self.diff_open() {
            return None;
        }
        let doc = self.tabs.docs.iter().find(|d| d.id == id)?;
        let sync = self.services.tracked.get(&id)?;
        if doc.revision != sync.revision || doc.path.as_ref() != Some(&sync.path) {
            return None;
        }
        Some(&sync.inlays)
    }

    fn hint_entry(&self, id: u64, key: Key) -> Option<&Entry> {
        self.hint_cache(id)?.entry(key)
    }

    fn cancel_hint_request(&mut self) {
        if let Some(p) = self.services.hint_actions.pending.take()
            && let Some(session) = self.services.servers.values().find(|s| s.id == p.session)
        {
            session.client.cancel(p.token);
        }
    }

    fn live_request(&self, p: &Pending) -> bool {
        if self.hint_entry(p.doc, p.key).is_none()
            || !self
                .services
                .session(p.doc)
                .is_some_and(|s| s.id == p.session && s.state == "Ready")
        {
            return false;
        }
        if matches!(p.intent, Intent::Hover(_)) {
            return true;
        }
        if self.tabs.active != Some(p.doc) || self.panes.right != p.right {
            return false;
        }
        if p.in_browser {
            if self.ui.tools.panel_kind.get_untracked() != "inlay"
                || !self
                    .services
                    .hint_actions
                    .browser
                    .as_ref()
                    .is_some_and(|b| b.selected == Some(p.key))
            {
                return false;
            }
            if p.intent == Intent::Inspect {
                return true;
            }
            if self.focus != Focus::Inlay {
                return false;
            }
        } else if self.focus != Focus::Code {
            return false;
        }
        self.editors
            .get(&p.doc)
            .is_some_and(|ed| ed.head == p.head && ed.anchor == p.anchor)
    }

    fn resolve_hint(&mut self, doc: u64, key: Key, intent: Intent) -> Result<(), String> {
        if matches!(intent, Intent::Hover(_))
            && self
                .services
                .hint_actions
                .pending
                .as_ref()
                .is_some_and(|p| !matches!(p.intent, Intent::Hover(_)))
        {
            return Ok(());
        }
        let entry = self.hint_entry(doc, key).ok_or("Inlay hint changed")?;
        let session = self
            .services
            .session(doc)
            .ok_or("Language server unavailable")?;
        if !session.can_resolve_inlay
            || entry.resolved
            || entry.error.is_some() && matches!(intent, Intent::Inspect | Intent::Hover(_))
        {
            if !matches!(intent, Intent::Hover(_)) {
                self.cancel_hint_request();
            }
            return self.finish_hint(doc, key, intent);
        }
        let session_id = session.id;
        let reuse = self
            .services
            .hint_actions
            .pending
            .as_ref()
            .filter(|p| p.doc == doc && p.key.0 == key.0 && p.session == session_id)
            .map(|p| p.token);
        let token = if let Some(t) = reuse {
            t
        } else {
            let t = semantic::background_token();
            session
                .client
                .request(t, "inlayHint/resolve", entry.raw.clone());
            self.cancel_hint_request();
            t
        };
        let ed = self.editors.get(&doc).ok_or("Editor closed")?;
        self.services.hint_actions.pending = Some(Pending {
            session: session_id,
            doc,
            key,
            token,
            intent,
            right: self.panes.right,
            head: ed.head,
            anchor: ed.anchor,
            in_browser: self.services.hint_actions.browser.is_some(),
        });
        self.paint_hint_detail();
        Ok(())
    }

    pub(in crate::app::services) fn resolved_inlay_reply(
        &mut self,
        session: u64,
        token: u64,
        result: &Result<Value, String>,
    ) -> bool {
        let Some(p) = self.services.hint_actions.pending.as_ref() else {
            return false;
        };
        if p.session != session || p.token != token {
            return false;
        }
        let current = self.live_request(p);
        let p = self.services.hint_actions.pending.take().unwrap();
        if !current {
            self.paint_hint_detail();
            return true;
        }
        let cache = &mut self.services.tracked.get_mut(&p.doc).unwrap().inlays;
        match cache.finish(p.key, result) {
            Ok(key) => {
                if let Some(browser) = self.services.hint_actions.browser.as_mut()
                    && browser.selected == Some(p.key)
                {
                    browser.selected = Some(key);
                }
                if let Intent::Hover(serial) = p.intent {
                    self.retarget_hint_hover(serial, p.key, key);
                }
                self.render(false);
                if let Err(error) = self.finish_hint(p.doc, key, p.intent) {
                    self.status(error);
                }
            }
            Err(error) => {
                if let Intent::Hover(serial) = p.intent {
                    self.pointer_hover_result(serial, Value::Null);
                } else if p.intent != Intent::Inspect {
                    self.status(error);
                }
            }
        }
        self.paint_hint_detail();
        true
    }

    fn finish_hint(&mut self, doc: u64, key: Key, intent: Intent) -> Result<(), String> {
        match intent {
            Intent::Inspect => return Ok(()),
            Intent::Hover(serial) => {
                self.pointer_hover_result(serial, Value::Null);
                return Ok(());
            }
            _ => {}
        }
        if self.tabs.active != Some(doc) {
            return Err("Inlay editor changed".into());
        }
        let h = self.hint_entry(doc, key).ok_or("Inlay hint expired")?;
        if intent == Intent::Apply {
            if !h.editable() {
                return Err("This hint has no text edits".into());
            }
            let edits = h.raw["textEdits"].clone();
            let (d, ed) = self.active().ok_or("Inlay editor changed")?;
            if ed.selection_count() != 1 {
                return Err("Apply an inlay hint with one cursor".into());
            }
            if !refactor::format_edits(d, ed, &edits)? {
                return Err("Hint already applied".into());
            }
            self.close_inlay_browser();
            self.focus(Focus::Code);
            self.edited();
            self.status("Inlay hint applied · Undo with Ctrl+Z");
        } else {
            let part = &h.parts[key.1];
            if let Some(target) = part.target.clone() {
                self.close_inlay_browser();
                self.navigate(target);
            } else if let Some(cmd) = part.local_command().map(str::to_owned) {
                if location_command(&cmd) {
                    let args = h.raw["label"][key.1]["command"]["arguments"]
                        .as_array()
                        .ok_or("Invalid inlay location arguments")?
                        .clone();
                    self.close_inlay_browser();
                    self.run_location_command(&cmd, &args)?;
                } else {
                    self.jump_inlay(key)?;
                    self.cmd(&cmd)?;
                }
            } else {
                return Err("This part has no supported link".into());
            }
        }
        Ok(())
    }

    pub(in crate::app) fn inlay_gesture(&mut self, key: Key, cmd: &str) -> Result<(), String> {
        let doc = self.tabs.active.ok_or("Open a document")?;
        if self.hint_entry(doc, key).is_none() {
            return Err("Inlay hint changed".into());
        }
        self.close_inlay_browser();
        self.resolve_hint(
            doc,
            key,
            if cmd == "apply" {
                Intent::Apply
            } else {
                Intent::Open
            },
        )
    }

    pub(in crate::app) fn request_hint_hover(&mut self, doc: u64, key: Key, serial: u64) {
        let _ = self.resolve_hint(doc, key, Intent::Hover(serial));
    }

    pub(in crate::app) fn hint_hover(&self, doc: u64, key: Key) -> Option<(String, String, u8)> {
        let entry = self.hint_entry(doc, key)?;
        let part = &entry.parts[key.1];
        let mut text = entry.description(key.1);
        if part.actionable() {
            text.push_str("\nCtrl+click to follow");
        }
        if entry.editable() {
            text.push_str("\nDouble-click to apply");
        }
        Some((entry.full_label(), text, entry.kind))
    }
}
