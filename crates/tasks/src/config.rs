//! Read-only task planning. The runner receives fully expanded argv, never
//! callbacks to evaluate while discovering or resolving a dependency.
#[path = "config_background.rs"]
mod background;
use crate::{Plan, Step};
pub(crate) use background::background_regex;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, HashMap},
    env,
    path::{Path, PathBuf},
};

const PLATFORM: &str = if cfg!(windows) {
    "windows"
} else if cfg!(target_os = "macos") {
    "osx"
} else {
    "linux"
};

#[derive(Clone, Debug)]
pub struct Task {
    pub plan: Plan,
    pub group: String,
    pub default: bool,
    pub detail: String,
}

struct Entry {
    task: Task,
    dependencies: Vec<usize>,
    step: Option<Step>,
    hidden: bool,
}

pub fn load(root: &Path, file: Option<&Path>) -> Result<Vec<Task>, String> {
    Catalog::read(root, file, false)?.visible()
}

// Keep raw definitions until a task is actually requested. Looking up a launch
// hook must not expand variables or require providers from unrelated tasks.
pub(super) struct Catalog<'a> {
    root: &'a Path,
    file: Option<&'a Path>,
    defaults: Value,
    raw: Vec<Value>,
    labels: HashMap<String, Option<usize>>,
    entries: Vec<Option<Entry>>,
    remaining: usize,
    plan_budget: usize,
    pattern_budget: usize,
}

fn label(value: &Value) -> Option<&str> {
    value
        .get("label")
        .or_else(|| value.get("taskName"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && !s.contains(char::is_control))
}

impl<'a> Catalog<'a> {
    pub(super) fn empty(root: &'a Path, file: Option<&'a Path>) -> Self {
        Self {
            root,
            file,
            defaults: serde_json::json!({}),
            raw: vec![],
            labels: HashMap::new(),
            entries: vec![],
            remaining: 16 * 1024 * 1024,
            plan_budget: 16 * 1024 * 1024,
            pattern_budget: 256 * 1024,
        }
    }

    pub(super) fn read(
        root: &'a Path,
        file: Option<&'a Path>,
        targeted: bool,
    ) -> Result<Self, String> {
        let source = devet_files::read(&root.join(".vscode/tasks.json"))?;
        let mut json = devet_config::jsonc(&source).map_err(|e| format!("tasks.json: {e}"))?;
        if json.get("version").is_some_and(|v| v != "2.0.0") {
            return Err("Only tasks.json version 2.0.0 is supported".into());
        }
        // A referenced ${input:...} still fails in Variables::resolve.
        if !targeted
            && json
                .get("inputs")
                .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
        {
            return Err("Interactive and command inputs are unsupported".into());
        }
        let tasks = json
            .get_mut("tasks")
            .and_then(Value::as_array_mut)
            .ok_or("Expected a tasks array")?;
        if tasks.len() > 256 {
            return Err("Too many workspace tasks (maximum 256)".into());
        }
        let mut catalog = Self::empty(root, file);
        catalog.raw = std::mem::take(tasks);
        merge(&mut catalog.defaults, &json)?;
        for (i, raw) in catalog.raw.iter().enumerate() {
            if let Some(name) = label(raw) {
                catalog
                    .labels
                    .entry(name.into())
                    .and_modify(|v| *v = None)
                    .or_insert(Some(i));
            }
            catalog.entries.push(None);
        }
        Ok(catalog)
    }

    pub(super) fn fallback(&mut self, step: Step, group: &str, detail: &str) {
        if self.labels.contains_key(&step.label) {
            return;
        }
        self.labels
            .insert(step.label.clone(), Some(self.entries.len()));
        self.entries.push(Some(Entry {
            task: Task {
                plan: Plan {
                    label: step.label.clone(),
                    steps: vec![],
                },
                group: group.into(),
                default: false,
                detail: detail.into(),
            },
            step: Some(step),
            dependencies: vec![],
            hidden: false,
        }));
    }

    pub(super) fn named(&self, name: &str) -> Result<usize, String> {
        match self.labels.get(name) {
            Some(Some(i)) => Ok(*i),
            Some(None) => Err(format!("Duplicate task label: {name}")),
            None => Err(format!("Unknown task: {name}")),
        }
    }

    // Compare JSON values directly, before any environment/file substitutions.
    // Never pick a task just because it is the first one of the requested type.
    pub(super) fn definition(&self, fields: &Map<String, Value>) -> Result<usize, String> {
        let kind = fields
            .get("type")
            .and_then(Value::as_str)
            .ok_or("Missing task definition type")?;
        if !matches!(kind, "process" | "shell") {
            return Err(format!("Unsupported task definition type: {kind}"));
        }
        if fields
            .keys()
            .all(|key| matches!(key.as_str(), "type" | "_key"))
        {
            return Err("Task definition needs a label or another identifying field".into());
        }
        let mut found = None;
        for (i, raw) in self.raw.iter().enumerate() {
            let matches = fields.iter().all(|(key, expected)| {
                if key == "_key" || key == "options" {
                    return true;
                }
                if key == "label" {
                    return label(raw).is_some_and(|s| expected == s);
                }
                // A platform's legacy flag supersedes a lower layer's new
                // spelling (and vice versa), just as in merge().
                let value = raw
                    .get(PLATFORM)
                    .into_iter()
                    .chain([raw, &self.defaults])
                    .find_map(|layer| {
                        layer.get(key).or_else(|| match key.as_str() {
                            "isBackground" => layer.get("isWatching"),
                            "isWatching" => layer.get("isBackground"),
                            _ => None,
                        })
                    });
                match value {
                    Some(actual) => actual == expected,
                    None => key == "type" && expected == "process",
                }
            });
            if !matches {
                continue;
            }
            // Options are the one field merged by key rather than replaced.
            // Do this work only after matching the simpler identifiers.
            if let Some(options) = fields.get("options") {
                let mut effective = self.defaults.clone();
                if merge(&mut effective, raw).is_err() || effective.get("options") != Some(options)
                {
                    continue;
                }
            }
            if found.replace(i).is_some() {
                return Err(format!("Ambiguous {kind} task definition"));
            }
        }
        found.ok_or_else(|| format!("No matching {kind} task definition"))
    }

    fn dependencies(&self, value: Option<&Value>) -> Result<Vec<usize>, String> {
        let refs = match value {
            None => return Ok(Vec::new()),
            Some(Value::Array(items)) if items.len() > 4096 => {
                return Err("Too many dependsOn entries".into());
            }
            Some(Value::Array(items)) => items.as_slice(),
            Some(single) => std::slice::from_ref(single),
        };
        refs.iter()
            .map(|reference| match reference {
                Value::String(name) => self.named(name),
                Value::Object(definition) => self.definition(definition),
                _ => Err("Expected a task label or definition in dependsOn".into()),
            })
            .collect()
    }

    fn prepare(&mut self, i: usize) -> Result<(), String> {
        if self.entries[i].is_some() {
            return Ok(());
        }
        let raw = &self.raw[i];
        let name = label(raw).ok_or_else(|| format!("Task {} needs a label", i + 1))?;
        self.named(name)?;
        let mut value = self.defaults.clone();
        merge(&mut value, raw).map_err(|e| format!("{name}: {e}"))?;
        let deps = self
            .dependencies(value.get("dependsOn"))
            .map_err(|e| format!("{name}: {e}"))?;
        let current = entry(
            name,
            &value,
            self.root,
            self.file,
            deps,
            &mut self.pattern_budget,
        )
        .map_err(|e| format!("{name}: {e}"))?;
        if let Some(step) = &current.step {
            reserve(&mut self.remaining, step)?;
        }
        self.entries[i] = Some(current);
        Ok(())
    }

    pub(super) fn visible(&mut self) -> Result<Vec<Task>, String> {
        let mut visible = Vec::new();
        for i in 0..self.entries.len() {
            let task = self.task(i)?;
            if !self.entries[i].as_ref().unwrap().hidden {
                visible.push(task);
            }
        }
        Ok(visible)
    }

    pub(super) fn task(&mut self, i: usize) -> Result<Task, String> {
        let mut state = vec![0; self.entries.len()];
        let mut steps = Vec::new();
        self.visit(i, &mut state, &mut steps)?;
        let mut task = self.entries[i].as_ref().unwrap().task.clone();
        let limit = crate::runner::MAX_BACKGROUND;
        if steps.iter().filter(|s| s.background.is_some()).count() > limit {
            return Err(format!(
                "{}: too many background tasks in the plan (maximum {limit})",
                task.plan.label
            ));
        }
        task.plan.steps = steps;
        Ok(task)
    }

    // Resolve in declaration order. A shared diamond dependency is emitted
    // once per plan, even when different kinds of reference point to it.
    fn visit(&mut self, i: usize, state: &mut [u8], steps: &mut Vec<Step>) -> Result<(), String> {
        self.prepare(i)?;
        let e = self.entries[i].as_ref().unwrap();
        match state[i] {
            1 => return Err(format!("Dependency cycle at {}", e.task.plan.label)),
            2 => return Ok(()),
            _ => state[i] = 1,
        }
        for n in 0..e.dependencies.len() {
            let child = self.entries[i].as_ref().unwrap().dependencies[n];
            self.visit(child, state, steps)?;
        }
        if let Some(step) = &self.entries[i].as_ref().unwrap().step {
            reserve(&mut self.plan_budget, step)?;
            steps.push(step.clone());
        }
        state[i] = 2;
        Ok(())
    }
}

fn reserve(budget: &mut usize, step: &Step) -> Result<(), String> {
    let size = step.label.len()
        + step.program.as_os_str().len()
        + step.cwd.as_os_str().len()
        + step
            .background
            .as_ref()
            .map_or(0, |b| b.begins.len() + b.ends.len() + 48)
        + step
            .args
            .iter()
            .chain(&step.matchers)
            .map(|s| s.len() + 24)
            .sum::<usize>()
        + step
            .env
            .iter()
            .map(|(k, v)| k.len() + v.len() + 48)
            .sum::<usize>();
    *budget = budget
        .checked_sub(size)
        .ok_or("Expanded task plans exceed 16 MiB")?;
    Ok(())
}

// Platform overrides replace command and argv as a unit per field, while
// options and environment variables are merged by key.
fn merge(target: &mut Value, source: &Value) -> Result<(), String> {
    for layer in std::iter::once(source).chain(source.get(PLATFORM)) {
        // Either spelling overrides the inherited flag. Conflicts in a
        // single layer are diagnosed when that task is requested.
        if (layer.get("isBackground").is_some() || layer.get("isWatching").is_some())
            && let Some(object) = target.as_object_mut()
        {
            object.remove("isWatching");
            object.remove("isBackground");
        }
        for (key, value) in layer.as_object().ok_or("Expected a task object")? {
            match key.as_str() {
                "tasks" | "version" | "windows" | "linux" | "osx" | "inputs" => continue,
                "options" => {
                    for (option, field) in value.as_object().ok_or("Expected options object")? {
                        match option.as_str() {
                            "cwd" => target["options"]["cwd"] = field.clone(),
                            "env" => {
                                let map = field.as_object().ok_or("Expected env object")?;
                                if map.len() > 1024 {
                                    return Err("Too many task environment variables".into());
                                }
                                for (k, v) in map {
                                    if k.is_empty() || k.contains(['\0', '=']) {
                                        return Err("Invalid task environment name".into());
                                    }
                                    if cfg!(windows)
                                        && let Some(map) = target["options"]["env"].as_object_mut()
                                    {
                                        map.retain(|name, _| !name.eq_ignore_ascii_case(k));
                                    }
                                    target["options"]["env"][k.as_str()] = v.clone();
                                }
                            }
                            _ => return Err(format!("Unsupported task option: {option}")),
                        }
                    }
                }
                _ => target[key.as_str()] = value.clone(),
            }
        }
    }
    Ok(())
}

fn arguments(value: Option<&Value>) -> Result<Vec<String>, String> {
    let error = || "Expected string values for args".to_owned();
    match value {
        None => Ok(vec![]),
        Some(Value::Array(list)) if list.len() > 4096 => Err("Too many args entries".into()),
        Some(Value::Array(list)) => list
            .iter()
            .map(|v| v.as_str().map(str::to_owned).ok_or_else(error))
            .collect(),
        _ => Err(error()),
    }
}

fn entry(
    label: &str,
    value: &Value,
    root: &Path,
    file: Option<&Path>,
    dependencies: Vec<usize>,
    pattern_budget: &mut usize,
) -> Result<Entry, String> {
    if let Some(opts) = value.get("runOptions") {
        for (key, field) in opts.as_object().ok_or("Expected runOptions object")? {
            match key.as_str() {
                "runOn" if field == "default" => {}
                "instanceLimit" if field.as_u64() == Some(1) => {}
                "reevaluateOnRerun" if field.as_bool() == Some(true) => {}
                _ => {
                    return Err(format!(
                        "Unsupported runOptions.{key} (automatic tasks are disabled)"
                    ));
                }
            }
        }
    }
    if value.get("dependsOrder").is_some_and(|v| v != "sequence") {
        return Err("Only sequential dependencies are supported".into());
    }
    let (group, default) = match value.get("group") {
        None => ("", false),
        Some(Value::String(group)) => (group.as_str(), false),
        Some(Value::Object(group)) => (
            group
                .get("kind")
                .and_then(Value::as_str)
                .ok_or("Missing group kind")?,
            match group.get("isDefault") {
                Some(v) => v.as_bool().ok_or("Expected boolean group.isDefault")?,
                None => false,
            },
        ),
        _ => return Err("Invalid task group".into()),
    };
    let shell = match value.get("type") {
        None => false,
        Some(v) if v == "process" => false,
        Some(v) if v == "shell" => true,
        _ => return Err("Only process and shell tasks are supported".into()),
    };
    let step = match value.get("command") {
        None if !dependencies.is_empty() && value.get("args").is_none() => {
            if background::enabled(value)? {
                return Err("A background task needs its own command".into());
            }
            None
        }
        Some(Value::String(command)) if !command.trim().is_empty() => Some(step(
            label,
            command,
            shell,
            value,
            root,
            file,
            pattern_budget,
        )?),
        _ => return Err("Expected a command string or dependencies".into()),
    };
    Ok(Entry {
        task: Task {
            plan: Plan {
                label: label.to_owned(),
                steps: vec![],
            },
            group: group.to_owned(),
            default,
            detail: value["detail"].as_str().unwrap_or_default().to_owned(),
        },
        dependencies,
        step,
        hidden: value["hide"] == true,
    })
}

fn step(
    label: &str,
    command: &str,
    shell: bool,
    data: &Value,
    root: &Path,
    file: Option<&Path>,
    pattern_budget: &mut usize,
) -> Result<Step, String> {
    let vars = Variables { root, file };
    let mut remaining: usize = 1024 * 1024;
    let mut expand = |text: &str| -> Result<String, String> {
        let expanded = vars.expand(text, false)?;
        remaining = remaining
            .checked_sub(expanded.len())
            .ok_or("Task arguments and environment exceed 1 MiB")?;
        Ok(expanded)
    };
    let cwd = match data["options"].get("cwd") {
        None => root.to_owned(),
        Some(value) => root.join(vars.expand(value.as_str().ok_or("Expected cwd string")?, false)?),
    };
    let mut env = BTreeMap::new();
    if let Some(map) = data["options"]["env"].as_object() {
        for (k, v) in map {
            let text = v.as_str().ok_or("Expected environment string")?;
            env.insert(k.clone(), expand(text)?);
        }
    }
    let mut args = arguments(data.get("args"))?;
    for arg in &mut args {
        *arg = expand(arg)?;
    }
    let (matchers, background) = background::parse(data, pattern_budget)?;
    let program = if shell {
        let script = if args.is_empty()
            && !(command.starts_with("${") && !command.contains(char::is_whitespace))
        {
            vars.expand(command, true)?
        } else {
            let mut line = if cfg!(windows) {
                "& ".to_owned()
            } else {
                String::new()
            };
            line.push_str(&quote(&vars.expand(command, false)?)?);
            for arg in &args {
                line.push(' ');
                line.push_str(&quote(arg)?);
            }
            line
        };
        let (program, shell_args) = shell_command(script);
        args = shell_args;
        program
    } else {
        let program = PathBuf::from(vars.expand(command, false)?);
        if program.as_os_str().is_empty() {
            return Err("Empty process command".into());
        }
        // Relative executables containing a separator resolve against task
        // cwd on all platforms. Bare names retain normal PATH lookup.
        if program.components().count() > 1 {
            cwd.join(program)
        } else {
            program
        }
    };
    Ok(Step {
        label: label.to_owned(),
        program,
        args,
        cwd,
        env,
        matchers,
        background,
    })
}

struct Variables<'a> {
    root: &'a Path,
    file: Option<&'a Path>,
}

impl Variables<'_> {
    fn resolve(&self, key: &str) -> Result<String, String> {
        let file = || {
            self.file
                .ok_or("Open a saved file to resolve file variables")
        };
        let relative = || {
            file()?
                .strip_prefix(self.root)
                .map_err(|_| "File outside workspace")
        };
        let parent = || file()?.parent().ok_or("File has no parent");
        let path = match key {
            "workspaceFolder" | "workspaceRoot" | "cwd" => self.root,
            "workspaceFolderBasename" => {
                Path::new(self.root.file_name().ok_or("No workspace name")?)
            }
            "file" => file()?,
            "fileWorkspaceFolder" => {
                relative()?;
                self.root
            }
            "fileDirname" => parent()?,
            "fileDirnameBasename" => {
                Path::new(parent()?.file_name().ok_or("No parent folder name")?)
            }
            "fileBasename" => Path::new(file()?.file_name().ok_or("No file name")?),
            "fileBasenameNoExtension" => Path::new(file()?.file_stem().ok_or("No file stem")?),
            "fileExtname" => {
                return Ok(file()?
                    .extension()
                    .map(|s| format!(".{}", s.to_string_lossy()))
                    .unwrap_or_default());
            }
            "relativeFile" => relative()?,
            "relativeFileDirname" => relative()?
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new(".")),
            "pathSeparator" | "/" => Path::new(std::path::MAIN_SEPARATOR_STR),
            "userHome" => {
                return env::home_dir()
                    .and_then(|p| p.into_os_string().into_string().ok())
                    .ok_or_else(|| "No user home directory".into());
            }
            _ if key.starts_with("env:") => {
                let name = &key[4..];
                if name.is_empty() || name.contains(['\0', '=']) {
                    return Err("Invalid environment variable name".into());
                }
                return env::var(name)
                    .map_err(|_| format!("Environment variable unavailable: {name}"));
            }
            _ => return Err(format!("Unsupported task variable: {key}")),
        };
        path.to_str()
            .map(str::to_owned)
            .ok_or_else(|| "Non-UTF-8 task path".into())
    }

    fn expand(&self, text: &str, script: bool) -> Result<String, String> {
        if text.contains('\0') {
            return Err("Task strings cannot contain NUL".into());
        }
        // Substitution inside an existing shell quote could turn a filename
        // into syntax. Use separate argv for complex commands with variables.
        if script && text.contains("${") && text.contains(['\'', '"', '\x60', '\\']) {
            return Err("Put variables in task args instead of a quoted shell script".into());
        }
        let mut out = String::new();
        let mut rest = text;
        while let Some((prefix, tail)) = rest.split_once("${") {
            let (key, suffix) = tail.split_once('}').ok_or("Unclosed task variable")?;
            let resolved = self.resolve(key)?;
            out.push_str(prefix);
            if script {
                out.push_str(&quote(&resolved)?);
            } else {
                out.push_str(&resolved);
            }
            if out.len() > 64 * 1024 {
                return Err("Task variable expansion exceeds 64 KiB".into());
            }
            rest = suffix;
        }
        out.push_str(rest);
        Ok(out)
    }
}

fn quote(text: &str) -> Result<String, String> {
    if cfg!(windows) {
        // PowerShell also recognizes typographic quotation marks.
        if text.contains(['\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}']) {
            return Err("Use a process task for arguments containing smart quotes".into());
        }
        Ok(format!("'{}'", text.replace('\'', "''")))
    } else {
        Ok(format!("'{}'", text.replace('\'', "'\\''")))
    }
}

#[cfg(windows)]
fn shell_command(script: String) -> (PathBuf, Vec<String>) {
    let system = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let program = system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let script = format!(
        "$ErrorActionPreference = 'Stop'\n{script}\nif (-not $?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; exit 1 }}"
    );
    (
        program,
        vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            script,
        ],
    )
}

#[cfg(not(windows))]
fn shell_command(script: String) -> (PathBuf, Vec<String>) {
    (PathBuf::from("/bin/sh"), vec!["-c".into(), script])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use tempfile::TempDir;

    fn workspace(source: &str) -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".vscode")).unwrap();
        fs::write(dir.path().join(".vscode/tasks.json"), source).unwrap();
        dir
    }

    #[test]
    fn platform_commands_merge_environment_and_expand_file_variables() {
        let mut json = json!({
            "version": "2.0.0",
            "options":{"env":{"A":"global","B":"base"}},
            "problemMatcher":"$gcc",
            "tasks":[{
                "label":"build","type":"process","command":"unused",
                "args":["overridden"],"detail":"Current file",
                "group":{"kind":"build","isDefault":true},
                "options":{"cwd":"src","env":{"A":"local","C":"${fileBasename}"}}
            }]
        });
        json["tasks"][0][PLATFORM] = json!({
            "command":"tool", "args":["${relativeFile}","${fileBasenameNoExtension}${fileExtname}","${workspaceFolder}"],
            "options":{"cwd":"${fileDirname}","env":{"B":"system"}},
            "problemMatcher":["$rustc","$tsc"]
        });
        let dir = workspace(&json.to_string());
        let root = dir.path();
        let path = root.join("src").join("示例 file.rs");
        assert!(load(root, None).is_err());
        let tasks = load(root, Some(&path)).unwrap();
        assert_eq!(tasks.len(), 1);
        let task = &tasks[0];
        assert!(task.default);
        assert_eq!(task.group, "build");
        assert_eq!(task.detail, "Current file");
        let step = &task.plan.steps[0];
        assert_eq!(step.cwd, root.join("src"));
        assert_eq!(step.program, Path::new("tool"));
        assert_eq!(Path::new(&step.args[0]), Path::new("src/示例 file.rs"));
        assert_eq!(step.args[1], "示例 file.rs");
        assert_eq!(Path::new(&step.args[2]), root);
        assert_eq!(step.env["A"], "local");
        assert_eq!(step.env["B"], "system");
        assert_eq!(step.env["C"], "示例 file.rs");
        assert_eq!(step.matchers, ["$rustc", "$tsc"]);
    }

    #[test]
    fn compound_tasks_are_serial_and_shared_dependencies_run_once() {
        let dir = workspace(
            r#"{
            // Shared setup remains hidden from the picker.
            "tasks": [
                {"label":"all","group":"test","dependsOn":["a","b"],"dependsOrder":"sequence"},
                {"label":"a","command":"a","dependsOn":"setup"},
                {"label":"b","command":"b","dependsOn":"setup"},
                {"label":"setup","command":"setup","hide":true},
            ],
        }"#,
        );
        let tasks = load(dir.path(), None).unwrap();
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].group, "test");
        let order: Vec<_> = tasks[0]
            .plan
            .steps
            .iter()
            .map(|step| step.label.as_str())
            .collect();
        assert_eq!(order, ["setup", "a", "b"]);
    }

    #[test]
    fn background_dependencies_keep_their_own_signal_and_diagnostic_matchers() {
        let dir = workspace(
            r#"{
            // Only the middle command stays alive after its ready line.
            "tasks":[
                {"label":"all","dependsOrder":"sequence","dependsOn":["prepare","watch","run"]},
                {"label":"prepare","command":"setup"},
                {"label":"watch","command":"tool","hide":true,"isBackground":true,"dependsOn":"prepare",
                 "problemMatcher":["$rustc",{"base":"$gcc","background":{
                    "activeOnStart":true,"beginsPattern":"^BEGIN$","endsPattern":{"regexp":"^READY$"}
                 }},"$go"]},
                {"label":"run","command":"run","dependsOn":"watch"},
            ]
        }"#,
        );
        let tasks = load(dir.path(), None).unwrap();
        let steps = &tasks[0].plan.steps;
        assert_eq!(
            steps.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(),
            ["prepare", "watch", "run"]
        );
        assert!(steps[0].background.is_none() && steps[2].background.is_none());
        assert_eq!(steps[1].matchers, ["$rustc", "$gcc", "$go"]);
        assert_eq!(
            steps[1].background,
            Some(crate::Background {
                active_on_start: true,
                begins: "^BEGIN$".into(),
                ends: "^READY$".into(),
            })
        );
        let mut collector = crate::matcher::Collector::new(dir.path(), &steps[1].matchers);
        let issue = collector.line("sample.rs:2:5: error: broken").unwrap();
        assert_eq!((issue.line, issue.column, issue.severity), (2, 5, 1));
    }

    #[test]
    fn legacy_flags_and_matchers_obey_layer_order_and_plans_retain_the_original_patterns() {
        let mut settings = json!({"isBackground":false,"tasks":[
            {"label":"serve","command":"tool","problemMatcher":"$gcc"}
        ]});
        settings["tasks"][0][PLATFORM] = json!({
            "isWatching":true,
            "problemMatcher":{"owner":"local","pattern":[],"watching":{
                "beginsPattern":{"regexp":"^开始$"},"endsPattern":"^结束$"
            }}
        });
        let dir = workspace(&settings.to_string());
        let before = load(dir.path(), None).unwrap();
        let step = &before[0].plan.steps[0];
        assert!(step.matchers.is_empty());
        let rule = step.background.as_ref().unwrap();
        assert!(!rule.active_on_start);
        assert_eq!(
            (rule.begins.as_str(), rule.ends.as_str()),
            ("^开始$", "^结束$")
        );
        let catalog = Catalog::read(dir.path(), None, true).unwrap();
        for expected in [false, true] {
            let fields = json!({"type":"process","isBackground":expected});
            assert_eq!(
                catalog.definition(fields.as_object().unwrap()).is_ok(),
                expected
            );
        }
        settings["tasks"][0][PLATFORM]["problemMatcher"]["watching"]["endsPattern"] =
            json!("^完成$");
        fs::write(dir.path().join(".vscode/tasks.json"), settings.to_string()).unwrap();
        let after = load(dir.path(), None).unwrap();
        assert_ne!(before[0].plan, after[0].plan);
    }

    #[test]
    fn catalog_and_plan_budgets_charge_inherited_signals_and_limit_live_processes() {
        let mut tasks = vec![json!({"label":"all","dependsOrder":"sequence","dependsOn":[]})];
        for i in 0..=crate::runner::MAX_BACKGROUND {
            let label = format!("watch-{i}");
            tasks[0]["dependsOn"]
                .as_array_mut()
                .unwrap()
                .push(json!(label));
            tasks.push(json!({"label":label,"isBackground":true,"command":"tool"}));
        }
        let dir = workspace(&json!({"problemMatcher":"$tsc-watch","tasks":tasks}).to_string());
        let err = load(dir.path(), None).unwrap_err();
        assert!(err.contains("all") && err.contains("background"), "{err}");
        let mut catalog = Catalog::read(dir.path(), None, true).unwrap();
        let task = catalog.task(1).unwrap();
        let step = &task.plan.steps[0];
        let rule = step.background.as_ref().unwrap();
        assert_eq!(
            catalog.pattern_budget,
            256 * 1024 - rule.begins.len() - rule.ends.len()
        );
        catalog.pattern_budget = 0;
        assert_eq!(catalog.task(1).unwrap().plan, task.plan);
        assert!(catalog.task(2).unwrap_err().contains("256 KiB"));
        let mut ordinary = step.clone();
        ordinary.background = None;
        let mut bytes = 4096;
        reserve(&mut bytes, &ordinary).unwrap();
        let mut just_enough = 4096 - bytes;
        assert!(reserve(&mut just_enough, step).is_err());
    }

    #[test]
    fn shell_arguments_are_literal_and_parsing_does_not_run_commands() {
        let dir = workspace(
            r#"{"tasks":[
            {"label":"no side effect","type":"shell","command":"echo text > must-not-exist"},
            {"label":"argument","type":"shell","command":"echo","args":["a'b; $danger & next","${fileBasename}"]}
        ]}"#,
        );
        let file = dir.path().join("name with spaces.txt");
        let tasks = load(dir.path(), Some(&file)).unwrap();
        assert!(!dir.path().join("must-not-exist").exists());
        let step = &tasks[1].plan.steps[0];
        assert!(step.program.is_absolute());
        let script = step.args.last().unwrap();
        assert!(script.contains("'name with spaces.txt'"));
        if cfg!(windows) {
            assert!(script.contains("'a''b; $danger & next'"));
            assert!(script.contains("exit $LASTEXITCODE"));
        } else {
            assert!(script.contains("'a'\\''b; $danger & next'"));
        }
    }

    #[test]
    fn rejects_ambiguous_or_unsupported_execution() {
        for task in [
            json!({"dependsOn":"missing"}),
            json!({"dependsOn":"x"}),
            json!({"command":"a", "type":"npm"}),
            json!({"command":"a", "options":{"shell":{"executable":"custom"}}}),
            json!({"command":"a", "runOptions":{"runOn":"folderOpen"}}),
            json!({"command":"a", "isBackground":true}),
            json!({"command":"a", "args":["${command:runSomething}"]}),
            json!({"command":"a", "args":["${input:ask}"]}),
            json!({"command":"a", "args":["${file"]}),
            json!({"command":"a", "problemMatcher":{"pattern":"custom"}}),
            json!({"command":"a", "problemMatcher":"$unknown"}),
            json!({"command":"a", "dependsOrder":"parallel"}),
        ] {
            let mut value = task;
            value["label"] = json!("x");
            let dir = workspace(&json!({"tasks":[value]}).to_string());
            assert!(load(dir.path(), None).is_err(), "{value}");
        }
        let cycle =
            workspace(r#"{"tasks":[{"label":"a","dependsOn":"b"},{"label":"b","dependsOn":"a"}]}"#);
        assert!(load(cycle.path(), None).unwrap_err().contains("cycle"));
        let dup =
            workspace(r#"{"tasks":[{"label":"a","command":"one"},{"label":"a","command":"two"}]}"#);
        assert!(load(dup.path(), None).unwrap_err().contains("Duplicate"));
    }
}
