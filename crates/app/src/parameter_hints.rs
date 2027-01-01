//! One signature session across the focused editor, split and source previews.
//! A burst keeps its first deadline but always queries the latest position.
use super::*;
use std::time::{Duration, Instant};

const DELAY: Duration = Duration::from_millis(120);

struct Burst {
    deadline: Instant,
    trigger: Option<char>,
    retrigger: bool,
}

pub(in crate::app) struct SignatureInput {
    owner: Surface,
    doc: u64,
    session: u64,
    cursor: (u64, usize, usize),
    previous: Option<Value>,
    announced: Option<String>,
    burst: Option<Burst>,
    active: bool,
}

fn timer(bus: Bus) -> mpsc::Sender<(Instant, u64)> {
    let (tx, rx) = mpsc::channel::<(Instant, u64)>();
    thread::spawn(move || {
        while let Ok(mut next) = rx.recv() {
            loop {
                match rx.recv_timeout(next.0.saturating_duration_since(Instant::now())) {
                    Ok(latest) => next = latest,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        bus.post(Message::SignatureDue(next.1));
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    });
    tx
}

fn trigger_char(typed: Option<&str>, session: &Session, active: bool) -> Option<char> {
    let c = typed?.chars().last()?;
    (session.signature_triggers.iter().any(|s| s.starts_with(c))
        || active
            && session
                .signature_retriggers
                .iter()
                .any(|s| s.starts_with(c)))
    .then_some(c)
}

impl App {
    pub(in crate::app) fn signature_active(&self) -> bool {
        self.services
            .embedded_help
            .as_ref()
            .is_some_and(|h| h.kind == Kind::Signature)
    }
    pub(in crate::app) fn parameter_hint_context(&self) -> (bool, bool, bool) {
        let provider = self
            .help_target(None)
            .and_then(|(_, doc, _)| self.services.session(doc.id))
            .is_some_and(|s| s.can_signature && s.state == "Ready");
        let visible = self.services.embedded_help.as_ref().filter(|h| {
            h.kind == Kind::Signature && h.bounds.is_some() && self.help_current(h).is_some()
        });
        let multiple = visible
            .and_then(|h| signature_content::signature(&h.value, h.selected))
            .is_some_and(|sig| sig.count > 1);
        (visible.is_some(), multiple, provider)
    }
    pub(in crate::app) fn signature_before_input(&self) -> Option<SignatureInput> {
        let (owner, doc, ed) = self.help_target(None)?;
        let s = self.services.session(doc.id)?;
        if !s.can_signature || s.state != "Ready" || ed.selection_count() != 1 {
            return None;
        }
        let h = self
            .services
            .embedded_help
            .as_ref()
            .filter(|h| h.kind == Kind::Signature && self.help_current(h).is_some());
        let burst = h.and_then(|h| {
            let deadline = h.deadline?;
            let ctx = h.context.as_ref()?;
            Some(Burst {
                deadline,
                trigger: ctx["triggerCharacter"]
                    .as_str()
                    .and_then(|s| s.chars().next()),
                retrigger: ctx["isRetrigger"] == true,
            })
        });
        Some(SignatureInput {
            owner,
            doc: doc.id,
            session: s.id,
            cursor: (doc.revision, ed.head, ed.anchor),
            previous: self.embedded_signature_context(),
            announced: h.and_then(|h| h.announced.clone()),
            burst,
            active: h.is_some(),
        })
    }
    pub(in crate::app) fn signature_after_input(
        &mut self,
        before: Option<SignatureInput>,
        typed: Option<&str>,
    ) {
        let Some(before) = before else { return };
        if self.suggesting() || self.embedded_suggestion_active() || self.services.pending.is_some()
        {
            return;
        }
        let Some((owner, d, e)) = self.help_target(None) else {
            return;
        };
        if owner != before.owner
            || d.id != before.doc
            || (d.revision, e.head, e.anchor) == before.cursor
            || e.selection_count() != 1
            || e.head != e.anchor
        {
            return;
        }
        let Some(s) = self
            .services
            .session(d.id)
            .filter(|s| s.id == before.session && s.state == "Ready" && s.can_signature)
        else {
            return;
        };
        let typed = typed.filter(|t| {
            d.revision != before.cursor.0 && !t.is_empty() && d.text[..e.head].ends_with(t)
        });
        let trigger = if self.editor_options.for_doc(d).parameter_hints {
            trigger_char(typed, s, before.active)
        } else {
            None
        };
        if trigger.is_none() && !before.active {
            return;
        }
        let Burst {
            deadline,
            trigger: queued,
            retrigger,
        } = before.burst.unwrap_or_else(|| Burst {
            deadline: Instant::now() + DELAY,
            trigger: None,
            retrigger: before.active,
        });
        let trigger = trigger.or(queued);
        let mut ctx = json!({"triggerKind":if trigger.is_some(){2}else{3},"isRetrigger":retrigger});
        if let Some(c) = trigger {
            ctx["triggerCharacter"] = json!(c)
        }
        if let Some(value) = before.previous {
            ctx["activeSignatureHelp"] = value
        }
        self.dismiss_hover();
        self.dismiss_embedded_help();
        let Some(mut h) = self.help_snapshot(Kind::Signature, None) else {
            return;
        };
        h.announced = before.announced;
        h.context = Some(ctx);
        h.deadline = Some(deadline);
        h.pending.silent = true;
        let token = h.pending.token;
        self.services.embedded_help = Some(h);
        let tx = self
            .services
            .signature_timer
            .get_or_insert_with(|| timer(self.bus.clone()));
        let _ = tx.send((deadline, token));
    }
    pub(in crate::app) fn signature_due(&mut self, token: u64) {
        let Some(h) = self.services.embedded_help.as_mut() else {
            return;
        };
        if h.pending.token != token || h.kind != Kind::Signature || h.deadline.take().is_none() {
            return;
        }
        if self.services.pending.is_some() {
            self.dismiss_embedded_help();
            return;
        }
        let ctx = h.context.clone();
        let _ = self.send_embedded_help(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(win: &WindowApp, root: &Path) -> App {
        let (mut a, _, _) = semantic::preview_fixture(win, root);
        assert!(a.focus_reference_editor(true));
        a.language_event(
            42,
            Event::SignatureTriggers {
                triggers: vec!["(".into()],
                retriggers: vec![",".into()],
            },
        );
        assert_eq!(a.parameter_hint_context(), (false, false, true));
        a
    }
    fn type_text(app: &mut App, text: &str) {
        let prev = app.signature_before_input();
        app.reference_edit(|d, e| e.insert(d, text)).unwrap();
        app.signature_after_input(prev, Some(text));
    }
    fn response() -> Value {
        json!({"signatures":[{"label":"one()"},{"label":null},{"label":"two(a,b)"}]})
    }
    #[test]
    fn signature_alert_tracks_the_argument_without_reannouncing_while_typing() {
        let win = WindowApp::new();
        let tmp = tempfile::tempdir().unwrap();
        let mut a = fixture(&win, tmp.path());
        let response = json!({"signatures":[
            {"label":"fn demo(first)","activeParameter":0,"parameters":[{"label":"first","documentation":"First input"}]},
            {"label":"fn demo(second)","activeParameter":0,"parameters":[{"label":"second"}]}
        ]});
        a.cmd("signature").unwrap();
        let first = a.services.embedded_help.as_ref().unwrap().pending.token;
        assert!(a.embedded_help_reply(42, first, &Ok(response.clone())));
        assert_eq!(
            a.ui.signature_alert.get_untracked().as_deref(),
            Some("first, First input, hint")
        );
        let head = a.reference_editor_model().unwrap().1.head;
        a.act(Action::SignatureCycle(first, true)).unwrap();
        assert_eq!(
            a.ui.signature_alert.get_untracked().as_deref(),
            Some("second, hint")
        );
        assert_eq!(a.reference_editor_model().unwrap().1.head, head);
        type_text(&mut a, "y");
        let next = a.services.embedded_help.as_ref().unwrap().pending.token;
        a.signature_due(next);
        let mut same = response;
        same["activeSignature"] = json!(1);
        assert!(a.embedded_help_reply(42, next, &Ok(same)));
        assert!(a.ui.signature_alert.get_untracked().is_none());
        a.act(Action::SignatureCycle(first, true)).unwrap();
        assert_eq!(
            a.embedded_signature_context().unwrap()["activeSignature"],
            1
        );
        a.act(Action::SignatureCycle(next, false)).unwrap();
        assert_eq!(
            a.ui.signature_alert.get_untracked().as_deref(),
            Some("first, First input, hint")
        );
        a.cmd("closeParameterHints").unwrap();
        assert!(a.ui.signature_alert.get_untracked().is_none());
    }

    #[test]
    fn parameter_hints_coalesce_without_losing_the_first_deadline_or_original_overload() {
        let win = WindowApp::new();
        let tmp = tempfile::tempdir().unwrap();
        let mut a = fixture(&win, tmp.path());
        type_text(&mut a, ",");
        assert!(!a.signature_active());
        type_text(&mut a, "fn(");
        let first = a.services.embedded_help.as_ref().unwrap();
        let deadline = first.deadline.unwrap();
        let token = first.pending.token;
        type_text(&mut a, "中");
        a.signature_due(token);
        let next = a.services.embedded_help.as_ref().unwrap();
        assert_eq!(next.deadline, Some(deadline));
        assert!(!next.sent);
        assert_eq!(
            next.context.as_ref().unwrap(),
            &json!({"triggerKind":2,"triggerCharacter":"(","isRetrigger":false})
        );
        let current = next.pending.token;
        a.signature_due(current);
        assert!(a.embedded_help_reply(42, current, &Ok(response())));
        assert_eq!(a.parameter_hint_context(), (true, true, true));
        a.cmd("showNextParameterHint").unwrap();
        type_text(&mut a, ",");
        let h = a.services.embedded_help.as_ref().unwrap();
        let ctx = h.context.as_ref().unwrap();
        assert_eq!(ctx["triggerCharacter"], ",");
        assert_eq!(ctx["activeSignatureHelp"]["activeSignature"], 2);
        assert_eq!(ctx["isRetrigger"], true);
        let old = h.pending.token;
        a.signature_due(old);
        type_text(&mut a, "x");
        assert!(!a.embedded_help_reply(42, old, &Ok(response())));
        let h = a.services.embedded_help.as_ref().unwrap();
        assert_eq!(h.context.as_ref().unwrap()["triggerKind"], 3);
        assert_eq!(
            h.context.as_ref().unwrap()["activeSignatureHelp"]["activeSignature"],
            2
        );
        let token = h.pending.token;
        a.cmd("closeParameterHints").unwrap();
        a.signature_due(token);
        assert!(!a.signature_active());
    }
    #[test]
    fn manual_invoke_survives_disabled_automatic_hints_and_cycle_off_closes_at_edges() {
        let win = WindowApp::new();
        let tmp = tempfile::tempdir().unwrap();
        let mut a = fixture(&win, tmp.path());
        a.editor_options = editor_options::Settings::read(
            json!({"editor.parameterHints.enabled":false,"editor.parameterHints.cycle":false})
                .as_object()
                .unwrap(),
        );
        type_text(&mut a, "(");
        assert!(!a.signature_active());
        a.cmd("editor.action.triggerParameterHints").unwrap();
        let token = a.services.embedded_help.as_ref().unwrap().pending.token;
        assert!(a.embedded_help_reply(42, token, &Ok(response())));
        a.cmd("showNextParameterHint").unwrap();
        assert_eq!(
            a.embedded_signature_context().unwrap()["activeSignature"],
            2
        );
        a.cmd("showNextParameterHint").unwrap();
        assert!(!a.signature_active());
        a.setup_embedded_help(true);
        a.cmd("showPrevParameterHint").unwrap();
        assert!(!a.signature_active());
    }
    #[test]
    fn parameter_hint_reanchors_during_and_after_split_layout_without_requerying() {
        let win = WindowApp::new();
        let tmp = tempfile::tempdir().unwrap();
        let mut a = fixture(&win, tmp.path());
        a.close_reference();
        a.cmd("split").unwrap();
        a.cmd("signature").unwrap();
        let token = a.services.embedded_help.as_ref().unwrap().pending.token;
        a.bounds.x += 300.;
        a.bounds.width = 380.;
        a.render(false);
        assert!(a.embedded_help_reply(42, token, &Ok(response())));
        let first = a.embedded_help_bounds().unwrap();
        assert!(first.x >= a.bounds.x && first.x + first.width <= a.bounds.x + a.bounds.width);
        a.bounds.x += 90.;
        a.bounds.width = 220.;
        a.render(false);
        let next = a.embedded_help_bounds().unwrap();
        assert!(next.x > first.x && next.x + next.width <= a.bounds.x + a.bounds.width);
        assert_eq!(
            a.services.embedded_help.as_ref().unwrap().pending.token,
            token
        );
        a.focus_pane(false);
        assert!(!a.signature_active());
    }

    #[test]
    fn parameter_hint_ownership_does_not_follow_a_shared_model_into_another_pane() {
        let win = WindowApp::new();
        let tmp = tempfile::tempdir().unwrap();
        let mut a = App::setup_reference_peek(&win, tmp.path());
        a.close_reference();
        a.cmd("split").unwrap();
        assert!(a.panes.right);
        a.setup_embedded_help(true);
        assert!(a.ui.viewport.hover.visible());
        assert!(!a.ui.peer.hover.visible());
        a.focus_pane(false);
        a.render(false);
        assert!(!a.signature_active());
        assert!(!a.ui.viewport.hover.visible());
        assert!(!a.ui.peer.hover.visible());
    }
}
