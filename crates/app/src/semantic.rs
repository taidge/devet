//! Background language requests. Their IDs never advance the command and
//! completion sequence, which also identifies the currently visible choices.
use super::*;
use crate::{
    lsp::{SemanticLegend, SemanticSnapshot},
    viewport::SemanticSpan,
};
use devet_config::theme::{Ink, Theme};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

pub(super) fn background_token() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1 << 63);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
pub(super) struct Cache {
    disabled: bool,
    pending: Option<u64>,
    owner: Option<(u64, PathBuf)>,
    base: Option<SemanticSnapshot>,
    current: Option<Stream>,
    spans: Option<Arc<Vec<SemanticSpan>>>,
}

// A current stream and a delta base have different lifetimes. A full
// response without resultId can be recolored. After didChange, only a
// validated previous resultId can survive, never its old coordinates.
struct Stream {
    data: Arc<Vec<[u32; 5]>>,
    theme: Arc<Theme>,
}

struct Colors<'a> {
    language: &'a str,
    legend: &'a SemanticLegend,
    theme: Arc<Theme>,
}

#[derive(Debug, PartialEq, Eq)]
enum Completion {
    Ignore,
    Update,
    Full,
}

impl Cache {
    fn cancel(&mut self, session: &Session) {
        if let Some(id) = self.pending.take() {
            session.client.cancel(id);
        }
    }

    pub(super) fn clear(&mut self, session: &Session) {
        self.cancel(session);
        self.spans = None;
        self.current = None;
        self.base = None;
        self.owner = None;
    }

    pub(super) fn configure(&mut self, session: &Session, enabled: bool) -> bool {
        let disabled = !enabled;
        if self.disabled == disabled {
            return false;
        }
        self.disabled = disabled;
        self.clear(session);
        true
    }

    pub(super) fn changed(&mut self, session: &Session) {
        self.cancel(session);
        // Old byte ranges are invalid now. The unprojected token stream is
        // still valid as a delta base across any number of didChange events.
        self.spans = None;
        self.current = None;
    }

    fn owns(&self, session: u64, path: &Path) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|(id, p)| *id == session && p == path)
    }

    fn begin(&mut self, session: u64, path: &Path) -> u64 {
        if !self.owns(session, path) {
            self.owner = Some((session, path.to_owned()));
            self.base = None;
            self.current = None;
            self.spans = None;
        }
        let token = background_token();
        self.pending = Some(token);
        token
    }

    pub(super) fn schedule(&mut self, session: &Session, path: &Path) {
        if self.disabled || session.state != "Ready" || session.legend.is_none() {
            self.clear(session);
            return;
        }
        // On a provider refresh keep the last valid colors until the new
        // reply. A text change already cleared them before didChange.
        self.cancel(session);
        let id = self.begin(session.id, path);
        if let Some(base) = &self.base {
            session.client.semantic_tokens_delta(id, path, base.clone());
        } else {
            session.client.semantic_tokens(id, path);
        }
    }

    pub(super) fn recolor(
        &mut self,
        text: &str,
        language: &str,
        legend: &SemanticLegend,
        theme: &Arc<Theme>,
    ) {
        let Some(current) = &mut self.current else {
            return;
        };
        if Arc::ptr_eq(&current.theme, theme) || current.theme.as_ref() == theme.as_ref() {
            return;
        }
        let colors = Colors {
            language,
            legend,
            theme: theme.clone(),
        };
        self.spans = spans(text, &colors, &current.data)
            .map(|(tokens, _)| tokens)
            .filter(|tokens| !tokens.is_empty())
            .map(Arc::new);
        current.theme = colors.theme;
    }

    fn complete(
        &mut self,
        session: u64,
        path: &Path,
        token: u64,
        text: &str,
        colors: Colors<'_>,
        response: Option<SemanticSnapshot>,
    ) -> Completion {
        if self.disabled || self.pending != Some(token) || !self.owns(session, path) {
            return Completion::Ignore;
        }
        self.pending = None;
        let incremental = self.base.take().is_some();
        let projection = response
            .as_ref()
            .and_then(|s| spans(text, &colors, &s.data));
        // A full request always starts without a baseline. Thus an error in
        // the recovery request cannot schedule yet another recovery request.
        if incremental && !matches!(projection, Some((_, true))) {
            return Completion::Full;
        }
        self.current = response
            .as_ref()
            .filter(|s| projection.is_some() && !s.data.is_empty())
            .map(|s| Stream {
                data: s.data.clone(),
                theme: colors.theme,
            });
        if matches!(projection, Some((_, true))) {
            self.base = response.filter(|s| s.result_id.is_some());
        }
        self.spans = projection
            .map(|(spans, _)| spans)
            .filter(|spans| !spans.is_empty())
            .map(Arc::new);
        Completion::Update
    }
}

fn style(name: &str, constant: bool) -> Option<&'static str> {
    Some(match name {
        "keyword" | "modifier" | "selfKeyword" | "controlFlowKeyword" => "tok-keyword",
        "comment" | "documentation" => "tok-comment",
        "string" | "regexp" | "character" | "char" | "escapeSequence" => "tok-string",
        "number" | "integer" | "float" => "tok-number",
        "type" | "namespace" | "class" | "interface" | "struct" | "enum" | "typeParameter"
        | "typeAlias" | "builtinType" | "selfTypeKeyword" | "union" | "trait" => "tok-type",
        "function" | "method" | "member" => "tok-fn",
        "operator" | "arithmetic" | "bitwise" | "comparison" | "logical" => "tok-op",
        "decorator" | "attribute" | "lifetime" | "label" | "formatSpecifier" => "tok-meta",
        "property" | "field" | "event" => "tok-property",
        "parameter" => "tok-parameter",
        "enumMember" | "constParameter" | "constant" | "boolean" => "tok-constant",
        "variable" if constant => "tok-constant",
        "variable" => "tok-variable",
        "macro" | "derive" | "deriveHelper" => "tok-macro",
        _ => return None,
    })
}

// Positions are relative to the previous token's *start*. Advance from its
// end when scanning the same line so even a single huge line remains linear.
fn advance(text: &str, mut byte: usize, mut units: usize) -> Option<usize> {
    if units > text.len() - byte {
        return None;
    }
    for ch in text[byte..].chars() {
        if units == 0 {
            break;
        }
        if ch == '\n' {
            return None;
        }
        units = units.checked_sub(ch.len_utf16())?;
        byte += ch.len_utf8();
    }
    (units == 0).then_some(byte)
}

// Keep usable colors from imperfect full responses, but never build a chain
// of incremental results on an invalid, overlapping or unknown token.
fn spans(text: &str, colors: &Colors<'_>, data: &[[u32; 5]]) -> Option<(Vec<SemanticSpan>, bool)> {
    let legend = colors.legend;
    // Resolve once per distinct classifier, not once per occurrence. Only
    // the exposed 32-bit modifier set can participate in LSP styling.
    let mut classes = HashMap::<&'static str, Ink>::new();
    let mut resolved = HashMap::new();
    let readonly = legend
        .modifiers
        .iter()
        .take(32)
        .enumerate()
        .filter(|(_, s)| matches!(s.as_str(), "readonly" | "constant"))
        .fold(0u32, |bits, (i, _)| bits | (1 << i));
    let mut result = Vec::with_capacity(data.len().min(text.len()));
    let mut byte = 0;
    let mut column = 0usize;
    let mut previous_end = 0;
    let mut reliable = true;
    for &[lines, delta, length, kind, modifiers] in data {
        if lines != 0 {
            for _ in 0..lines {
                byte += text[byte..].find('\n')? + 1;
            }
            column = 0;
            previous_end = 0;
        }
        column = column.checked_add(delta as usize)?;
        if length == 0 || column < previous_end {
            reliable = false;
            continue;
        }
        let start = advance(text, byte, column - previous_end)?;
        byte = advance(text, start, length as usize)?;
        previous_end = column.checked_add(length as usize)?;
        let Some(name) = legend.types.get(kind as usize) else {
            reliable = false;
            continue;
        };
        if legend.modifiers.len() < 32 && (modifiers >> legend.modifiers.len()) != 0 {
            reliable = false;
        }
        let paint = resolved.entry((kind, modifiers)).or_insert_with(|| {
            let known = style(name, modifiers & readonly != 0);
            let class = known.unwrap_or("tok-plain");
            let base = *classes
                .entry(class)
                .or_insert_with(|| colors.theme.token(colors.language, class));
            let mut names = [""; 32];
            let mut count = 0;
            let mut bits = modifiers;
            while bits != 0 {
                if let Some(value) = legend.modifiers.get(bits.trailing_zeros() as usize) {
                    names[count] = value.as_str();
                    count += 1;
                }
                bits &= bits - 1;
            }
            let ink = colors
                .theme
                .semantic
                .resolve(colors.language, name, &names[..count], base);
            ink.or_else(|| known.map(|_| base)).map(|ink| (class, ink))
        });
        if let Some((style, ink)) = *paint {
            result.push(SemanticSpan {
                start,
                end: byte,
                style,
                ink,
            });
        }
    }
    Some((result, reliable))
}

pub(super) struct Pointer {
    local: u64,
    request: u64,
    session: u64,
    doc: u64,
    revision: u64,
    path: PathBuf,
}

impl Pointer {
    pub(super) fn matches(&self, session: u64, request: u64) -> bool {
        self.session == session && self.request == request
    }

    pub(super) fn current(&self, app: &App) -> bool {
        app.services
            .session(self.doc)
            .is_some_and(|s| s.id == self.session && s.state == "Ready")
            && app.tabs.docs.iter().any(|doc| {
                doc.id == self.doc
                    && doc.revision == self.revision
                    && doc.path.as_ref() == Some(&self.path)
            })
    }
}

fn hover_position(text: &str, byte: usize) -> Option<Value> {
    let prefix = text.get(..byte)?;
    let line = prefix.matches('\n').count();
    let character = prefix.rsplit('\n').next()?.encode_utf16().count();
    Some(json!({"line":line,"character":character}))
}

impl App {
    // A newly opened tab supersedes a private preview of the same file.
    // Pending replies must stay bound to the old ID until didClose.
    pub(super) fn language_document(&self, id: u64) -> Option<&Document> {
        self.tabs.docs.iter().find(|d| d.id == id).or_else(|| {
            self.services.preview_document(id).filter(|d| {
                d.path
                    .as_deref()
                    .is_some_and(|p| self.tabs.find_path(p).is_none())
            })
        })
    }

    pub(super) fn semantic_spans(&self, id: Option<u64>) -> Option<Arc<Vec<SemanticSpan>>> {
        let id = id?;
        let doc = self.language_document(id)?;
        let synced = self.services.tracked.get(&id)?;
        let session = self.services.session(id)?;
        if !self.services.enabled
            || synced.semantic.disabled
            || synced.revision != doc.revision
            || doc.path.as_ref() != Some(&synced.path)
            || session.state != "Ready"
            || !synced.semantic.owns(session.id, &synced.path)
        {
            return None;
        }
        synced.semantic.spans.clone()
    }

    pub(super) fn refresh_semantics(&mut self, session_id: u64) {
        let Some((language, session)) = self
            .services
            .servers
            .iter()
            .find(|(_, s)| s.id == session_id)
        else {
            return;
        };
        for tracked in self
            .services
            .tracked
            .values_mut()
            .filter(|t| &t.language == language)
        {
            // A server refresh can invalidate all result IDs independently
            // of document revisions. Keep the last projected colors only.
            tracked.semantic.base = None;
            tracked.semantic.schedule(session, &tracked.path);
        }
        if session.state == "Stopped" {
            if self
                .services
                .pointer
                .as_ref()
                .is_some_and(|p| p.session == session_id)
            {
                self.services.pointer = None;
            }
            self.mark_active();
            self.render(false);
        }
    }

    pub(super) fn semantic_reply(
        &mut self,
        session_id: u64,
        request: u64,
        data: Option<SemanticSnapshot>,
    ) {
        if !self.services.enabled {
            return;
        }
        let Some((&id, tracked)) = self
            .services
            .tracked
            .iter_mut()
            .find(|(_, d)| d.semantic.pending == Some(request))
        else {
            return;
        };
        let Some(session) = self
            .services
            .servers
            .get(&tracked.language)
            .filter(|s| s.id == session_id && s.state == "Ready")
        else {
            return;
        };
        let drafts = Services::drafts(
            self.services.references.as_ref(),
            self.services.hierarchy.as_ref(),
        );
        let doc = self.tabs.docs.iter().find(|d| d.id == id).or_else(|| {
            drafts
                .into_iter()
                .flatten()
                .find(|d| d.id == id)
                .filter(|_| self.tabs.find_path(&tracked.path).is_none())
        });
        let Some(doc) = doc
            .filter(|d| d.revision == tracked.revision && d.path.as_ref() == Some(&tracked.path))
        else {
            return;
        };
        let Some(legend) = session.legend.as_ref() else {
            return;
        };
        let colors = Colors {
            language: &tracked.language,
            legend,
            theme: self.editor_options.theme.clone(),
        };
        match tracked
            .semantic
            .complete(session_id, &tracked.path, request, &doc.text, colors, data)
        {
            Completion::Ignore => return,
            Completion::Full => {
                let recovery = tracked.semantic.begin(session.id, &tracked.path);
                session
                    .client
                    .recover_semantic_tokens(recovery, &tracked.path);
                return;
            }
            Completion::Update => {}
        }
        if self.tabs.active == Some(id) {
            self.mark_active();
            // Full rendering already visits the peer and both previews.
            self.render(false);
            return;
        }
        if self.panes.other == Some(id) {
            self.render_peer();
        }
        if self
            .reference_editor_model()
            .is_some_and(|(doc, _)| doc.id == id)
        {
            self.sync_reference();
        }
        if self
            .hierarchy_editor_model()
            .is_some_and(|(doc, _)| doc.id == id)
        {
            self.render_hierarchy_editor();
        }
    }

    pub(in crate::app) fn cancel_pointer_hover(&mut self) {
        if let Some(previous) = self.services.pointer.take()
            && let Some(session) = self
                .services
                .servers
                .values()
                .find(|s| s.id == previous.session)
        {
            session.client.cancel(previous.request);
        }
    }

    pub(in crate::app) fn request_pointer_hover(
        &mut self,
        id: u64,
        byte: usize,
        token: u64,
    ) -> bool {
        self.cancel_pointer_hover();
        if !self.services.enabled {
            return false;
        }
        let Some(session) = self
            .services
            .session(id)
            .filter(|s| s.state == "Ready" && s.can_hover)
        else {
            return false;
        };
        let tracked = &self.services.tracked[&id];
        let Some(doc) = self.tabs.docs.iter().find(|d| {
            d.id == id && d.revision == tracked.revision && d.path.as_ref() == Some(&tracked.path)
        }) else {
            return false;
        };
        let Some(position) = hover_position(&doc.text, byte) else {
            return false;
        };
        let Ok(uri) = Url::from_file_path(&tracked.path) else {
            return false;
        };
        let request = background_token();
        session.client.request(
            request,
            "textDocument/hover",
            json!({"textDocument":{"uri":uri.as_str()},"position":position}),
        );
        self.services.pointer = Some(Pointer {
            local: token,
            request,
            session: session.id,
            doc: id,
            revision: doc.revision,
            path: tracked.path.clone(),
        });
        true
    }

    pub(super) fn pointer_reply(&mut self, result: Result<Value, String>) {
        if let Some(pointer) = self.services.pointer.take()
            && pointer.current(self)
            && let Ok(value) = result
        {
            self.pointer_hover_result(pointer.local, value);
        }
    }
}

#[cfg(test)]
pub(super) fn verify_toggle(app: &mut App, session: u64, doc: u64) {
    let folder = app.root.join(".vscode");
    let path = folder.join("settings.json");
    std::fs::create_dir_all(folder).unwrap();
    // Exercise a real server's live result before toggling the feature.
    // Reload is synchronous: no LSP reply can be polled between these checks.
    let before = app.semantic_spans(Some(doc)).unwrap();
    let token = before.first().unwrap().start;
    let cache = &app.services.tracked[&doc].semantic;
    let old_pending = cache.pending;
    let old_stream = cache.current.as_ref().unwrap().data.clone();
    let old_id = cache.base.as_ref().and_then(|base| base.result_id.clone());
    std::fs::write(
        &path,
        r##"{
        "editor.semanticTokenColorCustomizations":{
            "rules":{"*:rust":{"foreground":"#b103ff","italic":true,"bold":false}}
        }
    }"##,
    )
    .unwrap();
    app.reload_editor_settings();
    let after = app.semantic_spans(Some(doc)).unwrap();
    let ink = after.iter().find(|s| s.start == token).unwrap().ink;
    assert_eq!(ink.fg, Some([177, 3, 255, 255]));
    assert!(ink.italic && !ink.bold);
    assert!(!Arc::ptr_eq(&before, &after));
    let cache = &app.services.tracked[&doc].semantic;
    assert_eq!(cache.pending, old_pending);
    assert_eq!(
        cache.base.as_ref().and_then(|base| base.result_id.clone()),
        old_id
    );
    assert!(Arc::ptr_eq(
        &old_stream,
        &cache.current.as_ref().unwrap().data
    ));
    app.render(false);
    assert!(Arc::ptr_eq(&after, &app.semantic_spans(Some(doc)).unwrap()));
    std::fs::write(
        &path,
        r#"{"[rust]":{"editor.semanticHighlighting.enabled":false}}"#,
    )
    .unwrap();
    app.reload_editor_settings();
    app.language_event(session, Event::RefreshSemanticTokens);
    app.sync_documents();
    let cache = &app.services.tracked[&doc].semantic;
    assert!(cache.disabled && cache.pending.is_none() && cache.base.is_none());
    assert!(app.semantic_spans(Some(doc)).is_none());
    std::fs::write(path, "{}").unwrap();
    app.reload_editor_settings();
    let cache = &app.services.tracked[&doc].semantic;
    assert!(!cache.disabled && cache.pending.is_some() && cache.base.is_none());
}

#[cfg(test)]
pub(super) fn preview_fixture(win: &WindowApp, root: &Path) -> (App, u64, PathBuf) {
    let mut app = App::setup_reference_peek(win, root);
    for cmd in ["referenceEnd", "referenceRight", "referenceRight"] {
        app.run_reference_command(cmd).unwrap();
    }
    let ticket = app.services.serial;
    app.reference_source(ticket, 2, Ok("into beta\n".into()));
    let doc = app.reference_editor_model().unwrap().0;
    let id = doc.id;
    let path = doc.path.clone().unwrap();
    assert!(path.ends_with("beta.txt") && app.tabs.find_path(&path).is_none());
    let language = language_id(&doc.language);
    let mut server = controlled(&app.root, 42);
    server.workspace_diagnostics = true;
    server.legend = Some(SemanticLegend {
        types: vec!["function".into()],
        modifiers: Vec::new(),
    });
    app.services.servers.insert(language, server);
    app.services.enabled = true;
    app.sync_documents();
    (app, id, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_preview_tokens_follow_the_same_buffer_on_adoption_only() {
        let win = WindowApp::new();
        let tmp = tempfile::tempdir().unwrap();
        let (mut app, id, path) = preview_fixture(&win, tmp.path());
        let request = |app: &App| app.services.tracked[&id].semantic.pending.unwrap();
        let snapshot = |start| {
            Some(SemanticSnapshot {
                result_id: Some("private".into()),
                data: Arc::new(vec![[0, start, 4, 0, 0]]),
            })
        };
        let first = request(&app);
        app.semantic_reply(43, first, snapshot(0));
        assert!(app.semantic_spans(Some(id)).is_none());
        app.semantic_reply(42, first, snapshot(0));
        let spans = app.semantic_spans(Some(id)).unwrap();
        assert_eq!(spans[0].style, "tok-fn");
        assert!(app.semantic_spans(app.tabs.active).is_none());
        assert!(app.tabs.find_path(&path).is_none());
        app.refresh_semantics(42);
        let stale = request(&app);
        assert!(app.focus_reference_editor(true));
        app.reference_edit(|d, e| {
            e.set_head(0, false);
            e.insert(d, "😀");
        })
        .unwrap();
        assert_eq!(app.tabs.find_path(&path), Some(id));
        assert!(app.services.preview_document(id).is_none());
        let next = request(&app);
        assert_ne!(stale, next);
        app.semantic_reply(42, stale, snapshot(0));
        assert!(app.semantic_spans(Some(id)).is_none());
        app.semantic_reply(42, next, snapshot(2));
        let spans = app.semantic_spans(Some(id)).unwrap();
        assert_eq!((spans[0].start, spans[0].end), (4, 8));
        assert_ne!(app.tabs.active, Some(id));
    }

    fn colors(legend: &SemanticLegend) -> Colors<'_> {
        Colors {
            language: "rust",
            legend,
            theme: Arc::default(),
        }
    }

    fn legend() -> SemanticLegend {
        SemanticLegend {
            types: ["function", "variable", "property", "parameter", "macro"]
                .map(str::to_owned)
                .to_vec(),
            modifiers: vec!["declaration".into(), "readonly".into()],
        }
    }

    #[test]
    fn converts_relative_utf16_without_drifting_across_non_ascii_lines() {
        let text = "😀算(数)\n\n  α.值 macro!";
        let data = [
            [0, 2, 1, 0, 1],
            [0, 2, 1, 3, 0],
            [2, 2, 1, 1, 2],
            [0, 2, 1, 2, 0],
            [0, 2, 5, 4, 0],
        ];
        let (spans, reliable) = spans(text, &colors(&legend()), &data).unwrap();
        assert!(reliable);
        let actual: Vec<_> = spans
            .iter()
            .map(|s| (&text[s.start..s.end], s.style))
            .collect();
        assert_eq!(
            actual,
            [
                ("算", "tok-fn"),
                ("数", "tok-parameter"),
                ("α", "tok-constant"),
                ("值", "tok-property"),
                ("macro", "tok-macro")
            ]
        );
        assert!(spans.windows(2).all(|w| w[0].end <= w[1].start));
    }

    #[test]
    fn invalid_positions_fall_back_to_syntax_and_overlaps_cannot_hide_later_tokens() {
        let types = legend();
        assert!(spans("😀", &colors(&types), &[[0, 1, 1, 0, 0]]).is_none());
        assert!(spans("ab\nc", &colors(&types), &[[0, 0, 3, 0, 0]]).is_none());
        assert!(spans("a", &colors(&types), &[[2, 0, 1, 0, 0]]).is_none());
        let (result, reliable) = spans(
            "abcde",
            &colors(&types),
            &[
                [0, 0, 2, 0, 0],
                [0, 1, 1, 2, 0],
                [0, 1, 1, 99, 0],
                [0, 1, 0, 2, 0],
                [0, 1, 1, 1, 0],
            ],
        )
        .unwrap();
        assert!(!reliable);
        assert_eq!(result.len(), 2);
        assert_eq!(result[1].start, 4);
        assert_eq!(result[1].style, "tok-variable");
    }

    #[test]
    fn theme_changes_reuse_current_stream_with_or_without_result_id() {
        let path = Path::new("file.rs");
        let mut legend = legend();
        legend.types.push("extensionToken".to_owned());
        let map = json!({
            "workbench.colorCustomizations":{"editor.foreground":"#113355"},
            "editor.semanticTokenColorCustomizations":{"rules":{
                "variable.readonly:rust":{"foreground":"#123456","underline":true},
                "extensionToken.declaration":{"bold":true}
            }}
        });
        let theme = Arc::new(Theme::read(map.as_object().unwrap()));
        let text = "😀xyz";
        for result_id in [None, Some("reusable".to_owned())] {
            let mut cache = Cache::default();
            let first = cache.begin(1, path);
            let data = Arc::new(vec![[0, 2, 1, 1, 2], [0, 1, 1, 5, 1], [0, 1, 1, 0, 0]]);
            let reply = SemanticSnapshot {
                result_id: result_id.clone(),
                data: data.clone(),
            };
            assert_eq!(
                cache.complete(1, path, first, text, colors(&legend), Some(reply)),
                Completion::Update
            );
            assert_eq!(cache.spans.as_ref().unwrap().len(), 2);
            // Repainting while a request is in flight must not supersede it.
            let next = cache.begin(1, path);
            cache.recolor(text, "rust", &legend, &theme);
            let spans = cache.spans.clone().unwrap();
            assert_eq!(spans.len(), 3);
            assert_eq!(spans[0].style, "tok-constant");
            assert_eq!(spans[0].ink.fg, Some([18, 52, 86, 255]));
            assert!(spans[0].ink.underline);
            assert_eq!(spans[1].style, "tok-plain");
            assert_eq!(&text[spans[1].start..spans[1].end], "y");
            assert_eq!(spans[1].ink.fg, Some([17, 51, 85, 255]));
            assert!(spans[1].ink.bold);
            assert_eq!(spans[2].ink, theme.token("rust", "tok-fn"));
            let equivalent = Arc::new(Theme::read(map.as_object().unwrap()));
            cache.recolor(text, "rust", &legend, &equivalent);
            assert!(Arc::ptr_eq(&spans, cache.spans.as_ref().unwrap()));
            assert_eq!(cache.pending, Some(next));
            assert_eq!(cache.base.is_some(), result_id.is_some());
            assert!(Arc::ptr_eq(&data, &cache.current.as_ref().unwrap().data));
            // The next full or already reconstructed delta should paint the
            // latest palette, and can be recolored back to the default.
            let response = SemanticSnapshot { result_id, data };
            let colors = Colors {
                language: "rust",
                legend: &legend,
                theme: theme.clone(),
            };
            assert_eq!(
                cache.complete(1, path, next, text, colors, Some(response)),
                Completion::Update
            );
            assert_eq!(cache.spans.as_ref(), Some(&spans));
            cache.recolor(text, "rust", &legend, &Arc::default());
            assert_eq!(cache.spans.as_ref().unwrap().len(), 2);
        }
    }

    #[test]
    fn no_style_token_becomes_visible_even_when_old_projection_was_empty() {
        let path = Path::new("file.rs");
        let legend = SemanticLegend {
            types: vec!["custom".into()],
            modifiers: vec![],
        };
        let mut cache = Cache::default();
        let first = cache.begin(1, path);
        let reply = SemanticSnapshot {
            result_id: None,
            data: Arc::new(vec![[0, 0, 1, 0, 0]]),
        };
        assert_eq!(
            cache.complete(1, path, first, "x", colors(&legend), Some(reply)),
            Completion::Update
        );
        assert!(cache.spans.is_none() && cache.base.is_none());
        let map = json!({"editor.semanticTokenColorCustomizations":{"rules":{"custom":"#aabbcc"}}});
        cache.recolor(
            "x",
            "rust",
            &legend,
            &Arc::new(Theme::read(map.as_object().unwrap())),
        );
        assert_eq!(
            cache.spans.as_ref().unwrap()[0].ink.fg,
            Some([170, 187, 204, 255])
        );
    }

    #[test]
    fn snapshots_require_the_current_request_document_and_server() {
        let mut cache = Cache::default();
        let path = Path::new("file.rs");
        let other = Path::new("renamed.rs");
        let legend = legend();
        let reply = || {
            Some(SemanticSnapshot {
                result_id: Some("first".to_owned()),
                data: Arc::new(vec![[0, 2, 1, 0, 0]]),
            })
        };
        let stale = cache.begin(1, path);
        let token = cache.begin(1, path);
        for (id, file, request) in [(1, path, stale), (2, path, token), (1, other, token)] {
            assert_eq!(
                cache.complete(id, file, request, "😀x", colors(&legend), reply()),
                Completion::Ignore
            );
            assert!(cache.base.is_none());
            assert_eq!(cache.pending, Some(token));
        }
        assert_eq!(
            cache.complete(1, path, token, "😀x", colors(&legend), reply()),
            Completion::Update
        );
        assert_eq!(cache.spans.as_ref().unwrap()[0].start, 4);
        let next = cache.begin(1, path);
        assert_eq!(
            cache.base.as_ref().unwrap().result_id.as_deref(),
            Some("first")
        );
        cache.begin(1, other);
        assert!(cache.base.is_none() && cache.spans.is_none());
        assert_eq!(
            cache.complete(1, path, next, "😀x", colors(&legend), reply()),
            Completion::Ignore
        );
        let request = cache.begin(1, other);
        assert_eq!(
            cache.complete(1, other, request, "😀x", colors(&legend), reply()),
            Completion::Update
        );
        cache.begin(2, other);
        assert!(cache.base.is_none() && cache.spans.is_none());
    }

    #[test]
    fn rejected_delta_or_split_surrogate_demands_only_one_full_recovery() {
        let path = Path::new("demo.rs");
        let legend = legend();
        let reply = |start| {
            Some(SemanticSnapshot {
                result_id: Some(format!("at-{start}")),
                data: Arc::new(vec![[0, start, 1, 0, 0]]),
            })
        };
        for bad in [None, reply(1), reply(3)] {
            let mut cache = Cache::default();
            let first = cache.begin(1, path);
            assert_eq!(
                cache.complete(1, path, first, "😀x", colors(&legend), reply(2)),
                Completion::Update
            );
            let update = cache.begin(1, path);
            assert_eq!(
                cache.complete(1, path, update, "😀z", colors(&legend), bad.clone()),
                Completion::Full
            );
            assert!(cache.base.is_none());
            let fallback = cache.begin(1, path);
            assert_eq!(
                cache.complete(1, path, update, "😀z", colors(&legend), reply(2)),
                Completion::Ignore
            );
            assert_eq!(
                cache.complete(1, path, fallback, "😀z", colors(&legend), bad),
                Completion::Update
            );
            assert!(cache.base.is_none() && cache.pending.is_none() && cache.spans.is_none());
        }
    }

    #[test]
    fn empty_data_can_be_a_base_but_only_with_a_valid_id() {
        let path = Path::new("demo.rs");
        let legend = legend();
        let mut cache = Cache::default();
        for id in [Some("empty".to_owned()), None] {
            let token = cache.begin(1, path);
            let response = SemanticSnapshot {
                result_id: id.clone(),
                data: Arc::default(),
            };
            assert_eq!(
                cache.complete(1, path, token, "", colors(&legend), Some(response)),
                Completion::Update
            );
            assert_eq!(cache.base.is_some(), id.is_some());
            assert!(cache.spans.is_none());
        }
    }

    #[test]
    fn pointer_coordinates_are_not_the_editor_caret_and_invalid_bytes_are_ignored() {
        let text = "abc\n😀变量";
        assert_eq!(
            hover_position(text, "abc\n😀变".len()),
            Some(json!({"line":1,"character":3}))
        );
        assert!(hover_position(text, 5).is_none());
        assert!(hover_position(text, text.len() + 1).is_none());
        let ptr = Pointer {
            local: 1,
            request: background_token(),
            session: 2,
            doc: 3,
            revision: 0,
            path: "sample.rs".into(),
        };
        assert!(!ptr.matches(2, 1));
        assert!(!ptr.matches(3, ptr.request));
        assert!(ptr.matches(2, ptr.request));
    }
}
