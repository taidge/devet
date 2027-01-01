//! A server-initiated workspace edit stays bound to the requesting LSP session.
//! Only the UI thread mutates documents. The protocol dispatcher can cancel
//! before the atomic claim, but never halfway through committing a plan.
use super::*;

pub(in crate::app) struct ServerEdit {
    session: u64,
    reply: crate::lsp::ApplyReply,
}

impl ServerEdit {
    pub(in crate::app) fn resolve(
        self,
        app: &mut App,
        plan: Review,
        approve: bool,
    ) -> Result<(), String> {
        if !approve {
            self.reply.finish(Err("Workspace edit declined".into()));
            app.status("Cancelled");
            return Ok(());
        }
        if !app.current_edit_server(self.session) || !self.reply.try_claim() {
            self.reply
                .finish(Err("Workspace edit is no longer current".into()));
            return Err("The language server withdrew its workspace edit".into());
        }
        let result = match plan {
            Review::Refactor(plan) if plan.all_selected() => plan.commit(app),
            Review::Resources(plan) if plan.all_selected() => plan.commit(app),
            _ => Err("The complete workspace edit must be reviewed".into()),
        };
        // Keep detailed local I/O errors in the workbench. Queue the result
        // after the document notifications emitted by the successful commit.
        self.reply.finish(
            result
                .as_ref()
                .map(|_| ())
                .map_err(|_| "Workspace edit could not be applied".to_owned()),
        );
        result
    }
}

impl App {
    pub(super) fn current_edit_server(&self, session: u64) -> bool {
        // Only live workspace documents authorize a server. A cached peek
        // buffer or a session with no synchronized tabs is insufficient.
        self.tabs.docs.iter().any(|doc| {
            self.services.tracked.get(&doc.id).is_some_and(|file| {
                file.revision == doc.revision
                    && doc.path.as_ref() == Some(&file.path)
                    && file.path.starts_with(&self.root)
                    && doc.search_config().is_none()
                    && self
                        .services
                        .session(doc.id)
                        .is_some_and(|s| s.id == session && s.state == "Ready")
            })
        })
    }

    pub(super) fn server_workspace_edit(
        &mut self,
        session: u64,
        label: Option<String>,
        edit: serde_json::Value,
        reply: crate::lsp::ApplyReply,
    ) {
        if !reply.is_pending() {
            return;
        }
        if !self.current_edit_server(session) {
            reply.finish(Err(
                "No synchronized workspace document for this language server".into(),
            ));
            return;
        }
        if self.quit
            || self.review.is_some()
            || !self.ui.palette.get_untracked().is_empty()
            || self.diff_open()
            || self.merge_open()
        {
            reply.finish(Err("Another interaction is in progress".into()));
            return;
        }
        match refactor::review_workspace_edit(self, session, label, edit) {
            Ok(()) => {
                self.server_edit = Some(ServerEdit { session, reply });
                self.refresh_server_review();
                self.withdraw_server_edit(session, false);
            }
            Err(reason) => {
                reply.finish(Err("Invalid, stale or unsupported workspace edit".into()));
                self.status(reason);
            }
        }
    }

    pub(super) fn withdraw_server_edit(&mut self, session: u64, stopped: bool) {
        if self
            .server_edit
            .as_ref()
            .is_some_and(|edit| edit.session == session && (stopped || !edit.reply.is_pending()))
        {
            self.dismiss_server_review();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(check: impl FnOnce(&mut App)) {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let path = root.join("main.rs");
        std::fs::write(&path, "old\n").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.open(path.clone(), None).unwrap();
        app.services
            .servers
            .insert("rust".into(), controlled(&root, 42));
        let doc = app.tabs.current().unwrap();
        app.services.tracked.insert(
            doc.id,
            Synced {
                path,
                revision: doc.revision,
                version: 1,
                language: "rust".into(),
                semantic: Default::default(),
                inlays: Default::default(),
                lenses: Default::default(),
                outline: Default::default(),
            },
        );
        check(&mut app);
    }

    fn edit(path: &Path, version: Option<i64>) -> serde_json::Value {
        let uri = Url::from_file_path(path).unwrap();
        json!({
            "textDocument":{"uri":uri.as_str(),"version":version},
            "edits":[{"range":{"start":{"line":0,"character":0},
                               "end":{"line":0,"character":3}},"newText":"new"}]
        })
    }

    fn second_server(app: &mut App) -> PathBuf {
        let path = app.root.join("other.py");
        std::fs::write(&path, "old\n").unwrap();
        app.services
            .servers
            .insert("python".into(), controlled(&app.root, 43));
        app.open(path.clone(), None).unwrap();
        let doc = app.tabs.current().unwrap();
        app.services.tracked.insert(
            doc.id,
            Synced {
                path: path.clone(),
                revision: doc.revision,
                version: 1,
                language: "python".into(),
                semantic: Default::default(),
                inlays: Default::default(),
                lenses: Default::default(),
                outline: Default::default(),
            },
        );
        path
    }

    #[test]
    fn background_edits_use_only_the_senders_versions_even_when_numbers_match() {
        fixture(|app| {
            let rust = app.root.join("main.rs");
            let python = second_server(app);
            let active = app.tabs.active;
            assert!(app.current_edit_server(42) && app.current_edit_server(43));
            let own = json!({"documentChanges":[edit(&rust, Some(1))]});
            let other = json!({"documentChanges":[edit(&python, Some(1))]});
            assert!(refactor::review_workspace_edit(app, 42, None, other).is_err());
            assert!(refactor::review_workspace_edit(app, 43, None, own.clone()).is_err());
            assert!(app.review.is_none());
            refactor::review_workspace_edit(app, 42, None, own).unwrap();
            assert_eq!(app.tabs.active, active);
            app.finish_review(app.review_id, true).unwrap();
            assert_eq!(app.tabs.active, active);
            assert_eq!(app.tabs.current().unwrap().text, "old\n");
            let doc = app
                .tabs
                .docs
                .iter()
                .find(|doc| doc.path.as_ref() == Some(&rust))
                .unwrap();
            assert_eq!(doc.text, "new\n");
            assert!(doc.dirty());
            assert_eq!(std::fs::read_to_string(rust).unwrap(), "old\n");
        });
    }

    #[test]
    fn background_review_rechecks_sender_and_target_even_without_a_supplied_version() {
        fixture(|app| {
            let id = app.tabs.active.unwrap();
            let rust = app.root.join("main.rs");
            second_server(app);
            let active = app.tabs.active;
            let request = json!({"documentChanges":[edit(&rust, None)]});
            refactor::review_workspace_edit(app, 42, None, request.clone()).unwrap();
            app.services.tracked.get_mut(&id).unwrap().version += 1;
            assert!(app.finish_review(app.review_id, true).is_err());
            refactor::review_workspace_edit(app, 42, None, request).unwrap();
            app.services.servers.get_mut("rust").unwrap().id = 44;
            assert!(app.finish_review(app.review_id, true).is_err());
            assert_eq!(app.tabs.active, active);
            assert!(app.tabs.docs.iter().all(|doc| !doc.dirty()));
        });
    }

    #[test]
    fn untitled_can_stay_active_through_text_and_resource_reviews() {
        for create_file in [false, true] {
            fixture(|app| {
                let rust = app.root.join("main.rs");
                let created = app.root.join("new.rs");
                let active = app.tabs.new_file();
                app.show(None);
                let (doc, editor) = app.active().unwrap();
                editor.insert(doc, "draft");
                let mut changes = vec![edit(&rust, Some(1))];
                if create_file {
                    changes.push(json!({"kind":"create","uri":Url::from_file_path(&created).unwrap().as_str()}));
                }
                refactor::review_workspace_edit(app, 42, None, json!({"documentChanges":changes}))
                    .unwrap();
                assert_eq!(app.tabs.active, Some(active));
                assert!(!created.exists());
                app.finish_review(app.review_id, true).unwrap();
                assert_eq!(app.tabs.active, Some(active));
                assert_eq!(app.tabs.current().unwrap().text, "draft");
                assert_eq!(created.exists(), create_file);
                let doc = app
                    .tabs
                    .docs
                    .iter()
                    .find(|doc| doc.path.as_ref() == Some(&rust))
                    .unwrap();
                assert_eq!(doc.text, "new\n");
                assert_eq!(std::fs::read_to_string(rust).unwrap(), "old\n");
            });
        }
    }

    #[test]
    fn resource_reviews_reject_foreign_versions_and_stale_background_targets_before_creation() {
        fixture(|app| {
            let rust = app.root.join("main.rs");
            let id = app.tabs.active.unwrap();
            let python = second_server(app);
            let active = app.tabs.active;
            let created = app.root.join("new.rs");
            let request = |path: &Path| {
                json!({"documentChanges":[
                    {"kind":"create","uri":Url::from_file_path(&created).unwrap().as_str()},
                    edit(path, Some(1))
                ]})
            };
            assert!(refactor::review_workspace_edit(app, 42, None, request(&python)).is_err());
            refactor::review_workspace_edit(app, 42, None, request(&rust)).unwrap();
            app.services.tracked.get_mut(&id).unwrap().version += 1;
            assert!(app.finish_review(app.review_id, true).is_err());
            assert_eq!(app.tabs.active, active);
            assert!(!created.exists());
            assert!(app.tabs.docs.iter().all(|doc| !doc.dirty()));
        });
    }

    #[test]
    fn server_edit_requires_the_live_synchronized_owner() {
        fixture(|app| {
            assert!(app.current_edit_server(42));
            assert!(!app.current_edit_server(43));
            let file = app
                .services
                .tracked
                .get_mut(&app.tabs.active.unwrap())
                .unwrap();
            file.revision += 1;
            assert!(!app.current_edit_server(42));
            app.services
                .tracked
                .get_mut(&app.tabs.active.unwrap())
                .unwrap()
                .revision -= 1;
            app.language_event(42, Event::Stopped("server exited".into()));
            assert!(!app.current_edit_server(42));
        });
    }

    #[test]
    #[ignore = "requires Python 3 for a local stdio language server"]
    fn server_edit_cancellation_and_disconnect_retire_the_active_diff() {
        fixture(|app| {
            let root = app.root.clone();
            let python = if cfg!(windows) { "python" } else { "python3" };
            let wire = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../scripts/workspace-diagnostics-peer.py");
            let source = r#"
import runpy, sys
io=runpy.run_path(sys.argv[1])
send=io['send']
for msg in io['packets']():
    method=msg.get('method')
    if method=='initialize':
        send(id=msg['id'],result={'capabilities':{'textDocumentSync':1}})
    elif method=='textDocument/didOpen':
        uri=msg['params']['textDocument']['uri']
        edit={'changes':{uri:[{'newText':'new','range':{'start':{'line':0,'character':0},'end':{'line':0,'character':3}}}]}}
        send(id='one', method='workspace/applyEdit',params={'edit':edit})
    elif method=='test/cancel':
        send(method='$/cancelRequest',params={'id':'one'})
    elif msg.get('id')=='one' and msg['result']['applied'] is False:
        send(id='two',method='workspace/applyEdit',params={'edit':edit})
    elif method=='test/exit':
        break
"#;
            let bus = app.bus.clone();
            let client = Client::start(
                &root,
                Server {
                    executable: python.into(),
                    args: vec![
                        "-I".into(),
                        "-B".into(),
                        "-c".into(),
                        source.into(),
                        wire.to_string_lossy().into_owned(),
                    ],
                },
                move |event| bus.post(Message::Language(42, event)),
            );
            client.open(&root.join("main.rs"), "rust", 1, "old\n");
            app.services.servers.get_mut("rust").unwrap().client = client;
            super::super::tests::wait_for(app, 10, |a: &App| a.server_edit.is_some());
            let first = app.review_id;
            let row = app
                .ui
                .choices
                .get_untracked()
                .into_iter()
                .find(|r| r.label == "main.rs")
                .unwrap();
            let Action::ReviewEdit(_, key) = row.action else {
                panic!("missing file row")
            };
            app.act(Action::ReviewDiff(first, key)).unwrap();
            assert_eq!(app.ui.review_tabs.get_untracked().len(), 1);
            let detail = app.review_id;
            app.services.servers["rust"]
                .client
                .request(100, "test/cancel", json!({}));
            super::super::tests::wait_for(app, 10, |a| {
                a.review_id > detail && a.server_edit.is_some()
            });
            assert!(app.ui.review_tabs.get_untracked().is_empty());
            app.act(Action::Review(first, true)).unwrap();
            let second = app.review_id;
            app.language_event(42, Event::ApplyCancelled);
            assert!(app.server_edit.is_some());
            app.services.servers["rust"]
                .client
                .request(101, "test/exit", json!({}));
            super::super::tests::wait_for(app, 10, |a| {
                a.services.servers["rust"].state == "Stopped"
            });
            app.act(Action::Review(second, true)).unwrap();
            assert!(app.review.is_none() && app.server_edit.is_none());
            assert_eq!(app.tabs.current().unwrap().text, "old\n");
            app.services.shutdown();
        })
    }
}
