use super::*;
use serde_json::json;
use std::fs;

fn settings(cwd: Value) -> Map<String, Value> {
    Map::from_iter([("terminal.integrated.cwd".into(), cwd)])
}

#[test]
fn configured_cwd_accepts_project_relative_and_absolute_existing_directories() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    let nested = root.join("构建 脚本");
    let outside = temp.path().join("elsewhere");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir(&outside).unwrap();
    for raw in [
        "构建 脚本",
        "${workspaceFolder}/构建 脚本",
        "${workspaceFolder}/../${workspaceFolderBasename}/构建 脚本",
    ] {
        let actual = resolve(&root, &settings(json!(raw))).cwd;
        assert_eq!(
            actual.canonicalize().unwrap(),
            nested.canonicalize().unwrap(),
            "{raw}"
        );
        assert_ne!(actual, root);
    }
    assert_eq!(resolve(&root, &settings(json!(outside))).cwd, outside);
    assert_eq!(resolve(&root, &Map::new()).cwd, root);
}

#[test]
fn expansion_is_single_pass_bounded_and_does_not_read_or_write_real_env_in_tests() {
    let root = Path::new("project");
    let home = || Some(PathBuf::from("home"));
    let env = |key: &str| match key {
        "WORK" => Some("work tree".into()),
        "BAD" => Some("line\nnext".into()),
        "EMPTY" => Some(String::new()),
        "NESTED" => Some("${env:WORK}".into()),
        "HUGE" => Some("X".repeat(MAX_BYTES)),
        _ => None,
    };
    let expanded = expand(
        root,
        "${userHome}/${env:WORK}/${workspaceFolderBasename}",
        home,
        env,
    );
    assert_eq!(expanded.as_deref(), Some("home/work tree/project"));
    for raw in [
        "${userHome}/${env:NOT_DEFINED}",
        "${env:}",
        "${env:EMPTY}/tmp",
        "${env:NESTED}",
        "${env:BAD}",
        "${env:HUGE}/x",
        "${env:NAME=value}",
        "${env:WORK",
        "${userHome}/${file}",
        "${env:${env:WORK}}",
        "file://other/folder",
    ] {
        assert_eq!(expand(root, raw, home, env), None, "{raw}");
    }
    assert!(expand(root, "${userHome}/dir", || None, env).is_none());
}

#[test]
fn invalid_configuration_falls_back_to_the_supplied_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("not-folder"), b"").unwrap();
    for raw in [
        json!("missing"),
        json!("not-folder"),
        json!(""),
        json!("    "),
        json!(null),
        json!(["a"]),
        json!("x\u{0}"),
        json!("x\u{202e}"),
        json!("x".repeat(MAX_BYTES + 1)),
        json!("${unknown}"),
        json!("${workspaceFolder}/not-folder"),
    ] {
        assert_eq!(resolve(root, &settings(raw)).cwd, root);
    }
}

#[cfg(windows)]
#[test]
fn no_network_namespaces_device_paths_or_drive_relative_names() {
    let root = Path::new(r"C:\project");
    for value in [
        r"\\host.invalid\share\folder",
        "//host.invalid/share",
        r"\\?\UNC\host.invalid\share",
        r"\\?\GLOBALROOT\Device\HarddiskVolume1",
        r"\\.\PhysicalDrive0",
        r"\Windows",
        "C:relative",
        "C:",
    ] {
        assert!(directory(root, value).is_none(), "{value}");
    }
}

#[test]
fn split_policy_is_strict_and_defaults_to_initial() {
    let root = Path::new("fallback");
    for (value, expected) in [
        (json!("initial"), Split::Initial),
        (json!("inherited"), Split::Inherited),
        (json!("workspaceRoot"), Split::WorkspaceRoot),
        (json!("workspace"), Split::Initial),
        (json!(1), Split::Initial),
    ] {
        let mut values = Map::new();
        values.insert("terminal.integrated.splitCwd".into(), value);
        let opts = resolve(root, &values);
        assert_eq!(opts.split, expected);
        assert_eq!(opts.cwd, root);
    }
}

#[test]
fn platform_scope_keeps_literals_nulls_and_profile_precedence() {
    let mut values = Map::new();
    for platform in ["windows", "linux", "osx"] {
        values.insert(
            format!("terminal.integrated.env.{platform}"),
            json!({"OTHER":"unexpected"}),
        );
    }
    values.insert(
        ENV_SETTING.into(),
        json!({
            "KEEP_EMPTY": "", "LITERAL": "${env:PATH}/${workspaceFolder}",
            "ADD": "project", "REMOVE":null, "DELETE": "project", "REPLACE":null,
            "OVERRIDE": "work", "Path": "base",
        }),
    );
    let options = resolve(Path::new("root"), &values);
    let mut overrides = BTreeMap::from([
        ("DELETE".into(), None),
        ("REPLACE".into(), Some("set".into())),
        ("OVERRIDE".into(), Some("profile".into())),
        ("PATH".into(), None),
    ]);
    options.merge_env(&mut overrides);
    assert_eq!(
        overrides["LITERAL"].as_deref(),
        Some("${env:PATH}/${workspaceFolder}")
    );
    assert_eq!(overrides["KEEP_EMPTY"].as_deref(), Some(""));
    assert!(!overrides.contains_key("OTHER"));
    assert_eq!(overrides["ADD"].as_deref(), Some("project"));
    assert_eq!(overrides["REMOVE"], None);
    assert_eq!(overrides["DELETE"], None);
    assert_eq!(overrides["REPLACE"].as_deref(), Some("set"));
    assert_eq!(overrides["OVERRIDE"].as_deref(), Some("profile"));
    assert_eq!(overrides["PATH"], None);
    assert_eq!(overrides.contains_key("Path"), !cfg!(windows));
    let once = overrides.clone();
    options.merge_env(&mut overrides);
    assert_eq!(overrides, once);
}

#[test]
fn invalid_values_never_delete_inherited_keys_and_large_maps_are_bounded() {
    let mut vars = json!({
        "GOOD": "works", "": "ignored", "  ": null, "A=B": null, "CTRL\n": "bad",
        "IS_BOOL": false, "IS_NUM": 0, "IS_ARRAY": [], "IS_OBJECT": {},
        "TOO_LONG": "x".repeat(MAX_BYTES+1), "NUL": "\u{0}", "BIDI":"\u{2069}",
    });
    vars.as_object_mut()
        .unwrap()
        .insert("K".repeat(257), Value::Null);
    let mut values = Map::from_iter([(ENV_SETTING.into(), vars)]);
    let vars = resolve(Path::new("."), &values).env;
    assert_eq!(vars.len(), 1);
    assert_eq!(vars["GOOD"].as_deref(), Some("works"));
    let excessive = (0..MAX_KEYS + 7)
        .map(|i| (format!("KEY_{i}"), Value::Null))
        .collect();
    values.insert(ENV_SETTING.into(), Value::Object(excessive));
    assert_eq!(resolve(Path::new("."), &values).env.len(), MAX_KEYS);
}
