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

// ============================================================================
// Workbench-wide Context Key Expression Engine (`WhenExpr` & `WorkbenchBindings`)
// ============================================================================

const MAX_EXPR_LEN: usize = 1024;
const MAX_EXPR_TOKENS: usize = 64;
const MAX_EXPR_DEPTH: usize = 16;
const MAX_LITERAL_LEN: usize = 128;
const MAX_IN_ITEMS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoolContextKey {
    EditorTextFocus,
    ParameterHintsVisible,
    ParameterHintsMultipleSignatures,
    EditorHasSignatureHelpProvider,
    ExplorerFocus,
    ScmFocus,
    TerminalFocus,
    ProblemsFocus,
    DebugActive,
    DebugPaused,
    InDebugRepl,
    PeekVisible,
    SuggestWidgetVisible,
    GhostTextVisible,
    InlineDiffVisible,
    InMergeEditor,
    EditorReadonly,
    EditorHasSelection,
    EditorHasMultipleSelections,
}

impl BoolContextKey {
    fn from_ident(name: &str) -> Option<Self> {
        Some(match name {
            "editorTextFocus" => Self::EditorTextFocus,
            "parameterHintsVisible" => Self::ParameterHintsVisible,
            "parameterHintsMultipleSignatures" => Self::ParameterHintsMultipleSignatures,
            "editorHasSignatureHelpProvider" => Self::EditorHasSignatureHelpProvider,
            "explorerFocus" => Self::ExplorerFocus,
            "scmFocus" => Self::ScmFocus,
            "terminalFocus" => Self::TerminalFocus,
            "problemsFocus" => Self::ProblemsFocus,
            "debugActive" => Self::DebugActive,
            "debugPaused" => Self::DebugPaused,
            "inDebugRepl" => Self::InDebugRepl,
            "peekVisible" => Self::PeekVisible,
            "suggestWidgetVisible" => Self::SuggestWidgetVisible,
            "ghostTextVisible" => Self::GhostTextVisible,
            "inlineDiffVisible" => Self::InlineDiffVisible,
            "inMergeEditor" => Self::InMergeEditor,
            "editorReadonly" => Self::EditorReadonly,
            "editorHasSelection" => Self::EditorHasSelection,
            "editorHasMultipleSelections" => Self::EditorHasMultipleSelections,
            _ => return None,
        })
    }

    const fn is_transient_overlay(self) -> bool {
        matches!(
            self,
            Self::ParameterHintsVisible
                | Self::PeekVisible
                | Self::SuggestWidgetVisible
                | Self::GhostTextVisible
                | Self::InlineDiffVisible
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrContextKey {
    EditorLangId,
    ResourceExtname,
    ActivePanel,
}

impl StrContextKey {
    fn from_ident(name: &str) -> Option<Self> {
        Some(match name {
            "editorLangId" => Self::EditorLangId,
            "resourceExtname" => Self::ResourceExtname,
            "activePanel" => Self::ActivePanel,
            _ => return None,
        })
    }
}

/// Snapshot of workbench, panel, debugger, AI-overlay, and editor context keys.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkbenchContext {
    pub editor_text_focus: bool,
    pub parameter_hints_visible: bool,
    pub parameter_hints_multiple_signatures: bool,
    pub editor_has_signature_help_provider: bool,
    pub explorer_focus: bool,
    pub scm_focus: bool,
    pub terminal_focus: bool,
    pub problems_focus: bool,
    pub debug_active: bool,
    pub debug_paused: bool,
    pub in_debug_repl: bool,
    pub peek_visible: bool,
    pub suggest_widget_visible: bool,
    pub ghost_text_visible: bool,
    pub inline_diff_visible: bool,
    pub in_merge_editor: bool,
    pub editor_readonly: bool,
    pub editor_has_selection: bool,
    pub editor_has_multiple_selections: bool,
    pub editor_lang_id: String,
    pub resource_extname: String,
    pub active_panel: String,
}

impl From<Context> for WorkbenchContext {
    fn from(ctx: Context) -> Self {
        Self {
            editor_text_focus: ctx.editor_text_focus,
            parameter_hints_visible: ctx.parameter_hints_visible,
            parameter_hints_multiple_signatures: ctx.parameter_hints_multiple_signatures,
            editor_has_signature_help_provider: ctx.editor_has_signature_help_provider,
            ..Self::default()
        }
    }
}

impl WorkbenchContext {
    pub fn get_bool(&self, key: BoolContextKey) -> bool {
        match key {
            BoolContextKey::EditorTextFocus => self.editor_text_focus,
            BoolContextKey::ParameterHintsVisible => self.parameter_hints_visible,
            BoolContextKey::ParameterHintsMultipleSignatures => {
                self.parameter_hints_multiple_signatures
            }
            BoolContextKey::EditorHasSignatureHelpProvider => {
                self.editor_has_signature_help_provider
            }
            BoolContextKey::ExplorerFocus => self.explorer_focus,
            BoolContextKey::ScmFocus => self.scm_focus,
            BoolContextKey::TerminalFocus => self.terminal_focus,
            BoolContextKey::ProblemsFocus => self.problems_focus,
            BoolContextKey::DebugActive => self.debug_active,
            BoolContextKey::DebugPaused => self.debug_paused,
            BoolContextKey::InDebugRepl => self.in_debug_repl,
            BoolContextKey::PeekVisible => self.peek_visible,
            BoolContextKey::SuggestWidgetVisible => self.suggest_widget_visible,
            BoolContextKey::GhostTextVisible => self.ghost_text_visible,
            BoolContextKey::InlineDiffVisible => self.inline_diff_visible,
            BoolContextKey::InMergeEditor => self.in_merge_editor,
            BoolContextKey::EditorReadonly => self.editor_readonly,
            BoolContextKey::EditorHasSelection => self.editor_has_selection,
            BoolContextKey::EditorHasMultipleSelections => self.editor_has_multiple_selections,
        }
    }

    pub fn get_str(&self, key: StrContextKey) -> &str {
        match key {
            StrContextKey::EditorLangId => &self.editor_lang_id,
            StrContextKey::ResourceExtname => &self.resource_extname,
            StrContextKey::ActivePanel => &self.active_panel,
        }
    }
}

/// Statically type-checked, depth-bounded `when` expression AST supporting
/// `&&`, `||`, `!`, parentheses, `==`, `!=`, `in (...)`, and `not in (...)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WhenExpr {
    Always,
    Bool(BoolContextKey, bool),
    StrNonEmpty(StrContextKey),
    StrEq(StrContextKey, String, bool),
    StrIn(StrContextKey, Vec<String>, bool),
    Not(Box<WhenExpr>),
    And(Box<WhenExpr>, Box<WhenExpr>),
    Or(Box<WhenExpr>, Box<WhenExpr>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ExprToken {
    Ident(String),
    Quoted(String),
    And,
    Or,
    Not,
    Eq,
    Ne,
    LParen,
    RParen,
    Comma,
}

fn lex_when_expr(input: &str) -> Result<Vec<ExprToken>, String> {
    if input.len() > MAX_EXPR_LEN || input.chars().any(char::is_control) {
        return Err("Invalid or oversized when expression".into());
    }
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Empty when expression".into());
    }
    let bytes = trimmed.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if tokens.len() >= MAX_EXPR_TOKENS {
            return Err("When expression exceeds token limit".into());
        }
        match bytes[i] {
            b' ' | b'\t' => i += 1,
            b'(' => {
                tokens.push(ExprToken::LParen);
                i += 1;
            }
            b')' => {
                tokens.push(ExprToken::RParen);
                i += 1;
            }
            b',' => {
                tokens.push(ExprToken::Comma);
                i += 1;
            }
            b'&' if bytes.get(i + 1) == Some(&b'&') => {
                tokens.push(ExprToken::And);
                i += 2;
            }
            b'|' if bytes.get(i + 1) == Some(&b'|') => {
                tokens.push(ExprToken::Or);
                i += 2;
            }
            b'=' if bytes.get(i + 1) == Some(&b'=') => {
                tokens.push(ExprToken::Eq);
                i += 2;
            }
            b'!' if bytes.get(i + 1) == Some(&b'=') => {
                tokens.push(ExprToken::Ne);
                i += 2;
            }
            b'!' => {
                tokens.push(ExprToken::Not);
                i += 1;
            }
            q @ (b'\'' | b'"') => {
                i += 1;
                let mut lit = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == q {
                        i += 1;
                        closed = true;
                        break;
                    }
                    if bytes[i] == b'\\' {
                        i += 1;
                        if i >= bytes.len() {
                            return Err("Unterminated escape in when literal".into());
                        }
                    }
                    let ch = trimmed[i..].chars().next().unwrap();
                    lit.push(ch);
                    if lit.len() > MAX_LITERAL_LEN {
                        return Err("String literal in when expression is too long".into());
                    }
                    i += ch.len_utf8();
                }
                if !closed {
                    return Err("Unterminated string literal in when expression".into());
                }
                tokens.push(ExprToken::Quoted(lit));
            }
            b if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                tokens.push(ExprToken::Ident(trimmed[start..i].to_owned()));
            }
            _ => return Err("Unexpected character in when expression".into()),
        }
    }
    Ok(tokens)
}

struct ExprParser {
    tokens: Vec<ExprToken>,
    pos: usize,
}

impl ExprParser {
    fn peek(&self) -> Option<&ExprToken> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<ExprToken> {
        let tok = self.tokens.get(self.pos).cloned()?;
        self.pos += 1;
        Some(tok)
    }

    fn parse_or(&mut self, depth: usize) -> Result<WhenExpr, String> {
        if depth > MAX_EXPR_DEPTH {
            return Err("When expression nesting exceeds limit".into());
        }
        let mut left = self.parse_and(depth + 1)?;
        while matches!(self.peek(), Some(ExprToken::Or)) {
            self.next();
            let right = self.parse_and(depth + 1)?;
            left = WhenExpr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self, depth: usize) -> Result<WhenExpr, String> {
        if depth > MAX_EXPR_DEPTH {
            return Err("When expression nesting exceeds limit".into());
        }
        let mut left = self.parse_unary(depth + 1)?;
        while matches!(self.peek(), Some(ExprToken::And)) {
            self.next();
            let right = self.parse_unary(depth + 1)?;
            left = WhenExpr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_unary(&mut self, depth: usize) -> Result<WhenExpr, String> {
        if depth > MAX_EXPR_DEPTH {
            return Err("When expression nesting exceeds limit".into());
        }
        if matches!(self.peek(), Some(ExprToken::Not)) {
            self.next();
            if matches!(self.peek(), Some(ExprToken::Not)) {
                return Err("Redundant double negation in when expression".into());
            }
            let inner = self.parse_primary(depth + 1)?;
            return Ok(match inner {
                WhenExpr::Bool(k, expected) => WhenExpr::Bool(k, !expected),
                other => WhenExpr::Not(Box::new(other)),
            });
        }
        self.parse_primary(depth + 1)
    }

    fn parse_primary(&mut self, depth: usize) -> Result<WhenExpr, String> {
        if depth > MAX_EXPR_DEPTH {
            return Err("When expression nesting exceeds limit".into());
        }
        match self.next() {
            Some(ExprToken::LParen) => {
                let expr = self.parse_or(depth + 1)?;
                if self.next() != Some(ExprToken::RParen) {
                    return Err("Unclosed '(' in when expression".into());
                }
                Ok(expr)
            }
            Some(ExprToken::Ident(name)) => {
                if let Some(bool_key) = BoolContextKey::from_ident(&name) {
                    if matches!(self.peek(), Some(ExprToken::Eq | ExprToken::Ne)) {
                        let is_eq = self.next() == Some(ExprToken::Eq);
                        let lit = match self.next() {
                            Some(ExprToken::Ident(s)) if s == "true" => true,
                            Some(ExprToken::Ident(s)) if s == "false" => false,
                            _ => {
                                return Err(format!(
                                    "Boolean context key {name} requires true or false"
                                ));
                            }
                        };
                        return Ok(WhenExpr::Bool(bool_key, if is_eq { lit } else { !lit }));
                    }
                    return Ok(WhenExpr::Bool(bool_key, true));
                }
                if let Some(str_key) = StrContextKey::from_ident(&name) {
                    return match self.peek() {
                        Some(ExprToken::Eq | ExprToken::Ne) => {
                            let is_eq = self.next() == Some(ExprToken::Eq);
                            let Some(ExprToken::Quoted(val)) = self.next() else {
                                return Err(format!(
                                    "String context key {name} comparison requires a quoted literal"
                                ));
                            };
                            Ok(WhenExpr::StrEq(str_key, val, is_eq))
                        }
                        Some(ExprToken::Ident(kw)) if kw == "in" => {
                            self.next();
                            let values = self.parse_string_tuple()?;
                            Ok(WhenExpr::StrIn(str_key, values, true))
                        }
                        Some(ExprToken::Ident(kw)) if kw == "not" => {
                            self.next();
                            if !matches!(self.next(), Some(ExprToken::Ident(kw2)) if kw2 == "in") {
                                return Err("Expected 'in' after 'not'".into());
                            }
                            let values = self.parse_string_tuple()?;
                            Ok(WhenExpr::StrIn(str_key, values, false))
                        }
                        _ => Ok(WhenExpr::StrNonEmpty(str_key)),
                    };
                }
                Err(format!("Unknown context key: {name}"))
            }
            _ => Err("Expected context key or '(' in when expression".into()),
        }
    }

    fn parse_string_tuple(&mut self) -> Result<Vec<String>, String> {
        if self.next() != Some(ExprToken::LParen) {
            return Err("Expected '(' after 'in'".into());
        }
        let mut items = Vec::new();
        loop {
            let Some(ExprToken::Quoted(s)) = self.next() else {
                return Err("Expected quoted string inside 'in (...)'".into());
            };
            items.push(s);
            if items.len() > MAX_IN_ITEMS {
                return Err("Too many items in 'in (...)' list".into());
            }
            match self.next() {
                Some(ExprToken::Comma) => continue,
                Some(ExprToken::RParen) => break,
                _ => return Err("Expected ',' or ')' in 'in (...)' list".into()),
            }
        }
        Ok(items)
    }
}

impl WhenExpr {
    pub fn parse(source: &str) -> Result<Self, String> {
        let tokens = lex_when_expr(source)?;
        let mut parser = ExprParser { tokens, pos: 0 };
        let expr = parser.parse_or(0)?;
        if parser.pos != parser.tokens.len() {
            return Err("Trailing tokens in when expression".into());
        }
        Ok(expr)
    }

    pub fn parse_optional(value: Option<&Value>) -> Result<Self, String> {
        match value {
            None => Ok(Self::Always),
            Some(v) => {
                let s = v
                    .as_str()
                    .ok_or_else(|| "When condition must be a string".to_owned())?;
                Self::parse(s)
            }
        }
    }

    pub fn matches(&self, ctx: &WorkbenchContext) -> bool {
        match self {
            Self::Always => true,
            Self::Bool(k, expected) => ctx.get_bool(*k) == *expected,
            Self::StrNonEmpty(k) => !ctx.get_str(*k).is_empty(),
            Self::StrEq(k, val, expected_eq) => (ctx.get_str(*k) == val) == *expected_eq,
            Self::StrIn(k, list, expected_in) => {
                let actual = ctx.get_str(*k);
                list.iter().any(|item| item == actual) == *expected_in
            }
            Self::Not(inner) => !inner.matches(ctx),
            Self::And(a, b) => a.matches(ctx) && b.matches(ctx),
            Self::Or(a, b) => a.matches(ctx) || b.matches(ctx),
        }
    }

    /// Sound polarity-aware prover returning `true` only if EVERY satisfying
    /// assignment of this boolean formula requires at least one transient overlay
    /// (`parameterHintsVisible`, `suggestWidgetVisible`, `ghostTextVisible`,
    /// `inlineDiffVisible`, `peekVisible`) to be active.
    pub fn requires_transient_overlay(&self) -> bool {
        self.must_overlay(true)
    }

    fn must_overlay(&self, polarity: bool) -> bool {
        match (self, polarity) {
            (Self::Always, _)
            | (Self::StrNonEmpty(_), _)
            | (Self::StrEq(..), _)
            | (Self::StrIn(..), _) => false,
            (Self::Bool(key, expected), true) => *expected && key.is_transient_overlay(),
            (Self::Bool(key, expected), false) => !*expected && key.is_transient_overlay(),
            (Self::Not(inner), pol) => inner.must_overlay(!pol),
            (Self::And(a, b), true) => a.must_overlay(true) || b.must_overlay(true),
            (Self::And(a, b), false) => a.must_overlay(false) && b.must_overlay(false),
            (Self::Or(a, b), true) => a.must_overlay(true) && b.must_overlay(true),
            (Self::Or(a, b), false) => a.must_overlay(false) || b.must_overlay(false),
        }
    }
}

struct WorkbenchRule {
    command: String,
    args: Option<Arc<[Value]>>,
    when: WhenExpr,
}

impl WorkbenchRule {
    fn dispatch(&self) -> Dispatch {
        match &self.args {
            None => Dispatch::Command(self.command.clone()),
            Some(args) => Dispatch::WithArgs(self.command.clone(), args.clone()),
        }
    }
}

fn canonical_workbench_part(part: &str, overlay_scoped: bool) -> Option<String> {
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
    let text = key == "space" || (key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric());
    let navigation =
        matches!(key, "up" | "down" | "escape" | "tab" | "enter") && (modified || overlay_scoped);
    if !(function || (modified && text) || navigation) {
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

/// Workbench-wide keybinding table evaluated against `WorkbenchContext` and `WhenExpr`.
#[derive(Default)]
pub struct WorkbenchBindings {
    rules: BTreeMap<String, Vec<WorkbenchRule>>,
    pending: Option<(String, Instant)>,
}

impl WorkbenchBindings {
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
        let mut rules: BTreeMap<String, Vec<WorkbenchRule>> = BTreeMap::new();
        for (idx, row) in rows.iter().enumerate() {
            let at = idx + 1;
            let when = WhenExpr::parse_optional(row.get("when"))
                .map_err(|e| format!("Binding {at} · {e}"))?;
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
            let overlay_scoped = when.requires_transient_overlay();
            let key = row["key"].as_str().unwrap_or_default().to_ascii_lowercase();
            let parts = key
                .split_whitespace()
                .map(|part| canonical_workbench_part(part, overlay_scoped))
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
            if when == WhenExpr::Always {
                candidates.clear();
            } else {
                candidates.retain(|old| old.when != when);
            }
            candidates.push(WorkbenchRule {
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

    pub fn cancel(&mut self) {
        self.pending = None;
    }

    pub fn dispatch(&mut self, key: &str, now: Instant, context: &WorkbenchContext) -> Dispatch {
        self.dispatch_filtered(key, now, context, |_| true)
    }

    pub fn dispatch_filtered(
        &mut self,
        key: &str,
        now: Instant,
        context: &WorkbenchContext,
        allowed: impl Fn(&str) -> bool,
    ) -> Dispatch {
        let matches = |rule: &WorkbenchRule| rule.when.matches(context) && allowed(&rule.command);
        let resolve = |k: &str| {
            self.rules
                .get(k)?
                .iter()
                .rev()
                .find(|r| matches(r))
                .map(WorkbenchRule::dispatch)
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

    #[test]
    fn workbench_when_engine_evaluates_boolean_algebra_string_sets_and_demorgan_overlay_guards() {
        let mut wb = WorkbenchBindings::parse(
            r#"[
                {"key":"tab","command":"acceptGhost","when":"editorTextFocus && ghostTextVisible && !editorReadonly"},
                {"key":"escape","command":"dismissOverlay","when":"!(!ghostTextVisible && !inlineDiffVisible && !suggestWidgetVisible)"},
                {"key":"ctrl+enter","command":"runRepl","when":"(terminalFocus || inDebugRepl) && debugActive == true"},
                {"key":"ctrl+shift+f","command":"polyglotFormat","when":"editorTextFocus && editorLangId in ('rust', 'go', 'python') && resourceExtname != '.lock'"}
            ]"#,
            |_| true,
        )
        .unwrap();

        let now = Instant::now();
        let mut ctx = WorkbenchContext {
            editor_text_focus: true,
            ghost_text_visible: true,
            editor_lang_id: "go".into(),
            resource_extname: ".go".into(),
            ..WorkbenchContext::default()
        };
        assert_eq!(
            wb.dispatch("tab", now, &ctx),
            Dispatch::Command("acceptGhost".into())
        );
        assert_eq!(
            wb.dispatch("escape", now, &ctx),
            Dispatch::Command("dismissOverlay".into())
        );
        assert_eq!(
            wb.dispatch("ctrl+shift+f", now, &ctx),
            Dispatch::Command("polyglotFormat".into())
        );

        ctx.editor_readonly = true;
        ctx.ghost_text_visible = false;
        ctx.resource_extname = ".lock".into();
        assert_eq!(wb.dispatch("tab", now, &ctx), Dispatch::Pass);
        assert_eq!(wb.dispatch("escape", now, &ctx), Dispatch::Pass);
        assert_eq!(wb.dispatch("ctrl+shift+f", now, &ctx), Dispatch::Pass);

        ctx.in_debug_repl = true;
        ctx.debug_active = true;
        assert_eq!(
            wb.dispatch("ctrl+enter", now, &ctx),
            Dispatch::Command("runRepl".into())
        );

        // Bare `tab` / `escape` / `enter` / `up` / `down` must be rejected whenever ANY
        // disjunctive branch lacks a transient overlay (including via De Morgan's Law).
        for unsafe_overlay in [
            r#"[{"key":"tab","command":"stealTab","when":"editorTextFocus || ghostTextVisible"}]"#,
            r#"[{"key":"escape","command":"stealEsc","when":"!(!editorTextFocus && !ghostTextVisible)"}]"#,
            r#"[{"key":"enter","command":"stealEnter","when":"terminalFocus"}]"#,
            r#"[{"key":"up","command":"stealUp","when":"editorLangId == 'rust'"}]"#,
            r#"[{"key":"tab","command":"stealHiddenHints","when":"parameterHintsMultipleSignatures"}]"#,
            r#"[{"key":"down","command":"stealHiddenHints","when":"!parameterHintsVisible && parameterHintsMultipleSignatures"}]"#,
        ] {
            assert!(
                WorkbenchBindings::parse(unsafe_overlay, |_| true).is_err(),
                "{unsafe_overlay}"
            );
        }

        // Conjoining `parameterHintsVisible && parameterHintsMultipleSignatures` remains allowed,
        // and never intercepts `tab` while `parameter_hints_visible` is `false`.
        let mut hint_wb = WorkbenchBindings::parse(
            r#"[{"key":"tab","command":"nextSig","when":"parameterHintsVisible && parameterHintsMultipleSignatures"}]"#,
            |_| true,
        )
        .unwrap();
        let hidden_multi = WorkbenchContext {
            editor_text_focus: true,
            parameter_hints_visible: false,
            parameter_hints_multiple_signatures: true,
            ..WorkbenchContext::default()
        };
        assert_eq!(hint_wb.dispatch("tab", now, &hidden_multi), Dispatch::Pass);

        // Static type mismatches, unknown keys, and excessive nesting fail closed.
        for bad_expr in [
            "unknownPanelFocus",
            "editorTextFocus == 'true'",
            "editorLangId == true",
            "editorLangId in ('a', 123)",
            "((((((((((((((((((editorTextFocus))))))))))))))))))",
        ] {
            assert!(WhenExpr::parse(bad_expr).is_err(), "{bad_expr}");
        }
    }
}
