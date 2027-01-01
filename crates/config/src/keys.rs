//! User bindings are scoped to the code editor. Only allow commands from the
//! native registry. The host explicitly opts commands into positional arguments.
//! This file is read from the user profile, never the workspace.
use serde_json::Value;
use std::sync::Arc;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Bindings {
    rules: BTreeMap<String, Vec<Binding>>,
    pending: Option<(String, Instant)>,
}

#[derive(Clone, Copy, Default)]
pub struct Context {
    pub editor_text_focus: bool,
    pub parameter_hints_visible: bool,
    pub parameter_hints_multiple_signatures: bool,
    pub editor_has_signature_help_provider: bool,
}

/// The supported language is a conjunction of optional, possibly negated
/// boolean checks. Reject an unknown term instead of weakening the binding.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct When {
    focus: Option<bool>,
    visible: Option<bool>,
    multiple: Option<bool>,
    provider: Option<bool>,
}

impl When {
    fn parse(value: Option<&Value>) -> Option<Self> {
        let mut when = Self::default();
        let Some(value) = value else {
            return Some(when);
        };
        for term in value.as_str()?.split("&&").map(str::trim) {
            let (name, required) = match term.strip_prefix('!') {
                Some(name) => (name.trim_start(), false),
                None => (term, true),
            };
            let condition = match name {
                "editorTextFocus" => &mut when.focus,
                "parameterHintsVisible" => &mut when.visible,
                "parameterHintsMultipleSignatures" => &mut when.multiple,
                "editorHasSignatureHelpProvider" => &mut when.provider,
                _ => return None,
            };
            if condition
                .replace(required)
                .is_some_and(|old| old != required)
            {
                return None;
            }
        }
        Some(when)
    }

    fn matches(self, context: Context) -> bool {
        self.focus.is_none_or(|v| v == context.editor_text_focus)
            && self
                .visible
                .is_none_or(|v| v == context.parameter_hints_visible)
            && self
                .multiple
                .is_none_or(|v| v == context.parameter_hints_multiple_signatures)
            && self
                .provider
                .is_none_or(|v| v == context.editor_has_signature_help_provider)
    }
}

struct Binding {
    command: String,
    args: Option<Arc<[Value]>>,
    when: When,
}

impl Binding {
    fn dispatch(&self) -> Dispatch {
        match &self.args {
            None => Dispatch::Command(self.command.clone()),
            Some(args) => Dispatch::WithArgs(self.command.clone(), args.clone()),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Dispatch {
    Pass,
    Prefix(String),
    Command(String),
    WithArgs(String, Arc<[Value]>),
    Cancelled,
}

fn canonical(part: &str, when: When) -> Option<String> {
    let mut pieces = part.split('+');
    let key = match pieces.next_back()? {
        "arrowup" => "up",
        "arrowdown" => "down",
        "esc" => "escape",
        key => key,
    };
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    for m in pieces {
        match m {
            "ctrl" if !ctrl => ctrl = true,
            "alt" if !alt => alt = true,
            "shift" if !shift => shift = true,
            _ => return None,
        }
    }
    let function = key
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=12).contains(&n) && key == format!("f{n}"));
    let modified = ctrl || alt;
    let text = key == "space" || key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric();
    let navigation = matches!(key, "up" | "down" | "escape")
        && (modified || when.visible == Some(true) || when.multiple == Some(true));
    if !(function || modified && text || navigation) {
        return None;
    }
    Some(format!(
        "{}{}{}{}",
        if ctrl { "ctrl+" } else { "" },
        if alt { "alt+" } else { "" },
        if shift { "shift+" } else { "" },
        key
    ))
}

impl Bindings {
    pub fn parse(source: &str, known: impl Fn(&str) -> bool) -> Result<Self, String> {
        Self::parse_with_args(source, known, |_| false)
    }

    pub fn parse_with_args(
        source: &str,
        known: impl Fn(&str) -> bool,
        accepts_args: impl Fn(&str) -> bool,
    ) -> Result<Self, String> {
        let data = super::jsonc(source)?;
        let rows = data.as_array().ok_or("Expected a keybinding array")?;
        let mut rules: BTreeMap<String, Vec<Binding>> = BTreeMap::new();
        for (idx, row) in rows.iter().enumerate() {
            let at = idx + 1;
            let when = When::parse(row.get("when"))
                .ok_or_else(|| format!("Binding {at} · unsupported or invalid when condition"))?;
            let command = row["command"]
                .as_str()
                .ok_or_else(|| format!("Binding {at} · unknown command"))?;
            let args = match row.get("args") {
                Some(Value::Array(values)) if accepts_args(command) => {
                    Some(Arc::from(values.as_slice()))
                }
                Some(_) => return Err(format!("Binding {at} · unexpected command arguments")),
                None if known(command) => None,
                None => {
                    return Err(format!(
                        "Binding {at} · unknown command or missing arguments"
                    ));
                }
            };
            let key = row["key"].as_str().unwrap_or_default().to_ascii_lowercase();
            let parts = key
                .split_whitespace()
                .map(|part| canonical(part, when))
                .collect::<Option<Vec<_>>>()
                .filter(|v| (1..=2).contains(&v.len()) && !v.get(1).is_some_and(|k| k == "escape"))
                .ok_or_else(|| format!("Binding {at} · expected one or two shortcuts"))?;
            let shortcut = parts.join(" ");
            if (parts.len() == 2 && rules.contains_key(&parts[0]))
                || (parts.len() == 1
                    && rules
                        .keys()
                        .any(|k: &String| k.starts_with(&format!("{shortcut} "))))
            {
                return Err(format!("Binding {at} · ambiguous chord prefix"));
            }
            let candidates = rules.entry(shortcut).or_default();
            if when == When::default() {
                candidates.clear();
            } else {
                candidates.retain(|old| old.when != when);
            }
            candidates.push(Binding {
                command: command.to_owned(),
                args,
                when,
            });
        }
        Ok(Self {
            rules,
            pending: None,
        })
    }
    pub fn shortcut(&self, command: &str) -> Option<&str> {
        self.rules
            .iter()
            .find(|(_, rules)| {
                rules
                    .iter()
                    .any(|cmd| cmd.command == command && cmd.args.is_none())
            })
            .map(|(key, _)| key.as_str())
    }
    pub fn cancel(&mut self) {
        self.pending = None
    }
    pub fn dispatch(&mut self, key: &str, now: Instant) -> Dispatch {
        self.dispatch_with_context(
            key,
            now,
            Context {
                editor_text_focus: true,
                ..Context::default()
            },
        )
    }

    pub fn dispatch_with_context(&mut self, key: &str, now: Instant, context: Context) -> Dispatch {
        self.dispatch_filtered(key, now, context, |_| true)
    }

    /// A nested editor can expose a smaller command set. Its prefix lookup
    /// must apply the same restriction as the final command lookup.
    pub fn dispatch_filtered(
        &mut self,
        key: &str,
        now: Instant,
        context: Context,
        allowed: impl Fn(&str) -> bool,
    ) -> Dispatch {
        let matches = |rule: &Binding| rule.when.matches(context) && allowed(&rule.command);
        let resolve = |key: &str| {
            self.rules
                .get(key)?
                .iter()
                .rev()
                .find(|r| matches(r))
                .map(Binding::dispatch)
        };
        if let Some((first, at)) = self.pending.take()
            && now.saturating_duration_since(at) < Duration::from_secs(3)
        {
            if key == "escape" {
                return Dispatch::Cancelled;
            }
            if let Some(dispatch) = resolve(&format!("{first} {key}")) {
                return dispatch;
            }
        }
        if let Some(dispatch) = resolve(key) {
            return dispatch;
        }
        if self.rules.iter().any(|(shortcut, rules)| {
            shortcut
                .strip_prefix(key)
                .is_some_and(|r| r.starts_with(' '))
                && rules.iter().any(matches)
        }) {
            self.pending = Some((key.to_owned(), now));
            return Dispatch::Prefix(key.to_owned());
        }
        Dispatch::Pass
    }
    pub fn active(&self) -> bool {
        !self.rules.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_matching_rule_wins_without_erasing_a_fallback() {
        let mut keys = Bindings::parse(
            r#"[
                {"key":"f8","command":"fallback"},
                {"key":"f8","command":"start","when":"editorTextFocus && !parameterHintsVisible && editorHasSignatureHelpProvider"},
                {"key":"f8","command":"close","when":"parameterHintsVisible"},
                {"key":"f8","command":"next","when":"parameterHintsVisible&&parameterHintsMultipleSignatures"},
                {"key":"f9","command":"old"},
                {"key":"f9","command":"new"},
                {"key":"f10","command":"absent","when":"! editorHasSignatureHelpProvider"}
            ]"#,
            |_| true,
        ).unwrap();
        let now = Instant::now();
        let mut context = Context::default();
        let mut dispatch = |ctx| keys.dispatch_with_context("f8", now, ctx);
        assert_eq!(dispatch(context), Dispatch::Command("fallback".into()));
        context.editor_has_signature_help_provider = true;
        assert_eq!(dispatch(context), Dispatch::Command("fallback".into()));
        context.editor_text_focus = true;
        assert_eq!(dispatch(context), Dispatch::Command("start".into()));
        context.parameter_hints_visible = true;
        assert_eq!(dispatch(context), Dispatch::Command("close".into()));
        context.parameter_hints_multiple_signatures = true;
        assert_eq!(dispatch(context), Dispatch::Command("next".into()));
        assert_eq!(
            keys.dispatch_with_context("f10", now, context),
            Dispatch::Pass
        );
        assert_eq!(
            keys.dispatch("f10", now),
            Dispatch::Command("absent".into())
        );
        assert_eq!(keys.dispatch("f9", now), Dispatch::Command("new".into()));
        assert_eq!(keys.shortcut("old"), None);
    }

    #[test]
    fn hint_shortcuts_normalize_names_but_do_not_capture_unscoped_navigation() {
        let mut keys = Bindings::parse(
            r#"[
                {"key":"ArrowDown","command":"next","when":"parameterHintsVisible"},
                {"key":"Esc","command":"close","when":"parameterHintsVisible"},
                {"key":"shift+ctrl+space","command":"trigger","when":"!parameterHintsVisible"},
                {"key":"alt+up","command":"previous","when":"parameterHintsMultipleSignatures"}
            ]"#,
            |_| true,
        )
        .unwrap();
        let now = Instant::now();
        let visible = Context {
            editor_text_focus: true,
            parameter_hints_visible: true,
            parameter_hints_multiple_signatures: true,
            ..Context::default()
        };
        assert_eq!(
            keys.dispatch("ctrl+shift+space", now),
            Dispatch::Command("trigger".into())
        );
        for (key, cmd) in [
            ("down", "next"),
            ("escape", "close"),
            ("alt+up", "previous"),
        ] {
            assert_eq!(keys.dispatch(key, now), Dispatch::Pass);
            assert_eq!(
                keys.dispatch_with_context(key, now, visible),
                Dispatch::Command(cmd.into())
            );
        }
        for key in ["up", "arrowdown", "esc", "space", "shift+space"] {
            let file = serde_json::json!([{"key":key,"command":"a","when":"editorTextFocus"}]);
            assert!(Bindings::parse(&file.to_string(), |_| true).is_err());
        }
    }

    #[test]
    fn conditional_chords_check_both_steps_and_preserve_prefix_conflicts() {
        let mut keys = Bindings::parse(
            r#"[{"key":"ctrl+k f7","command":"next","when":"parameterHintsVisible && !parameterHintsMultipleSignatures"}]"#,
            |_| true,
        ).unwrap();
        let now = Instant::now();
        let visible = Context {
            parameter_hints_visible: true,
            ..Context::default()
        };
        assert_eq!(keys.dispatch("ctrl+k", now), Dispatch::Pass);
        assert_eq!(
            keys.dispatch_with_context("ctrl+k", now, visible),
            Dispatch::Prefix("ctrl+k".into())
        );
        assert_eq!(keys.dispatch("f7", now), Dispatch::Pass);
        assert_eq!(
            keys.dispatch_with_context("f7", now, visible),
            Dispatch::Pass
        );
        keys.dispatch_with_context("ctrl+k", now, visible);
        assert_eq!(
            keys.dispatch_with_context("f7", now, visible),
            Dispatch::Command("next".into())
        );
        let single = r#"{"key":"ctrl+k","command":"a","when":"!parameterHintsVisible"}"#;
        let chord = r#"{"key":"ctrl+k f7","command":"b","when":"parameterHintsVisible"}"#;
        for text in [format!("[{single},{chord}]"), format!("[{chord},{single}]")] {
            assert!(Bindings::parse(&text, |_| true).is_err());
        }
    }

    #[test]
    fn unknown_conditions_and_malformed_conjunctions_reject_the_whole_file() {
        for when in [
            "",
            "editorTextFocus &&",
            "&& parameterHintsVisible",
            "!!parameterHintsVisible",
            "editorTextFocus || parameterHintsVisible",
            "editorTextFocus && terminalFocus",
            "parameterHintsVisible == true",
            "parameterHintsVisible && !parameterHintsVisible",
        ] {
            let file = serde_json::json!([
                {"key":"f1","command":"a"},
                {"key":"f2","command":"b","when":when},
            ]);
            assert!(
                Bindings::parse(&file.to_string(), |_| true).is_err(),
                "{when}"
            );
        }
        assert!(Bindings::parse(r#"[{"key":"f1","command":"a","when":true}]"#, |_| true).is_err());
    }

    #[test]
    fn chords_match_cancel_and_expire() {
        let mut keys = Bindings::parse(
            r#"[{"key":"Ctrl+K Ctrl+D","command":"format"},{"key":"F8","command":"symbols"}]"#,
            |_| true,
        )
        .unwrap();
        let t = Instant::now();
        assert!(matches!(keys.dispatch("ctrl+k", t), Dispatch::Prefix(_)));
        assert_eq!(
            keys.dispatch("ctrl+d", t),
            Dispatch::Command("format".into())
        );
        keys.dispatch("ctrl+k", t);
        assert_eq!(keys.dispatch("escape", t), Dispatch::Cancelled);
        keys.dispatch("ctrl+k", t);
        assert_eq!(
            keys.dispatch("ctrl+d", t + Duration::from_secs(4)),
            Dispatch::Pass
        );
        assert_eq!(keys.dispatch("f8", t), Dispatch::Command("symbols".into()));
    }
    #[test]
    fn only_explicitly_enabled_commands_receive_positional_args() {
        let known = |id: &str| id == "open";
        let accepts = |id: &str| id == "locations";
        let input = r#"[{"key":"Ctrl+K F12","command":"locations","args":[1,{"column":2}]}]"#;
        assert!(Bindings::parse(input, |_| true).is_err());
        for row in [
            r#"[{"key":"F12","command":"open","args":[]}]"#,
            r#"[{"key":"F12","command":"locations","args":{}}]"#,
            r#"[{"key":"F12","command":"locations"}]"#,
        ] {
            assert!(Bindings::parse_with_args(row, known, accepts).is_err());
        }
        let mut bindings = Bindings::parse_with_args(input, known, accepts).unwrap();
        let now = Instant::now();
        bindings.dispatch("ctrl+k", now);
        let Dispatch::WithArgs(id, values) = bindings.dispatch("f12", now) else {
            panic!("missing arguments")
        };
        assert_eq!(id, "locations");
        assert_eq!(values[1]["column"], 2);
    }

    #[test]
    fn refuses_typing_and_unknown_commands() {
        for key in [
            "x",
            "shift+a",
            "ctrl+foo",
            "f13",
            "ctrl++",
            "ctrl+k ctrl+d ctrl+j",
        ] {
            let text = format!(r#"[{{"key":"{key}","command":"save"}}]"#);
            assert!(Bindings::parse(&text, |_| true).is_err());
        }
        assert!(Bindings::parse(r#"[{"key":"Ctrl+B","command":"shell"}]"#, |_| false).is_err());
    }
}
