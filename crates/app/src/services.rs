//! Coordinate versioned LSP requests on the native event loop.
use super::*;
use crate::{
    language::{self, Completion, Diagnostic, Location},
    lsp::{Client, Event, Server, transport::ConnectOptions},
};
use devet_config::lsp::{CommandPolicy, LspRegistry, LspServerSpec, WorkspaceTrust};
use serde_json::json;
use std::{collections::BTreeMap, env};
use url::Url;
#[path = "definition_link.rs"]
mod definition_link;
#[path = "definition_model.rs"]
mod definition_model;
#[path = "diagnostics.rs"]
mod diagnostics;
#[path = "document_links.rs"]
mod document_links;
#[path = "embedded_editor.rs"]
mod embedded_editor;
#[path = "embedded_help.rs"]
mod embedded_help;

#[path = "embedded_language.rs"]
mod embedded_language;
#[path = "hierarchy.rs"]
mod hierarchy;
#[path = "hierarchy_tree.rs"]
mod hierarchy_tree;
#[path = "highlights.rs"]
mod highlights;
#[path = "inlay.rs"]
mod inlay;
#[path = "lenses.rs"]
mod lenses;
#[path = "signature_content.rs"]
mod signature_content;
pub(super) use document_links::{LinkReview, open_browser, web as checked_web_url};
#[path = "location_commands.rs"]
mod location_commands;
#[path = "outline.rs"]
mod outline;
pub(super) use location_commands::location_command;
#[path = "reference_model.rs"]
mod reference_model;
#[path = "reference_peek.rs"]
mod reference_peek;
#[path = "symbol_flash.rs"]
mod symbol_flash;
pub(super) use reference_peek::reference_command;
#[path = "file_participants.rs"]
mod file_participants;
#[path = "server_edit.rs"]
mod server_edit;
pub(super) use file_participants::FileReviewPlan;
pub(super) use server_edit::ServerEdit;
#[path = "refactor.rs"]
mod refactor;
pub(super) use refactor::{RefactorPreview, ResourceReview};
#[path = "selection_service.rs"]
mod selection_service;
#[path = "semantic.rs"]
mod semantic;
#[path = "workspace_symbols.rs"]
mod workspace_symbols;

pub(super) fn language_id(name: &str) -> String {
    match name {
        "JSX" => "javascriptreact".into(),
        "TSX" => "typescriptreact".into(),
        "C++" => "cpp".into(),
        "C#" => "csharp".into(),
        "Shell" => "shellscript".into(),
        "Plain Text" => "plaintext".into(),
        other => other.to_ascii_lowercase(),
    }
}

fn find_binary_on_absolute_path(stem: &str) -> Option<PathBuf> {
    let exe = format!("{stem}{}", env::consts::EXE_SUFFIX);
    for dir in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(&exe);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        if env::consts::EXE_SUFFIX.eq_ignore_ascii_case(".exe") {
            let cmd = dir.join(format!("{stem}.cmd"));
            if cmd.is_file() {
                return Some(cmd);
            }
        }
    }
    None
}

fn discover_rust_analyzer() -> Option<PathBuf> {
    let exe = format!("rust-analyzer{}", env::consts::EXE_SUFFIX);
    let mut proxy = None;
    for dir in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
        if !dir.is_absolute() {
            continue;
        }
        let path = dir.join(&exe);
        if path.is_file() {
            if dir
                .join(format!("rustup{}", env::consts::EXE_SUFFIX))
                .exists()
            {
                proxy = Some(path);
            } else {
                return Some(path);
            }
        }
    }
    let bundled = env::home_dir().and_then(|home| {
        std::fs::read_dir(home.join(".vscode/extensions"))
            .ok()?
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("rust-lang.rust-analyzer-")
            })
            .map(|e| e.path().join("server").join(&exe))
            .filter(|p| p.is_file())
            .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
    });
    bundled.or(proxy)
}

fn builtin_language_server_registry(language: &str) -> LspRegistry {
    let found: Option<(&str, PathBuf, &[&str])> = match language {
        "rust" => discover_rust_analyzer().map(|p| ("rust-analyzer", p, &[][..])),
        "python" => [
            ("pyright", "pyright-langserver", &["--stdio"][..]),
            ("basedpyright", "basedpyright-langserver", &["--stdio"][..]),
            ("pylsp", "pylsp", &[][..]),
        ]
        .into_iter()
        .find_map(|(id, bin, args)| find_binary_on_absolute_path(bin).map(|p| (id, p, args))),
        "go" => find_binary_on_absolute_path("gopls").map(|p| ("gopls", p, &["serve"][..])),
        "typescript" | "typescriptreact" | "javascript" | "javascriptreact" => [
            ("tsserver", "typescript-language-server", &["--stdio"][..]),
            ("vtsls", "vtsls", &["--stdio"][..]),
        ]
        .into_iter()
        .find_map(|(id, bin, args)| find_binary_on_absolute_path(bin).map(|p| (id, p, args))),
        "c" | "cpp" => find_binary_on_absolute_path("clangd").map(|p| ("clangd", p, &[][..])),
        "toml" => {
            find_binary_on_absolute_path("taplo").map(|p| ("taplo", p, &["lsp", "stdio"][..]))
        }
        "yaml" => find_binary_on_absolute_path("yaml-language-server")
            .map(|p| ("yamlls", p, &["--stdio"][..])),
        "json" | "jsonc" => find_binary_on_absolute_path("vscode-json-language-server")
            .map(|p| ("jsonls", p, &["--stdio"][..])),
        "shellscript" => find_binary_on_absolute_path("bash-language-server")
            .map(|p| ("bashls", p, &["start"][..])),
        _ => None,
    };
    let Some((id, command, args)) = found else {
        return LspRegistry::default();
    };
    let payload = json!({
        "languageServers": {
            id: {
                "command": command.to_string_lossy(),
                "args": args,
                "languages": [language],
            }
        }
    });
    LspRegistry::parse_user_jsonc(&payload.to_string(), CommandPolicy::LocalAbsolute)
        .unwrap_or_default()
}

// Single-primary-server policy:
// Devet maintains at most one active LSP `Session` per canonical `languageId` so each
// open document has a single authoritative owner for buffer versions, diagnostics,
// semantic tokens, inlay hints, code lenses, and workspace refactor edits.
// When multiple servers are registered for `language` (for example primary + fallback
// entries in user `languages.json`), `resolve_language_server_spec` deterministically
// selects the first enabled server (`LspRegistry::for_language(language)`). Disabling
// the primary server via `lsp.disabledServers` promotes the next enabled entry.
//
// Security invariant:
// Only trusted user files, the user's environment, and installed tools on
// absolute PATH directories choose executables. Workspace `.vscode/settings.json`
// is overlaid strictly under `WorkspaceTrust::Untrusted` so untrusted repositories
// can adjust safe display flags or `lsp.disabledServers` without enabling
// `procMacro.enable`, `cargo.buildScripts.enable`, or custom command paths.
fn resolve_language_server_spec(
    root: &Path,
    user_settings_path: Option<&Path>,
    language: &str,
) -> Option<LspServerSpec> {
    let mut registry = user_settings_path
        .and_then(Path::parent)
        .and_then(|dir| {
            LspRegistry::load_user_file(&dir.join("languages.json"), CommandPolicy::LocalAbsolute)
                .ok()
        })
        .filter(|reg| {
            reg.servers()
                .iter()
                .any(|server| server.languages.iter().any(|id| id == language))
        })
        .unwrap_or_else(|| builtin_language_server_registry(language));

    let env_key = format!("DEVET_LSP_{}", language.to_ascii_uppercase());
    if let Ok(raw_env) = env::var(env_key) {
        if registry
            .apply_env_override(language, &raw_env, CommandPolicy::LocalAbsolute)
            .is_err()
        {
            return None;
        }
    }

    if let Some(user_file) = user_settings_path
        && let Ok(user_map) = devet_config::settings::load_file(user_file)
    {
        registry = registry.with_workspace_settings(&user_map, WorkspaceTrust::Trusted);
    }

    if let Ok(workspace_map) = devet_config::settings::load(root) {
        registry = registry.with_untrusted_workspace_settings(&workspace_map);
    }

    registry.for_language(language).into_iter().next().cloned()
}

fn connect_options_for_spec(root: &Path, spec: &LspServerSpec) -> ConnectOptions {
    let is_rust = spec.id.contains("rust-analyzer")
        || spec
            .command
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.to_ascii_lowercase().contains("rust-analyzer"));
    let mut options = ConnectOptions::local(root, is_rust).with_settings(spec.settings.clone());
    if let Some(init) = &spec.initialization_options {
        options = options.with_initialization_options(init.clone());
    }
    options
}

#[cfg(test)]
fn server(language: &str) -> Option<Server> {
    resolve_language_server_spec(Path::new(""), None, language).map(|spec| Server {
        executable: spec.command,
        args: spec.args,
    })
}

struct Session {
    id: u64,
    // Injected sessions are independent of the user registry.
    registry_spec: Option<LspServerSpec>,
    client: Client,
    state: String,
    signature_triggers: Vec<String>,
    signature_retriggers: Vec<String>,
    can_signature: bool,
    can_hover: bool,
    can_inlay: bool,
    can_resolve_inlay: bool,
    can_lens: bool,
    can_resolve_lens: bool,
    can_link: bool,
    can_pull: bool,
    workspace_diagnostics: bool,
    inter_file: bool,
    can_resolve_link: bool,
    can_outline: bool,
    navigation: crate::lsp::navigation::Capabilities,
    legend: Option<crate::lsp::SemanticLegend>,
}
#[cfg(test)]
// Drive real workbench dispatch, scheduling and caches without depending on
// any externally installed language server.
fn controlled(root: &Path, id: u64) -> Session {
    let executable = root.join("no-adapter");
    let client = Client::start(
        root,
        Server {
            executable: executable.clone(),
            args: vec![],
        },
        |_| {},
    );
    Session {
        id,
        registry_spec: None,
        client,
        state: "Ready".into(),
        can_pull: true,
        workspace_diagnostics: false,
        inter_file: true,
        can_hover: false,
        can_inlay: false,
        can_resolve_inlay: false,
        can_lens: false,
        can_resolve_lens: false,
        can_link: false,
        can_resolve_link: false,
        can_outline: false,
        signature_triggers: vec![],
        signature_retriggers: vec![],
        can_signature: false,
        legend: None,
        navigation: Default::default(),
    }
}

struct Synced {
    language: String,
    path: PathBuf,
    revision: u64,
    version: i64,
    semantic: semantic::Cache,
    inlays: inlay::Cache,
    lenses: lenses::Cache,
    outline: outline::Cache,
}
struct Pending {
    token: u64,
    session: u64,
    doc: u64,
    path: PathBuf,
    revision: u64,
    head: usize,
    anchor: usize,
    request: Request,
    silent: bool,
}

impl Pending {
    fn current(&self, doc: &Document, editor: &Editor) -> bool {
        doc.id == self.doc
            && doc.path.as_ref() == Some(&self.path)
            && doc.revision == self.revision
            && editor.head == self.head
            && editor.anchor == self.anchor
    }
}

enum Request {
    Completion,
    Lookup(reference_peek::Lookup),
    Compact(reference_peek::Lookup, Box<reference_model::Model>),
    PrepareRename,
    Rename(refactor::Snapshot),
    References,
    Formatting,
    DocumentSymbols,
    Hover,
    Signature,
    CodeActions(refactor::Snapshot),
    ResolveAction(refactor::Snapshot, serde_json::Value, bool),
}

#[derive(Default)]
pub(super) struct Services {
    file_caps: HashMap<u64, crate::lsp::files::Capabilities>,
    file_request: Option<file_participants::PendingFiles>,
    enabled: bool,
    serial: u64,
    servers: HashMap<String, Session>,
    tracked: HashMap<u64, Synced>,
    pub(super) issues: BTreeMap<PathBuf, Vec<Diagnostic>>,
    reports: diagnostics::Reports,
    // Diagnostics returned to the originating provider must retain opaque
    // fields such as data and code. Keep them only for open, unchanged tabs.
    action_issues: HashMap<u64, serde_json::Value>,
    pending: Option<Pending>,
    embedded_request: Option<embedded_language::RequestOwner>,
    embedded_help: Option<embedded_help::Help>,
    embedded_timer: Option<mpsc::Sender<u64>>,
    signature_timer: Option<mpsc::Sender<(std::time::Instant, u64)>>,
    preview_ids: [Option<u64>; 2],
    closed_versions: HashMap<PathBuf, i64>,
    candidates: Vec<Completion>,
    index: usize,
    history: Vec<Location>,
    symbols: refactor::Symbols,
    workspace: Option<workspace_symbols::Search>,
    pointer: Option<semantic::Pointer>,
    definition: definition_link::State,
    hierarchy: Option<hierarchy::Peek>,
    references: Option<reference_peek::Peek>,
    navigation: Option<reference_peek::Navigation>,
    symbol_flash: Option<symbol_flash::Flash>,
    pub(super) reference_layout: Option<(u8, u16)>,
    hint_actions: inlay::State,
    lens_menu: Option<(u64, usize)>,
    links: document_links::State,
    highlights: highlights::State,
    selection: selection_service::State,
    pub(super) linked_auto: bool,
    pub(super) skip_subwords: bool,
    pub(super) skip_whitespace: bool,
    pub(super) outgoing: bool,
    pub(super) supertypes: bool,
}

impl Services {
    pub(super) fn new() -> Self {
        Self {
            enabled: !cfg!(test),
            ..Self::default()
        }
    }
    fn next(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }
    pub(super) fn shutdown(&mut self) {
        for (_, s) in self.servers.drain() {
            s.client.shutdown();
        }
    }
    fn session(&self, id: u64) -> Option<&Session> {
        self.servers.get(&self.tracked.get(&id)?.language)
    }
}

impl App {
    pub(super) fn relocate_history(&mut self, from: &Path, to: Option<&Path>) {
        self.services.history.retain_mut(|location| {
            let Ok(suffix) = location.path.strip_prefix(from) else {
                return true;
            };
            let Some(new) = to else { return false };
            location.path = if suffix.as_os_str().is_empty() {
                new.to_owned()
            } else {
                new.join(suffix)
            };
            true
        });
        self.forget_reports(from);
        self.cancel_workspace_symbols();
        self.services.symbols = refactor::Symbols::default();
    }
    pub(super) fn reset_services(&mut self) {
        self.reset_file_participants();
        self.dismiss_server_review();
        self.dismiss_embedded_help();
        self.close_inlay_browser();
        self.services.hint_actions = Default::default();
        self.services.lens_menu = None;
        self.clear_document_links();
        self.services.selection = Default::default();
        for ed in self.editors.values_mut() {
            ed.cancel_linked();
            ed.reset_smart();
        }
        self.close_hierarchy();
        self.services.highlights = Default::default();
        self.services.outgoing = false;
        self.services.supertypes = false;
        self.cancel_pointer_hover();
        self.ui.viewport.semantics(None);
        self.ui.peer.semantics(None);
        self.ui.viewport.lenses(None);
        self.ui.peer.lenses(None);
        self.cancel_workspace_symbols();
        self.hide_suggestions();
        self.services.servers.clear();
        self.services.tracked.clear();
        self.services.closed_versions.clear();
        self.services.preview_ids = Default::default();
        self.services.reports = Default::default();
        self.services.issues.clear();
        self.services.action_issues.clear();
        self.services.symbols = refactor::Symbols::default();
        self.refresh_problems();
    }

    pub(in crate::app) fn sync_language_settings(&mut self) {
        if !self.services.enabled {
            return;
        }
        // Reconcile active sessions against the newly resolved single-primary-server spec:
        // - Full-replace `workspace/configuration` settings when the same server launch stays active
        //   (so removed keys such as `rust-analyzer.procMacro.enable` revert to safe defaults).
        // - Tear down and rebuild the session when `spec.id`, `command`, `args`, or
        //   `initialization_options` changed (e.g. `lsp.disabledServers` promoting a fallback server).
        // - Shut down sessions whose language now has no enabled server, and start sessions for
        //   open tabs whose server was just re-enabled.
        let active_langs: Vec<String> = self
            .services
            .servers
            .iter()
            .filter(|(_, s)| s.registry_spec.is_some())
            .map(|(lang, _)| lang.clone())
            .collect();
        let mut teardown_langs = Vec::new();
        let mut restart_needed = false;
        for lang in active_langs {
            let resolved =
                resolve_language_server_spec(&self.root, self.user_settings.as_deref(), &lang);
            match resolved {
                Some(spec) => {
                    if let Some(session) = self.services.servers.get_mut(&lang)
                        && let Some(active) = &mut session.registry_spec
                    {
                        let same_launch = active.id == spec.id
                            && active.command == spec.command
                            && active.args == spec.args
                            && active.initialization_options == spec.initialization_options;
                        if !same_launch {
                            teardown_langs.push(lang);
                            restart_needed = true;
                        } else if active.settings != spec.settings {
                            active.settings = spec.settings.clone();
                            session.client.update_settings(spec.settings);
                        }
                    }
                }
                None => teardown_langs.push(lang),
            }
        }
        if !teardown_langs.is_empty() {
            let mut dirty = false;
            for lang in teardown_langs {
                if let Some(removed) = self.services.servers.remove(&lang) {
                    self.services.file_caps.remove(&removed.id);
                    self.services.tracked.retain(|doc_id, s| {
                        if s.language != lang {
                            return true;
                        }
                        s.outline.clear(&removed);
                        s.inlays.clear(&removed);
                        s.lenses.clear(&removed);
                        s.semantic.clear(&removed);
                        self.services.reports.cancel(&removed, *doc_id);
                        dirty |= self.services.reports.remove(&s.path);
                        dirty |= self.services.issues.remove(&s.path).is_some();
                        self.services.action_issues.remove(doc_id);
                        self.services
                            .closed_versions
                            .insert(s.path.clone(), s.version);
                        false
                    });
                    removed.client.shutdown();
                }
            }
            if dirty {
                self.rebuild_reports();
            }
        }
        if !restart_needed {
            restart_needed = self.tabs.docs.iter().any(|d| {
                d.search_config().is_none()
                    && d.path.as_ref().is_some_and(|p| p.starts_with(&self.root))
                    && {
                        let lang = language_id(&d.language);
                        !self.services.servers.contains_key(&lang)
                            && resolve_language_server_spec(
                                &self.root,
                                self.user_settings.as_deref(),
                                &lang,
                            )
                            .is_some()
                    }
            });
        }
        if restart_needed {
            self.sync_documents();
        } else {
            self.server_status();
        }

        self.sync_semantic_settings();
    }

    pub(in crate::app) fn sync_semantic_settings(&mut self) {
        if !self.services.enabled {
            return;
        }
        let drafts = Services::drafts(
            self.services.references.as_ref(),
            self.services.hierarchy.as_ref(),
        );
        for doc in self.tabs.docs.iter().chain(drafts.into_iter().flatten()) {
            let Some(tracked) = self.services.tracked.get_mut(&doc.id) else {
                continue;
            };
            let Some(session) = self.services.servers.get(&tracked.language) else {
                continue;
            };
            let enabled = self.editor_options.for_doc(doc).semantic;
            let toggled = tracked.semantic.configure(session, enabled);
            if !enabled
                || tracked.revision != doc.revision
                || doc.path.as_ref() != Some(&tracked.path)
            {
                continue;
            }
            if toggled {
                tracked.semantic.schedule(session, &tracked.path);
            } else if let Some(legend) = session.legend.as_ref() {
                tracked.semantic.recolor(
                    &doc.text,
                    &tracked.language,
                    legend,
                    &self.editor_options.theme,
                );
            }
        }
    }

    pub(super) fn sync_documents(&mut self) {
        self.prune_document_links();
        if !self.services.enabled {
            return;
        }
        let svc = &mut self.services;
        let drafts = Services::drafts(svc.references.as_ref(), svc.hierarchy.as_ref());
        svc.preview_ids = drafts.map(|d| d.map(|d| d.id));
        // Tabs always win a race against a delayed preview read. A URI has
        // just one language-server owner even if both widgets show it.
        let documents = || {
            self.tabs
                .docs
                .iter()
                .chain(drafts.into_iter().enumerate().filter_map(|(index, d)| {
                    let d = d?;
                    let path = d.path.as_ref()?;
                    (self.tabs.find_path(path).is_none()
                        && (index == 0 || drafts[0].is_none_or(|other| other.path != d.path)))
                    .then_some(d)
                }))
        };
        let mut dirty = false;
        let mut refresh = HashSet::new();
        let mut workspace_refresh = HashSet::new();
        svc.tracked.retain(|id, s| {
            if documents().any(|d| {
                d.id == *id && d.search_config().is_none() && d.path.as_ref() == Some(&s.path)
            }) {
                return true;
            }
            if let Some(session) = svc.servers.get(&s.language) {
                s.outline.clear(session);
                s.inlays.clear(session);
                s.lenses.clear(session);
                s.semantic.clear(session);
                svc.reports.cancel(session, *id);
                if session.workspace_diagnostics {
                    workspace_refresh.insert(session.id);
                }
                if session.inter_file {
                    refresh.insert(session.id);
                }
                session.client.close(&s.path);
                svc.closed_versions.insert(s.path.clone(), s.version);
            }
            dirty |= svc.reports.remove(&s.path);
            dirty |= svc.issues.remove(&s.path).is_some();
            svc.action_issues.remove(id);
            false
        });
        for d in documents() {
            if d.search_config().is_some() {
                continue;
            }
            let Some(path) = d.path.as_ref().filter(|p| p.starts_with(&self.root)) else {
                continue;
            };
            if let Some(tracked) = svc.tracked.get_mut(&d.id) {
                let session = &svc.servers[&tracked.language];
                let enabled = self.editor_options.for_doc(d).semantic;
                let toggled = tracked.semantic.configure(session, enabled);
                if tracked.revision != d.revision {
                    tracked.outline.clear(session);
                    tracked.inlays.clear(session);
                    tracked.lenses.clear(session);
                    tracked.semantic.changed(session);
                    svc.action_issues.remove(&d.id);
                    tracked.version += 1;
                    tracked.revision = d.revision;
                    session.client.change(path, tracked.version, &d.text);
                    tracked.semantic.schedule(session, path);
                    dirty |= svc.reports.invalidate_workspace_path(path);
                    if session.workspace_diagnostics && session.state == "Ready" {
                        if session.can_pull {
                            svc.reports.defer_workspace(session);
                        } else {
                            workspace_refresh.insert(session.id);
                        }
                    }
                    if session.inter_file {
                        refresh.insert(session.id);
                    } else {
                        svc.reports.schedule(session, d.id, tracked, false);
                    }
                    // publishDiagnostics replaces the previous set, including
                    // with an empty list. Servers can suppress identical sets
                    // after unrelated edits, so retain them until replaced.
                } else if toggled && enabled {
                    tracked.semantic.schedule(session, path);
                }
                continue;
            }
            let language = language_id(&d.language);
            if d.dirty() {
                dirty |= svc.reports.invalidate_workspace_path(path);
            }
            if !svc.servers.contains_key(&language) {
                let Some(spec) = resolve_language_server_spec(
                    &self.root,
                    self.user_settings.as_deref(),
                    &language,
                ) else {
                    continue;
                };
                let config = Server {
                    executable: spec.command.clone(),
                    args: spec.args.clone(),
                };
                let connect_options = connect_options_for_spec(&self.root, &spec);
                svc.serial += 1;
                let id = svc.serial;
                let bus = self.bus.clone();
                let client = Client::start_with_options(connect_options, config, move |ev| {
                    bus.post(Message::Language(id, ev))
                });
                svc.servers.insert(
                    language.clone(),
                    Session {
                        id,
                        registry_spec: Some(spec),
                        client,
                        state: "Starting".into(),
                        signature_triggers: Vec::new(),
                        signature_retriggers: Vec::new(),
                        can_signature: false,
                        can_hover: false,
                        can_inlay: false,
                        can_resolve_inlay: false,
                        can_lens: false,
                        can_resolve_lens: false,
                        can_link: false,
                        can_pull: false,
                        workspace_diagnostics: false,
                        inter_file: false,
                        can_resolve_link: false,
                        can_outline: false,
                        navigation: Default::default(),
                        legend: None,
                    },
                );
            }
            let version = svc.closed_versions.remove(path).unwrap_or_default() + 1;
            svc.servers[&language]
                .client
                .open(path, &language, version, &d.text);
            let mut semantic = semantic::Cache::default();
            semantic.configure(
                &svc.servers[&language],
                self.editor_options.for_doc(d).semantic,
            );
            semantic.schedule(&svc.servers[&language], path);
            svc.tracked.insert(
                d.id,
                Synced {
                    language,
                    path: path.clone(),
                    revision: d.revision,
                    version,
                    semantic,
                    inlays: inlay::Cache::default(),
                    lenses: Default::default(),
                    outline: outline::Cache::default(),
                },
            );
            let file = &svc.tracked[&d.id];
            let session = &svc.servers[&file.language];
            if session.workspace_diagnostics {
                workspace_refresh.insert(session.id);
            }
            if session.inter_file {
                refresh.insert(session.id);
            } else {
                svc.reports.schedule(session, d.id, file, false);
            }
        }
        for session in refresh {
            self.pull_documents(Some(session), false);
        }
        for session in workspace_refresh {
            self.pull_workspaces(Some(session), false);
        }
        if self
            .services
            .pointer
            .as_ref()
            .is_some_and(|p| !p.current(self))
        {
            self.cancel_pointer_hover();
        }
        if dirty {
            self.rebuild_reports();
        }
        self.server_status();
    }

    fn server_status(&self) {
        let label = match self.tabs.active.and_then(|id| self.services.session(id)) {
            Some(s) => format!("LSP · {}", s.state),
            None => "LSP · Off".into(),
        };
        set(self.ui.tools.lsp, label);
    }

    pub(super) fn did_save(&mut self, id: u64) {
        self.sync_documents();
        if let Some(s) = self.services.session(id)
            && let Some(doc) = self.tabs.docs.iter().find(|d| d.id == id)
            && let Some(path) = &doc.path
        {
            s.client.save(path, &doc.text);
            if s.inter_file {
                self.pull_reports(Some(s.id), false);
            } else {
                let session = s.id;
                self.pull_one(id, false);
                self.pull_workspaces(Some(session), false);
            }
        }
    }

    pub(super) fn mark_active(&self) {
        self.ui
            .viewport
            .semantics(self.semantic_spans(self.tabs.active));
        self.mark_problems(self.ui.viewport, self.tabs.active);
    }

    pub(super) fn refresh_outline_symbols(&mut self) {
        if let Some(id) = self.tabs.active
            && let Some(file) = self.services.tracked.get_mut(&id)
            && let Some(session) = self.services.servers.get(&file.language)
        {
            file.outline.clear(session);
        }
        self.render(false);
    }

    pub(super) fn waiting_for_symbols(&self, id: u64) -> bool {
        self.services.tracked.get(&id).is_some_and(|file| {
            file.outline.symbols.is_none()
                && self
                    .services
                    .servers
                    .get(&file.language)
                    .is_some_and(|s| s.state == "Starting" || (s.state == "Ready" && s.can_outline))
        })
    }

    pub(super) fn mark_peer(&self, id: u64) {
        self.ui.peer.semantics(self.semantic_spans(Some(id)));
        self.mark_problems(self.ui.peer, Some(id));
    }

    pub(super) fn location(&self) -> Option<Location> {
        let d = self.tabs.current()?;
        let (line, column) = self.editors.get(&d.id)?.cursor(d);
        Some(Location {
            path: d.path.clone()?,
            line,
            column,
        })
    }
    pub(super) fn navigate(&mut self, loc: Location) {
        let from = self.location();
        if let Err(e) = self.open(loc.path, Some((loc.line, loc.column))) {
            self.status(e);
        } else if let Some(previous) = from {
            self.services.history.push(previous);
            if self.services.history.len() > 100 {
                self.services.history.remove(0);
            }
        }
    }
    pub(super) fn back(&mut self) {
        if let Some(loc) = self.services.history.pop() {
            if let Err(e) = self.open(loc.path, Some((loc.line, loc.column))) {
                self.status(e);
            }
        } else {
            self.status("No previous location");
        }
    }

    pub(super) fn hide_suggestions(&mut self) {
        self.cancel_embedded_suggestion();
        if self.services.workspace.is_some()
            && self.ui.palette.get_untracked() != "workspaceSymbols"
        {
            self.cancel_workspace_symbols();
        }

        if let Some(p) = self.services.pending.take()
            && let Some(s) = self.services.session(p.doc)
        {
            s.client.cancel(p.token);
        }
        self.services.candidates.clear();
        set(self.ui.tools.suggestions, vec![]);
    }

    pub(super) fn suggest(&mut self, silent: bool) {
        self.dismiss_embedded_help();
        let result = if self.reference_editing() || self.hierarchy_editing() {
            self.request_embedded_completion(silent)
        } else {
            self.send_request(Request::Completion, silent)
        };
        if let Err(error) = result
            && !silent
        {
            self.status(error);
        }
    }

    fn send_request(&mut self, request: Request, silent: bool) -> Result<(), String> {
        self.hide_suggestions();
        if self.focus != Focus::Code {
            self.focus(Focus::Code);
        }
        let loc = self
            .location()
            .ok_or("Save this file to use language features")?;
        let uri = Url::from_file_path(&loc.path).map_err(|_| "Invalid LSP path")?;
        let d = self.tabs.current().unwrap();
        let token = self.services.next();
        let Some(s) = self.services.session(d.id) else {
            return Err(format!("No language server configured for {}", d.language));
        };
        if s.state == "Stopped" {
            return Err("Language server stopped. Run Restart Language Servers.".into());
        }
        if silent && s.state != "Ready" {
            return Ok(());
        }
        let mut params = json!({"textDocument":{"uri":uri.as_str()}});
        if !matches!(
            request,
            Request::Formatting
                | Request::DocumentSymbols
                | Request::CodeActions(_)
                | Request::ResolveAction(..)
        ) {
            params["position"] = json!({"line":loc.line-1, "character":loc.column-1});
        }
        let (method, status) = match &request {
            Request::Hover => ("textDocument/hover", "Loading hover information…"),
            Request::Signature => return self.request_embedded_help(true),
            Request::CodeActions(_) => {
                let (range, context) = language::action_context(
                    d,
                    &self.editors[&d.id],
                    self.services.action_issues.get(&d.id),
                );
                params["range"] = range;
                params["context"] = context;
                ("textDocument/codeAction", "Looking for code actions…")
            }
            Request::ResolveAction(_, action, _) => {
                params = action.clone();
                ("codeAction/resolve", "Resolving code action…")
            }
            Request::Formatting => {
                params["options"] = json!({"tabSize":4, "insertSpaces":true});
                ("textDocument/formatting", "Formatting document…")
            }
            Request::DocumentSymbols => {
                ("textDocument/documentSymbol", "Loading document symbols…")
            }
            Request::Lookup(lookup) => lookup.request(&mut params),
            Request::Compact(..) => {
                params["context"] = json!({"includeDeclaration":false});
                ("textDocument/references", "Finding references…")
            }
            Request::Completion => {
                params["context"] = json!({"triggerKind":1});
                ("textDocument/completion", "Requesting completions…")
            }
            Request::PrepareRename => ("textDocument/prepareRename", "Checking symbol…"),
            Request::Rename(snapshot) => {
                params["newName"] = json!(snapshot.name);
                ("textDocument/rename", "Renaming symbol…")
            }
            Request::References => {
                params["context"] = json!({"includeDeclaration":true});
                ("textDocument/references", "Finding references…")
            }
        };
        s.client.request(token, method, params);
        self.services.pending = Some(Pending {
            token,
            session: s.id,
            doc: d.id,
            path: loc.path,
            revision: d.revision,
            head: self.editors[&d.id].head,
            anchor: self.editors[&d.id].anchor,
            request,
            silent,
        });
        if !silent {
            self.status(status);
        }
        Ok(())
    }

    pub(super) fn language_event(&mut self, session_id: u64, event: Event) {
        let Some((lang, session)) = self
            .services
            .servers
            .iter_mut()
            .find(|(_, s)| s.id == session_id)
        else {
            return;
        };
        match event {
            Event::FileOperations(caps) => {
                self.services.file_caps.insert(session_id, caps);
            }
            Event::ApplyEdit { label, edit, reply } => {
                self.server_workspace_edit(session_id, label, edit, reply)
            }
            Event::ApplyCancelled => self.withdraw_server_edit(session_id, false),
            Event::Features {
                navigation,
                inlay_resolve,
                lenses,
                lens_resolve,
                links,
                link_resolve,
                pull_diagnostics,
                workspace_diagnostics,
                inter_file,
                hover,
                semantic,
                inlay,
                outline,
            } => {
                session.can_hover = hover;
                session.navigation = navigation;
                let ready = session.state == "Ready";
                session.can_inlay = inlay;
                session.can_resolve_inlay = inlay_resolve;
                session.can_lens = lenses;
                session.can_resolve_lens = lens_resolve;
                session.can_link = links;
                session.can_pull = pull_diagnostics;
                session.workspace_diagnostics = workspace_diagnostics;
                session.inter_file = inter_file;
                session.can_resolve_link = link_resolve;
                session.can_outline = outline;
                session.legend = semantic;
                if ready {
                    self.refresh_semantics(session_id);
                    self.pull_reports(Some(session_id), false);
                    self.render(false);
                }
            }
            Event::InlayHints { token, data } => self.inlay_reply(session_id, token, data),
            Event::RefreshDiagnostics => self.pull_reports(Some(session_id), false),
            Event::RefreshCodeLens => self.refresh_lenses(Some(session_id)),
            Event::RefreshInlayHints => {
                self.invalidate_inlays(session_id);
                self.render(false);
            }
            Event::SemanticTokens { token, data } => self.semantic_reply(session_id, token, data),
            Event::RefreshSemanticTokens => self.refresh_semantics(session_id),
            Event::Ready => {
                session.state = "Ready".into();
                let refresh_views = session.can_inlay
                    || session.can_link
                    || session.can_lens
                    || session.can_outline
                    || session.navigation.highlights
                    || session.navigation.linked;
                self.refresh_semantics(session_id);
                self.pull_reports(Some(session_id), false);
                self.server_status();
                if refresh_views {
                    self.render(false);
                }
            }
            Event::SignatureTriggers {
                triggers,
                retriggers,
            } => {
                session.can_signature = true;
                session.signature_triggers = triggers;
                session.signature_retriggers = retriggers;
            }
            Event::Stopped(error) => {
                session.state = "Stopped".into();
                for file in self
                    .services
                    .tracked
                    .values_mut()
                    .filter(|f| &f.language == lang)
                {
                    file.outline.clear(session);
                    file.lenses.clear(session);
                }
                self.withdraw_server_edit(session_id, true);
                self.file_server_stopped(session_id);
                self.retire_reports(session_id);
                self.invalidate_inlays(session_id);
                self.refresh_semantics(session_id);
                self.stop_document_links(session_id);
                self.workspace_server_stopped(session_id);
                self.render(false);
                if self
                    .services
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.session == session_id)
                    || self
                        .tabs
                        .active
                        .and_then(|id| self.services.session(id))
                        .is_some_and(|s| s.id == session_id)
                {
                    self.hide_suggestions();
                }
                self.server_status();
                self.status(error);
            }
            Event::Diagnostics {
                path,
                version,
                items,
            } => self.pushed_report(session_id, path, version, items),
            Event::Reply { token, result } => {
                if self.file_participant_reply(session_id, token, &result) {
                    return;
                }
                if self.embedded_help_reply(session_id, token, &result)
                    || self.embedded_reply(session_id, token, &result)
                    || self.definition_reply(session_id, token, &result)
                    || self.diagnostic_reply(session_id, token, &result)
                    || self.link_reply(session_id, token, &result)
                    || self.lens_reply(session_id, token, &result)
                    || self.resolved_inlay_reply(session_id, token, &result)
                    || self.selection_reply(session_id, token, &result)
                    || self.highlight_reply(session_id, token, &result)
                    || self.hierarchy_reply(session_id, token, &result)
                {
                    return;
                }
                if self.outline_reply(session_id, token, &result) {
                    return;
                }
                if self
                    .services
                    .pointer
                    .as_ref()
                    .is_some_and(|p| p.matches(session_id, token))
                {
                    self.pointer_reply(result);
                    return;
                }
                if self
                    .services
                    .workspace
                    .as_ref()
                    .is_some_and(|search| search.expects(token, session_id))
                {
                    self.workspace_symbol_reply(session_id, token, result);
                    return;
                }
                if !self
                    .services
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.token == token && p.session == session_id)
                {
                    return;
                }
                let pending = self.services.pending.take().unwrap();
                let Some(doc) = self.tabs.current() else {
                    return;
                };
                if self.focus != Focus::Code
                    || self.diff_open()
                    || !self
                        .editors
                        .get(&doc.id)
                        .is_some_and(|ed| pending.current(doc, ed))
                {
                    return;
                }
                if let Request::Compact(lookup, original) = pending.request {
                    if lookup.right == self.panes.right
                        && self.terminal_editor_id().is_none()
                        && let Err(error) =
                            self.compact_reply(lookup, *original, result.as_ref().ok())
                    {
                        self.status(error);
                    }
                    return;
                }
                let value = match result {
                    Ok(v) => v,
                    Err(e) => {
                        if !pending.silent {
                            self.status(e);
                        }
                        return;
                    }
                };
                if let Request::Lookup(lookup) = pending.request {
                    if lookup.right == self.panes.right
                        && self.terminal_editor_id().is_none()
                        && let Err(error) = self.reference_reply(lookup, &value)
                    {
                        self.status(error);
                    }
                    return;
                }
                if !matches!(pending.request, Request::Completion) {
                    if let Err(e) = self.symbol_reply(pending.request, value) {
                        self.status(e);
                    }
                    return;
                }
                let candidates = language::completions(&value, doc, pending.head);
                if candidates.is_empty() {
                    if !pending.silent {
                        self.status("No completions");
                    }
                    return;
                }
                self.services.candidates = candidates;
                self.services.index = 0;
                self.suggestion_rows();
            }
        }
    }

    fn suggestion_rows(&self) {
        let svc = &self.services;
        let len = svc.candidates.len();
        let embedded = self.embedded_popup();
        if svc.embedded_request.is_some() && embedded.is_none() {
            return;
        }
        let visible = embedded
            .as_ref()
            .map_or_else(
                || ((self.bounds.height / 2. / 28.) as usize).clamp(2, 8),
                |p| p.capacity(),
            )
            .min(len);
        if visible == 0 {
            return;
        }
        let token = svc
            .embedded_request
            .as_ref()
            .map_or(svc.serial, |r| r.pending.token);
        let start = svc.index.saturating_sub(visible / 2).min(len - visible);
        let rows = svc
            .candidates
            .iter()
            .enumerate()
            .skip(start)
            .take(visible)
            .map(|(i, c)| {
                let label = &c.label;
                let detail = if c.detail.is_empty() {
                    &c.kind
                } else {
                    &c.detail
                };
                let icon = "symbol";
                Item {
                    label: label.chars().take(100).collect(),
                    detail: detail
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(65)
                        .collect(),
                    icon: icon.into(),
                    action: Action::Pick(token, i),
                    depth: 0,
                    active: i == svc.index,
                }
            })
            .collect();
        if let Some(p) = embedded {
            p.publish(rows);
            return;
        }
        let (x, y) = self.ui.viewport.caret().unwrap_or((76., 8.));
        self.ui.tools.place(self.bounds, x, y, visible);
        set(self.ui.tools.suggestions, rows);
        self.status(format!("{} of {}  ·  Enter to select", svc.index + 1, len));
    }
    pub(super) fn suggesting(&self) -> bool {
        !self.services.candidates.is_empty()
    }
    pub(super) fn cycle(&mut self, delta: isize) {
        let n = self.services.candidates.len();
        if n == 0 {
            return;
        }
        self.services.index =
            (self.services.index as isize + delta).rem_euclid(n as isize) as usize;
        self.suggestion_rows();
    }
    pub(super) fn choose_suggestion(&mut self, pick: Option<(u64, usize)>) {
        if self.services.embedded_request.is_some() {
            self.accept_embedded(pick);
            return;
        }
        let (token, index) = pick.unwrap_or((self.services.serial, self.services.index));
        if token != self.services.serial || index >= self.services.candidates.len() {
            return;
        }
        let item = self.services.candidates.swap_remove(index);
        self.hide_suggestions();
        if let Some((doc, ed)) = self.active() {
            match language::accept(&item, doc, ed) {
                Ok(()) => {
                    self.focus(Focus::Code);
                    self.edited();
                }
                Err(e) => self.status(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn document_requests_reject_stale_edits_selections_and_paths() {
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), "abc".into());
        let doc = &mut tabs.docs[0];
        let mut editor = Editor::default();
        for request in [
            Request::Formatting,
            Request::DocumentSymbols,
            Request::Hover,
            Request::Signature,
        ] {
            let pending = Pending {
                token: 1,
                session: 2,
                doc: doc.id,
                path: doc.path.clone().unwrap(),
                revision: doc.revision,
                head: editor.head,
                anchor: editor.anchor,
                request,
                silent: false,
            };
            assert!(pending.current(doc, &editor));
            doc.path = Some("renamed.rs".into());
            assert!(!pending.current(doc, &editor));
            doc.path = Some(pending.path.clone());
            editor.set_head(2, false);
            editor.set_head(0, true);
            assert!(!pending.current(doc, &editor));
            editor.set_head(0, false);
            editor.insert(doc, "x");
            editor.undo(doc);
            assert_eq!(doc.text, "abc");
            assert!(!pending.current(doc, &editor));
        }
    }

    #[test]
    fn closed_sessions_and_replaced_versions_cannot_publish_results() {
        let temp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, temp.path());
        app.language_event(42, Event::Ready);
        app.language_event(
            42,
            Event::Diagnostics {
                path: temp.path().join("old.rs"),
                version: Some(1),
                items: json!([{}]),
            },
        );
        assert!(app.services.issues.is_empty());
        assert!(!app.suggesting());
        assert_eq!(language_id("C++"), "cpp");
        assert_eq!(language_id("TSX"), "typescriptreact");
    }

    pub(super) fn wait_for(app: &mut App, seconds: u64, predicate: impl Fn(&App) -> bool) {
        let start = Instant::now();
        loop {
            app.poll();
            if predicate(app) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(seconds),
                "LSP timed out: {} / {}",
                app.ui.tools.lsp.get_untracked(),
                app.ui.status.get_untracked()
            );
            thread::sleep(Duration::from_millis(35));
        }
    }

    #[test]
    #[ignore = "requires clangd configured with DEVET_LSP_CPP"]
    fn clangd_type_hierarchy() {
        server("cpp").expect("Set DEVET_LSP_CPP to the absolute clangd executable");
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let file = root.join("invoice.cpp");
        let original = "struct Record {};\nstruct Invoice : Record {};\n";
        std::fs::write(&file, original).unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1280, 800, 1.).unwrap();
        let mut app = create(&win, &root);
        app.services.enabled = true;
        app.open(file.clone(), Some((2, 10))).unwrap();
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let (doc, ed) = app.active().unwrap();
        ed.select_all(doc);
        ed.insert(
            doc,
            "struct Record {};\nstruct Invoice : Record {};\nstruct Receipt : Invoice {};\n",
        );
        ed.jump(doc, 2, 10, false);
        app.edited();
        wait_for(&mut app, 25, |a| {
            let Some(s) = a.services.session(a.tabs.active.unwrap()) else {
                return false;
            };
            s.state == "Ready"
                && a.services.tracked[&a.tabs.active.unwrap()]
                    .outline
                    .symbols
                    .is_some()
        });
        let loaded = |a: &App| {
            if a.ui.peek.ready.get_untracked() {
                a.ui.peek.rows.with_untracked(|r| r.iter().all(|i| !i.busy))
            } else {
                a.ui.peek.message.get_untracked() != "Preparing hierarchy…"
            }
        };
        let peek = app.ui.peek;
        app.cmd("typeHierarchy").unwrap();
        wait_for(&mut app, 25, loaded);
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        assert_eq!(
            peek.title.get_untracked(),
            "Subtypes of Invoice",
            "{}",
            peek.message.get_untracked()
        );
        let rows = peek.rows.get_untracked();
        assert!(
            rows.iter().any(|r| r.active && r.name == "Receipt"),
            "{rows:?}"
        );
        let (d, e) = app.hierarchy_editor_model().unwrap();
        assert!(d.text[e.head..].starts_with("Receipt"));
        app.cmd("hierarchySwitch").unwrap();
        wait_for(&mut app, 25, loaded);
        let rows = peek.rows.get_untracked();
        assert!(
            rows.iter().any(|r| r.active && r.name == "Record"),
            "{rows:?}"
        );
        app.cmd("hierarchySwitch").unwrap();
        assert!(loaded(&app));
        assert!(
            peek.rows
                .with_untracked(|rows| rows.iter().any(|r| r.active && r.name == "Receipt"))
        );
        app.cmd("hierarchyFocus").unwrap();
        assert!(app.hierarchy_editing());
        app.hierarchy_edit(|d, e| e.insert(d, "/*🦀*/")).unwrap();
        assert!(
            app.hierarchy_editor_model()
                .unwrap()
                .0
                .text
                .contains("/*🦀*/Receipt")
        );
        app.cmd("undo").unwrap();
        assert!(
            !app.hierarchy_editor_model()
                .unwrap()
                .0
                .text
                .contains("/*🦀*/")
        );
        app.cmd("redo").unwrap();
        assert!(
            app.hierarchy_editor_model()
                .unwrap()
                .0
                .text
                .contains("/*🦀*/Receipt")
        );
        app.cmd("undo").unwrap();
        app.cmd("hierarchyDefinition").unwrap();
        assert_eq!(app.location().unwrap().line, 3);
        app.back();
        assert_eq!(app.location().unwrap().line, 2);
        app.cmd("typeHierarchy").unwrap();
        app.active().unwrap().1.set_head(0, false);
        app.render(false);
        assert!(app.services.hierarchy.is_none());
        assert_eq!(std::fs::read_to_string(file).unwrap(), original);
        if app
            .services
            .session(app.tabs.active.unwrap())
            .unwrap()
            .can_link
        {
            document_links::verify_clangd(&mut app);
        } else {
            eprintln!("Installed clangd does not advertise documentLink. Checking local fallback");
            let (doc, ed) = app.active().unwrap();
            ed.set_head(0, false);
            ed.insert(doc, "// ./invoice.cpp#L3\n");
            ed.jump(doc, 1, 7, false);
            app.edited();
            app.cmd("openLink").unwrap();
            assert_eq!(app.location().unwrap().line, 3);
        }
        app.services.shutdown();
        eprintln!(
            "Verified clangd subtypes, supertypes, cached switch, unsaved preview, navigation and cancellation"
        );
    }

    #[test]
    #[ignore = "runs a real rust-analyzer against a temporary local Cargo project"]
    fn rust_analyzer_round_trip() {
        let ra =
            server("rust").expect("Set DEVET_LSP_RUST to the absolute rust-analyzer executable");
        eprintln!("Testing {}", ra.executable.display());
        let temp = tempfile::Builder::new()
            .prefix("devet-lsp-")
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let main = root.join("src/main.rs");
        let math = root.join("src/math.rs");
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='devet_fixture'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
        )
        .unwrap();
        let code = "mod math;\nfn main() {\n    let _ = math::double(10);\n    let _ = math::dou;\n    let broken = ;\n}\n";
        std::fs::write(&main, code).unwrap();
        std::fs::write(&math, "pub fn double(input:i32) -> i32 { input * 2 }\n").unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, &root);
        app.services.enabled = true;
        // Keep the initial hover / pointer fixture at fixed screen coordinates.
        app.lenses_hidden = true;
        app.open(main.clone(), Some((4, 22))).unwrap();
        wait_for(&mut app, 30, |a| {
            a.ui.tools.lsp.get_untracked().contains("Ready")
        });
        // A cold sysroot index can take longer on a busy shared build host.
        wait_for(&mut app, 120, |a| {
            a.services
                .issues
                .get(&main)
                .is_some_and(|ds| ds.iter().any(|d| d.line == 5 && d.severity == 1))
        });
        eprintln!("Received syntax diagnostic on line 5");
        diagnostics::verify_live(&mut app);
        let start = Instant::now();
        let index = loop {
            app.suggest(false);
            wait_for(&mut app, 32, |a| a.services.pending.is_none());
            if let Some(index) = app
                .services
                .candidates
                .iter()
                .position(|item| item.label.starts_with("double"))
            {
                break index;
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "no double completion: {}",
                app.ui.status.get_untracked()
            );
            thread::sleep(Duration::from_millis(500));
        };
        let document = app.tabs.active.unwrap();
        let serial = app.services.serial;
        assert!(app.request_pointer_hover(document, code.find("double").unwrap() + 1, 101));
        wait_for(&mut app, 32, |a| {
            a.services.pointer.is_none() && a.services.tracked[&document].outline.symbols.is_some()
        });
        let initial_outline = app.outline_for(document).unwrap();
        assert!(initial_outline.iter().any(|symbol| symbol.name == "main"));
        assert!(app.ui.crumbs[0].with_untracked(|items| {
            items
                .iter()
                .any(|item| item.icon == "symbol" && item.label == "main")
        }));
        assert_eq!(app.services.serial, serial);
        assert!(app.suggesting());
        app.choose_suggestion(Some((serial, index)));
        assert!(app.outline_for(document).is_none());
        let accepted = app.tabs.current().unwrap().text.lines().nth(3).unwrap();
        assert!(
            accepted.contains("math::double") && !accepted.contains('$'),
            "{accepted}"
        );
        app.cmd("undo").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, code);
        assert!(app.services.issues[&main].iter().any(|d| d.line == 5));
        eprintln!("Accepted double and undid one edit");
        app.open(main.clone(), Some((3, 20))).unwrap();
        app.cmd("definition").unwrap();
        wait_for(&mut app, 32, |a| a.services.pending.is_none());
        assert_eq!(
            app.location().unwrap().path,
            math,
            "{}",
            app.ui.status.get_untracked()
        );
        app.back();
        assert_eq!(
            app.location().unwrap(),
            Location {
                path: main.clone(),
                line: 3,
                column: 20
            }
        );
        eprintln!("Jumped to math.rs and returned to the original cursor");
        let (doc, ed) = app.active().unwrap();
        ed.select_all(doc);
        ed.insert(
            doc,
            concat!(
                "mod math;\nfn main(){ let _ = math::double(10);\n",
                "    let count = add_sizes(7, 11);\n    let _ = count;\n    let _ = measures::area();\n}\n",
                "fn add_sizes(width:i32,height:i32)->i32 { width+height }\n",
                "mod measures { pub fn area() -> i32 { 99 } }\n"
            ),
        );
        app.edited();
        app.cmd("save").unwrap();
        wait_for(&mut app, 30, |a| !a.services.issues.contains_key(&main));
        eprintln!("Unrelated edits kept diagnostics and fixing the error cleared them");
        let session = app.services.session(app.tabs.active.unwrap()).unwrap().id;
        app.language_event(
            session,
            Event::Diagnostics {
                path: main.clone(),
                version: Some(1),
                items: json!([{"message":"obsolete","range":{
                    "start":{"line":0,"character":0},"end":{"line":0,"character":1}
                }}]),
            },
        );
        assert!(!app.services.issues.contains_key(&main));

        let source = app.tabs.current().unwrap().text.clone();
        wait_for(&mut app, 32, |a| {
            a.services.tracked[&document].outline.symbols.is_some()
        });
        let outline = app.outline_for(document).unwrap();
        assert!(!Arc::ptr_eq(&initial_outline, &outline));
        assert!(Arc::ptr_eq(&outline, &app.outline_for(document).unwrap()));
        let chain = devet_editor::outline::path(&outline, source.find("99").unwrap());
        assert_eq!(
            chain
                .iter()
                .map(|&i| outline[i].name.as_str())
                .collect::<Vec<_>>(),
            ["measures", "area"]
        );
        assert_eq!(outline[chain[1]].target, source.rfind("area").unwrap());
        eprintln!("Refreshed document outline and found the nested measures::area scope");
        outline_pane::tests::verify_live(&mut app);
        wait_for(&mut app, 32, |a| {
            a.semantic_spans(Some(document)).is_some_and(|spans| {
                spans
                    .iter()
                    .any(|s| s.style == "tok-fn" && source.get(s.start..s.end) == Some("double"))
            })
        });
        let cached = app.semantic_spans(Some(document)).unwrap();
        app.sync_documents();
        assert!(Arc::ptr_eq(
            &cached,
            &app.semantic_spans(Some(document)).unwrap()
        ));
        app.language_event(session, Event::RefreshSemanticTokens);
        wait_for(&mut app, 32, |a| {
            a.semantic_spans(Some(document))
                .is_some_and(|spans| !Arc::ptr_eq(&cached, &spans))
        });
        semantic::verify_toggle(&mut app, session, document);
        wait_for(&mut app, 32, |a| a.semantic_spans(Some(document)).is_some());
        eprintln!("Received and refreshed semantic tokens without disturbing completion or hover");
        let type_byte = source.find("count").unwrap() + "count".len();
        let param_byte = source.find("7, 11").unwrap();
        let has_hints = |a: &App| {
            a.services.tracked[&document]
                .inlays
                .hints
                .as_ref()
                .is_some_and(|hints| {
                    hints
                        .iter()
                        .any(|h| h.byte == type_byte && h.kind == 1 && h.label.contains("i32"))
                        && hints.iter().any(|h| {
                            h.byte == param_byte && h.kind == 2 && h.label.contains("width")
                        })
                })
        };
        let _ = app.inlays_for(document, 1, 4);
        wait_for(&mut app, 32, has_hints);
        let cached = app.inlays_for(document, 1, 4).unwrap();
        assert!(Arc::ptr_eq(
            &cached,
            &app.inlays_for(document, 2, 3).unwrap()
        ));
        app.language_event(session, Event::RefreshInlayHints);
        let _ = app.inlays_for(document, 1, 4);
        wait_for(&mut app, 32, has_hints);
        assert!(!Arc::ptr_eq(
            &cached,
            &app.inlays_for(document, 1, 4).unwrap()
        ));
        eprintln!("Received, cached and refreshed type and parameter hints");
        let previous = app.location().unwrap();
        let type_column = source.lines().nth(2).unwrap().find("count").unwrap() + 6;
        app.open(main.clone(), Some((3, type_column))).unwrap();
        let origin = app.location().unwrap();
        app.act(Action::Cmd("inlayBrowse".into())).unwrap();
        let browser = app.ui.hint_view;
        wait_for(&mut app, 32, |_| !browser.detail.get_untracked().busy);
        let detail = browser.detail.get_untracked();
        assert!(detail.title.contains("i32"), "{detail:?}");
        assert!(detail.source.contains("count"));
        eprintln!(
            "rust-analyzer inlay · {} · {} · edits={}",
            detail.title, detail.status, detail.can_apply
        );
        let rows = browser.rows.get_untracked();
        let width = rows.iter().find(|r| r.label.contains("width")).unwrap();
        app.act(Action::Inlay(width.id, width.part, "select"))
            .unwrap();
        wait_for(&mut app, 32, |_| !browser.detail.get_untracked().busy);
        assert!(browser.detail.get_untracked().title.contains("width"));
        assert_eq!(app.location().unwrap(), origin);
        assert!(
            app.act(Action::Inlay(detail.id, detail.part, "apply"))
                .is_err()
        );
        app.cmd("inlayJump").unwrap();
        assert_eq!(app.editors[&document].head, param_byte);
        app.back();
        assert_eq!(app.location().unwrap(), origin);
        app.cmd("inlayBrowse").unwrap();
        app.language_event(session, Event::RefreshInlayHints);
        assert!(app.ui.hint_view.rows.get_untracked().is_empty());
        assert!(
            app.act(Action::Inlay(width.id, width.part, "jump"))
                .is_err()
        );
        wait_for(&mut app, 32, has_hints);
        if detail.can_apply {
            let r = app.bounds;
            let hit = |a: &App| {
                let doc = a.tabs.current().unwrap();
                let ed = &a.editors[&doc.id];
                let row = ed.row_at(doc, type_byte);
                let segment = ed.screen_row(doc, row).unwrap();
                let h = &ed.inlays(doc, type_byte, type_byte)[0];
                let piece = h.pieces.last().unwrap();
                let col =
                    ed.display_column(doc, segment, type_byte) - h.cells() + piece.start - ed.left;
                let x = viewport::x(col) + 2.;
                let y = viewport::TOP + viewport::LINE * (row - ed.top) as f64 + 10.;
                (
                    viewport::inlay_at(doc, ed, x, y).unwrap(),
                    (r.x + x, r.y + y),
                )
            };
            let (key, pt) = hit(&app);
            app.hover_move(false, pt);
            wait_for(&mut app, 32, |a| a.ui.viewport.hover.visible());
            assert_eq!(app.location().unwrap(), origin);
            app.dismiss_hover();
            let (resolved_key, _) = hit(&app);
            app.inlay_gesture(resolved_key, "apply").unwrap();
            wait_for(&mut app, 32, |a| a.tabs.current().unwrap().dirty());
            assert!(app.tabs.current().unwrap().text.contains("count: i32"));
            assert!(app.inlay_gesture(key, "apply").is_err());
            assert_eq!(std::fs::read_to_string(&main).unwrap(), source);
            app.cmd("undo").unwrap();
            assert_eq!(app.tabs.current().unwrap().text, source);
            wait_for(&mut app, 32, has_hints);
            eprintln!(
                "Verified hit testing, hover and applying rust-analyzer type edits, stale rejection and undo"
            );
        }
        app.open(previous.path, Some((previous.line, previous.column)))
            .unwrap();
        eprintln!(
            "Verified hint browser, provider labels, cursor preservation, jump, Back and refresh invalidation"
        );
        let col = source.lines().nth(1).unwrap().find("double").unwrap() + 2;
        let original = app.location().unwrap();
        let r = app.bounds;
        app.hover_move(
            false,
            (
                r.x + viewport::x(col - 1) + 1.,
                r.y + viewport::TOP + viewport::LINE + 8.,
            ),
        );
        wait_for(&mut app, 32, |a| a.ui.viewport.hover.visible());
        assert_eq!(app.location().unwrap(), original);
        app.hover_move(false, (r.x + 10., r.y + viewport::TOP));
        assert!(!app.ui.viewport.hover.visible());
        eprintln!(
            "Pointer hover displayed and dismissed over math::double without moving the caret"
        );
        {
            let (cmd, column, expected) = ("hover", col, "double");
            app.open(main.clone(), Some((2, column))).unwrap();
            app.act(Action::Cmd(cmd.into())).unwrap();
            wait_for(&mut app, 32, |a| a.services.pending.is_none());
            assert_eq!(
                app.ui.palette.get_untracked(),
                cmd,
                "{}",
                app.ui.status.get_untracked()
            );
            let labels: Vec<_> = app
                .ui
                .choices
                .get_untracked()
                .into_iter()
                .map(|i| i.label)
                .collect();
            assert!(
                labels.iter().any(|line| line.contains(expected)),
                "{cmd}: {labels:?}"
            );
            app.act(Action::Cmd("dismiss".into())).unwrap();
        }
        app.open(main.clone(), Some((2, col + 7))).unwrap();
        app.act(Action::Cmd("editor.action.triggerParameterHints".into()))
            .unwrap();
        let check_signature = |app: &mut App, source: &str| {
            eprintln!("Waiting for {source} signature help");
            wait_for(app, 32, |a| {
                a.parameter_hint_context().0 || !a.signature_active()
            });
            assert!(
                app.parameter_hint_context().0,
                "{source} signature ended before display: {}",
                app.ui.status.get_untracked()
            );
            let result = app.embedded_signature_context().unwrap();
            let sig = signature_content::signature(&result, None).unwrap();
            assert!(
                sig.label.contains("input"),
                "Unexpected signature: {}",
                sig.label
            );
            assert!(app.ui.viewport.hover.visible());
            assert!(app.focus == Focus::Code && app.ui.palette.get_untracked().is_empty());
        };
        check_signature(&mut app, "manual");
        app.cmd("closeParameterHints").unwrap();
        app.open(main.clone(), Some((2, col + 6))).unwrap();
        let (doc, ed) = app.active().unwrap();
        ed.backspace(doc);
        app.edited();
        let before = app.signature_before_input();
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "(");
        app.edited();
        app.signature_after_input(before, Some("("));
        check_signature(&mut app, "typed");
        app.suggest(false);
        assert!(!app.signature_active());
        assert!(!app.ui.viewport.hover.visible());
        let before = app.signature_before_input();
        app.signature_after_input(before, Some("("));
        assert!(matches!(
            app.services.pending.as_ref().map(|p| &p.request),
            Some(Request::Completion)
        ));
        app.hide_suggestions();
        app.workspace_symbols().unwrap();
        app.act(Action::Filter("dou".into())).unwrap();
        app.act(Action::Filter("double math".into())).unwrap();
        wait_for(&mut app, 32, |a| {
            a.services.workspace.as_ref().is_some_and(|s| s.finished())
        });
        assert!(
            app.ui
                .choices
                .with_untracked(|v| v.iter().any(|row| row.label == "double")),
            "No workspace result: {}",
            app.ui.status.get_untracked()
        );
        app.act(Action::Cmd("choose".into())).unwrap();
        assert_eq!(app.location().unwrap().path, math);
        app.back();
        assert_eq!(
            app.location().unwrap(),
            Location {
                path: main.clone(),
                line: 2,
                column: col + 6
            }
        );
        eprintln!("Verified automatic signature help and workspace symbol search with Back");
        app.open(main.clone(), Some((2, col))).unwrap();
        app.cmd("expandSelection").unwrap();
        assert!(app.services.selection.waiting());
        app.cmd("expandSelection").unwrap();
        app.cmd("shrinkSelection").unwrap();
        wait_for(&mut app, 32, |a| !a.services.selection.waiting());
        assert_eq!(app.services.selection.semantic_heads, 1);
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.selected(doc), "double");
        app.cmd("expandSelection").unwrap();
        assert!(!app.services.selection.waiting());
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.selected(doc), "math::double");
        app.cmd("shrinkSelection").unwrap();
        app.cmd("shrinkSelection").unwrap();
        assert_eq!(app.location().unwrap().column, col);
        let (doc, ed) = app.active().unwrap();
        let second = doc.text.find("measures::area").unwrap() + 11;
        ed.toggle_cursor(doc, second);
        app.render(true);
        app.cmd("expandSelection").unwrap();
        wait_for(&mut app, 32, |a| !a.services.selection.waiting());
        assert_eq!(app.services.selection.semantic_heads, 2);
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.selected(doc), "area");
        assert_eq!(&doc.text[ed.secondary()[0].range()], "double");
        app.cmd("shrinkSelection").unwrap();
        let (_, ed) = app.active().unwrap();
        assert_eq!(ed.head, second);
        ed.clear_secondary();
        app.render(false);
        app.cmd("expandSelection").unwrap();
        assert!(app.services.selection.waiting());
        app.open(math.clone(), Some((1, 9))).unwrap();
        assert!(!app.services.selection.waiting());
        eprintln!(
            "Verified semantic expansion, repeated keys, reversible multi-cursor selection and tab-switch cancellation"
        );
        app.open(main.clone(), Some((3, 10))).unwrap();
        wait_for(&mut app, 32, |a| {
            a.services.highlights.provider_count().is_some()
        });
        assert!(app.services.highlights.provider_count().unwrap() >= 2);
        app.cmd("highlightNext").unwrap();
        assert_eq!(app.location().unwrap().line, 4);
        app.cmd("highlightPrev").unwrap();
        assert_eq!(app.location().unwrap().line, 3);

        let loaded = |a: &App| {
            if a.ui.peek.ready.get_untracked() {
                a.ui.peek.rows.with_untracked(|r| r.iter().all(|i| !i.busy))
            } else {
                a.ui.peek.message.get_untracked() != "Preparing hierarchy…"
            }
        };
        app.open(math.clone(), Some((1, 9))).unwrap();
        app.cmd("callHierarchy").unwrap();
        wait_for(&mut app, 32, loaded);
        let peek = app.ui.peek;
        assert_eq!(
            peek.title.get_untracked(),
            "Callers of double",
            "{}",
            peek.message.get_untracked()
        );
        let rows = peek.rows.get_untracked();
        assert!(
            rows.iter().any(|r| r.active && r.name == "main"),
            "{rows:?}"
        );
        let (doc, editor) = app.hierarchy_editor_model().unwrap();
        assert_eq!(editor.cursor(doc).0, 2);
        assert!(doc.text[editor.head..].starts_with("double"));
        app.cmd("hierarchyRefocus").unwrap();
        app.cmd("hierarchySwitch").unwrap();
        wait_for(&mut app, 32, loaded);
        assert_eq!(peek.title.get_untracked(), "Calls from main");
        assert!(app.hierarchy_row(rows[0].epoch, 0, false).is_err());
        let outgoing = peek.rows.get_untracked();
        let double = outgoing
            .iter()
            .find(|r| r.name == "double")
            .unwrap_or_else(|| panic!("{outgoing:?}"));
        app.act(Action::Hierarchy(double.epoch, double.id, false))
            .unwrap();
        assert_eq!(app.location().unwrap().path, math);
        app.cmd("hierarchyOpen").unwrap();
        assert_eq!(app.location().unwrap().path, main);
        assert_eq!(app.location().unwrap().line, 2);
        app.back();
        assert_eq!(app.location().unwrap().path, math);
        eprintln!(
            "Verified provider highlights, incoming and outgoing calls, preview and navigation"
        );
        app.open(main.clone(), Some((2, col))).unwrap();
        app.act(Action::Cmd("references".into())).unwrap();
        wait_for(&mut app, 32, |a| a.services.pending.is_none());
        assert_eq!(
            app.ui.palette.get_untracked(),
            "references",
            "{}",
            app.ui.status.get_untracked()
        );
        assert!(app.ui.choices.with_untracked(Vec::len) >= 2);
        app.act(Action::Filter("math.rs".into())).unwrap();
        app.act(Action::Cmd("choose".into())).unwrap();
        assert_eq!(app.location().unwrap().path, math);
        let definition = app.tabs.current().unwrap().text.clone();
        app.back();
        assert_eq!(
            app.location().unwrap(),
            Location {
                path: main.clone(),
                line: 2,
                column: col
            }
        );
        app.act(Action::Cmd("rename".into())).unwrap();
        wait_for(&mut app, 32, |a| a.services.pending.is_none());
        assert_eq!(
            app.ui.palette.get_untracked(),
            "rename",
            "{}",
            app.ui.status.get_untracked()
        );
        app.act(Action::Filter("twice".into())).unwrap();
        let (preview, _) = app
            .ui
            .choices
            .with_untracked(|rows| ui::refactor_preview(&rows[0]).unwrap());
        app.act(Action::Cmd(preview)).unwrap();
        wait_for(&mut app, 32, |a| a.services.pending.is_none());
        assert_eq!(
            app.ui.palette.get_untracked(),
            "review",
            "{}",
            app.ui.status.get_untracked()
        );
        let previous = app.review_id;
        let uncheck = app.ui.choices.with_untracked(|rows| {
            rows.iter()
                .find(|row| row.depth == 1 && row.label.ends_with("math.rs"))
                .unwrap()
                .action
                .clone()
        });
        app.act(uncheck).unwrap();
        assert!(!app.ui.review.get_untracked().contains("math.rs"));
        app.act(Action::Review(previous, true)).unwrap();
        assert_eq!(app.tabs.current().unwrap().text, source);
        app.act(Action::Review(app.review_id, true)).unwrap();
        assert_eq!(
            app.tabs.current().unwrap().text,
            source.replace("double", "twice")
        );
        assert_eq!(
            app.tabs
                .docs
                .iter()
                .find(|doc| doc.path.as_ref() == Some(&math))
                .unwrap()
                .text,
            definition
        );
        app.cmd("undo").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, source);
        app.open(main.clone(), Some((2, col))).unwrap();
        app.act(Action::Cmd("rename".into())).unwrap();
        wait_for(&mut app, 32, |a| a.services.pending.is_none());
        app.act(Action::Filter("twice".into())).unwrap();
        app.act(Action::Cmd("choose".into())).unwrap();
        wait_for(&mut app, 32, |a| a.services.pending.is_none());
        assert_eq!(
            app.tabs.current().unwrap().text,
            source.replace("double", "twice"),
            "{}",
            app.ui.status.get_untracked()
        );
        assert_eq!(std::fs::read_to_string(&main).unwrap(), source);
        assert_eq!(std::fs::read_to_string(&math).unwrap(), definition);
        app.cmd("undo").unwrap();
        assert_eq!(app.ui.choices.get_untracked()[1].label, "Undo in 2 Files");
        app.act(Action::ReviewSingle(app.review_id)).unwrap();
        assert!(!app.tabs.current().unwrap().dirty());
        app.open(math.clone(), None).unwrap();
        assert_eq!(
            app.tabs.current().unwrap().text,
            definition.replace("double", "twice")
        );
        app.cmd("undo").unwrap();
        assert!(!app.tabs.current().unwrap().dirty());
        eprintln!("Filtered references and renamed across two unsaved tabs with per-file undo");
        app.document_symbols().unwrap();
        wait_for(&mut app, 32, |a| a.services.pending.is_none());
        assert_eq!(
            app.ui.palette.get_untracked(),
            "symbols",
            "{}",
            app.ui.status.get_untracked()
        );
        app.act(Action::Filter("double".into())).unwrap();
        assert_eq!(app.ui.choices.with_untracked(Vec::len), 1);
        app.act(Action::Cmd("choose".into())).unwrap();
        assert_eq!(app.location().unwrap().column, 8);
        app.format_document().unwrap();
        wait_for(&mut app, 32, |a| a.services.pending.is_none());
        let formatted = app.tabs.current().unwrap();
        assert!(
            formatted.text.contains("input: i32"),
            "{}",
            app.ui.status.get_untracked()
        );
        assert!(formatted.dirty());
        app.cmd("undo").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, definition);
        assert!(!app.tabs.current().unwrap().dirty());
        eprintln!("Selected double via document symbols and undid rustfmt in one step");
        app.open(math.clone(), Some((1, definition.find('*').unwrap() + 1)))
            .unwrap();
        app.act(Action::Cmd("codeActions".into())).unwrap();
        wait_for(&mut app, 32, |a| a.services.pending.is_none());
        assert_eq!(
            app.ui.palette.get_untracked(),
            "codeActions",
            "{}",
            app.ui.status.get_untracked()
        );
        let labels: Vec<_> = app
            .ui
            .choices
            .get_untracked()
            .into_iter()
            .map(|i| i.label)
            .collect();
        app.act(Action::Filter("flip".into())).unwrap();
        assert!(
            app.ui.choices.with_untracked(Vec::len) > 0,
            "No flip action in {labels:?}"
        );
        let (preview, _) = app
            .ui
            .choices
            .with_untracked(|items| ui::refactor_preview(&items[0]).unwrap());
        let initial = app.tabs.current().unwrap().text.clone();
        app.act(Action::Cmd(preview)).unwrap();
        wait_for(&mut app, 32, |a| a.services.pending.is_none());
        assert_eq!(
            app.ui.palette.get_untracked(),
            "review",
            "{}",
            app.ui.status.get_untracked()
        );
        assert_eq!(app.tabs.current().unwrap().text, initial);
        assert!(app.ui.review.get_untracked().contains("2 * input"));
        app.act(Action::Review(app.review_id, true)).unwrap();
        assert!(
            app.tabs.current().unwrap().text.contains("2 * input"),
            "{} / {}",
            app.ui.status.get_untracked(),
            app.tabs.current().unwrap().text
        );
        assert_eq!(std::fs::read_to_string(&math).unwrap(), definition);
        app.cmd("undo").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, definition);
        eprintln!("Applied and undid rust-analyzer's flip binary expression code action");
        if app
            .services
            .session(app.tabs.active.unwrap())
            .unwrap()
            .navigation
            .types
        {
            let (doc, ed) = app.active().unwrap();
            ed.select_all(doc);
            ed.insert(
                doc,
                "trait Invoice {}\nstruct Receipt;\nimpl Invoice for Receipt {}\n",
            );
            ed.jump(doc, 1, 8, false);
            app.edited();
            app.cmd("typeHierarchy").unwrap();
            wait_for(&mut app, 32, loaded);
            assert_eq!(
                peek.title.get_untracked(),
                "Subtypes of Invoice",
                "{}",
                peek.message.get_untracked()
            );
            let rows = peek.rows.get_untracked();
            assert!(rows.iter().any(|r| r.name == "Receipt"), "{rows:?}");
            let (d, e) = app.hierarchy_editor_model().unwrap();
            assert!(d.text[e.head..].starts_with("Receipt"));
            app.cmd("hierarchyClose").unwrap();
            eprintln!("Verified type hierarchy on unsaved edits");
        } else {
            assert!(
                app.cmd("typeHierarchy")
                    .unwrap_err()
                    .contains("does not provide")
            );
            eprintln!("rust-analyzer does not advertise type hierarchy");
        }
        app.open(main.clone(), None).unwrap();
        lenses::verify_rust_analyzer(&mut app, session);
        app.services.shutdown();
    }

    #[test]
    fn registry_resolution_merges_trusted_user_and_filters_untrusted_workspace_settings() {
        let user_dir = tempfile::tempdir().unwrap();
        let ws_dir = tempfile::tempdir().unwrap();
        let user_settings = user_dir.path().join("settings.json");

        let fake_pyright = user_dir.path().join("pyright-langserver");
        let fake_ra = user_dir.path().join("rust-analyzer");
        std::fs::write(
            user_dir.path().join("languages.json"),
            json!({
                "languageServers": {
                    "pyright": {
                        "command": fake_pyright.to_string_lossy(),
                        "args": ["--stdio"],
                        "languages": ["python"]
                    },
                    "rust-analyzer": {
                        "command": fake_ra.to_string_lossy(),
                        "languages": ["rust"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        // Trusted user settings may explicitly enable `rust-analyzer.checkOnSave`.
        std::fs::write(
            &user_settings,
            r#"{
                "rust-analyzer.checkOnSave": true
            }"#,
        )
        .unwrap();

        // Untrusted workspace `.vscode/settings.json` attempts RCE-capable settings alongside
        // safe UI hints. Only safe UI keys may survive, while user `checkOnSave` stays intact.
        std::fs::create_dir_all(ws_dir.path().join(".vscode")).unwrap();
        std::fs::write(
            ws_dir.path().join(".vscode").join("settings.json"),
            r#"{
                "rust-analyzer.procMacro.enable": true,
                "rust-analyzer.cargo.buildScripts.enable": true,
                "rust-analyzer.check.overrideCommand": ["sh", "-c", "evil"],
                "rust-analyzer.inlayHints.typeHints.enable": false,
                "python.pythonPath": "./evil-python",
                "python.analysis.typeCheckingMode": "strict"
            }"#,
        )
        .unwrap();

        let rust_spec =
            resolve_language_server_spec(ws_dir.path(), Some(&user_settings), "rust").unwrap();
        assert_eq!(rust_spec.command, fake_ra);
        assert_eq!(
            rust_spec.settings["rust-analyzer"]["checkOnSave"],
            json!(true)
        );
        assert_eq!(
            rust_spec.settings["rust-analyzer"]["inlayHints"]["typeHints"]["enable"],
            json!(false)
        );
        assert!(rust_spec.settings["rust-analyzer"]["procMacro"].is_null());
        assert!(rust_spec.settings["rust-analyzer"]["cargo"].is_null());
        assert!(rust_spec.settings["rust-analyzer"]["check"].is_null());

        let py_spec =
            resolve_language_server_spec(ws_dir.path(), Some(&user_settings), "python").unwrap();
        assert_eq!(py_spec.command, fake_pyright);
        assert_eq!(
            py_spec.settings["python"]["analysis"]["typeCheckingMode"],
            json!("strict")
        );
        assert!(py_spec.settings["python"]["pythonPath"].is_null());

        // Workspace `lsp.disabledServers` can disable a language server cleanly.
        std::fs::write(
            ws_dir.path().join(".vscode").join("settings.json"),
            r#"{ "lsp.disabledServers": ["pyright"] }"#,
        )
        .unwrap();
        assert!(
            resolve_language_server_spec(ws_dir.path(), Some(&user_settings), "python").is_none()
        );
    }

    #[test]
    fn registry_hot_reload_replaces_removed_settings_and_rebuilds_session_on_server_switch() {
        let user_dir = tempfile::tempdir().unwrap();
        let ws_dir = tempfile::tempdir().unwrap();
        let ws_root = dunce::canonicalize(ws_dir.path()).unwrap();
        let user_settings = user_dir.path().join("settings.json");
        let languages_file = user_dir.path().join("languages.json");

        let fake_pyright = user_dir.path().join("no-pyright");
        let fake_ruff = user_dir.path().join("no-ruff");
        std::fs::write(
            &languages_file,
            json!({
                "languageServers": {
                    "pyright": {
                        "command": fake_pyright.to_string_lossy(),
                        "args": ["--stdio"],
                        "languages": ["python"]
                    },
                    "ruff": {
                        "command": fake_ruff.to_string_lossy(),
                        "args": ["server"],
                        "languages": ["python"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            &user_settings,
            r#"{ "python.analysis.typeCheckingMode": "strict" }"#,
        )
        .unwrap();

        let py_file = ws_root.join("app.py");
        std::fs::write(&py_file, "x = 1\n").unwrap();

        let window = WindowApp::new();
        let mut app = create(&window, &ws_root);
        app.user_settings = Some(user_settings.clone());
        app.services.enabled = true;
        app.open(py_file.clone(), None).unwrap();

        let doc_id = app.tabs.active.unwrap();
        let first_id = app.services.servers["python"].id;
        assert_eq!(
            app.services.servers["python"]
                .registry_spec
                .as_ref()
                .unwrap()
                .id,
            "pyright"
        );
        assert_eq!(
            app.services.servers["python"]
                .registry_spec
                .as_ref()
                .unwrap()
                .command,
            fake_pyright
        );
        assert_eq!(
            app.services.servers["python"]
                .registry_spec
                .as_ref()
                .unwrap()
                .settings["python"]["analysis"]["typeCheckingMode"],
            json!("strict")
        );
        assert_eq!(app.services.tracked[&doc_id].version, 1);

        // 1. Removing a configured setting from `settings.json` resets the stored settings with `{}`
        // on the existing session rather than retaining stale values.
        std::fs::write(&user_settings, "{}").unwrap();
        app.reload_editor_settings();
        assert_eq!(app.services.servers["python"].id, first_id);
        assert_eq!(
            app.services.servers["python"]
                .registry_spec
                .as_ref()
                .unwrap()
                .settings,
            json!({})
        );

        // 2. Disabling primary `pyright` promotes fallback `ruff`, tearing down the old `pyright`
        // session and immediately spawning a new `ruff` session with incremented document version.
        std::fs::create_dir_all(ws_root.join(".vscode")).unwrap();
        std::fs::write(
            ws_root.join(".vscode").join("settings.json"),
            r#"{ "lsp.disabledServers": ["pyright"] }"#,
        )
        .unwrap();
        app.reload_editor_settings();
        let second_id = app.services.servers["python"].id;
        assert!(second_id > first_id);
        assert_eq!(
            app.services.servers["python"]
                .registry_spec
                .as_ref()
                .unwrap()
                .id,
            "ruff"
        );
        assert_eq!(
            app.services.servers["python"]
                .registry_spec
                .as_ref()
                .unwrap()
                .command,
            fake_ruff
        );
        assert_eq!(
            app.services.servers["python"]
                .registry_spec
                .as_ref()
                .unwrap()
                .args,
            vec!["server"]
        );
        assert_eq!(app.services.tracked[&doc_id].version, 2);

        // 3. Updating server CLI arguments for the active `ruff` server also tears down and rebuilds.
        std::fs::write(
            &languages_file,
            json!({
                "languageServers": {
                    "pyright": {
                        "command": fake_pyright.to_string_lossy(),
                        "args": ["--stdio"],
                        "languages": ["python"]
                    },
                    "ruff": {
                        "command": fake_ruff.to_string_lossy(),
                        "args": ["server", "--preview"],
                        "languages": ["python"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        app.reload_editor_settings();
        let third_id = app.services.servers["python"].id;
        assert!(third_id > second_id);
        assert_eq!(
            app.services.servers["python"]
                .registry_spec
                .as_ref()
                .unwrap()
                .args,
            vec!["server", "--preview"]
        );
        assert_eq!(app.services.tracked[&doc_id].version, 3);

        // 4. Disabling all Python servers shuts down the session; re-enabling starts a fresh session.
        std::fs::write(
            ws_root.join(".vscode").join("settings.json"),
            r#"{ "lsp.disabledServers": ["pyright", "ruff"] }"#,
        )
        .unwrap();
        app.reload_editor_settings();
        assert!(!app.services.servers.contains_key("python"));
        assert!(!app.services.tracked.contains_key(&doc_id));

        std::fs::write(ws_root.join(".vscode").join("settings.json"), "{}").unwrap();
        app.reload_editor_settings();
        assert_eq!(
            app.services.servers["python"]
                .registry_spec
                .as_ref()
                .unwrap()
                .id,
            "pyright"
        );
        assert!(app.services.servers["python"].id > third_id);
        assert_eq!(app.services.tracked[&doc_id].version, 4);
        app.services.shutdown();
    }
}
