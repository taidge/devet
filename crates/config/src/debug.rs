//! Debug preferences read from workspace settings.
#[cfg(test)]
use crate::settings::MAX_BYTES;
use crate::settings::load_settings;
use serde_json::Value;
use std::path::Path;

const EXPAND: &str = "debug.autoExpandLazyVariables";
const TASK_ERRORS: &str = "debug.onTaskErrors";
const ACCESSIBILITY: &str = "editor.accessibilitySupport";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LazyMode {
    #[default]
    Auto,
    On,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LazySettings {
    pub mode: LazyMode,
    pub accessibility: LazyMode,
}

impl LazyMode {
    fn resolve(self, automatic: bool) -> bool {
        match self {
            Self::Auto => automatic,
            Self::On => true,
            Self::Off => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskErrors {
    #[default]
    Prompt,
    Abort,
    ShowErrors,
    DebugAnyway,
}

impl TaskErrors {
    pub fn load(root: &Path) -> Result<Self, String> {
        load_settings(root, Self::parse)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::Abort => "abort",
            Self::ShowErrors => "showErrors",
            Self::DebugAnyway => "debugAnyway",
        }
    }

    fn parse(text: &str) -> Result<Self, String> {
        let settings = crate::jsonc(text)?;
        let object = settings.as_object().ok_or("Expected a settings object")?;
        let Some(value) = object.get(TASK_ERRORS) else {
            return Ok(Self::default());
        };
        match value.as_str() {
            Some("prompt") => Ok(Self::Prompt),
            Some("abort") => Ok(Self::Abort),
            Some("showErrors") => Ok(Self::ShowErrors),
            Some("debugAnyway") => Ok(Self::DebugAnyway),
            _ => Err(format!(
                "{TASK_ERRORS} must be \"prompt\", \"abort\", \"showErrors\" or \"debugAnyway\""
            )),
        }
    }
}

impl LazySettings {
    /// Read only the workspace's top-level settings. Missing settings inherit
    /// the defaults. Invalid settings must not silently opt in to evaluation.
    pub fn load(root: &Path) -> Result<Self, String> {
        load_settings(root, Self::parse)
    }

    fn parse(text: &str) -> Result<Self, String> {
        let settings = crate::jsonc(text)?;
        let object = settings.as_object().ok_or("Expected a settings object")?;
        let mode = |key: &str| match object.get(key) {
            None => Ok(LazyMode::Auto),
            Some(Value::String(s)) if s == "auto" => Ok(LazyMode::Auto),
            Some(Value::String(s)) if s == "on" => Ok(LazyMode::On),
            Some(Value::String(s)) if s == "off" => Ok(LazyMode::Off),
            // The debugger preference used to be boolean.
            Some(Value::Bool(on)) if key == EXPAND => {
                Ok(if *on { LazyMode::On } else { LazyMode::Off })
            }
            _ => Err(format!("{key} must be \"auto\", \"on\" or \"off\"")),
        };
        Ok(Self {
            mode: mode(EXPAND)?,
            accessibility: mode(ACCESSIBILITY)?,
        })
    }

    pub fn enabled(self, screen_reader: bool) -> bool {
        self.mode.resolve(self.accessibility.resolve(screen_reader))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_error_policy_matches_only_the_four_top_level_workspace_values() {
        for (name, policy) in [
            ("prompt", TaskErrors::Prompt),
            ("abort", TaskErrors::Abort),
            ("showErrors", TaskErrors::ShowErrors),
            ("debugAnyway", TaskErrors::DebugAnyway),
        ] {
            let text = format!(r#"{{"debug.onTaskErrors":"{name}"}}"#);
            assert_eq!(TaskErrors::parse(&text).unwrap(), policy);
            assert_eq!(policy.as_str(), name);
        }
        for text in [
            "{}",
            r#"{"debug":{"onTaskErrors":"abort"},"[rust]":{"debug.onTaskErrors":"debugAnyway"}}"#,
        ] {
            assert_eq!(TaskErrors::parse(text).unwrap(), TaskErrors::Prompt);
        }
        for text in ["null", "[]", "{/* broken"] {
            assert!(TaskErrors::parse(text).is_err());
        }
    }

    #[test]
    fn task_errors_and_lazy_expansion_validate_independently() {
        for value in [
            "true",
            "null",
            "42",
            "[]",
            "{}",
            r#""DebugAnyway""#,
            r#""debugAnyway ""#,
        ] {
            let text = format!(r#"{{"{TASK_ERRORS}":{value},"{EXPAND}":"off"}}"#);
            assert!(TaskErrors::parse(&text).unwrap_err().contains(TASK_ERRORS));
            assert_eq!(LazySettings::parse(&text).unwrap().mode, LazyMode::Off);
        }
        for key in [EXPAND, ACCESSIBILITY] {
            let text = format!(r#"{{"{TASK_ERRORS}":"showErrors","{key}":null}}"#);
            assert_eq!(TaskErrors::parse(&text).unwrap(), TaskErrors::ShowErrors);
            assert!(LazySettings::parse(&text).unwrap_err().contains(key));
        }
    }

    #[test]
    fn debug_overrides_accessibility_which_overrides_platform_detection() {
        for (mode, accessibility, expected) in [
            ("auto", "auto", [false, true]),
            ("auto", "on", [true, true]),
            ("auto", "off", [false, false]),
            ("on", "off", [true, true]),
            ("off", "on", [false, false]),
        ] {
            let settings = LazySettings::parse(&format!(
                r#"{{"{EXPAND}":"{mode}","{ACCESSIBILITY}":"{accessibility}"}}"#,
            ))
            .unwrap();
            assert_eq!([settings.enabled(false), settings.enabled(true)], expected);
        }
        assert_eq!(LazySettings::parse("{}").unwrap(), LazySettings::default());
        for flag in [false, true] {
            let settings = LazySettings::parse(&format!(r#"{{"{EXPAND}":{flag}}}"#)).unwrap();
            assert_eq!(settings.enabled(!flag), flag);
        }
    }

    #[test]
    fn only_top_level_dotted_keys_apply_and_invalid_values_report_the_key() {
        let nested = r#"{ "debug":{"autoExpandLazyVariables":"on"},
            "[rust]":{"editor.accessibilitySupport":"on"} }"#;
        assert_eq!(
            LazySettings::parse(nested).unwrap(),
            LazySettings::default()
        );
        for (key, value) in [
            (EXPAND, "null"),
            (EXPAND, r#""enabled""#),
            (ACCESSIBILITY, "true"),
        ] {
            assert!(
                LazySettings::parse(&format!(r#"{{"{key}":{value}}}"#))
                    .unwrap_err()
                    .contains(key)
            );
        }
        for invalid in ["[]", "null", "{/* unfinished", "{ not json }"] {
            assert!(LazySettings::parse(invalid).is_err());
        }
    }

    #[test]
    fn workspace_loads_bounded_jsonc_without_writing_or_leaking_between_roots() {
        use std::fs;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("devet-config-{}-{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let folder = root.join(".vscode");
        let path = folder.join("settings.json");
        assert_eq!(LazySettings::load(&root).unwrap(), LazySettings::default());
        assert_eq!(TaskErrors::load(&root).unwrap(), TaskErrors::Prompt);
        assert!(!folder.exists());
        fs::create_dir(&folder).unwrap();
        let text = "\u{feff}{ // Workspace only\r\n \"editor.accessibilitySupport\": \"on\", \"debug.onTaskErrors\":\"abort\", /* fallback */ }";
        fs::write(&path, text).unwrap();
        assert!(LazySettings::load(&root).unwrap().enabled(false));
        assert_eq!(TaskErrors::load(&root).unwrap(), TaskErrors::Abort);
        assert_eq!(TaskErrors::load(&folder).unwrap(), TaskErrors::Prompt);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert_eq!(
            LazySettings::load(&folder).unwrap(),
            LazySettings::default()
        );
        fs::write(&path, [0xff]).unwrap();
        assert!(LazySettings::load(&root).is_err());
        assert!(TaskErrors::load(&root).is_err());
        fs::write(&path, format!("{{}}{}", " ".repeat(MAX_BYTES))).unwrap();
        assert!(LazySettings::load(&root).unwrap_err().contains("1 MiB"));
        assert!(TaskErrors::load(&root).unwrap_err().contains("1 MiB"));
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(
            TaskErrors::load(&root)
                .unwrap_err()
                .contains("must be a file")
        );
        fs::remove_dir(&path).unwrap();
        fs::remove_dir(&folder).unwrap();
        fs::remove_dir(&root).unwrap();
    }
}
