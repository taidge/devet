//! A session belongs to one editor view and one document revision. Repeated
//! tab stops share a definition. Re-evaluating that definition also updates
//! enclosing mirrors and transformations, all in the same history entry.
use super::*;
use std::collections::BTreeMap;

#[path = "snippet/parse.rs"]
mod parse;
#[cfg(test)]
#[path = "snippet/tests.rs"]
mod tests;
#[path = "snippet/transform.rs"]
mod transform;

const LIMIT: usize = 4 * 1024 * 1024;
const DEPTH: usize = 32;

fn push(dest: &mut String, value: &str) -> Result<(), String> {
    if value.len() > LIMIT.saturating_sub(dest.len()) {
        return Err("Snippet expansion too large".into());
    }
    dest.push_str(value);
    Ok(())
}

#[derive(Clone)]
enum Node {
    Text(String),
    Field(u32, Option<Box<transform::Transform>>),
}

#[derive(Default)]
struct Template {
    root: Vec<Node>,
    fields: BTreeMap<u32, Vec<Node>>,
    choices: BTreeMap<u32, Vec<String>>,
}

// Ranges in a session are relative to the start of the expanded snippet.
// Piece ends let a partial edit preserve untouched nested tab stops.
struct Stop {
    id: u32,
    range: Range<usize>,
    ends: Vec<usize>,
    transformed: bool,
}

#[derive(Default)]
struct Rendered {
    text: String,
    stops: Vec<Stop>,
    operations: usize,
    bytes: usize,
}

impl Rendered {
    fn emit(&mut self, template: &Template, node: &Node, depth: usize) -> Result<(), String> {
        self.operations += 1;
        if depth > DEPTH || self.operations > 32768 {
            return Err("Cyclic or excessively nested snippet".into());
        }
        match node {
            Node::Text(text) => {
                self.bytes += text.len();
                if self.bytes > LIMIT * 4 {
                    return Err("Snippet expansion too large".into());
                }
                push(&mut self.text, text)?;
            }
            Node::Field(id, transform) => {
                let start = self.text.len();
                let first = self.stops.len();
                let mut ends = vec![];
                if let Some(children) = template.fields.get(id) {
                    for child in children {
                        self.emit(template, child, depth + 1)?;
                        ends.push(self.text.len());
                    }
                }
                if let Some(op) = transform {
                    let value = op.apply(&self.text[start..])?;
                    self.stops.truncate(first);
                    self.text.truncate(start);
                    push(&mut self.text, &value)?;
                    ends.clear();
                }
                self.stops.push(Stop {
                    id: *id,
                    range: start..self.text.len(),
                    ends,
                    transformed: transform.is_some(),
                });
            }
        }
        Ok(())
    }
}

impl Template {
    fn render(&self) -> Result<Rendered, String> {
        let mut result = Rendered::default();
        for node in &self.root {
            result.emit(self, node, 0)?;
        }
        if !result.stops.iter().any(|s| s.id == 0 && !s.transformed) {
            let end = result.text.len();
            result.stops.push(Stop {
                id: 0,
                range: end..end,
                ends: vec![],
                transformed: false,
            });
        }
        result.stops.sort_by_key(|s| s.range.start);
        Ok(result)
    }

    fn replace(&mut self, slot: &Stop, old: &str, range: Range<usize>, insert: &str) {
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut left = slot.range.start;
        if slot.range != range
            && let Some(children) = self.fields.get(&slot.id)
        {
            for (child, &end) in children.iter().zip(&slot.ends) {
                if end <= range.start {
                    before.push(child.clone());
                } else if left >= range.end {
                    after.push(child.clone());
                } else {
                    // Cutting through a nested placeholder replaces that
                    // occurrence only. Other children remain interactive.
                    let from = left - slot.range.start;
                    let to = end - slot.range.start;
                    if left < range.start {
                        before.push(Node::Text(old[from..range.start - slot.range.start].into()));
                    }
                    if end > range.end {
                        after.push(Node::Text(old[range.end - slot.range.start..to].into()));
                    }
                }
                left = end;
            }
        }
        if !insert.is_empty() {
            before.push(Node::Text(insert.to_owned()));
        }
        before.extend(after);
        let mut compact = Vec::new();
        for part in before {
            if let (Some(Node::Text(text)), Node::Text(more)) = (compact.last_mut(), &part) {
                text.push_str(more);
            } else {
                compact.push(part);
            }
        }
        self.fields.insert(slot.id, compact);
    }
}

pub(super) struct Session {
    template: Template,
    stops: Vec<Stop>,
    base: usize,
    length: usize,
    stamp: (u64, u64, usize),
    active: u32,
}

fn stamp(doc: &Document) -> (u64, u64, usize) {
    (doc.id, doc.revision, doc.text.as_ptr() as usize)
}

// Only the span between the first and last changed mirror belongs in
// history. In particular a single short field in a large multiline snippet
// should not invalidate unrelated folds or line-ending metadata.
fn changed_span(old: &str, new: &str, base: usize) -> (Range<usize>, String) {
    let same = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let prefix = old.floor_char_boundary(same);
    let tail = old[prefix..]
        .bytes()
        .rev()
        .zip(new[prefix..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = old.len() - old.ceil_char_boundary(old.len() - tail);
    (
        base + prefix..base + old.len() - suffix,
        new[prefix..new.len() - suffix].to_owned(),
    )
}

impl Session {
    fn current(&self, doc: &Document) -> bool {
        self.stamp == stamp(doc) && self.base + self.length <= doc.text.len()
    }

    fn active_stops(&self) -> impl Iterator<Item = &Stop> {
        self.stops
            .iter()
            .filter(|s| s.id == self.active && !s.transformed)
    }

    fn absolute(&self, slot: &Stop) -> Range<usize> {
        self.base + slot.range.start..self.base + slot.range.end
    }

    fn enclosing(&self, range: Range<usize>) -> Option<usize> {
        self.active_stops().position(|s| {
            self.base + s.range.start <= range.start && range.end <= self.base + s.range.end
        })
    }

    fn adjacent(&self, back: bool) -> u32 {
        let ids = self
            .stops
            .iter()
            .filter(|s| !s.transformed && s.id > 0)
            .map(|s| s.id);
        if back {
            ids.filter(|&i| i < self.active)
                .max()
                .unwrap_or(self.active)
        } else {
            ids.filter(|&i| i > self.active).min().unwrap_or(0)
        }
    }

    fn valid_ranges(&self, doc: &Document) -> bool {
        self.stops.iter().all(|slot| {
            let span = self.absolute(slot);
            snap(&doc.text, span.start) == span.start && snap(&doc.text, span.end) == span.end
        })
    }

    fn focus(self: Box<Self>, editor: &mut Editor, doc: &Document) {
        let selection = self.absolute(self.active_stops().next().unwrap());
        editor.set_head(selection.start, false);
        editor.set_head(selection.end, true);
        if self.active != 0 {
            editor.snippet = Some(self);
        }
        editor.resync(doc);
    }
}

impl Editor {
    pub fn snippet_active(&self, doc: &Document) -> bool {
        self.secondary.is_empty()
            && self.snippet.as_ref().is_some_and(|session| {
                session.current(doc)
                    && doc.text.get(self.range()).is_some()
                    && session.enclosing(self.range()).is_some()
            })
    }

    pub fn snippet_cancel(&mut self) {
        self.snippet = None;
    }

    pub(super) fn check_snippet_selection(&mut self) {
        if self
            .snippet
            .as_ref()
            .is_some_and(|s| !self.secondary.is_empty() || s.enclosing(self.range()).is_none())
        {
            self.snippet_cancel();
        }
    }

    pub fn snippet_ranges(&self, doc: &Document) -> Vec<(Range<usize>, bool)> {
        if !self.snippet_active(doc) {
            return vec![];
        }
        let session = self.snippet.as_ref().unwrap();
        session
            .stops
            .iter()
            .map(|s| (session.absolute(s), session.active == s.id))
            .collect()
    }

    pub fn snippet_step(&mut self, doc: &Document, back: bool) -> bool {
        if !self.snippet_active(doc) {
            self.snippet_cancel();
            return false;
        }
        let mut session = self.snippet.take().unwrap();
        session.active = session.adjacent(back);
        session.focus(self, doc);
        true
    }

    pub fn snippet_cycle(&mut self, doc: &mut Document, back: bool) -> bool {
        if !self.snippet_active(doc) {
            self.snippet_cancel();
            return false;
        }
        let session = self.snippet.as_ref().unwrap();
        let Some(choices) = session.template.choices.get(&session.active) else {
            return false;
        };
        let index = session.enclosing(self.range()).unwrap();
        let span = session.absolute(session.active_stops().nth(index).unwrap());
        let current = choices.iter().position(|c| c == &doc.text[span.clone()]);
        let next = if back {
            current
                .unwrap_or(0)
                .checked_sub(1)
                .unwrap_or(choices.len() - 1)
        } else {
            current.map_or(0, |i| (i + 1) % choices.len())
        };
        let text = choices[next].clone();
        let selection = span.start..span.start + text.len();
        self.replace_and_select(doc, span, text, selection);
        true
    }

    /// Insert at the current selection. A local snippet inherits the
    /// indentation of the insertion line on each following line.
    pub fn insert_snippet(&mut self, doc: &mut Document, source: &str) -> Result<(), String> {
        self.insert_snippet_edit(doc, self.range(), source, true, std::iter::empty())
    }

    /// Apply the main snippet and literal additional LSP edits against one
    /// snapshot. An earlier import shifts the session base, never its stops.
    pub fn insert_snippet_edit<'a>(
        &mut self,
        doc: &mut Document,
        range: Range<usize>,
        source: &str,
        adjust: bool,
        extra: impl IntoIterator<Item = (Range<usize>, &'a str)>,
    ) -> Result<(), String> {
        if !self.secondary.is_empty() {
            return Err("Select a single insertion point for the snippet".into());
        }
        let selected = doc
            .text
            .get(self.range())
            .ok_or("Invalid snippet selection")?;
        let mut edits = vec![(range.clone(), None)];
        edits.extend(extra.into_iter().map(|(r, text)| (r, Some(text))));
        edits.sort_by_key(|(r, _)| (r.start, r.end));
        if edits.iter().any(|(r, _)| doc.text.get(r.clone()).is_none())
            || edits
                .windows(2)
                .any(|w| w[0].0.end > w[1].0.start || w[0].0 == w[1].0)
        {
            return Err("Invalid or overlapping snippet edits".into());
        }
        let template = parse::parse(doc, range.start, selected, source, adjust)?;
        let rendered = template.render()?;
        let start = edits[0].0.start;
        let mut end = start;
        let mut base = start;
        let mut replacement = String::new();
        let mut parts = Vec::with_capacity(edits.len());
        for (span, extra) in edits {
            replacement.push_str(&doc.text[end..span.start]);
            if let Some(text) = extra {
                replacement.push_str(&normalized(text));
            } else {
                base = start + replacement.len();
                replacement.push_str(&rendered.text);
            }
            end = span.end;
            parts.push((span.start, span.end, start + replacement.len()));
        }
        let mut session = Box::new(Session {
            template,
            stops: rendered.stops,
            base,
            length: rendered.text.len(),
            stamp: stamp(doc),
            active: 0,
        });
        session.active = session.adjacent(false);
        let selection = session.absolute(session.active_stops().next().unwrap());
        self.snippet_cancel();
        self.cancel_linked();
        self.commit_parts(
            doc,
            Patch {
                range: start..end,
                insert: replacement,
                head: selection.end,
                anchor: selection.start,
            },
            vec![],
            parts,
        );
        session.stamp = stamp(doc);
        if session.active != 0 && session.valid_ranges(doc) {
            self.snippet = Some(session);
        }
        self.resync(doc);
        Ok(())
    }

    // Called once by the ordinary commit path, including paste, paired
    // typing, IME and deletion. Take the session before committing its
    // single combined replacement so the edit cannot recursively mirror.
    pub(super) fn edit_snippet(&mut self, doc: &mut Document, patch: &Patch) -> bool {
        if !self.snippet_active(doc) {
            return false;
        }
        let mut session = self.snippet.take().unwrap();
        let Some(index) = session.enclosing(patch.range.clone()) else {
            return false;
        };
        if doc.text.get(patch.range.clone()) == Some(patch.insert.as_str()) {
            self.restore_positions(doc, patch.head, patch.anchor);
            self.snippet = Some(session);
            self.check_snippet_selection();
            return true;
        }
        let slot = session
            .stops
            .iter()
            .filter(|s| s.id == session.active && !s.transformed)
            .nth(index)
            .unwrap();
        let span = session.absolute(slot);
        let local = patch.range.start - session.base..patch.range.end - session.base;
        session
            .template
            .replace(slot, &doc.text[span.clone()], local, &patch.insert);
        let Ok(rendered) = session.template.render() else {
            return false;
        };
        session.stops = rendered.stops;
        let Some(updated) = session.active_stops().nth(index) else {
            return false;
        };
        let new = session.absolute(updated);
        let shift = |p: usize| new.start + p.saturating_sub(span.start);
        let head = shift(patch.head);
        let anchor = shift(patch.anchor);
        if !new.contains(&head) && head != new.end || !new.contains(&anchor) && anchor != new.end {
            // A closing-delimiter skip may deliberately leave the field.
            return false;
        }
        let (range, insert) = changed_span(
            &doc.text[session.base..session.base + session.length],
            &rendered.text,
            session.base,
        );
        session.length = rendered.text.len();
        self.commit(
            doc,
            Patch {
                range,
                insert,
                head,
                anchor,
            },
        );
        session.stamp = stamp(doc);
        if session.valid_ranges(doc) {
            self.snippet = Some(session);
        }
        self.resync(doc);
        true
    }
}
