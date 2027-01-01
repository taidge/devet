//! Limited Cargo test options applied to plans before executable review.
use devet_tasks::Plan;
use serde_json::Value;
use std::collections::HashSet;

const SETTING: &str = "testing.rustProfiles";
const MAX_PROFILES: usize = 32;
const MAX_FEATURES: usize = 64;
const MAX_FEATURE_BYTES: usize = 4096;
const SEPARATOR: &str = " · ";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub label: String,
    args: Vec<String>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            label: "Default".into(),
            args: vec![],
        }
    }
}

fn release() -> Profile {
    Profile {
        label: "Release".into(),
        args: vec!["--release".into()],
    }
}

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 256
        && label.trim() == label
        && label.chars().count() <= 64
        && !label.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
        })
}

// Cargo accepts a feature name or package/feature. The setting represents
// one name per array element, never a list of shell words or Cargo options.
fn valid_feature(name: &str) -> bool {
    fn ident(s: &str, package: bool) -> bool {
        let mut chars = s.chars();
        chars
            .next()
            .is_some_and(|c| c == '_' || c.is_alphanumeric())
            && chars.all(|c| {
                c.is_alphanumeric()
                    || matches!(c, '_' | '-')
                    || (!package && matches!(c, '.' | '+'))
            })
    }
    name.len() <= 128
        && match name.split_once('/') {
            Some((package, feature)) => ident(package, true) && ident(feature, false),
            None => ident(name, false),
        }
}

fn read_profile(value: &Value) -> Result<Profile, String> {
    let obj = value.as_object().ok_or("Expected a profile object")?;
    if obj.keys().any(|key| {
        !matches!(
            key.as_str(),
            "label" | "release" | "features" | "noDefaultFeatures" | "allFeatures"
        )
    }) {
        return Err(
            "Only label, release, features, noDefaultFeatures and allFeatures are allowed".into(),
        );
    }
    let label = obj
        .get("label")
        .and_then(Value::as_str)
        .ok_or("Expected a string label")?;
    let flag = |key: &str| match obj.get(key) {
        None => Ok(false),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| format!("{key} must be a boolean")),
    };
    let names = match obj.get("features") {
        Some(Value::Array(names)) => names.as_slice(),
        Some(_) => return Err("features must be an array".into()),
        None => &[],
    };
    from_options(
        label,
        flag("release")?,
        flag("noDefaultFeatures")?,
        flag("allFeatures")?,
        names.iter().map(|name| name.as_str().unwrap_or_default()),
    )
}

fn from_options<'a>(
    label: &str,
    release: bool,
    no_default: bool,
    all: bool,
    names: impl Iterator<Item = &'a str>,
) -> Result<Profile, String> {
    if !valid_label(label) {
        return Err("Expected a nonempty, single-line label of up to 64 characters".into());
    }
    let mut args = vec![];
    if release {
        args.push("--release".into());
    }
    let mut features = Vec::new();
    for (i, name) in names.enumerate() {
        if i >= MAX_FEATURES {
            return Err(format!("Expected at most {MAX_FEATURES} features"));
        }
        if !valid_feature(name) {
            return Err("Invalid Cargo feature name".into());
        }
        if !features.contains(&name) {
            features.push(name);
        }
    }
    if all && (no_default || !features.is_empty()) {
        return Err("allFeatures conflicts with features and noDefaultFeatures".into());
    }
    if all {
        args.push("--all-features".into());
    }
    if no_default {
        args.push("--no-default-features".into());
    }
    if !features.is_empty() {
        let list = features.join(",");
        if list.len() > MAX_FEATURE_BYTES {
            return Err(format!("Feature names exceed {MAX_FEATURE_BYTES} bytes"));
        }
        args.extend(["--features".into(), list]);
    }
    Ok(Profile {
        label: label.into(),
        args,
    })
}

pub fn parse(value: Option<&Value>) -> Result<Vec<Profile>, String> {
    let mut result = vec![Profile::default(), release()];
    let Some(value) = value else {
        return Ok(result);
    };
    let profiles = value
        .as_array()
        .ok_or_else(|| format!("{SETTING} must be an array"))?;
    if profiles.len() > MAX_PROFILES {
        return Err(format!(
            "{SETTING} accepts at most {MAX_PROFILES} custom profiles"
        ));
    }
    let mut labels = result
        .iter()
        .map(|p| p.label.to_lowercase())
        .collect::<HashSet<_>>();
    for (i, raw) in profiles.iter().enumerate() {
        let profile = read_profile(raw).map_err(|e| format!("{SETTING}[{i}]: {e}"))?;
        if !labels.insert(profile.label.to_lowercase()) {
            return Err(format!("{SETTING}[{i}]: Duplicate profile label"));
        }
        result.push(profile);
    }
    Ok(result)
}

fn split(args: &[String]) -> usize {
    args.iter().position(|s| s == "--").unwrap_or(args.len())
}

impl Profile {
    pub fn description(&self) -> String {
        if self.args.is_empty() {
            "Cargo defaults".into()
        } else {
            self.args.join(" ")
        }
    }

    pub fn apply(&self, plan: &mut Plan) -> Result<(), String> {
        if *self == Self::default() {
            return Ok(());
        }
        if !valid_label(&self.label)
            || self.label.eq_ignore_ascii_case("Default")
            || (self.label.eq_ignore_ascii_case("Release") && *self != release())
        {
            return Err("Invalid test profile label".into());
        }
        // Validate every step before editing any of them. Only the Cargo
        // portion may change. The harness, exact names and ignore policy stay
        // identical for every target and every chunk in a large selection.
        if plan.steps.is_empty()
            || plan.steps.iter().any(|step| {
                !matches!(step.program.to_str(), Some("cargo" | "cargo.exe"))
                    || step.args.first().is_none_or(|s| s != "test")
                    || step.args[..split(&step.args)].iter().any(|s| {
                        matches!(
                            s.split('=').next().unwrap_or_default(),
                            "--release"
                                | "-r"
                                | "--profile"
                                | "--features"
                                | "-F"
                                | "--all-features"
                                | "--no-default-features"
                        )
                    })
            })
        {
            return Err("Expected an unmodified Cargo test plan".into());
        }
        for step in &mut plan.steps {
            let at = split(&step.args);
            step.args.splice(at..at, self.args.iter().cloned());
        }
        plan.label.push_str(SEPARATOR);
        plan.label.push_str(&self.label);
        Ok(())
    }
}

/// The debug builder receives a reviewed plan. Reconstruct a legal profile
/// from its first Cargo step, then compare the entire plan, including the
/// executable, environment and all later steps, to a fresh projection.
pub(crate) fn matches_plan(base: &Plan, candidate: &Plan) -> bool {
    if base == candidate {
        return true;
    }
    let Some(label) = candidate
        .label
        .strip_prefix(base.label.as_str())
        .and_then(|s| s.strip_prefix(SEPARATOR))
    else {
        return false;
    };
    let (Some(first), Some(modified)) = (base.steps.first(), candidate.steps.first()) else {
        return false;
    };
    let Some(delta) = modified.args.get(split(&first.args)..split(&modified.args)) else {
        return false;
    };
    if delta.len() > 4 {
        return false;
    }
    let profile = if label == "Release" {
        release()
    } else {
        let has = |flag: &str| delta.iter().any(|s| s == flag);
        let names = delta
            .windows(2)
            .find(|pair| pair[0] == "--features")
            .map(|pair| pair[1].as_str())
            .unwrap_or_default();
        if names.len() > MAX_FEATURE_BYTES {
            return false;
        }
        let Ok(profile) = from_options(
            label,
            has("--release"),
            has("--no-default-features"),
            has("--all-features"),
            names.split(',').filter(|_| !names.is_empty()),
        ) else {
            return false;
        };
        profile
    };
    let mut projected = base.clone();
    profile.apply(&mut projected).is_ok() && projected == *candidate
}

#[cfg(test)]
mod tests {
    use super::*;
    use devet_tasks::Step;
    use serde_json::json;

    fn base() -> Plan {
        let step = |name: &str| Step {
            label: name.into(),
            program: "cargo".into(),
            args: [
                "test",
                "--test",
                name,
                "--",
                "--exact",
                "--ignored",
                "tests::same",
            ]
            .map(str::to_owned)
            .into(),
            cwd: "project".into(),
            env: Default::default(),
            matchers: vec!["$rustc".into()],
            background: None,
        };
        Plan {
            label: "Run suite".into(),
            steps: vec![step("one"), step("two")],
        }
    }

    #[test]
    fn profiles_preserve_order_and_only_change_cargo_before_the_separator() {
        let profiles = parse(Some(&json!([
            {
                "label": "精简 Build",
                "release": true,
                "noDefaultFeatures": true,
                "features": ["serde/derive", "log-v2", "serde/derive", "C++", "v1.2"]
            },
            {"label": "Everything", "allFeatures": true}
        ])))
        .unwrap();
        assert_eq!(parse(None).unwrap().as_slice(), &profiles[..2]);
        assert_eq!(profiles[0], Profile::default());
        assert_eq!(profiles[1].label, "Release");
        assert_eq!(profiles[1].description(), "--release");
        assert_eq!(
            profiles[2].description(),
            "--release --no-default-features --features serde/derive,log-v2,C++,v1.2"
        );
        assert_eq!(profiles[3].description(), "--all-features");
        let original = base();
        for profile in &profiles {
            let mut run = original.clone();
            profile.apply(&mut run).unwrap();
            assert!(matches_plan(&original, &run));
            if profile == &Profile::default() {
                assert_eq!(run, original);
                continue;
            }
            assert_eq!(run.label, format!("Run suite · {}", profile.label));
            for (before, after) in original.steps.iter().zip(&run.steps) {
                let at = split(&after.args);
                assert_eq!(after.args[..3], before.args[..3]);
                assert_eq!(after.args[3..at].join(" "), profile.description());
                assert_eq!(after.args[at..], before.args[3..]);
            }
        }
        let mut compile = original.clone();
        for step in &mut compile.steps {
            step.args.truncate(3);
            step.args.push("--no-run".into());
        }
        profiles[1].apply(&mut compile).unwrap();
        assert_eq!(
            compile.steps[1].args,
            ["test", "--test", "two", "--no-run", "--release"]
        );
    }

    #[test]
    fn reject_untrusted_fields_ambiguous_labels_and_malformed_features() {
        for value in [
            json!(null),
            json!({}),
            json!([false]),
            json!([{}]),
            json!([{"label": "   "}]),
            json!([{"label":"a\nb"}]),
            json!([{"label": "a\u{202e}b"}]),
            json!([{"label":"a".repeat(65)}]),
            json!([{"label":"default"}]),
            json!([{"label":"RELEASE"}]),
            json!([{"label":"Full"}, {"label":"full"}]),
            json!([{"label":"a","release":1}]),
            json!([{"label":"a","features":"x"}]),
            json!([{"label":"a","noDefaultFeatures":null}]),
            json!([{"label":"a","allFeatures":true,"noDefaultFeatures":true}]),
            json!([{"label":"a","allFeatures":true,"features":["x"]}]),
            json!([{"label":"a","command":"other"}]),
            json!([{"label":"a","args":["--config","foo=1"]}]),
            json!([{"label":"a","env":{"RUSTFLAGS":"..."}}]),
            json!([{"label":"a","features":vec!["x"; MAX_FEATURES + 1]}]),
            json!([{"label":"a","features":[false]}]),
        ] {
            assert!(
                parse(Some(&value)).unwrap_err().starts_with(SETTING),
                "{value}"
            );
        }
        for name in [
            "",
            "-r",
            "--",
            "--config",
            "a,b",
            "x y",
            "x\n",
            "a=b",
            "x;echo",
            "../pkg",
            "../x",
            "/feat",
            "pkg/",
            "pkg//name",
            "pkg/-v",
            "a/b/c",
        ] {
            assert!(
                parse(Some(&json!([{"label":"a","features":[name]}]))).is_err(),
                "{name:?}"
            );
        }
    }

    #[test]
    fn applying_and_validating_cover_the_whole_plan_atomically() {
        let profile = parse(Some(
            &json!([{"label":"Tiny","features":["first","second"]}]),
        ))
        .unwrap()
        .pop()
        .unwrap();
        let mut invalid = base();
        invalid.steps[1].program = "other".into();
        let before = invalid.clone();
        assert!(profile.apply(&mut invalid).is_err());
        assert_eq!(invalid, before);
        let original = base();
        let mut planned = original.clone();
        profile.apply(&mut planned).unwrap();
        assert!(matches_plan(&original, &planned));
        let edits: [fn(&mut Plan); 9] = [
            |p: &mut Plan| p.steps[0].args[3] = "--config".into(),
            |p: &mut Plan| p.steps[0].args[4] = "--release".into(),
            |p: &mut Plan| p.steps[1].args[4] = "different".into(),
            |p: &mut Plan| p.steps[1].args.push("another_test".into()),
            |p: &mut Plan| p.steps[0].program = "other".into(),
            |p: &mut Plan| p.steps[1].cwd = "elsewhere".into(),
            |p: &mut Plan| {
                p.steps[1].env.insert("RUSTFLAGS".into(), "...".into());
            },
            |p: &mut Plan| p.steps.truncate(1),
            |p: &mut Plan| p.label = "Run suite · Release".into(),
        ];
        for edit in edits {
            let mut modified = planned.clone();
            edit(&mut modified);
            assert!(!matches_plan(&original, &modified));
        }
    }
}
