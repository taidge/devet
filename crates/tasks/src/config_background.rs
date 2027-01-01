//! Split named diagnostic matchers from the one readiness signal for a step.
//! Planning and execution must accept exactly the same line expressions.
use crate::{Background, matcher};
use regex::{Regex, RegexBuilder};
use serde_json::Value;

const MAX_PATTERN: usize = 4096;
const MAX_REGEX: usize = 1 << 20;

pub(crate) fn background_regex(pattern: &str) -> Result<Regex, String> {
    if pattern.len() > MAX_PATTERN {
        return Err(format!("Background pattern exceeds {MAX_PATTERN} bytes"));
    }
    if pattern.trim().is_empty() || pattern.contains(['\0', '\r', '\n']) {
        return Err("Expected a non-empty single-line background pattern".into());
    }
    RegexBuilder::new(pattern)
        .size_limit(MAX_REGEX)
        .dfa_size_limit(MAX_REGEX)
        .build()
        .map_err(|e| format!("Invalid background regular expression: {e}"))
}

pub(super) fn enabled(data: &Value) -> Result<bool, String> {
    let flag = |key: &str| {
        data.get(key)
            .map(|v| v.as_bool().ok_or_else(|| format!("Expected boolean {key}")))
            .transpose()
    };
    match (flag("isBackground")?, flag("isWatching")?) {
        (Some(a), Some(b)) if a != b => Err("Conflicting isBackground and isWatching flags".into()),
        (Some(v), _) | (_, Some(v)) => Ok(v),
        _ => Ok(false),
    }
}

fn pattern(rule: &Value, key: &str) -> Result<String, String> {
    let raw = match rule.get(key) {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Object(object)) if object.len() == 1 => {
            object.get("regexp").and_then(Value::as_str)
        }
        _ => None,
    }
    .ok_or_else(|| format!("Expected {key} as a string or an object with regexp"))?;
    if raw.len() > MAX_PATTERN {
        return Err(format!("{key} exceeds {MAX_PATTERN} bytes"));
    }
    Ok(raw.to_owned())
}

fn monitor(rule: &Value) -> Result<Background, String> {
    let object = rule
        .as_object()
        .ok_or("Expected a background matcher object")?;
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "activeOnStart" | "beginsPattern" | "endsPattern"
        ) {
            return Err(format!("Unsupported background matcher field: {key}"));
        }
    }
    let active_on_start = match rule.get("activeOnStart") {
        Some(v) => v.as_bool().ok_or("Expected boolean activeOnStart")?,
        None => false,
    };
    Ok(Background {
        active_on_start,
        begins: pattern(rule, "beginsPattern")?,
        ends: pattern(rule, "endsPattern")?,
    })
}

fn dummy(pattern: &Value) -> bool {
    match pattern {
        Value::Array(items) => items.is_empty(),
        Value::Object(obj) if obj.len() == 1 => {
            matches!(pattern["regexp"].as_str(), Some("^$" | "^DO_NOT_MATCH$"))
        }
        _ => false,
    }
}

fn matcher_parts(item: &Value) -> Result<(Option<&str>, Option<Background>), String> {
    if let Some(name) = item.as_str() {
        return Ok(((!name.is_empty()).then_some(name), None));
    }
    let object = item
        .as_object()
        .ok_or("Expected a problem matcher name or object")?;
    for (key, value) in object {
        match key.as_str() {
            "background" | "watching" | "base" => {}
            "owner" | "source" | "name" | "label" if value.is_string() => {}
            "pattern" if dummy(value) => {}
            "pattern" => {
                return Err(
                    "Unsupported custom diagnostic pattern. Use a named problem matcher or base."
                        .into(),
                );
            }
            _ => return Err(format!("Unsupported problem matcher field: {key}")),
        }
    }
    let base = object
        .get("base")
        .map(|v| {
            v.as_str()
                .filter(|s| !s.is_empty())
                .ok_or("Expected a problem matcher base name")
        })
        .transpose()?;
    let rule = match (item.get("background"), item.get("watching")) {
        (Some(_), Some(_)) => return Err("Choose only one of background or watching".into()),
        (Some(v), None) | (None, Some(v)) => Some(monitor(v)?),
        _ if base.is_some() => None,
        _ => return Err("Expected a problem matcher base or background rule".into()),
    };
    Ok((base, rule))
}

// tsc emits an optional localised timestamp, both on startup and rebuilds.
// Match English compiler status messages with either new or older endings.
fn typescript() -> Background {
    let starts = concat!(
        r"(?:Starting compilation in watch mode|",
        r"File change detected\. Starting incremental compilation)"
    );
    Background {
        active_on_start: true,
        begins: starts.into(),
        ends: r"(?:Found [0-9]+ errors?|Compilation complete)\. Watching for file changes\.".into(),
    }
}

pub(super) fn parse(
    data: &Value,
    budget: &mut usize,
) -> Result<(Vec<String>, Option<Background>), String> {
    let watching = enabled(data)?;
    let items = match data.get("problemMatcher") {
        None => &[][..],
        Some(Value::Array(values)) if values.len() > 4096 => {
            return Err("Too many problemMatcher entries".into());
        }
        Some(Value::Array(values)) => values.as_slice(),
        Some(single) => std::slice::from_ref(single),
    };
    let mut names = Vec::new();
    let mut background = None;
    for (i, item) in items.iter().enumerate() {
        let (name, mut rule) =
            matcher_parts(item).map_err(|e| format!("problemMatcher[{i}]: {e}"))?;
        if let Some(name) = name {
            if !matcher::supported(name) {
                return Err(format!("Unsupported problem matcher: {name}"));
            }
            names.push(name.to_owned());
            if watching && rule.is_none() && matches!(name, "$tsc-watch" | "tsc-watch") {
                rule = Some(typescript());
            }
        }
        if let Some(rule) = rule {
            if !watching {
                return Err("A problemMatcher background rule requires isBackground: true".into());
            }
            if background.replace(rule).is_some() {
                return Err("Expected only one background rule in problemMatcher".into());
            }
        }
    }
    if watching && background.is_none() {
        return Err("A background task requires problemMatcher.background with beginsPattern and endsPattern".into());
    }
    if let Some(rule) = &background {
        // Charge inherited definitions once per configured step. Cloned
        // dependency plans separately account for the retained source text.
        let remaining = budget
            .checked_sub(rule.begins.len() + rule.ends.len())
            .ok_or("Background patterns in tasks.json exceed 256 KiB")?;
        for (key, text) in [("beginsPattern", &rule.begins), ("endsPattern", &rule.ends)] {
            background_regex(text).map_err(|e| format!("problemMatcher.background.{key}: {e}"))?;
        }
        *budget = remaining;
    }
    Ok((names, background))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plan(data: Value) -> Result<(Vec<String>, Option<Background>), String> {
        let mut budget = 256 * 1024;
        parse(&data, &mut budget)
    }

    #[test]
    fn tsc_watch_is_an_ordinary_diagnostic_until_enabled_and_accepts_an_override() {
        let mut data = json!({"problemMatcher":"$tsc-watch"});
        let (names, background) = plan(data.clone()).unwrap();
        assert_eq!(names, ["$tsc-watch"]);
        assert!(background.is_none());
        data["isBackground"] = json!(true);
        let (_, rule) = plan(data).unwrap();
        let rule = rule.unwrap();
        assert!(rule.active_on_start);
        let start = background_regex(&rule.begins).unwrap();
        let end = background_regex(&rule.ends).unwrap();
        assert!(start.is_match("[12:44:01 PM] Starting compilation in watch mode..."));
        assert!(start.is_match("File change detected. Starting incremental compilation..."));
        assert!(end.is_match("[12:44:03 PM] Found 0 errors. Watching for file changes."));
        assert!(end.is_match("Found 1 error. Watching for file changes."));
        assert!(end.is_match("Compilation complete. Watching for file changes."));
        assert!(!end.is_match("src.ts(2,5): error TS1234: bad value"));
        let (names, rule) = plan(
            json!({"isBackground":true,"problemMatcher":{"base":"$tsc-watch",
            "background":{"beginsPattern":"start","endsPattern":"ready"}}}),
        )
        .unwrap();
        assert_eq!(names, ["$tsc-watch"]);
        assert_eq!(rule.unwrap().ends, "ready");
    }

    #[test]
    fn only_explicitly_empty_diagnostic_placeholders_are_ignored() {
        let signal =
            json!({"activeOnStart":true,"beginsPattern":"^.*$","endsPattern":{"regexp":"Ready"}});
        for dummy in [
            json!([]),
            json!({"regexp":"^$"}),
            json!({"regexp":"^DO_NOT_MATCH$"}),
        ] {
            let (names, rule) = plan(json!({"isBackground":true,"problemMatcher":[
                {"owner":"build","pattern":dummy,"background":signal},"$gcc"
            ]}))
            .unwrap();
            assert_eq!(names, ["$gcc"]);
            assert!(rule.unwrap().active_on_start);
        }
        for pattern in [
            json!({"regexp":"^err (.*)"}),
            json!({"regexp":"^$","message":1}),
            json!([{"regexp":"^.+$"}]),
        ] {
            let error = plan(json!({"isBackground":true,"problemMatcher":{
                "base":"$gcc","pattern":pattern,"background":signal
            }}))
            .unwrap_err();
            assert!(error.contains("custom diagnostic pattern"), "{error}");
        }
    }

    #[test]
    fn invalid_or_ambiguous_signals_fail_during_planning() {
        let signal = json!({"beginsPattern":"start","endsPattern":"end"});
        for bad in [
            json!({"isBackground":"true"}),
            json!({"isWatching":1}),
            json!({"isBackground":true,"isWatching":false,"problemMatcher":"$tsc-watch"}),
            json!({"isBackground":true,"problemMatcher":"$gcc"}),
            json!({"isBackground":true,"problemMatcher":[]}),
            json!({"isBackground":true,"problemMatcher":{"base":"$missing","background":signal}}),
            json!({"isBackground":true,"problemMatcher":{"watching":signal,"background":signal}}),
            json!({"isBackground":true,"problemMatcher":[{"background":signal},"$tsc-watch"]}),
            json!({"isBackground":true,"problemMatcher":[{"background":signal},{"watching":signal}]}),
            json!({"problemMatcher":{"background":signal}}),
            json!({"problemMatcher":vec!["$gcc";4097]}),
        ] {
            assert!(plan(bad.clone()).is_err(), "accepted {bad}");
        }
        for (key, value) in [
            ("activeOnStart", json!(1)),
            ("beginsPattern", json!("[")),
            ("beginsPattern", json!("  ")),
            ("beginsPattern", json!({"regexp":"\0"})),
            ("endsPattern", json!({})),
            ("endsPattern", json!({"regexp":false})),
            ("endsPattern", json!("a\nb")),
            ("endsPattern", json!("界".repeat(1366))),
            ("endsPattern", json!("a{10000000}")),
        ] {
            let mut invalid = signal.clone();
            invalid[key] = value;
            let err = plan(json!({"isBackground":true,"problemMatcher":{"background":invalid}}))
                .unwrap_err();
            assert!(err.contains(key), "{err}");
        }
        for key in ["beginsPattern", "endsPattern"] {
            let mut incomplete = signal.clone();
            incomplete.as_object_mut().unwrap().remove(key);
            let err = plan(json!({"isWatching":true,"problemMatcher":{"watching":incomplete}}))
                .unwrap_err();
            assert!(err.contains(key), "{err}");
        }
    }
}
