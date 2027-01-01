//! Resolve the workspace tasks named by a launch configuration without running them.
use crate::{
    Plan, Step,
    config::{Catalog, Task},
};
use devet_config::TaskRef;
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hooks {
    pub before: Option<Plan>,
    pub after: Option<Plan>,
}

pub(super) fn workspace<'a>(
    root: &'a Path,
    file: Option<&'a Path>,
    targeted: bool,
) -> Result<Catalog<'a>, String> {
    let mut catalog = if root
        .join(".vscode/tasks.json")
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        Catalog::read(root, file, targeted)?
    } else {
        Catalog::empty(root, file)
    };
    if root.join("Cargo.toml").is_file() {
        for (name, group) in [
            ("build", "build"),
            ("test", "test"),
            ("check", ""),
            ("clippy", ""),
        ] {
            let step = Step {
                label: format!("Cargo: {name}"),
                program: "cargo".into(),
                args: vec![name.into(), "--color".into(), "never".into()],
                cwd: root.into(),
                env: Default::default(),
                matchers: vec!["$rustc".into()],
                background: None,
            };
            catalog.fallback(step, group, "Cargo.toml");
        }
    }
    Ok(catalog)
}

/// The picker and debug hooks share the same Cargo defaults and precedence.
pub fn configured(root: &Path, file: Option<&Path>) -> Result<Vec<Task>, String> {
    workspace(root, file, false)?.visible()
}

pub(super) fn plan(
    catalog: &mut Catalog<'_>,
    field: &str,
    reference: &TaskRef,
) -> Result<Plan, String> {
    let index = match reference {
        TaskRef::Label(label) => catalog.named(label),
        TaskRef::Definition(fields) => catalog.definition(fields),
    };
    index
        .and_then(|id| catalog.task(id))
        .map(|task| task.plan)
        .map_err(|e| format!("{field}: {e}"))
}

/// Resolve both hooks against one snapshot. Even a post-debug task is validated
/// before launch so the full plan can be reviewed and compared again later.
pub fn resolve(
    root: &Path,
    file: Option<&Path>,
    before: Option<&TaskRef>,
    after: Option<&TaskRef>,
) -> Result<Hooks, String> {
    if before.is_none() && after.is_none() {
        return Ok(Hooks::default());
    }
    let mut catalog = workspace(root, file, true)?;
    Ok(Hooks {
        before: before
            .map(|reference| plan(&mut catalog, "preLaunchTask", reference))
            .transpose()?,
        after: after
            .map(|reference| plan(&mut catalog, "postDebugTask", reference))
            .transpose()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::fs;

    fn tasks(root: &Path, value: Value) {
        fs::create_dir_all(root.join(".vscode")).unwrap();
        fs::write(
            root.join(".vscode/tasks.json"),
            format!("// workspace\n{value}"),
        )
        .unwrap();
    }

    fn named(name: &str) -> TaskRef {
        TaskRef::Label(name.into())
    }

    fn definition(value: Value) -> TaskRef {
        TaskRef::Definition(value.as_object().unwrap().clone())
    }

    #[test]
    fn resolves_only_referenced_tasks_and_runs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tasks(
            root,
            json!({
                "inputs":[{"id":"prompt","type":"promptString"}],
                "tasks":[
                    {"label":"unsupported","type":"npm","script":"test"},
                    {"label":"unrelated","command":"${input:prompt}"},
                    {"label":"unrelated","command":"${file}"},
                    {"label":"unrelated cycle","dependsOn":"unrelated cycle"},
                    {"label":"setup","command":"setup","hide":true},
                    {"label":"a","command":"a","dependsOn":"setup"},
                    {"label":"b","command":"b","dependsOn":{"type":"process","command":"setup"}},
                    {"label":"准备","hide":true,"dependsOn":["a","b"],"dependsOrder":"sequence"},
                    {"label":"cleanup","type":"shell","command":"echo ran > marker","hide":true}
                ]
            }),
        );
        let hooks = resolve(root, None, Some(&named("准备")), Some(&named("cleanup"))).unwrap();
        let plan = hooks.before.unwrap();
        assert_eq!(plan.label, "准备");
        assert_eq!(
            plan.steps
                .iter()
                .map(|step| step.label.as_str())
                .collect::<Vec<_>>(),
            ["setup", "a", "b"]
        );
        assert_eq!(hooks.after.unwrap().steps[0].label, "cleanup");
        assert!(!root.join("marker").exists());
    }

    #[test]
    fn definition_matches_every_field_before_expansion_and_honors_platform() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut value = json!({
            "type":"process",
            "tasks":[
                {"label":"one","command":"unused","args":["${fileBasename}"]},
                {"label":"two","command":"tool","args":["literal.rs"]},
                {"label":"three","type":"shell","command":"tool","args":["${fileBasename}"]}
            ]
        });
        let platform = if cfg!(windows) {
            "windows"
        } else if cfg!(target_os = "macos") {
            "osx"
        } else {
            "linux"
        };
        value["tasks"][0][platform] = json!({"command":"tool"});
        tasks(root, value);
        let reference =
            definition(json!({"type":"process","command":"tool","args":["${fileBasename}"]}));
        let file = root.join("literal.rs");
        let plan = resolve(root, Some(&file), Some(&reference), None)
            .unwrap()
            .before
            .unwrap();
        assert_eq!(plan.label, "one");
        assert_eq!(plan.steps[0].program, Path::new("tool"));
        assert_eq!(plan.steps[0].args, ["literal.rs"]);
        for (query, expected) in [
            (json!({"type":"process","command":"tool"}), "Ambiguous"),
            (json!({"type":"process","command":"unused"}), "No matching"),
            (
                json!({"type":"process","label":"one","args":[]}),
                "No matching",
            ),
            (json!({"type":"process"}), "identifying field"),
            (json!({"type":"npm","script":"test"}), "Unsupported"),
        ] {
            let err = resolve(root, None, None, Some(&definition(query))).unwrap_err();
            assert!(
                err.contains("postDebugTask") && err.contains(expected),
                "{err}"
            );
        }
    }

    #[test]
    fn ambiguous_missing_or_unsafe_dependencies_reject_the_hook() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tasks(
            root,
            json!({"tasks":[
                {"label":"dup","command":"good"}, {"label":"dup","command":"bad"},
                {"label":"ambiguous","dependsOn":"dup"},
                {"label":"missing","dependsOn":"not here"},
                {"label":"loop","dependsOn":{"type":"process","label":"loop"}},
                {"label":"plugin","type":"npm","command":"npm"},
                {"label":"interactive","command":"${input:ask}"},
                {"label":"auto","command":"${command:pick}"},
                {"label":"watch","command":"watch","isBackground":true}
            ]}),
        );
        for name in [
            "dup",
            "ambiguous",
            "missing",
            "loop",
            "plugin",
            "interactive",
            "auto",
            "watch",
            "DUP",
        ] {
            let err = resolve(root, None, Some(&named(name)), None).unwrap_err();
            assert!(err.contains("preLaunchTask"), "{err}");
        }
        let dup = definition(json!({"type":"process","command":"good"}));
        assert!(
            resolve(root, None, Some(&dup), None)
                .unwrap_err()
                .contains("Duplicate")
        );
    }

    #[test]
    fn cargo_fallback_is_shared_and_hidden_definitions_take_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let build = named("Cargo: build");
        assert!(resolve(root, None, Some(&build), None).is_err());
        fs::write(root.join("Cargo.toml"), "").unwrap();
        let picker = configured(root, None).unwrap();
        assert_eq!(picker.len(), 4);
        for task in picker {
            let hooks = resolve(root, None, Some(&named(&task.plan.label)), None).unwrap();
            assert_eq!(hooks.before.as_ref(), Some(&task.plan));
            let step = &task.plan.steps[0];
            assert_eq!(step.program, Path::new("cargo"));
            assert_eq!(step.matchers, ["$rustc"]);
        }
        tasks(
            root,
            json!({"tasks":[
                {"label":"Cargo: build","command":"custom","hide":true,"dependsOn":"Cargo: check"}
            ]}),
        );
        let plan = resolve(root, None, Some(&build), None)
            .unwrap()
            .before
            .unwrap();
        assert_eq!(plan.steps[0].args, ["check", "--color", "never"]);
        assert_eq!(plan.steps[1].program, Path::new("custom"));
        assert!(
            !configured(root, None)
                .unwrap()
                .iter()
                .any(|t| t.plan.label == "Cargo: build")
        );
    }

    #[test]
    fn rechecking_detects_dependency_changes_and_plain_launch_ignores_broken_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let post = named("finish");
        let read = || resolve(root, None, None, Some(&post));
        let write = |arg: &str| {
            tasks(
                root,
                json!({"tasks":[
                    {"label":"finish","dependsOn":"inner"},
                    {"label":"inner","command":"tool","args":[arg],"hide":true}
                ]}),
            )
        };
        write("one");
        let reviewed = read().unwrap();
        assert_eq!(reviewed, read().unwrap());
        write("two");
        assert_ne!(reviewed, read().unwrap());
        fs::write(root.join(".vscode/tasks.json"), "{").unwrap();
        assert!(read().is_err());
        assert_eq!(resolve(root, None, None, None).unwrap(), Hooks::default());
    }
}
