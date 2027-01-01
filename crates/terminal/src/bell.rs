//! Terminal bell preferences. PTY signalling is independent of presentation.
use serde_json::{Map, Value};
use std::time::Duration;

/// An effective terminal bell after resolving accessibility preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Signal {
    pub volume: Option<f64>,
    pub announcement: bool,
}

/// A missing override follows the effective screen reader state. Resolve
/// this at notification time so a reader can attach after settings load.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SignalSettings {
    screen_reader: Option<bool>,
    sound: Option<bool>,
    announcement: Option<bool>,
    volume: f64,
}

impl Default for SignalSettings {
    fn default() -> Self {
        Self {
            screen_reader: None,
            sound: None,
            announcement: None,
            volume: 70.,
        }
    }
}

fn modality(value: &Value) -> Option<bool> {
    match value.as_str() {
        Some("auto") => None,
        Some("on" | "always") => Some(true),
        // A BEL emitted by a child process is never a user gesture.
        _ => Some(false),
    }
}

impl SignalSettings {
    pub fn load(values: &Map<String, Value>) -> Self {
        let screen_reader = match values
            .get("editor.accessibilitySupport")
            .and_then(Value::as_str)
        {
            Some("on") => Some(true),
            Some("off") => Some(false),
            _ => None,
        };
        // Migrate each missing field separately. An explicit "auto" must
        // not fall through to a legacy value for the same modality.
        let bell = values.get("accessibility.signals.terminalBell");
        let invalid = Value::Null;
        let field = |key: &str| match bell {
            Some(Value::Object(fields)) => fields.get(key),
            Some(_) => Some(&invalid),
            None => None,
        };
        let sound = if let Some(value) = field("sound") {
            modality(value)
        } else if let Some(enabled) = values
            .get("terminal.integrated.enableBell")
            .and_then(Value::as_bool)
        {
            Some(enabled)
        } else {
            values.get("audioCues.terminalBell").and_then(modality)
        };
        let announcement = if let Some(value) = field("announcement") {
            modality(value)
        } else {
            match values.get("accessibility.alert.terminalBell") {
                Some(Value::Bool(true)) | None => None,
                Some(value) => modality(value),
            }
        };
        // The schema supplies 70 when unset. The signal service falls back
        // to 50 for a non-numeric setting, and respects an explicit mute.
        let volume = values
            .get("accessibility.signalOptions.volume")
            .or_else(|| values.get("accessibility.signalOptions")?.get("volume"))
            .or_else(|| values.get("accessibility.signals.sounds.volume"))
            .or_else(|| values.get("audioCues.volume"))
            .map_or(Self::default().volume, |value| {
                value.as_f64().unwrap_or(50.).clamp(0., 100.)
            });
        Self {
            screen_reader,
            sound,
            announcement,
            volume,
        }
    }

    pub fn resolve(self, screen_reader: bool) -> Signal {
        let reader = self.screen_reader.unwrap_or(screen_reader);
        Signal {
            volume: (self.sound.unwrap_or(reader) && self.volume > 0.).then_some(self.volume),
            announcement: self.announcement.unwrap_or(reader),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
    pub duration: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            duration: Duration::from_millis(1000),
        }
    }
}

impl Settings {
    pub fn load(values: &Map<String, Value>) -> Self {
        let defaults = Self::default();
        // Migrate the deprecated key in memory only. An explicit modern
        // setting always wins, including false or a malformed value.
        let enabled = values
            .get("terminal.integrated.enableVisualBell")
            .or_else(|| values.get("terminal.integrated.enableBell"))
            .and_then(Value::as_bool)
            .unwrap_or(defaults.enabled);
        // The schema permits fractional milliseconds. Keep sub-ms precision
        // and bound the delay to the signed 32-bit timer range before adding
        // it to an Instant. Zero intentionally expires immediately.
        let duration = values
            .get("terminal.integrated.bellDuration")
            .and_then(Value::as_f64)
            .filter(|ms| (0.0..=f64::from(i32::MAX)).contains(ms))
            .map(|ms| Duration::from_secs_f64(ms / 1000.0))
            .unwrap_or(defaults.duration);
        Self { enabled, duration }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn load(value: Value) -> Settings {
        Settings::load(value.as_object().unwrap())
    }

    fn signals(value: Value) -> SignalSettings {
        SignalSettings::load(value.as_object().unwrap())
    }

    fn signal(volume: Option<f64>, announcement: bool) -> Signal {
        Signal {
            volume,
            announcement,
        }
    }

    #[test]
    fn auto_signals_follow_the_reader_and_editor_override_at_delivery() {
        let auto = signals(json!({}));
        assert_eq!(auto, SignalSettings::default());
        assert_eq!(auto.resolve(false), Signal::default());
        assert_eq!(auto.resolve(true), signal(Some(70.), true));
        for setting in [json!("auto"), json!("always"), json!(true), json!(null)] {
            let prefs = signals(json!({
                "editor.accessibilitySupport": setting,
                "accessibility.signals.terminalBell": {"sound":"auto", "announcement":"auto"}
            }));
            assert_eq!(prefs, auto);
        }
        let forced = signals(json!({
            "editor.accessibilitySupport": "on",
            "accessibility.signalOptions.volume": 35
        }));
        let disabled = signals(json!({"editor.accessibilitySupport":"off"}));
        for attached in [false, true] {
            assert_eq!(forced.resolve(attached), signal(Some(35.), true));
            assert_eq!(disabled.resolve(attached), Signal::default());
        }
    }

    #[test]
    fn explicit_modalities_are_independent_and_pty_output_is_not_a_gesture() {
        for (sound, announcement, expected) in [
            ("on", "always", signal(Some(37.), true)),
            ("off", "on", signal(None, true)),
            ("always", "off", signal(Some(37.), false)),
            ("userGesture", "userGesture", Signal::default()),
        ] {
            let prefs = signals(json!({
                "editor.accessibilitySupport": "off",
                "accessibility.signals.terminalBell": {"sound":sound,"announcement":announcement},
                "accessibility.signalOptions.volume": 37
            }));
            assert_eq!(prefs.resolve(false), expected);
            assert_eq!(prefs.resolve(true), expected);
        }
    }

    #[test]
    fn modern_fields_override_legacy_keys_individually_without_changing_the_visual_bell() {
        let mut values = json!({
            "terminal.integrated.enableVisualBell": false,
            "terminal.integrated.enableBell": true,
            "audioCues.terminalBell": "off",
            "accessibility.alert.terminalBell": false,
            "audioCues.volume": 23
        });
        let read = |value: &Value| SignalSettings::load(value.as_object().unwrap());
        assert_eq!(read(&values).resolve(false), signal(Some(23.), false));
        values["accessibility.signals.terminalBell"] = json!({"sound":"auto"});
        let partial = read(&values);
        assert_eq!(partial.resolve(false), Signal::default());
        assert_eq!(partial.resolve(true), signal(Some(23.), false));
        values["accessibility.signals.terminalBell"] = json!({"sound":"off","announcement":"auto"});
        assert_eq!(read(&values).resolve(true), signal(None, true));
        assert!(!Settings::load(values.as_object().unwrap()).enabled);
        values.as_object_mut().unwrap().clear();
        assert_eq!(read(&values), SignalSettings::default());
        assert_eq!(partial.resolve(true), signal(Some(23.), false));
    }

    #[test]
    fn legacy_alert_true_means_auto_and_legacy_strings_keep_their_modes() {
        let old = signals(json!({
            "audioCues.terminalBell":"on",
            "accessibility.alert.terminalBell":true
        }));
        assert_eq!(old.resolve(false), signal(Some(70.), false));
        assert_eq!(old.resolve(true), signal(Some(70.), true));
        let silent = signals(json!({
            "terminal.integrated.enableBell":false,
            "accessibility.alert.terminalBell":"always"
        }));
        assert_eq!(silent.resolve(true), signal(None, true));
        assert_eq!(silent.resolve(false), signal(None, true));
    }

    #[test]
    fn volume_migration_preserves_mute_and_clamps_without_disabling_announcements() {
        let mut values = json!({
            "audioCues.volume": 12,
            "accessibility.signals.sounds.volume": 22,
            "accessibility.signalOptions": {"volume": 29}
        });
        let resolve =
            |value: &Value| SignalSettings::load(value.as_object().unwrap()).resolve(true);
        assert_eq!(resolve(&values), signal(Some(29.), true));
        values
            .as_object_mut()
            .unwrap()
            .remove("accessibility.signalOptions");
        assert_eq!(resolve(&values), signal(Some(22.), true));
        for (raw, volume) in [
            (json!(0), None),
            (json!(-10), None),
            (json!(23.75), Some(23.75)),
            (json!(999), Some(100.)),
            (json!(null), Some(50.)),
            (json!("43"), Some(50.)),
        ] {
            values["accessibility.signalOptions.volume"] = raw;
            assert_eq!(resolve(&values), signal(volume, true));
        }
    }

    #[test]
    fn invalid_modern_modes_do_not_activate_deprecated_overrides() {
        let malformed = signals(json!({
            "accessibility.signals.terminalBell":"on",
            "terminal.integrated.enableBell":true
        }));
        assert_eq!(malformed.resolve(true), Signal::default());
        for invalid in [json!("none"), json!(true), json!(null), json!({})] {
            let prefs = signals(json!({
                "accessibility.signals.terminalBell": {"sound":invalid,"announcement":invalid},
                "terminal.integrated.enableBell":true,
                "accessibility.alert.terminalBell":"on"
            }));
            assert_eq!(prefs.resolve(false), Signal::default());
            assert_eq!(prefs.resolve(true), Signal::default());
        }
    }

    #[test]
    fn visual_bell_is_opt_in_and_independent_of_sound() {
        let defaults = Settings {
            enabled: false,
            duration: Duration::from_secs(1),
        };
        assert_eq!(Settings::default(), defaults);
        assert_eq!(load(json!({})), defaults);
        assert_eq!(
            load(json!({"accessibility.signals.terminalBell": {"sound": "on"}})),
            defaults,
        );
        assert!(load(json!({"terminal.integrated.enableBell": true})).enabled);
        for enabled in [false, true] {
            let settings = load(json!({
                "terminal.integrated.enableBell": !enabled,
                "terminal.integrated.enableVisualBell": enabled,
                "terminal.integrated.bellDuration": 25
            }));
            assert_eq!(settings.enabled, enabled);
            assert_eq!(settings.duration, Duration::from_millis(25));
        }
    }

    #[test]
    fn malformed_flags_never_turn_on_a_bell() {
        for value in [json!(null), json!(1), json!("true"), json!([]), json!({})] {
            assert!(!load(json!({"terminal.integrated.enableBell": value})).enabled);
            let settings = load(json!({
                "terminal.integrated.enableVisualBell": value,
                "terminal.integrated.enableBell": true,
            }));
            assert_eq!(settings, Settings::default());
        }
    }

    #[test]
    fn valid_durations_include_zero_and_fractional_milliseconds() {
        for (ms, expected) in [
            (json!(0), Duration::ZERO),
            (json!(0.25), Duration::from_micros(250)),
            (json!(315.5), Duration::from_micros(315_500)),
            (json!(i32::MAX), Duration::from_millis(i32::MAX as u64)),
        ] {
            let settings = load(json!({
                "terminal.integrated.enableVisualBell": true,
                "terminal.integrated.bellDuration": ms,
            }));
            assert!(settings.enabled);
            assert_eq!(settings.duration, expected);
        }
    }

    #[test]
    fn malformed_or_unrepresentable_delays_use_default_without_affecting_enablement() {
        for ms in [
            json!(null),
            json!(true),
            json!("1200"),
            json!([]),
            json!({}),
            json!(-1),
            json!(-0.01),
            json!(2_147_483_648_u64),
            json!(u64::MAX),
            json!(f64::MAX),
        ] {
            let settings = load(json!({
                "terminal.integrated.enableBell": true,
                "terminal.integrated.bellDuration": ms,
            }));
            assert!(settings.enabled);
            assert_eq!(settings.duration, Duration::from_secs(1));
        }
    }
}
