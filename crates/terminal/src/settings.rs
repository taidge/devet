//! Workbench preferences translated to glitty-core data types.
use crate::{CursorShape, Interaction, Scrollback, decorations::Settings};
use serde_json::{Map, Value};
use std::sync::Arc;

pub trait InteractionSettings: Sized {
    fn from_settings(settings: &Map<String, Value>) -> Self;
}
impl InteractionSettings for Interaction {
    fn from_settings(settings: &Map<String, Value>) -> Self {
        let mut options = Self::default();
        let string = |key: &str| settings.get(key).and_then(Value::as_str);
        let shape = |s: Option<&str>, fallback| match s {
            Some("block") => CursorShape::Block,
            Some("line") => CursorShape::Line,
            Some("underline") => CursorShape::Underline,
            _ => fallback,
        };
        options.cursor.shape = shape(
            string("terminal.integrated.cursorStyle"),
            CursorShape::Block,
        );
        options.cursor.inactive = match string("terminal.integrated.cursorStyleInactive") {
            Some("none") => CursorShape::Hidden,
            value => shape(value, CursorShape::Outline),
        };
        if let Some(width) = settings
            .get("terminal.integrated.cursorWidth")
            .and_then(Value::as_f64)
        {
            options.cursor.width = (width.round() as u16).max(1);
        }
        options.cursor.blinking = settings
            .get("terminal.integrated.cursorBlinking")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Some(separators) = string("terminal.integrated.wordSeparators") {
            options.word_separators = Arc::from(separators);
        }
        options
    }
}

#[cfg(test)]
mod interaction_tests {
    use super::*;
    use crate::CursorStyle;
    use serde_json::json;

    fn parse(v: Value) -> Interaction {
        Interaction::from_settings(v.as_object().unwrap())
    }

    #[test]
    fn interaction_defaults_keep_path_suffixes_and_reject_invalid_shapes() {
        let invalid = parse(json!({
            "terminal.integrated.cursorStyle":"none",
            "terminal.integrated.cursorStyleInactive":"beam",
            "terminal.integrated.cursorWidth":"4",
            "terminal.integrated.cursorBlinking":1,
            "terminal.integrated.wordSeparators":null
        }));
        assert_eq!(invalid, Interaction::default());
        assert_eq!(&*invalid.word_separators, " ()[]{}',\"\x60─‘’“”|");
        assert_eq!(invalid.cursor.shape, CursorShape::Block);
        assert_eq!(invalid.cursor.inactive, CursorShape::Outline);
        assert_eq!(invalid.cursor.width, 1);
        assert!(!invalid.cursor.blinking);
    }

    #[test]
    fn interaction_allows_empty_separators_and_limits_width_before_rendering() {
        for (width, expected) in [
            (json!(-1), 1),
            (json!(0), 1),
            (json!(2.8), 3),
            (json!(100000), u16::MAX),
        ] {
            let parsed = parse(json!({
                "terminal.integrated.cursorStyle":"underline",
                "terminal.integrated.cursorStyleInactive":"none",
                "terminal.integrated.cursorWidth":width,
                "terminal.integrated.cursorBlinking":true,
                "terminal.integrated.wordSeparators":""
            }));
            assert_eq!(
                parsed.cursor,
                CursorStyle {
                    shape: CursorShape::Underline,
                    inactive: CursorShape::Hidden,
                    width: expected,
                    blinking: true
                }
            );
            assert!(parsed.word_separators.is_empty());
        }
        for (name, shape) in [
            ("line", CursorShape::Line),
            ("underline", CursorShape::Underline),
            ("block", CursorShape::Block),
        ] {
            let parsed = parse(json!({
                "terminal.integrated.cursorStyle":name,
                "terminal.integrated.cursorStyleInactive":name,
                "terminal.integrated.wordSeparators":"：/🙃"
            }));
            assert_eq!(
                (parsed.cursor.shape, parsed.cursor.inactive),
                (shape, shape)
            );
            assert_eq!(&*parsed.word_separators, "：/🙃");
        }
    }
}

pub trait ScrollbackSettings: Sized {
    const SETTING: &'static str;
    fn from_setting(value: Option<&Value>) -> Self;
}
impl ScrollbackSettings for Scrollback {
    const SETTING: &'static str = "terminal.integrated.scrollback";
    fn from_setting(value: Option<&serde_json::Value>) -> Self {
        value
            .and_then(serde_json::Value::as_u64)
            .map(|rows| Self::new(rows.min(Self::MAX as u64) as usize))
            .unwrap_or_default()
    }
}
#[cfg(test)]
mod scrollback_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scrollback_reads_bounded_unsigned_rows_and_keeps_zero_distinct() {
        let limit = |v| Scrollback::from_setting(Some(&v)).lines();
        assert_eq!(Scrollback::from_setting(None).lines(), 1000);
        for invalid in [
            json!(null),
            json!(false),
            json!(-1),
            json!(0.25),
            json!("12"),
            json!({}),
        ] {
            assert_eq!(limit(invalid), 1000);
        }
        assert_eq!(limit(json!(0)), 0);
        assert_eq!(limit(json!(1)), 1);
        assert_eq!(limit(json!(64000)), 64000);
        assert_eq!(limit(json!(u64::MAX)), Scrollback::MAX);
        assert_eq!(Scrollback::new(usize::MAX).lines(), Scrollback::MAX);
    }
}

pub trait DecorationSettings: Sized {
    const VISIBILITY: &'static str;
    const GUIDE: &'static str;
    fn load(settings: &Map<String, Value>) -> Self;
}
impl DecorationSettings for Settings {
    const VISIBILITY: &'static str = "terminal.integrated.shellIntegration.decorationsEnabled";
    const GUIDE: &'static str = "terminal.integrated.shellIntegration.showCommandGuide";

    fn load(settings: &Map<String, Value>) -> Self {
        let (gutter, ruler) = match settings.get(Self::VISIBILITY).and_then(Value::as_str) {
            Some("never") => (false, false),
            Some("gutter") => (true, false),
            Some("overviewRuler") => (false, true),
            _ => (true, true),
        };
        Self {
            gutter,
            ruler,
            guide: settings
                .get(Self::GUIDE)
                .and_then(Value::as_bool)
                .unwrap_or(true),
        }
    }
}
#[cfg(test)]
mod decoration_tests {
    use super::*;
    use crate::{Frame, marks::Mark};
    fn frame(base: usize, top: usize, rows: usize, scrollback: usize) -> Frame {
        Frame {
            base,
            top,
            lines: vec![vec![]; rows],
            scrollback,
            ..Frame::default()
        }
    }

    fn finished(row: usize, end: usize, code: i32) -> Mark {
        Mark {
            row,
            executed: Some(row),
            end: Some(end),
            exit: Some(code),
            ..Mark::default()
        }
    }

    #[test]
    fn visibility_and_command_guide_are_independent() {
        let mut frame = frame(0, 0, 4, 0);
        frame.marks = vec![finished(1, 3, 0)];
        let mut values = Map::new();
        assert_eq!(Settings::load(&values), Settings::default());
        for (mode, gutter, ruler) in [
            ("both", true, true),
            ("gutter", true, false),
            ("overviewRuler", false, true),
            ("never", false, false),
        ] {
            values.insert(Settings::VISIBILITY.into(), Value::from(mode));
            for guide in [false, true] {
                values.insert(Settings::GUIDE.into(), Value::from(guide));
                let settings = Settings::load(&values);
                assert_eq!(
                    settings,
                    Settings {
                        gutter,
                        ruler,
                        guide
                    }
                );
                assert_eq!(settings.visibility(), mode);
                let p = frame.decorations(settings, 18., Some(1));
                assert_eq!(!p.gutter.is_empty(), gutter);
                assert_eq!(p.guide_at(1), guide.then_some(1..3));
                assert_eq!(p.height, if ruler { 72 } else { 0 });
                assert_eq!(p.tick_height, if ruler { 12 } else { 0 });
                assert_eq!(p.navigation, ruler.then_some(12));
                assert_eq!(!p.ticks.is_empty(), ruler);
            }
        }
        values.insert(Settings::VISIBILITY.into(), Value::from("invalid"));
        values.insert(Settings::GUIDE.into(), Value::Null);
        assert_eq!(Settings::load(&values), Settings::default());
    }
}
