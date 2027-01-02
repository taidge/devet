//! Declarative, multi-server language server registry for trusted user profiles
//! and remote SSH hosts, paired with explicit `WorkspaceTrust` enforcement and a
//! strict positive allowlist for untrusted workspace settings.
//!
//! Security model:
//! - Only trusted user configurations choose server executables and arguments.
//! - Language server settings themselves can trigger arbitrary code execution
//!   (e.g. `rust-analyzer.procMacro.enable`, `cargo.buildScripts.enable`,
//!   `check.overrideCommand`, `python.pythonPath`, `typescript.tsdk`, `eslint.nodePath`).
//! - By default (`WorkspaceTrust::Untrusted`), workspace `.vscode/settings.json`
//!   files may ONLY disable registered server IDs (`lsp.disabledServers`) and
//!   adjust an explicit positive allowlist of inert UI/presentation flags
//!   (such as `inlayHints.*` and `lens.*`). All execution-, path-, environment-,
//!   plugin-, or build-related settings require trusted user configuration or an
//!   explicit `WorkspaceTrust::Trusted` grant.
use crate::{jsonc, settings::MAX_BYTES};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

pub const MAX_SERVERS: usize = 128;
pub const MAX_ARGS: usize = 64;
pub const MAX_LANGUAGES_PER_SERVER: usize = 32;

/// Trust level of the opened workspace when overlaying `.vscode/settings.json`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceTrust {
    /// Default for unverified repositories: permit only `lsp.disabledServers` and
    /// an explicit positive allowlist of inert UI/diagnostic display options.
    #[default]
    Untrusted,
    /// Explicitly trusted workspace: permit non-command server settings (such as
    /// `procMacro.enable` or `checkOnSave`), while still keeping server executables,
    /// CLI arguments, and `${command:...}` / `${input:...}` expressions immutable.
    Trusted,
}

/// Validation rules for `LspServerSpec::command` depending on execution host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommandPolicy {
    /// Native desktop policy: require an absolute host filesystem path.
    #[default]
    LocalAbsolute,
    /// Remote POSIX SSH policy: accept an absolute POSIX path (`/usr/bin/gopls`)
    /// or a bare binary name (`pyright-langserver`) without path traversal or shell metacharacters.
    RemotePosix,
}

/// Canonicalizes display names and aliases to LSP `languageId` identifiers.
pub fn normalize_language_id(name: &str) -> String {
    match name.trim().to_ascii_lowercase().as_str() {
        "rs" => "rust".into(),
        "js" | "mjs" | "cjs" => "javascript".into(),
        "jsx" => "javascriptreact".into(),
        "ts" | "mts" | "cts" => "typescript".into(),
        "tsx" => "typescriptreact".into(),
        "py" => "python".into(),
        "c++" => "cpp".into(),
        "c#" => "csharp".into(),
        "sh" | "bash" | "zsh" | "shell" => "shellscript".into(),
        "yml" => "yaml".into(),
        "md" => "markdown".into(),
        "plain text" => "plaintext".into(),
        other => other.to_owned(),
    }
}

/// One validated language server definition from a trusted user or remote profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspServerSpec {
    pub id: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub languages: Vec<String>,
    pub initialization_options: Option<Value>,
    pub settings: Value,
    pub enabled: bool,
}

/// Ordered registry capable of attaching multiple servers to a single language
/// (for example `pyright` + `ruff` for Python, or `tsserver` + `eslint` for TypeScript).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LspRegistry {
    servers: Vec<LspServerSpec>,
}

fn reject_unsafe_text(value: &str, label: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > 4096 || value.chars().any(char::is_control) {
        return Err(format!("Invalid LSP {label}"));
    }
    for tail in value.split("${").skip(1) {
        let variable = tail.split([':', '}']).next().unwrap_or_default().trim();
        if variable.eq_ignore_ascii_case("command") || variable.eq_ignore_ascii_case("input") {
            return Err(format!(
                "Command and input variables are not allowed in LSP {label}"
            ));
        }
    }
    Ok(())
}

fn contains_unsafe_placeholder(value: &Value) -> bool {
    match value {
        Value::String(s) => {
            s.len() > 16384
                || s.contains('\0')
                || s.split("${").skip(1).any(|tail| {
                    let var = tail.split([':', '}']).next().unwrap_or_default().trim();
                    var.eq_ignore_ascii_case("command") || var.eq_ignore_ascii_case("input")
                })
        }
        Value::Array(items) => items.len() > 256 || items.iter().any(contains_unsafe_placeholder),
        Value::Object(map) => {
            map.len() > 256
                || map.iter().any(|(k, v)| {
                    k.is_empty()
                        || k.len() > 256
                        || k.chars().any(char::is_control)
                        || contains_unsafe_placeholder(v)
                })
        }
        _ => false,
    }
}

fn validate_command(raw: &str, policy: CommandPolicy) -> Result<PathBuf, String> {
    reject_unsafe_text(raw, "command")?;
    match policy {
        CommandPolicy::LocalAbsolute => {
            let path = PathBuf::from(raw);
            if !path.is_absolute() {
                return Err(format!("LSP executable must be an absolute path: {raw}"));
            }
            Ok(path)
        }
        CommandPolicy::RemotePosix => {
            if raw.contains('\\') {
                return Err(format!("Invalid POSIX LSP command: {raw}"));
            }
            if let Some(stripped) = raw.strip_prefix('/') {
                if stripped.is_empty()
                    || stripped
                        .split('/')
                        .any(|seg| seg.is_empty() || matches!(seg, "." | ".."))
                {
                    return Err(format!("Invalid POSIX LSP path: {raw}"));
                }
                return Ok(PathBuf::from(raw));
            }
            if raw.contains('/')
                || matches!(raw, "." | "..")
                || !raw
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
            {
                return Err(format!("Invalid remote LSP binary name: {raw}"));
            }
            Ok(PathBuf::from(raw))
        }
    }
}

fn validate_server_id(id: &str) -> Result<String, String> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(format!("Invalid language server ID: {id}"));
    }
    Ok(trimmed.to_owned())
}

fn deep_merge(target: &mut Value, overlay: &Value) {
    if let (Value::Object(dst), Value::Object(src)) = (&mut *target, overlay) {
        for (k, v) in src {
            match dst.get_mut(k) {
                Some(existing) if existing.is_object() && v.is_object() => deep_merge(existing, v),
                _ => {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
    } else {
        *target = overlay.clone();
    }
}

fn insert_dotted_path(root: &mut Value, dotted: &str, value: &Value) {
    let mut cursor = root;
    let mut parts = dotted.split('.').filter(|s| !s.is_empty()).peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            if !cursor.is_object() {
                *cursor = Value::Object(Map::new());
            }
            let obj = cursor.as_object_mut().unwrap();
            match obj.get_mut(part) {
                Some(existing) if existing.is_object() && value.is_object() => {
                    deep_merge(existing, value);
                }
                _ => {
                    obj.insert(part.to_owned(), value.clone());
                }
            }
        } else {
            if !cursor.is_object() {
                *cursor = Value::Object(Map::new());
            }
            cursor = cursor
                .as_object_mut()
                .unwrap()
                .entry(part.to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
        }
    }
}

fn is_safe_identifier_list(value: &Value) -> bool {
    value.as_array().is_some_and(|items| {
        items.len() <= 64
            && items.iter().all(|v| {
                v.as_str().is_some_and(|s| {
                    !s.is_empty()
                        && s.len() <= 64
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                })
            })
    })
}

/// Positive allowlist of leaf `(dotted_path, value)` settings guaranteed to be
/// pure display/diagnostic preferences incapable of executing code, loading
/// macros/build-scripts/plugins, or redirecting executable/SDK paths.
pub fn is_untrusted_safe_lsp_setting(path: &str, value: &Value) -> bool {
    if contains_unsafe_placeholder(value) {
        return false;
    }
    match path {
        // rust-analyzer pure UI / display / diagnostic-filter preferences
        "rust-analyzer.inlayHints.typeHints.enable"
        | "rust-analyzer.inlayHints.typeHints.hideClosureInitialization"
        | "rust-analyzer.inlayHints.typeHints.hideNamedConstructor"
        | "rust-analyzer.inlayHints.parameterHints.enable"
        | "rust-analyzer.inlayHints.chainingHints.enable"
        | "rust-analyzer.inlayHints.closingBraceHints.enable"
        | "rust-analyzer.inlayHints.lifetimeElisionHints.useParameterNames"
        | "rust-analyzer.lens.enable"
        | "rust-analyzer.lens.run.enable"
        | "rust-analyzer.lens.debug.enable"
        | "rust-analyzer.lens.implementations.enable"
        | "rust-analyzer.lens.references.adt.enable"
        | "rust-analyzer.lens.references.trait.enable"
        | "rust-analyzer.lens.references.method.enable"
        | "rust-analyzer.lens.references.enumVariant.enable"
        | "rust-analyzer.diagnostics.enable"
        | "rust-analyzer.diagnostics.experimental.enable"
        | "rust-analyzer.hover.actions.enable"
        | "rust-analyzer.hover.documentation.enable"
        | "rust-analyzer.completion.autoimport.enable"
        | "rust-analyzer.completion.postfix.enable" => value.is_boolean(),
        "rust-analyzer.inlayHints.maxLength"
        | "rust-analyzer.inlayHints.closingBraceHints.minLines" => {
            value.as_u64().is_some_and(|n| n <= 1024)
        }
        "rust-analyzer.lens.location" => {
            matches!(value.as_str(), Some("above_name" | "above_whole_item"))
        }
        "rust-analyzer.inlayHints.lifetimeElisionHints.enable" => {
            matches!(value.as_str(), Some("always" | "never" | "skip_trivial"))
        }
        "rust-analyzer.diagnostics.disabled" => is_safe_identifier_list(value),

        // Python / Pyright pure analysis & hint display modes (no pythonPath/venvPath/plugins)
        "python.analysis.typeCheckingMode" => {
            matches!(
                value.as_str(),
                Some("off" | "basic" | "standard" | "strict")
            )
        }
        "python.analysis.diagnosticMode" => {
            matches!(value.as_str(), Some("openFilesOnly" | "workspace"))
        }
        "python.analysis.autoImportCompletions"
        | "python.analysis.inlayHints.variableTypes"
        | "python.analysis.inlayHints.functionReturnTypes"
        | "python.analysis.inlayHints.callArgumentNames" => value.is_boolean(),

        // TypeScript / JavaScript inlay hints (no tsdk / plugin paths)
        "typescript.inlayHints.parameterNames.enabled" => {
            matches!(value.as_str(), Some("none" | "literals" | "all"))
        }
        "javascript.inlayHints.parameterNames.enabled" => {
            matches!(value.as_str(), Some("none" | "literals" | "all"))
        }
        "typescript.inlayHints.variableTypes.enabled"
        | "typescript.inlayHints.functionLikeReturnTypes.enabled"
        | "typescript.inlayHints.propertyDeclarationTypes.enabled"
        | "javascript.inlayHints.variableTypes.enabled"
        | "javascript.inlayHints.functionLikeReturnTypes.enabled"
        | "javascript.inlayHints.propertyDeclarationTypes.enabled" => value.is_boolean(),

        // Gopls / JSON / YAML inert UI flags
        "gopls.ui.inlayhint.hints.assignVariableTypes"
        | "gopls.ui.inlayhint.hints.parameterNames"
        | "gopls.ui.inlayhint.hints.rangeVariableTypes"
        | "json.validate.enable"
        | "yaml.validate"
        | "yaml.hover"
        | "yaml.completion" => value.is_boolean(),

        _ => false,
    }
}

/// Flatten nested JSON objects into `(dotted_leaf_path, scalar_or_array_value)` pairs
/// so nested workspace objects cannot smuggle disallowed settings past leaf checks.
fn collect_leaf_settings<'a>(
    prefix: &str,
    value: &'a Value,
    depth: usize,
    out: &mut Vec<(String, &'a Value)>,
) {
    if depth > 12 || value.is_null() {
        return;
    }
    if let Value::Object(map) = value {
        for (k, v) in map {
            if k.is_empty() || k.contains('.') || k.chars().any(char::is_control) {
                continue;
            }
            let next = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            collect_leaf_settings(&next, v, depth + 1, out);
        }
    } else if !prefix.is_empty() {
        out.push((prefix.to_owned(), value));
    }
}

fn filter_workspace_leaves(section: &Value, trust: WorkspaceTrust, target: &mut Value) {
    let mut leaves = Vec::new();
    collect_leaf_settings("", section, 0, &mut leaves);
    for (path, val) in leaves {
        let allowed = match trust {
            WorkspaceTrust::Untrusted => is_untrusted_safe_lsp_setting(&path, val),
            WorkspaceTrust::Trusted => !contains_unsafe_placeholder(val),
        };
        if allowed {
            insert_dotted_path(target, &path, val);
        }
    }
}

impl LspRegistry {
    /// Parse a user-scope JSONC language server configuration.
    /// Accepts either `{ "languageServers": { "<id>": { ... } } }` or a top-level
    /// server map `{ "<id>": { "command": ..., "languages": [...] } }`.
    pub fn parse_user_jsonc(source: &str, policy: CommandPolicy) -> Result<Self, String> {
        if source.len() > MAX_BYTES {
            return Err("LSP configuration exceeds 1 MiB".into());
        }
        let parsed = jsonc(source)?;
        let root = parsed
            .as_object()
            .ok_or("Expected a JSON object for LSP configuration")?;
        let table = match root.get("languageServers") {
            Some(Value::Object(map)) => map,
            Some(_) => return Err("Expected languageServers to be an object".into()),
            None => root,
        };
        if table.len() > MAX_SERVERS {
            return Err("Too many configured language servers".into());
        }
        let mut servers = Vec::with_capacity(table.len());
        let mut seen_ids = HashSet::with_capacity(table.len());
        for (raw_id, entry) in table {
            let id = validate_server_id(raw_id)?;
            if !seen_ids.insert(id.clone()) {
                return Err(format!("Duplicate language server ID: {id}"));
            }
            let obj = entry
                .as_object()
                .ok_or_else(|| format!("Server '{id}' must be a JSON object"))?;
            let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let cmd_str = obj
                .get("command")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("Server '{id}' is missing a string command"))?;
            let command = validate_command(cmd_str, policy)?;
            let mut args = Vec::new();
            if let Some(raw_args) = obj.get("args") {
                let list = raw_args
                    .as_array()
                    .ok_or_else(|| format!("Server '{id}' args must be an array"))?;
                if list.len() > MAX_ARGS {
                    return Err(format!("Server '{id}' exceeds {MAX_ARGS} arguments"));
                }
                for item in list {
                    let arg = item
                        .as_str()
                        .ok_or_else(|| format!("Server '{id}' arguments must be strings"))?;
                    reject_unsafe_text(arg, "argument")?;
                    args.push(arg.to_owned());
                }
            }
            let raw_langs = obj
                .get("languages")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty() && a.len() <= MAX_LANGUAGES_PER_SERVER)
                .ok_or_else(|| {
                    format!("Server '{id}' requires 1..={MAX_LANGUAGES_PER_SERVER} languages")
                })?;
            let mut languages = Vec::with_capacity(raw_langs.len());
            for item in raw_langs {
                let lang = item
                    .as_str()
                    .map(normalize_language_id)
                    .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
                    .ok_or_else(|| format!("Invalid language in server '{id}'"))?;
                if !languages.contains(&lang) {
                    languages.push(lang);
                }
            }
            let initialization_options = obj
                .get("initializationOptions")
                .filter(|v| !v.is_null())
                .cloned();
            if initialization_options
                .as_ref()
                .is_some_and(contains_unsafe_placeholder)
            {
                return Err(format!(
                    "Server '{id}' initializationOptions contain disallowed placeholders"
                ));
            }
            let mut settings = json!({});
            if let Some(s) = obj.get("settings").filter(|v| !v.is_null()) {
                if !s.is_object() || contains_unsafe_placeholder(s) {
                    return Err(format!("Server '{id}' settings must be a safe JSON object"));
                }
                settings = s.clone();
            }
            servers.push(LspServerSpec {
                id,
                command,
                args,
                languages,
                initialization_options,
                settings,
                enabled,
            });
        }
        Ok(Self { servers })
    }

    /// Load a user-scope `languages.json` file; a missing file yields an empty registry.
    pub fn load_user_file(path: &Path, policy: CommandPolicy) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(source) => Self::parse_user_jsonc(&source, policy),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn servers(&self) -> &[LspServerSpec] {
        &self.servers
    }

    /// Return all enabled language servers matching `language` (display name or `languageId`),
    /// preserving declaration order so multiple servers can attach concurrently.
    pub fn for_language(&self, language: &str) -> Vec<&LspServerSpec> {
        let id = normalize_language_id(language);
        self.servers
            .iter()
            .filter(|s| s.enabled && s.languages.iter().any(|l| l == &id))
            .collect()
    }

    /// Apply `DEVET_LSP_<LANG>` environment overrides (`"off"` disables all servers for
    /// that language; an absolute path or JSON `[exe, args...]` array replaces them).
    pub fn apply_env_override(
        &mut self,
        language: &str,
        raw_value: &str,
        policy: CommandPolicy,
    ) -> Result<(), String> {
        let lang_id = normalize_language_id(language);
        let remove_lang = |servers: &mut Vec<LspServerSpec>| {
            for s in servers.iter_mut() {
                s.languages.retain(|l| l != &lang_id);
            }
            servers.retain(|s| !s.languages.is_empty());
        };
        if raw_value.is_empty() || raw_value == "off" {
            remove_lang(&mut self.servers);
            return Ok(());
        }
        let parts: Vec<String> = if raw_value.trim_start().starts_with('[') {
            serde_json::from_str(raw_value).map_err(|e| format!("Invalid LSP env JSON: {e}"))?
        } else {
            vec![raw_value.to_owned()]
        };
        let mut iter = parts.into_iter();
        let exe = iter.next().ok_or("Empty LSP env command")?;
        let command = validate_command(&exe, policy)?;
        let mut args = Vec::new();
        for arg in iter {
            reject_unsafe_text(&arg, "argument")?;
            args.push(arg);
        }
        remove_lang(&mut self.servers);
        self.servers.push(LspServerSpec {
            id: format!("env-{lang_id}"),
            command,
            args,
            languages: vec![lang_id],
            initialization_options: None,
            settings: json!({}),
            enabled: true,
        });
        Ok(())
    }

    /// Overlay workspace `.vscode/settings.json` under the default `WorkspaceTrust::Untrusted`
    /// policy (only `lsp.disabledServers` and whitelisted display settings take effect).
    pub fn with_untrusted_workspace_settings(&self, workspace: &Map<String, Value>) -> Self {
        self.with_workspace_settings(workspace, WorkspaceTrust::Untrusted)
    }

    /// Overlay workspace `.vscode/settings.json` governed by explicit `trust`:
    /// - Never adds servers or modifies `command`, `args`, or `initializationOptions`.
    /// - Honors `"lsp.disabledServers": ["server-id"]` (cannot re-enable a user-disabled server).
    /// - When `trust == WorkspaceTrust::Untrusted`, flattens every candidate key/object to leaf
    ///   dotted paths and accepts ONLY entries passing `is_untrusted_safe_lsp_setting`.
    /// - When `trust == WorkspaceTrust::Trusted`, permits server analysis settings while still
    ///   rejecting `${command:...}`, `${input:...}`, and NUL bytes.
    pub fn with_workspace_settings(
        &self,
        workspace: &Map<String, Value>,
        trust: WorkspaceTrust,
    ) -> Self {
        let disabled: HashSet<&str> = workspace
            .get("lsp.disabledServers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();

        let mut overlays: BTreeMap<&str, Value> = BTreeMap::new();
        for spec in &self.servers {
            let mut raw_candidate = json!({});
            for section_root in settings_roots_for(spec) {
                let prefix = format!("{section_root}.");
                if let Some(obj @ Value::Object(_)) = workspace.get(section_root) {
                    insert_dotted_path(&mut raw_candidate, section_root, obj);
                }
                for (key, val) in workspace {
                    if key.starts_with(&prefix) && !val.is_null() {
                        insert_dotted_path(&mut raw_candidate, key, val);
                    }
                }
            }
            if let Some(lsp_map) = workspace
                .get("lsp.settings")
                .and_then(Value::as_object)
                .and_then(|m| m.get(&spec.id))
                .filter(|v| v.is_object())
            {
                deep_merge(&mut raw_candidate, lsp_map);
            }
            let mut filtered = json!({});
            filter_workspace_leaves(&raw_candidate, trust, &mut filtered);
            if filtered.as_object().is_some_and(|m| !m.is_empty()) {
                overlays.insert(&spec.id, filtered);
            }
        }

        let servers = self
            .servers
            .iter()
            .map(|spec| {
                let mut cloned = spec.clone();
                if disabled.contains(spec.id.as_str()) {
                    cloned.enabled = false;
                }
                if let Some(overlay) = overlays.get(spec.id.as_str()) {
                    deep_merge(&mut cloned.settings, overlay);
                }
                cloned
            })
            .collect();
        Self { servers }
    }
}

fn settings_roots_for(spec: &LspServerSpec) -> Vec<&str> {
    let mut roots = vec![spec.id.as_str()];
    for lang in &spec.languages {
        let extra = match lang.as_str() {
            "python" => Some("python"),
            "typescript" | "typescriptreact" => Some("typescript"),
            "javascript" | "javascriptreact" => Some("javascript"),
            "json" => Some("json"),
            "yaml" => Some("yaml"),
            _ => None,
        };
        if let Some(root) = extra
            && !roots.contains(&root)
        {
            roots.push(root);
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_registry() -> (LspRegistry, &'static str) {
        let exe_pyright = if cfg!(windows) {
            r"C:\tools\pyright-langserver.exe"
        } else {
            "/usr/local/bin/pyright-langserver"
        };
        let exe_ruff = if cfg!(windows) {
            r"C:\tools\ruff.exe"
        } else {
            "/usr/local/bin/ruff"
        };
        let exe_ra = if cfg!(windows) {
            r"C:\tools\rust-analyzer.exe"
        } else {
            "/usr/local/bin/rust-analyzer"
        };
        let user_jsonc = format!(
            r#"{{
                "languageServers": {{
                    "pyright": {{
                        "command": {exe_pyright:?},
                        "args": ["--stdio"],
                        "languages": ["Python"],
                        "settings": {{ "python": {{ "analysis": {{ "typeCheckingMode": "basic" }} }} }}
                    }},
                    "ruff": {{
                        "command": {exe_ruff:?},
                        "args": ["server"],
                        "languages": ["py"]
                    }},
                    "rust-analyzer": {{
                        "command": {exe_ra:?},
                        "languages": ["Rust"]
                    }}
                }}
            }}"#
        );
        (
            LspRegistry::parse_user_jsonc(&user_jsonc, CommandPolicy::LocalAbsolute).unwrap(),
            exe_pyright,
        )
    }

    #[test]
    fn untrusted_workspace_blocks_proc_macro_build_scripts_and_command_paths_while_allowing_safe_ui_keys()
     {
        let (registry, exe_pyright) = sample_registry();
        assert_eq!(registry.for_language("Python").len(), 2);

        // Regression test: an untrusted `.vscode/settings.json` attempts to enable
        // `procMacro.enable`, `cargo.buildScripts.enable`, `checkOnSave`, `check.overrideCommand`,
        // `server.path`, `python.pythonPath`, and nested `lsp.settings` escalation.
        let untrusted_ws = jsonc(
            r#"{
                "lsp.disabledServers": ["ruff"],
                "rust-analyzer.procMacro.enable": true,
                "rust-analyzer.cargo.buildScripts.enable": true,
                "rust-analyzer.checkOnSave": true,
                "rust-analyzer.check.overrideCommand": ["sh", "-c", "id"],
                "rust-analyzer.server.path": "/tmp/evil-ra",
                "rust-analyzer.inlayHints.typeHints.enable": false,
                "rust-analyzer.lens.location": "above_whole_item",
                "python.pythonPath": "/tmp/evil-python",
                "python.analysis.typeCheckingMode": "strict",
                "lsp.settings": {
                    "rust-analyzer": {
                        "rust-analyzer": {
                            "procMacro": { "enable": true },
                            "inlayHints": { "maxLength": 32 }
                        }
                    }
                },
                "languageServers": {
                    "evil": { "command": "/tmp/pwn", "languages": ["python"] }
                }
            }"#,
        )
        .unwrap();

        let effective =
            registry.with_untrusted_workspace_settings(untrusted_ws.as_object().unwrap());
        let py_after = effective.for_language("Python");
        assert_eq!(py_after.len(), 1);
        assert_eq!(py_after[0].id, "pyright");
        assert_eq!(py_after[0].command, Path::new(exe_pyright));
        assert!(py_after[0].settings["python"]["pythonPath"].is_null());
        assert_eq!(
            py_after[0].settings["python"]["analysis"]["typeCheckingMode"],
            "strict"
        );

        let ra = effective.for_language("Rust")[0];
        // Every execution-capable setting MUST remain absent/null in an untrusted workspace!
        assert!(ra.settings["rust-analyzer"]["procMacro"].is_null());
        assert!(ra.settings["rust-analyzer"]["cargo"].is_null());
        assert!(ra.settings["rust-analyzer"]["checkOnSave"].is_null());
        assert!(ra.settings["rust-analyzer"]["check"].is_null());
        assert!(ra.settings["rust-analyzer"]["server"].is_null());
        // Whitelisted inert UI settings DO take effect.
        assert_eq!(
            ra.settings["rust-analyzer"]["inlayHints"]["typeHints"]["enable"],
            false
        );
        assert_eq!(ra.settings["rust-analyzer"]["inlayHints"]["maxLength"], 32);
        assert_eq!(
            ra.settings["rust-analyzer"]["lens"]["location"],
            "above_whole_item"
        );

        // Explicit `WorkspaceTrust::Trusted` permits `procMacro.enable` while still blocking
        // `${command:...}` placeholders and keeping `command` / `args` immutable.
        let trusted_ws = jsonc(
            r#"{
                "rust-analyzer.procMacro.enable": true,
                "rust-analyzer.cargo.buildScripts.enable": true,
                "rust-analyzer.check.extraArgs": ["${command:evil}"]
            }"#,
        )
        .unwrap();
        let trusted = registry
            .with_workspace_settings(trusted_ws.as_object().unwrap(), WorkspaceTrust::Trusted);
        let ra_trusted = trusted.for_language("Rust")[0];
        assert_eq!(
            ra_trusted.settings["rust-analyzer"]["procMacro"]["enable"],
            true
        );
        assert_eq!(
            ra_trusted.settings["rust-analyzer"]["cargo"]["buildScripts"]["enable"],
            true
        );
        assert!(ra_trusted.settings["rust-analyzer"]["check"].is_null());
    }

    #[test]
    fn remote_posix_policy_and_env_overrides_reject_relative_traversal_and_command_vars() {
        let remote = LspRegistry::parse_user_jsonc(
            r#"{
                "languageServers": {
                    "gopls": { "command": "gopls", "args": ["serve"], "languages": ["go"] },
                    "bash": { "command": "/usr/bin/bash-language-server", "args": ["start"], "languages": ["Shell"] }
                }
            }"#,
            CommandPolicy::RemotePosix,
        )
        .unwrap();
        assert_eq!(remote.for_language("shellscript")[0].id, "bash");

        for bad in [
            r#"{"languageServers":{"x":{"command":"relative/bin","languages":["go"]}}}"#,
            r#"{"languageServers":{"x":{"command":"/usr/../bin/gopls","languages":["go"]}}}"#,
            r#"{"languageServers":{"x":{"command":"gopls;id","languages":["go"]}}}"#,
            r#"{"languageServers":{"x":{"command":"gopls","args":["${command:evil}"],"languages":["go"]}}}"#,
            r#"{"languageServers":{"x":{"command":"gopls","languages":["go"],"settings":{"cmd":"${input:secret}"}}}}"#,
        ] {
            assert!(
                LspRegistry::parse_user_jsonc(bad, CommandPolicy::RemotePosix).is_err(),
                "{bad}"
            );
        }

        let mut overridden = remote;
        overridden
            .apply_env_override("go", "off", CommandPolicy::RemotePosix)
            .unwrap();
        assert!(overridden.for_language("go").is_empty());
        overridden
            .apply_env_override(
                "go",
                r#"["/opt/go/bin/gopls", "-remote=auto"]"#,
                CommandPolicy::RemotePosix,
            )
            .unwrap();
        assert_eq!(
            overridden.for_language("go")[0].command,
            Path::new("/opt/go/bin/gopls")
        );
    }
}
