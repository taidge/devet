//! Read local JSON with comments. Nothing in a configuration starts a process.
use serde_json::Value;
pub mod debug;
pub mod keys;
pub mod lsp;
pub mod settings;
pub mod theme;
use std::path::{Path, PathBuf};

/// Preserve newlines and positions for parser diagnostics. Delimiters in a
/// string are data, including escaped quotes and Windows path separators.
pub fn jsonc(source: &str) -> Result<Value, String> {
    serde_json::from_slice(&jsonc_bytes(source)?).map_err(|e| e.to_string())
}

// Except for a leading BOM, the returned bytes retain the exact source offsets.
fn jsonc_bytes(source: &str) -> Result<Vec<u8>, String> {
    let mut bytes = source.trim_start_matches('\u{feff}').as_bytes().to_owned();
    let mut comma = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                comma = None;
                i += 1;
                while let Some(&byte) = bytes.get(i) {
                    i += 1;
                    match byte {
                        b'"' => break,
                        b'\\' => i += 1,
                        _ => {}
                    }
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && !matches!(bytes[i], b'\r' | b'\n') {
                    bytes[i] = b' ';
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                while i + 1 < bytes.len() && &bytes[i..i + 2] != b"*/" {
                    i += 1;
                }
                if i + 1 >= bytes.len() {
                    return Err("Unterminated block comment".into());
                }
                i += 2;
                for b in &mut bytes[start..i] {
                    if !matches!(*b, b'\n' | b'\r') {
                        *b = b' ';
                    }
                }
                continue;
            }
            b',' => {
                if matches!(
                    bytes[..i].iter().rev().find(|b| !b.is_ascii_whitespace()),
                    Some(b'[' | b'{')
                ) {
                    return Err("Expected a value before comma".into());
                }
                comma = Some(i);
            }
            b'}' | b']' => {
                if let Some(pos) = comma.take() {
                    bytes[pos] = b' ';
                }
            }
            b if b.is_ascii_whitespace() => {}
            _ => comma = None,
        }
        i += 1;
    }
    Ok(bytes)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub kind: String,
    pub program: String,
    config: Value,
}

fn platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    }
}

pub fn profiles(source: &str) -> Result<Vec<Profile>, String> {
    let parsed = jsonc(source)?;
    let list = parsed["configurations"]
        .as_array()
        .ok_or("Expected a configurations array")?;
    let mut profiles = vec![];
    for entry in list {
        let Some(mut effective) = entry.as_object().cloned() else {
            continue;
        };
        if let Some(override_map) = entry[platform()].as_object() {
            effective.extend(override_map.clone());
            // Presentation is the only nested overlay. A task identifier
            // replaces the entire base identifier, even when it is an object.
            if let (Some(base), Some(overlay)) = (
                entry["presentation"].as_object(),
                entry[platform()]["presentation"].as_object(),
            ) {
                let mut presentation = base.clone();
                presentation.extend(overlay.clone());
                effective.insert("presentation".into(), Value::Object(presentation));
            }
        }
        let config = Value::Object(effective);
        if config["request"] != "launch" || config["presentation"]["hidden"] == true {
            continue;
        }
        let Some(program) = config["program"].as_str().filter(|p| !p.trim().is_empty()) else {
            continue;
        };
        profiles.push(Profile {
            name: config["name"].as_str().unwrap_or(program).to_owned(),
            kind: config["type"].as_str().unwrap_or("lldb").to_owned(),
            program: program.to_owned(),
            config,
        });
    }
    if profiles.is_empty() {
        return Err("No visible launch configurations with a program".into());
    }
    Ok(profiles)
}

/// Reordering launch.json cannot change the restart target. An edited profile
/// can be picked by name only if that name identifies exactly one visible row.
pub fn restart_profile(rows: &[Profile], original: &Profile) -> Result<usize, String> {
    let mut named = rows
        .iter()
        .enumerate()
        .filter_map(|(i, row)| (row.name == original.name).then_some(i));
    let mut exact = named.clone().filter(|&i| &rows[i] == original);
    if let Some(i) = exact.next()
        && exact.next().is_none()
    {
        return Ok(i);
    }
    match (named.next(), named.next()) {
        (Some(i), None) => Ok(i),
        (None, _) => Err(format!(
            "Launch configuration '{}' is no longer available.",
            original.name
        )),
        _ => Err(format!(
            "Multiple launch configurations match '{}'. Choose a profile again.",
            original.name
        )),
    }
}

/// A lookup key for a configured workspace task, never an inline command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskRef {
    Label(String),
    Definition(serde_json::Map<String, Value>),
}

fn task_text(text: &str) -> Result<(), &'static str> {
    if text.contains(char::is_control) {
        return Err("Control characters are not allowed in task references");
    }
    // Compare other placeholders literally against the task definition.
    // Check every opener, including one nested in another placeholder.
    for tail in text.split("${").skip(1) {
        let variable = tail.split([':', '}']).next().unwrap_or_default().trim();
        if variable.eq_ignore_ascii_case("command") || variable.eq_ignore_ascii_case("input") {
            return Err("Command and input variables are not supported in task references");
        }
    }
    Ok(())
}

fn validate_reference(value: &Value) -> Result<(), &'static str> {
    match value {
        Value::String(text) => task_text(text),
        Value::Array(values) => values.iter().try_for_each(validate_reference),
        Value::Object(fields) => fields.iter().try_for_each(|(key, value)| {
            task_text(key)?;
            validate_reference(value)
        }),
        _ => Ok(()),
    }
}

fn task_reference(value: &Value) -> Result<Option<TaskRef>, &'static str> {
    validate_reference(value)?;
    match value {
        Value::Null => Ok(None),
        Value::String(label) if label.is_empty() => Ok(None),
        Value::String(label) if !label.trim().is_empty() => Ok(Some(TaskRef::Label(label.clone()))),
        Value::Object(fields) => {
            if !value["type"].as_str().is_some_and(|t| !t.trim().is_empty()) {
                return Err("Expected a task definition with a non-empty string type");
            }
            Ok(Some(TaskRef::Definition(fields.clone())))
        }
        _ => Err("Expected a task label or task definition"),
    }
}

#[derive(Debug)]
pub struct Resolved {
    pub pre_launch_task: Option<TaskRef>,
    pub post_debug_task: Option<TaskRef>,
    pub pre_restart_task: Option<TaskRef>,
    pub post_restart_task: Option<TaskRef>,
    pub program: PathBuf,
    pub cwd: PathBuf,
    pub arguments: Value,
}

fn expand(text: &str, root: &Path, file: Option<&Path>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, expr)) = rest.split_once("${") {
        let (key, after) = expr.split_once('}').ok_or("Unclosed variable")?;
        out.push_str(before);
        let file = || file.ok_or("Open a saved document to resolve file variables");
        let path = match key {
            "workspaceFolder" | "workspaceRoot" => root,
            "workspaceFolderBasename" => Path::new(root.file_name().ok_or("No folder name")?),
            "file" => file()?,
            "fileDirname" => file()?.parent().ok_or("No parent folder")?,
            "fileBasename" => Path::new(file()?.file_name().ok_or("No file name")?),
            "fileBasenameNoExtension" => Path::new(file()?.file_stem().ok_or("No file stem")?),
            "relativeFile" => file()?
                .strip_prefix(root)
                .map_err(|_| "File is outside workspace")?,
            "pathSeparator" | "/" => Path::new(std::path::MAIN_SEPARATOR_STR),
            _ => return Err(format!("Unsupported launch variable: {key}")),
        };
        out.push_str(path.to_str().ok_or("Path is not UTF-8")?);
        rest = after;
    }
    out.push_str(rest);
    Ok(out)
}

impl Profile {
    /// Only forward known data fields. Workspace commands, adapter executables
    /// and LLDB initialization scripts must never reach the adapter this way.
    pub fn resolve(
        &self,
        root: &Path,
        file: Option<&Path>,
        adapter: &str,
    ) -> Result<Resolved, String> {
        if self.kind != adapter && !(adapter == "lldb" && self.kind == "lldb-dap") {
            return Err(format!(
                "Configuration requires {} · active adapter is {adapter}",
                self.kind
            ));
        }
        for key in [
            "initCommands",
            "preRunCommands",
            "launchCommands",
            "postRunCommands",
            "terminateCommands",
            "debugServer",
            "processCreateCommands",
            "envFile",
        ] {
            if self.config.get(key).is_some() {
                return Err(format!("Unsupported launch option: {key}"));
            }
        }
        if self
            .config
            .get("console")
            .is_some_and(|s| s != "internalConsole")
            || self.config["externalConsole"] == true
        {
            return Err("Only internalConsole is supported".into());
        }
        // Keep task references separate from the DAP launch whitelist.
        let task =
            |key: &str| task_reference(&self.config[key]).map_err(|e| format!("{key} · {e}"));
        let pre_launch_task = task("preLaunchTask")?;
        let post_debug_task = task("postDebugTask")?;
        let pre_restart_task = task("preRestartTask")?;
        let post_restart_task = task("postRestartTask")?;
        let program = root.join(expand(&self.program, root, file)?);
        let cwd = match self.config.get("cwd") {
            Some(v) => root.join(expand(
                v.as_str().ok_or("Expected a folder string")?,
                root,
                file,
            )?),
            None => root.to_owned(),
        };
        let mut args = vec![];
        if let Some(values) = self.config.get("args") {
            for v in values.as_array().ok_or("Expected an args array")? {
                args.push(expand(
                    v.as_str().ok_or("Expected a string argument")?,
                    root,
                    file,
                )?);
            }
        }
        let stop = match self.config.get("stopOnEntry") {
            Some(v) => v.as_bool().ok_or("Expected a boolean stopOnEntry")?,
            None => false,
        };
        let mut arguments = serde_json::json!({"program":program,"cwd":cwd,"args":args,
            "stopOnEntry":stop,"console":"internalConsole"});
        if let Some(values) = self.config.get("env") {
            let mut env = serde_json::Map::new();
            for (k, v) in values.as_object().ok_or("Expected an env object")? {
                env.insert(
                    k.clone(),
                    Value::String(expand(
                        v.as_str().ok_or("Expected a string environment value")?,
                        root,
                        file,
                    )?),
                );
            }
            arguments["env"] = Value::Object(env);
        }
        Ok(Resolved {
            pre_launch_task,
            post_debug_task,
            pre_restart_task,
            post_restart_task,
            program,
            cwd,
            arguments,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn launch(mut config: Value) -> Result<Resolved, String> {
        config["request"] = json!("launch");
        config["program"] = json!("demo");
        profiles(&json!({"configurations":[config]}).to_string())?[0].resolve(
            Path::new("workspace"),
            None,
            "lldb",
        )
    }

    #[test]
    fn jsonc_task_references_stay_literal_and_out_of_adapter_arguments() {
        let source = r#"{
            "configurations": [{
                "request":"launch", "program":"app", "args":["run"],
                // Match a configured task, without expanding its arguments.
                "preLaunchTask":{
                    "type":"process", "command":"builder",
                    "args":["${workspaceFolder}", "${fileBasename}"],
                    "group":{"kind":"build","isDefault":true},
                },
                "postDebugTask":"  收尾: clear  ",
            }],
        }"#;
        let config = profiles(source).unwrap();
        let root = Path::new("workspace");
        let resolved = config[0].resolve(root, None, "lldb").unwrap();
        let Some(TaskRef::Definition(before)) = resolved.pre_launch_task else {
            panic!("expected a task definition");
        };
        assert_eq!(
            Value::Object(before),
            jsonc(source).unwrap()["configurations"][0]["preLaunchTask"]
        );
        assert_eq!(
            resolved.post_debug_task,
            Some(TaskRef::Label("  收尾: clear  ".into()))
        );
        assert_eq!(
            resolved.arguments,
            json!({
                "program":root.join("app"), "cwd":root, "args":["run"],
                "stopOnEntry":false, "console":"internalConsole"
            })
        );
    }

    #[test]
    fn platform_overrides_replace_or_disable_task_references() {
        let selected = json!({"type":"shell","label":"native"});
        let config = launch(json!({
            "preLaunchTask":{"type":"process","command":"base"},
            "postDebugTask":"clean",
            (platform()):{"preLaunchTask":selected}
        }))
        .unwrap();
        assert_eq!(
            config.pre_launch_task,
            Some(TaskRef::Definition(selected.as_object().unwrap().clone()))
        );
        assert_eq!(config.post_debug_task, Some(TaskRef::Label("clean".into())));

        for (pre, post) in [(Value::Null, json!("")), (json!(""), Value::Null)] {
            let resolved = launch(json!({
                "preLaunchTask":"build", "postDebugTask":"clean",
                (platform()):{"preLaunchTask":pre,"postDebugTask":post}
            }))
            .unwrap();
            assert_eq!(
                (resolved.pre_launch_task, resolved.post_debug_task),
                (None, None)
            );
        }
        let plain = launch(json!({})).unwrap();
        assert_eq!((plain.pre_launch_task, plain.post_debug_task), (None, None));
    }

    #[test]
    fn invalid_identifiers_and_interactive_placeholders_fail_before_launch() {
        for key in [
            "preLaunchTask",
            "postDebugTask",
            "preRestartTask",
            "postRestartTask",
        ] {
            for invalid in [
                json!(true),
                json!(1),
                json!([]),
                json!("   "),
                json!("test\nbuild"),
                json!({}),
                json!({"label":"build"}),
                json!({"type":" "}),
                json!({"type":2}),
                json!({"type":"process","label":"bad\0name"}),
                json!({"type":"process","bad\tkey":1}),
                json!("${command:run}"),
                json!("${input:choose}"),
                json!({"type":"shell","args":["prefix ${env:${command:nested}}"]}),
                json!({"type":"process","options":{"env":{"${command:run}":"value"}}}),
            ] {
                let message = launch(json!({(key):invalid})).unwrap_err();
                assert!(message.contains(key), "{message}");
            }
            let result = launch(json!({(key):"ok",(platform()):{(key):"${command:run}"}}));
            assert!(result.unwrap_err().contains(key));
        }
    }

    #[test]
    fn restart_tasks_are_platform_specific_and_never_enter_dap_arguments() {
        let definition = json!({"type":"process", "label":"重启前", "args":["${file}"]});
        let resolved = launch(json!({
            "preLaunchTask":"start", "postDebugTask":"stop",
            "preRestartTask":{"type":"shell","command":"base"},
            "postRestartTask":"base after",
            (platform()):{"preRestartTask":definition,"postRestartTask":"重启后"}
        }))
        .unwrap();
        assert_eq!(
            resolved.pre_restart_task,
            Some(TaskRef::Definition(definition.as_object().unwrap().clone()))
        );
        assert_eq!(
            resolved.post_restart_task,
            Some(TaskRef::Label("重启后".into()))
        );
        assert_eq!(
            resolved.pre_launch_task,
            Some(TaskRef::Label("start".into()))
        );
        assert_eq!(
            resolved.post_debug_task,
            Some(TaskRef::Label("stop".into()))
        );
        assert_eq!(resolved.arguments, launch(json!({})).unwrap().arguments);

        let disabled = launch(json!({
            "preRestartTask":"before", "postRestartTask":"after",
            (platform()):{"preRestartTask":"","postRestartTask":null}
        }))
        .unwrap();
        assert_eq!(
            (disabled.pre_restart_task, disabled.post_restart_task),
            (None, None)
        );
    }

    #[test]
    fn restart_prefers_a_unique_exact_profile_even_after_reordering() {
        let rows = profiles(
            r#"{"configurations":[
            {"name":"Demo","request":"launch","program":"demo","preRestartTask":"old"},
            {"name":"Demo","request":"launch","program":"demo","preRestartTask":"new"},
            {"name":"Other","request":"launch","program":"demo"}
        ]}"#,
        )
        .unwrap();
        let original = &rows[0];
        let mut reordered = rows.clone();
        reordered.reverse();
        assert_eq!(restart_profile(&reordered, original), Ok(2));
        // Only the edited profile remains. The caller must resolve the new row.
        assert_eq!(restart_profile(&reordered[..2], original), Ok(1));
        let resolved = reordered[1]
            .resolve(Path::new("workspace"), None, "lldb")
            .unwrap();
        assert_eq!(
            resolved.pre_restart_task,
            Some(TaskRef::Label("new".into()))
        );
    }

    #[test]
    fn restart_rejects_missing_or_ambiguous_visible_profiles() {
        let rows = profiles(
            r#"{"configurations":[
            {"name":"Demo","request":"launch","program":"app"},
            {"name":"Demo","request":"launch","program":"app2"},
            {"name":"Demo","request":"launch","program":"app3"},
            {"name":"demo","request":"launch","program":"app"}
        ]}"#,
        )
        .unwrap();
        let original = &rows[0];
        assert!(restart_profile(&[], original).is_err());
        assert!(restart_profile(&rows[3..], original).is_err());
        assert!(restart_profile(&rows[1..], original).is_err());
        assert!(restart_profile(&[original.clone(), original.clone()], original).is_err());
    }

    #[test]
    fn task_overlays_preserve_hidden_profiles_and_unsupported_option_checks() {
        let config = json!({"configurations":[
            {"request":"launch","program":"hidden","presentation":{"hidden":true},
                (platform()):{"presentation":{"order":1},"preLaunchTask":"hidden task"}},
            {"request":"launch","program":"visible","preLaunchTask":"build",
                (platform()):{"launchCommands":["unsupported"]}}
        ]});
        let profiles = profiles(&config.to_string()).unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].program, "visible");
        let error = profiles[0]
            .resolve(Path::new("workspace"), None, "lldb")
            .unwrap_err();
        assert!(error.contains("launchCommands"));
    }

    #[test]
    fn comments_and_escapes() {
        let json = jsonc(
            r#"{"url":"https://example.test/\"/*", // app
        "path":"C:\\src\\", "data":[1, /* end */ ],}"#,
        )
        .unwrap();
        assert_eq!(json["path"], "C:\\src\\");
        assert_eq!(json["data"], serde_json::json!([1]));
        assert!(jsonc("/*").is_err());
        assert!(jsonc("[1,,]").is_err());
        assert!(jsonc("[,]").is_err());
    }

    #[test]
    fn launch_uses_os_overlay_and_does_not_expand_recursively() {
        let src = serde_json::json!({"configurations":[
            {"request":"attach","program":"skip"},
            {"request":"launch","program":"skip","presentation":{"hidden":true}},
            {"request":"launch","program":"base","args":["${relativeFile}","${fileBasenameNoExtension}"], (platform()):{"program":"run"}}
        ]});
        let items = profiles(&src.to_string()).unwrap();
        assert_eq!(items.len(), 1);
        let root = Path::new("project");
        let resolved = items[0]
            .resolve(root, Some(&root.join("测试.rs")), "lldb")
            .unwrap();
        assert_eq!(resolved.program, root.join("run"));
        assert_eq!(
            resolved.arguments["args"],
            serde_json::json!(["测试.rs", "测试"])
        );
    }

    #[test]
    fn rejects_commands_and_unresolved_variables() {
        for extra in [
            r#""args":["${command:run}"]"#,
            r#""initCommands":["script x"]"#,
            r#""envFile":"workspace.env""#,
        ] {
            let raw = format!(
                r#"{{"configurations":[{{"program":"demo","request":"launch",{extra}}}]}}"#
            );
            let entries = profiles(&raw).unwrap();
            assert!(entries[0].resolve(Path::new("root"), None, "lldb").is_err());
        }
    }
}
