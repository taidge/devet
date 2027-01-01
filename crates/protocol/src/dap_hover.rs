//! Frame-scoped, lazy value tree. Adapter handles never leave the dispatcher.
use super::*;

const MAX_ROWS: usize = 1024;
const MAX_PENDING: usize = 8;
const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CHILDREN: usize = 64;
const MAX_DEPTH: usize = 8;
const MAX_EXPRESSION: usize = 512;

pub(super) struct Lookup {
    since: Instant,
    count: usize,
    at: PausedAt,
    token: u64,
    // None identifies evaluation of the root expression.
    parent: Option<u64>,
}

#[derive(Default)]
pub(super) struct State {
    at: Option<PausedAt>,
    evaluated: bool,
    references: HashMap<u64, (i64, page::Pages)>,
}

fn identifier_path(text: &str) -> bool {
    text.len() <= MAX_EXPRESSION
        && text.split('.').all(|part| {
            let mut chars = part.chars();
            chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
                && chars.all(|c| c == '_' || c.is_alphanumeric())
        })
}

impl State {
    fn row(
        &mut self,
        name: String,
        value: String,
        kind: String,
        depth: usize,
        reference: i64,
        mut tree: VariableTree,
    ) -> Variable {
        let target = inspect::token();
        let expandable = depth < MAX_DEPTH && reference > 0 && !tree.lazy;
        if expandable || tree.lazy {
            self.references
                .insert(target, (reference, Default::default()));
        }
        tree.key = inspect::token();
        Variable {
            tree,
            target,
            name,
            value,
            kind,
            depth,
            expandable,
            ..Variable::default()
        }
    }
}

impl Session {
    pub(super) fn hover_capabilities(&mut self, caps: &Value) {
        if let Some(enabled) = caps["supportsEvaluateForHovers"].as_bool() {
            self.state.supports_hover = enabled;
            if !enabled && self.hover.evaluated {
                self.clear_hover();
            }
        }
    }

    pub(super) fn clear_hover(&mut self) {
        self.pending.retain(|_, p| !matches!(p, Pending::Hover(_)));
        self.state.hover = None;
        self.hover = State::default();
    }

    fn hover_frame(&self, at: PausedAt) -> bool {
        !self.ended
            && !self.state.motion_pending
            && !self.state.value_pending()
            && self.state.run_target.is_none()
            && at.frame.is_some()
            && self.state.paused_at() == Some(at)
    }

    pub(super) fn hover_control(&mut self, c: Control) {
        match c {
            Control::HoverClear(token)
                if self.state.hover.as_ref().is_some_and(|h| h.token == token) =>
            {
                self.clear_hover();
            }
            Control::Hover {
                at,
                token,
                expression,
                local,
            } if self.hover_frame(at) => {
                self.clear_hover();
                self.hover.at = Some(at);
                let mut root = Hover {
                    token,
                    ..Hover::default()
                };
                if !identifier_path(&expression) {
                    root.error = "Invalid hover expression".into();
                } else if let Some(target) = local {
                    // Never turn a stale variable click into an evaluation.
                    let found = self
                        .state
                        .variables
                        .iter()
                        .zip(&self.handles)
                        .find(|(v, _)| target != 0 && v.target == target && v.name == expression);
                    if let Some((v, handle)) = found {
                        root.rows.push(self.hover.row(
                            v.name.clone(),
                            v.value.clone(),
                            v.kind.clone(),
                            0,
                            handle.reference,
                            VariableTree {
                                named: v.tree.named,
                                indexed: v.tree.indexed,
                                lazy: v.tree.lazy,
                                ..Default::default()
                            },
                        ));
                    } else {
                        root.error = "Variable is no longer visible".into();
                    }
                } else if self.state.supports_hover {
                    self.hover.evaluated = true;
                    root.pending = true;
                    self.request(
                        "evaluate",
                        json!({"expression":expression,"context":"hover","frameId":at.frame}),
                        Pending::Hover(Lookup {
                            since: Instant::now(),
                            count: 0,
                            at,
                            token,
                            parent: None,
                        }),
                    );
                } else {
                    root.error = "Adapter does not support hover evaluation".into();
                }
                if expression.len() <= MAX_EXPRESSION {
                    root.expression = expression;
                }
                self.state.hover = Some(root);
            }
            Control::HoverTree {
                at,
                token,
                key,
                action,
            } if self.hover_frame(at) && self.hover.at == Some(at) => {
                self.hover_tree(at, token, key, action);
            }
            _ => {}
        }
    }

    fn hover_tree(&mut self, at: PausedAt, token: u64, key: u64, action: VariableAction) {
        let Some(tree) = self.state.hover.as_mut().filter(|h| h.token == token) else {
            return;
        };
        let Some(i) = tree
            .rows
            .iter()
            .position(|r| r.tree.key == key && r.allows(action))
        else {
            return;
        };
        let target = tree.rows[i].target;
        let Some((reference, cursor)) = self.hover.references.get_mut(&target) else {
            return;
        };
        let count = MAX_CHILDREN.min(MAX_ROWS.saturating_sub(tree.rows.len()));
        let row = &mut tree.rows[i];
        row.tree.key = inspect::token();
        row.tree.error.clear();
        if action == VariableAction::Toggle && row.expanded {
            cursor.reset();
            let depth = row.depth;
            row.expanded = false;
            row.tree.loaded = 0;
            row.tree.loading = false;
            row.tree.more = false;
            let n = tree.rows[i + 1..]
                .iter()
                .take_while(|r| r.depth > depth)
                .count();
            for child in tree.rows.drain(i + 1..i + 1 + n) {
                self.hover.references.remove(&child.target);
            }
            self.pending.retain(|_, p| {
                !matches!(p,Pending::Hover(Lookup{parent:Some(id),..})
                if *id==target || !self.hover.references.contains_key(id))
            });
            tree.pending = self
                .pending
                .values()
                .any(|p| matches!(p, Pending::Hover(_)));
            return;
        }
        if !row.tree.lazy && count == 0 {
            row.tree.error = "Collapse a branch to load more items".into();
            return;
        }
        if self
            .pending
            .values()
            .filter(|p| matches!(p, Pending::Hover(_)))
            .count()
            >= MAX_PENDING
        {
            row.tree.error = "Too many requests. Retry shortly.".into();
            return;
        }
        let mut args = json!({"variablesReference":*reference});
        if !row.tree.lazy {
            row.expanded = true;
            if !cursor.unpaged {
                args["start"] = json!(row.tree.loaded);
                args["count"] = json!(count);
            }
        }
        row.tree.loading = true;
        tree.pending = true;
        self.request(
            "variables",
            args,
            Pending::Hover(Lookup {
                since: Instant::now(),
                count,
                at,
                token,
                parent: Some(target),
            }),
        );
    }

    pub(super) fn hover_reply(&mut self, query: Lookup, result: Result<&Value, &str>) {
        if self.hover.at != Some(query.at) || !self.hover_frame(query.at) {
            return;
        }
        let Some(tree) = self.state.hover.as_mut().filter(|h| h.token == query.token) else {
            return;
        };
        tree.pending = self
            .pending
            .values()
            .any(|p| matches!(p, Pending::Hover(_)));
        let result = if query.since.elapsed() >= TIMEOUT {
            Err("Hover request timed out")
        } else {
            result
        };
        let Some(target) = query.parent else {
            match result {
                Ok(body) if body["result"].is_string() => {
                    let row = self.hover.row(
                        tree.expression.clone(),
                        label(&body["result"]),
                        label(&body["type"]),
                        0,
                        variables::reference(body),
                        variables::tree(body),
                    );
                    let auto = row.tree.lazy.then_some(row.tree.key);
                    tree.rows.push(row);
                    if let Some(key) = auto {
                        // Only an explicitly supported DAP hover evaluation can
                        // request follow-up resolution. Cached locals stay lazy.
                        self.hover_tree(query.at, query.token, key, VariableAction::Evaluate);
                    }
                }
                Ok(_) => tree.error = "Missing hover result".into(),
                Err(error) => tree.error = error.chars().take(256).collect(),
            }
            return;
        };
        let Some(i) = tree
            .rows
            .iter()
            .position(|v| v.target == target && v.tree.loading)
        else {
            return;
        };
        let row = &mut tree.rows[i];
        row.tree.key = inspect::token();
        row.tree.loading = false;
        let lazy = row.tree.lazy;
        let items = result.and_then(|v| v["variables"].as_array().ok_or("Invalid hover children"));
        let reply = items.and_then(|items| self.hover.apply(tree, i, items, query.count));
        match reply {
            Ok(Some(key)) => self.hover_tree(query.at, query.token, key, VariableAction::Toggle),
            Ok(None) => {}
            Err(error) => {
                let row = &mut tree.rows[i];
                if !lazy && let Some((_, cursor)) = self.hover.references.get_mut(&target) {
                    cursor.reject(error);
                }
                row.expanded = row.tree.loaded != 0;
                row.tree.error = if error.trim().is_empty() {
                    "Unable to load hover value".into()
                } else {
                    error.chars().take(256).collect()
                };
            }
        }
    }

    pub(super) fn hover_tick(&mut self) -> bool {
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(&id, p)| match p {
                Pending::Hover(q) if q.since.elapsed() >= TIMEOUT => Some(id),
                _ => None,
            })
            .collect();
        for id in &expired {
            if let Some(Pending::Hover(q)) = self.pending.remove(id) {
                self.hover_reply(q, Err("Hover request timed out"));
            }
        }
        !expired.is_empty()
    }
}

impl State {
    fn apply(
        &mut self,
        tree: &mut Hover,
        i: usize,
        items: &[Value],
        count: usize,
    ) -> Result<Option<u64>, &'static str> {
        let row = &tree.rows[i];
        let target = row.target;
        if row.tree.lazy {
            let [item] = items else {
                return Err("Expected a single lazy value");
            };
            let value = if item["value"].is_string() {
                &item["value"]
            } else {
                &item["result"]
            };
            if !value.is_string() || item["presentationHint"]["lazy"] == true {
                return Err("The adapter did not resolve this value");
            }
            let kind = if row.kind.is_empty() {
                label(&item["type"])
            } else {
                row.kind.clone()
            };
            self.references.remove(&target);
            let next = self.row(
                row.name.clone(),
                label(value),
                kind,
                row.depth,
                variables::reference(item),
                variables::tree(item),
            );
            let expand = next.expandable.then_some(next.tree.key);
            tree.rows[i] = next;
            return Ok(expand);
        }
        let depth = row.depth + 1;
        let (_, cursor) = self
            .references
            .get_mut(&target)
            .ok_or("Unknown hover row")?;
        let mut next = cursor.clone();
        let (values, more) =
            next.read(items, row.tree.loaded, count, variables::total(&row.tree))?;
        if values.iter().any(|v| !v["value"].is_string()) {
            return Err("Invalid hover children");
        }
        if values.len() + tree.rows.len() > MAX_ROWS {
            return Err("Collapse a branch to load more items");
        }
        *cursor = next;
        let end = i
            + 1
            + tree.rows[i + 1..]
                .iter()
                .take_while(|v| v.depth >= depth)
                .count();
        let parent = &mut tree.rows[i];
        parent.tree.more = more;
        parent.tree.loaded += values.len();
        if parent.tree.loaded == 0 {
            parent.expanded = false;
            parent.expandable = false;
            self.references.remove(&target);
        }
        let children = values.iter().map(|v| {
            self.row(
                label(&v["name"]),
                label(&v["value"]),
                label(&v["type"]),
                depth,
                variables::reference(v),
                variables::tree(v),
            )
        });
        tree.rows.splice(end..end, children);
        Ok(None)
    }
}
#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;

    fn paused(enabled: bool) -> Session {
        let mut s = fixture();
        s.initialize();
        s.answer("initialize", json!({"supportsEvaluateForHovers":enabled}));
        s.answer("launch", json!({}));
        s.stopped(3);
        s.answer("stackTrace", json!({"stackFrames":[{"id":7},{"id":8}]}));
        s.answer(
            "scopes",
            json!({"scopes":[{"name":"Locals","variablesReference":20}]}),
        );
        s.answer(
            "variables",
            json!({"variables":[
                {"name":"point","type":"Point","value":"(2,3)","variablesReference":41},
                {"name":"x","type":"i32","value":"2","variablesReference":0}
            ]}),
        );
        s
    }

    fn open(s: &mut Session, token: u64, name: &str, local: Option<u64>) {
        s.control(Control::Hover {
            at: s.state.paused_at().unwrap(),
            token,
            expression: name.into(),
            local,
        });
    }

    fn tree(s: &Session) -> &Hover {
        s.state.hover.as_ref().unwrap()
    }

    fn step(s: &mut Session, index: usize, action: VariableAction) {
        let h = tree(s);
        s.control(Control::HoverTree {
            at: s.state.paused_at().unwrap(),
            token: h.token,
            key: h.rows[index].tree.key,
            action,
        });
    }

    #[test]
    fn lazy_hover_preserves_names_and_more_rejects_old_key_and_repeated_pages() {
        let mut s = paused(true);
        open(&mut s, 1, "obj.member", None);
        s.answer(
            "evaluate",
            json!({"result":"…","presentationHint":{"lazy":true},"variablesReference":60}),
        );
        let solve = s.take("variables");
        assert_eq!(solve["arguments"], json!({"variablesReference":60}));
        s.reply(solve,json!({"variables":[{"name":"alias","value":"object","variablesReference":61,"indexedVariables":65}]}));
        let batch=(0..64).map(|i|json!({"name":"field","value":i.to_string(),"variablesReference":62,"presentationHint":{"lazy":true}})).collect::<Vec<_>>();
        s.answer("variables", json!({"variables":batch}));
        assert_eq!(tree(&s).rows[0].name, "obj.member");
        assert_eq!(tree(&s).rows[0].tree.loaded, 64);
        assert!(tree(&s).rows[0].tree.more && s.outbox.is_empty());
        step(&mut s, 2, VariableAction::Evaluate);
        s.answer(
            "variables",
            json!({"variables":[{"name":"tmp","value":"resolved"}]}),
        );
        assert!(tree(&s).rows[1].tree.lazy);
        assert_eq!(tree(&s).rows[2].value, "resolved");
        assert_eq!(tree(&s).rows[2].name, "field");
        let key = tree(&s).rows[0].tree.key;
        step(&mut s, 0, VariableAction::More);
        let req = s.take("variables");
        assert_eq!(req["arguments"]["start"], 64);
        s.reply(req, json!({"variables":batch}));
        assert!(tree(&s).rows[0].tree.error.contains("repeated"));
        assert_eq!(tree(&s).rows.len(), 65);
        s.control(Control::HoverTree {
            at: s.state.paused_at().unwrap(),
            token: 1,
            key,
            action: VariableAction::Retry,
        });
        assert!(s.outbox.is_empty());
        step(&mut s, 0, VariableAction::Retry);
        s.answer(
            "variables",
            json!({"variables":[{"name":"last","value":"64"}]}),
        );
        assert_eq!(tree(&s).rows[65].value, "64");
        assert!(!tree(&s).rows[0].tree.more);
    }

    #[test]
    fn local_lazy_hover_requires_user_action_and_expired_requests_cannot_mutate_it() {
        let mut s = paused(false);
        s.state.variables[1].tree.lazy = true;
        let local = s.state.variables[1].target;
        open(&mut s, 2, "point", Some(local));
        assert!(tree(&s).rows[0].tree.lazy && s.outbox.is_empty());
        step(&mut s, 0, VariableAction::Evaluate);
        let late = s.take("variables");
        for p in s.pending.values_mut() {
            if let Pending::Hover(q) = p {
                q.since -= TIMEOUT;
            }
        }
        assert!(s.hover_tick());
        assert!(tree(&s).rows[0].tree.error.contains("timed out"));
        assert!(!tree(&s).pending);
        step(&mut s, 0, VariableAction::Retry);
        s.reply(late, json!({"variables":[{"value":"stale"}]}));
        assert!(tree(&s).pending);
        s.answer("variables", json!({"variables":[{"value":"fresh"}]}));
        assert_eq!(tree(&s).rows[0].value, "fresh");
        assert!(s.state.variables[1].tree.lazy);
        assert!(!tree(&s).rows[0].tree.lazy);
    }

    fn toggle(s: &mut Session, target: u64) {
        let key = tree(s)
            .rows
            .iter()
            .find(|r| r.target == target)
            .map_or(0, |v| v.tree.key);
        s.control(Control::HoverTree {
            at: s.state.paused_at().unwrap(),
            token: tree(s).token,
            key,
            action: VariableAction::Toggle,
        });
    }

    #[test]
    fn local_hover_uses_its_own_tree_without_evaluating() {
        let mut s = paused(false);
        let variables = s.state.variables.clone();
        let local = variables[1].target;
        open(&mut s, 1, "point", Some(local));
        let root = tree(&s).rows[0].clone();
        assert_eq!(root.depth, 0);
        assert_eq!(root.value, "(2,3)");
        assert_eq!(root.kind, "Point");
        assert_ne!(local, root.target);
        toggle(&mut s, local);
        assert!(s.outbox.is_empty());
        toggle(&mut s, root.target);
        let request = s.take("variables");
        assert_eq!(request["arguments"]["variablesReference"], 41);
        assert!(tree(&s).pending);
        s.reply(
            request,
            json!({"variables":[{"name":"inner","value":"…","variablesReference":42}]}),
        );
        let inner = tree(&s).rows[1].target;
        toggle(&mut s, inner);
        let late = s.take("variables");
        toggle(&mut s, root.target);
        assert!(!tree(&s).pending);
        s.reply(late, json!({"variables":[{"name":"late","value":"3"}]}));
        toggle(&mut s, inner);
        assert!(s.outbox.is_empty());
        let mut root = root;
        assert_ne!(root.tree.key, tree(&s).rows[0].tree.key);
        root.tree.key = tree(&s).rows[0].tree.key;
        assert_eq!(tree(&s).rows, vec![root]);
        assert_eq!(s.state.variables, variables);
    }

    #[test]
    fn rejects_evaluation_without_permission_and_never_evaluates_stale_locals() {
        let mut s = paused(false);
        open(&mut s, 1, "point.x", None);
        assert!(!tree(&s).error.is_empty());
        s.receive(json!({"type":"event","event":"capabilities",
            "body":{"capabilities":{"supportsEvaluateForHovers":true}}}))
            .unwrap();
        assert!(s.state.supports_hover);
        let local = s.state.variables[1].target;
        open(&mut s, 2, "x", Some(local));
        assert!(!tree(&s).error.is_empty());
        s.toggle_variable(0);
        open(&mut s, 3, "point", Some(local));
        assert!(!tree(&s).error.is_empty());
        for text in [
            "", ".", "a.", ".b", "a..b", "1a", "a.1", "a b", "x[0]", "y()", "a=b", "x->y", "x\0",
        ] {
            open(&mut s, 4, text, None);
            assert!(!tree(&s).error.is_empty());
        }
        open(&mut s, 5, &"x".repeat(MAX_EXPRESSION + 1), None);
        assert!(s.outbox.is_empty());
    }

    #[test]
    fn evaluation_is_frame_scoped_and_superseded_or_cancelled_replies_are_ignored() {
        let mut s = paused(true);
        open(&mut s, 1, "old", None);
        let old = s.take("evaluate");
        open(&mut s, 2, "_数据2.横坐标", None);
        let request = s.take("evaluate");
        assert_eq!(
            request["arguments"],
            json!({"frameId":7,"expression":"_数据2.横坐标","context":"hover"})
        );
        s.control(Control::HoverClear(1));
        s.reply(old, json!({"result":"stale"}));
        assert!(tree(&s).pending && tree(&s).rows.is_empty());
        s.reply(
            request,
            json!({"result":"42","type":"i64","variablesReference":81}),
        );
        let row = tree(&s).rows[0].clone();
        assert_eq!(row.name, "_数据2.横坐标");
        assert_eq!(row.value, "42");
        assert!(!tree(&s).pending && row.expandable);
        toggle(&mut s, row.target);
        let children = s.take("variables");
        s.control(Control::HoverClear(2));
        s.reply(children, json!({"variables":[]}));
        assert!(s.state.hover.is_none());

        let at = s.state.paused_at().unwrap();
        open(&mut s, 3, "point", None);
        let late = s.take("evaluate");
        s.control(Control::Frame(8));
        s.answer("scopes", json!({"scopes":[]}));
        s.reply(late, json!({"result":"wrong frame"}));
        s.control(Control::Hover {
            at,
            token: 4,
            expression: "stale".into(),
            local: None,
        });
        assert!(s.state.hover.is_none() && s.outbox.is_empty());
        open(&mut s, 5, "point", None);
        let late = s.take("evaluate");
        s.control(Control::Continue);
        s.reply(late, json!({"result":"stale"}));
        open(&mut s, 6, "point", None);
        assert!(s.state.hover.is_none());
        s.answer("continue", json!({}));
        assert!(s.outbox.is_empty());
    }

    #[test]
    fn errors_are_local_and_capability_revocation_invalidates_only_evaluation() {
        let mut s = paused(true);
        let info = s.state.info.clone();
        open(&mut s, 1, "missing", None);
        let request = s.take("evaluate");
        s.receive(
            json!({"type":"response","request_seq":request["seq"],"success":false,
            "command":"evaluate","message":"unknown name"}),
        )
        .unwrap();
        assert!(tree(&s).error.contains("unknown name"));
        assert!(!tree(&s).pending && tree(&s).rows.is_empty());
        assert_eq!(s.state.info, info);
        open(&mut s, 2, "another", None);
        let late = s.take("evaluate");
        let revoke = json!({"type":"event","event":"capabilities",
            "body":{"capabilities":{"supportsEvaluateForHovers":false}}});
        s.receive(revoke.clone()).unwrap();
        s.reply(late, json!({"result":"ignored"}));
        assert!(s.state.hover.is_none());
        let local = s.state.variables[2].target;
        open(&mut s, 3, "x", Some(local));
        s.receive(revoke).unwrap();
        assert_eq!(tree(&s).rows[0].value, "2");
        assert!(!tree(&s).rows[0].expandable);
    }

    #[test]
    fn repeated_references_and_oversized_or_malformed_children_are_bounded() {
        let mut s = paused(true);
        open(&mut s, 1, "root", None);
        s.answer(
            "evaluate",
            json!({"result":"object","variablesReference":41}),
        );
        let root = tree(&s).rows[0].target;
        toggle(&mut s, root);
        s.answer("variables", json!({}));
        assert!(!tree(&s).rows[0].expanded && !tree(&s).rows[0].tree.error.is_empty());
        let cycle = json!({"name":"self","value":"object","variablesReference":41});
        for depth in 0..MAX_DEPTH {
            let parent = tree(&s).rows[depth].target;
            toggle(&mut s, parent);
            s.answer("variables", json!({"variables":[cycle]}));
        }
        assert!(!tree(&s).rows[MAX_DEPTH].expandable);
        toggle(&mut s, root);
        toggle(&mut s, root);
        let oversized = json!({"variables":vec![cycle.clone(); MAX_ROWS + 10]});
        s.answer("variables", oversized.clone());
        assert_eq!(tree(&s).rows.len(), MAX_CHILDREN + 1);
        let first = tree(&s).rows[1].target;
        let second = tree(&s).rows[2].target;
        toggle(&mut s, first);
        toggle(&mut s, second);
        let one = s.take("variables");
        let two = s.take("variables");
        s.reply(two, oversized.clone());
        assert!(tree(&s).pending);
        s.reply(one, oversized);
        assert!(!tree(&s).pending);
        assert_eq!(tree(&s).rows.len(), 1 + MAX_CHILDREN * 3);
        assert!(tree(&s).rows[1].expanded && tree(&s).rows[1].tree.more);
        // Fill the remaining capacity with direct pages of the root.
        while tree(&s).rows.len() < MAX_ROWS {
            let before = tree(&s).rows.len();
            step(&mut s, 0, VariableAction::More);
            s.answer(
                "variables",
                json!({"variables":vec![cycle.clone();MAX_ROWS+10]}),
            );
            assert!(tree(&s).rows.len() > before);
        }
        step(&mut s, 0, VariableAction::More);
        assert!(tree(&s).rows[0].tree.error.contains("Collapse"));
        assert!(s.outbox.is_empty());
    }
}
