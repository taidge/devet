//! Ctrl+T fans out to active language servers. The first word changes the
//! server query. The remaining words filter names, containers and paths here.
use super::*;
use serde_json::Value;

const MODE: &str = "workspaceSymbols";

pub(super) struct Search {
    query: String,
    token: u64,
    waiting: HashSet<u64>,
    results: Vec<language::Symbol>,
    error: Option<String>,
}

fn matches_word(text: &str, word: &str) -> bool {
    let mut rest = text.chars();
    word.chars().all(|ch| rest.any(|candidate| candidate == ch))
}

impl Search {
    #[cfg(test)]
    pub(super) fn finished(&self) -> bool {
        self.waiting.is_empty()
    }

    pub(super) fn expects(&self, token: u64, server: u64) -> bool {
        self.token == token && self.waiting.contains(&server)
    }

    fn choices(&self, root: &Path, filter: &str) -> Vec<Item> {
        let query = filter.to_lowercase();
        let mut words = query.split_whitespace();
        let first = words.next().unwrap_or("");
        let rest: Vec<_> = words.collect();
        let mut found: Vec<_> = self
            .results
            .iter()
            .filter_map(|s| {
                let name = s.name.to_lowercase();
                if !matches_word(&name, first)
                    || !rest.iter().all(|word| matches_word(&s.search, word))
                {
                    return None;
                }
                let rank = (
                    name != first,
                    !name.starts_with(first),
                    !name.contains(first),
                    name,
                    s.kind,
                    &s.location.path,
                    s.location.line,
                    s.location.column,
                );
                Some((rank, s))
            })
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        found.dedup_by(|a, b| a.0 == b.0);
        found
            .into_iter()
            .take(200)
            .map(|(_, s)| {
                let container = if s.container.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", s.container)
                };
                Item {
                    label: s.name.clone(),
                    detail: format!(
                        "{}{container} · {}:{}",
                        s.kind,
                        relative(root, &s.location.path),
                        s.location.line
                    ),
                    icon: "symbol".into(),
                    depth: 0,
                    active: false,
                    action: Action::Navigate(s.location.clone()),
                }
            })
            .collect()
    }
}

impl App {
    pub(super) fn cancel_workspace_symbols(&mut self) {
        if let Some(search) = self.services.workspace.take() {
            for session in self
                .services
                .servers
                .values()
                .filter(|s| search.waiting.contains(&s.id))
            {
                session.client.cancel(search.token);
            }
        }
    }

    pub(crate) fn workspace_symbols(&mut self) -> Result<(), String> {
        self.hide_suggestions();
        self.cancel_workspace_symbols();
        self.sync_documents();
        if !self.services.servers.values().any(|s| s.state != "Stopped") {
            return Err("Open a workspace file with a language server first".into());
        }
        set(self.ui.palette, MODE.into());
        set(self.ui.filter, String::new());
        self.choice = 0;
        self.focus(Focus::Palette);
        self.symbol_choices();
        Ok(())
    }

    pub(super) fn workspace_symbol_choices(&mut self) -> bool {
        let filter = self.ui.filter.get_untracked();
        let filter = filter.trim().trim_start_matches('#').trim();
        let query = filter.split_whitespace().next().unwrap_or("");
        if self
            .services
            .workspace
            .as_ref()
            .is_none_or(|search| search.query != query)
        {
            self.cancel_workspace_symbols();
            let token = self.services.next();
            let mut waiting = HashSet::new();
            for s in self
                .services
                .servers
                .values()
                .filter(|s| s.state != "Stopped")
            {
                waiting.insert(s.id);
                s.client.workspace_symbols(token, query);
            }
            self.services.workspace = Some(Search {
                token,
                query: query.into(),
                waiting,
                results: vec![],
                error: None,
            });
            self.choice = 0;
        }
        let search = self.services.workspace.as_ref().unwrap();
        let mut rows = search.choices(&self.root, filter);
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        if !search.waiting.is_empty() {
            self.status("Searching workspace symbols…");
        } else if rows.is_empty() {
            self.status(
                search
                    .error
                    .as_deref()
                    .unwrap_or("No matching workspace symbols"),
            );
        } else {
            self.status(format!("{} workspace symbols · Enter to jump", rows.len()));
        }
        set(self.ui.choices, rows);
        true
    }

    pub(super) fn workspace_server_stopped(&mut self, server: u64) {
        if let Some(search) = &self.services.workspace {
            self.workspace_symbol_reply(
                server,
                search.token,
                Err("Language server stopped".into()),
            );
        }
    }

    pub(super) fn workspace_symbol_reply(
        &mut self,
        server: u64,
        token: u64,
        result: Result<Value, String>,
    ) {
        if self.ui.palette.get_untracked() != MODE {
            self.cancel_workspace_symbols();
            return;
        }
        let Some(search) = self
            .services
            .workspace
            .as_mut()
            .filter(|s| s.expects(token, server))
        else {
            return;
        };
        search.waiting.remove(&server);
        match result {
            Ok(value) => search
                .results
                .extend(language::workspace_symbols(&value, &self.root)),
            Err(error) => search.error = Some(error),
        }
        self.workspace_symbol_choices();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbol(file: &Path, name: &str, column: usize) -> Value {
        json!({"name":name,"kind":12,"containerName":"Math","location":{
            "uri":Url::from_file_path(file).unwrap().to_string(),
            "range":{"start":{"line":0,"character":column},"end":{"line":0,"character":column+4}}
        }})
    }

    #[test]
    fn merges_providers_filters_locally_and_navigates_back_to_utf16_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let main = root.join("main.rs");
        let library = root.join("库.rs");
        std::fs::write(&main, "😀value").unwrap();
        std::fs::write(&library, "😀double").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.open(main.clone(), Some((1, 3))).unwrap();
        set(app.ui.palette, MODE.into());
        set(app.ui.filter, "#dbl".into());
        app.focus(Focus::Palette);
        app.services.workspace = Some(Search {
            token: 4,
            query: "dbl".into(),
            waiting: HashSet::from([8, 9]),
            results: vec![],
            error: None,
        });
        let first = symbol(&library, "double", 2);
        app.workspace_symbol_reply(8, 3, Ok(json!([first])));
        assert!(app.ui.choices.get_untracked().is_empty());
        app.workspace_symbol_reply(8, 4, Ok(json!([first, symbol(&main, "doubleValue", 2)])));
        app.workspace_symbol_reply(9, 4, Ok(json!([first])));
        assert_eq!(app.ui.choices.with_untracked(Vec::len), 2);
        app.act(Action::Filter("dbl Math 库".into())).unwrap();
        assert_eq!(app.ui.choices.with_untracked(Vec::len), 1);
        assert_eq!(app.services.workspace.as_ref().unwrap().token, 4);
        app.cmd("choose").unwrap();
        assert_eq!(
            app.location().unwrap(),
            Location {
                path: library,
                line: 1,
                column: 3
            }
        );
        assert!(app.services.workspace.is_none());
        app.back();
        assert_eq!(
            app.location().unwrap(),
            Location {
                path: main,
                line: 1,
                column: 3
            }
        );
    }

    #[test]
    fn workspace_symbols_require_a_local_range_and_a_path_inside_the_root() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("workspace");
        let valid = symbol(&root.join("sample.rs"), "ok", 3);
        let mut remote = valid.clone();
        remote["location"]["uri"] = json!("https://example.invalid/main");
        let mut missing = valid.clone();
        missing["location"]["range"] = Value::Null;
        let outside = symbol(
            &root.with_file_name("workspace-other").join("lib.rs"),
            "outside",
            0,
        );
        let list =
            language::workspace_symbols(&json!([remote, missing, outside, valid, valid]), &root);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].location.column, 4);
    }
}
