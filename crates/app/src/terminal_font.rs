//! The configured terminal font stack and SGR weight choices.
use glory::style::{Family, Style};
use serde_json::{Map, Value};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Font {
    pub families: Arc<[String]>,
    pub normal: u16,
    pub bold: u16,
}

impl Default for Font {
    fn default() -> Self {
        Self {
            families: Arc::default(),
            normal: 400,
            bold: 700,
        }
    }
}

impl Font {
    pub(crate) fn load(settings: &Map<String, Value>) -> Self {
        let families = ["terminal.integrated.fontFamily", "editor.fontFamily"]
            .into_iter()
            .filter_map(|key| settings.get(key)?.as_str())
            .map(stack)
            .find(|names| !names.is_empty())
            .unwrap_or_default();
        let defaults = Self::default();
        Self {
            families: families.into(),
            normal: weight(settings.get("terminal.integrated.fontWeight"))
                .unwrap_or(defaults.normal),
            bold: weight(settings.get("terminal.integrated.fontWeightBold"))
                .unwrap_or(defaults.bold),
        }
    }

    pub(crate) fn apply(&self, style: Style, bold: bool) -> Style {
        let style = style.font_weight(f64::from(if bold { self.bold } else { self.normal }));
        // Leave the existing CSS family in effect on an unconfigured terminal.
        if self.families.is_empty() {
            return style;
        }
        style.font_family(self.families.iter().map(|name| match name.as_str() {
            "monospace" => Family::Mono,
            "serif" => Family::Serif,
            "sans-serif" => Family::Sans,
            "system-ui" => Family::System,
            "cursive" => Family::Cursive,
            "fantasy" => Family::Fantasy,
            _ => Family::Named(name.clone()),
        }))
    }
}

fn weight(value: Option<&Value>) -> Option<u16> {
    let number = match value? {
        Value::String(s) => match s.trim() {
            "normal" => return Some(400),
            "bold" => return Some(700),
            n => n.parse::<f64>().ok()?,
        },
        Value::Number(n) => n.as_f64()?,
        _ => return None,
    };
    (1.0..=1000.0)
        .contains(&number)
        .then(|| number.round() as u16)
}

// The list is cloned into native text runs. Bound both the number of
// fallback faces and the size of each name before looking up installed fonts.
const MAX_FAMILIES: usize = 32;
const MAX_NAME_BYTES: usize = 256;
const GENERICS: [&str; 6] = [
    "monospace",
    "serif",
    "sans-serif",
    "system-ui",
    "cursive",
    "fantasy",
];

fn stack(raw: &str) -> Vec<String> {
    if raw.len() > 16 * 1024 {
        return Vec::new();
    }
    let mut names = Vec::<String>::new();
    let mut chars = raw.chars().peekable();
    let mut name = String::new();
    while chars.peek().is_some() && names.len() < MAX_FAMILIES {
        while chars.next_if(|c| c.is_whitespace() || *c == ',').is_some() {}
        let quote = chars.next_if(|c| matches!(*c, '\'' | '"'));
        let mut quoted = quote.is_some();
        let mut malformed = false;
        name.clear();
        while let Some(ch) = chars.next() {
            if ch == ',' && !quoted {
                break;
            }
            if !quoted && quote.is_some() {
                // After a closing quote only whitespace and a comma are valid.
                malformed |= !ch.is_whitespace();
            } else if ch == '\\' {
                if let Some(escaped) = chars.next() {
                    name.push(escaped);
                } else {
                    malformed = true;
                }
            } else if Some(ch) == quote {
                quoted = false;
            } else {
                name.push(ch);
            }
        }
        let trimmed = name.trim();
        if quoted
            || malformed
            || trimmed.is_empty()
            || trimmed.len() > MAX_NAME_BYTES
            || trimmed.chars().any(char::is_control)
            || names.iter().any(|s| s.eq_ignore_ascii_case(trimmed))
        {
            continue;
        }
        let normalized = GENERICS
            .into_iter()
            .find(|s| s.eq_ignore_ascii_case(trimmed))
            .unwrap_or(trimmed);
        names.push(normalized.to_owned());
    }
    // Keep a generic named by the user at its original position.
    if !names.is_empty() && !names.iter().any(|name| name == "monospace") {
        names.truncate(MAX_FAMILIES - 1);
        names.push("monospace".to_owned());
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn load(value: Value) -> Font {
        Font::load(value.as_object().unwrap())
    }

    #[test]
    fn empty_family_preserves_css_or_inherits_the_editor_stack() {
        assert_eq!(load(json!({})), Font::default());
        let style = Font::default().apply(Style::new(), false);
        assert_eq!(style.get_font_family(), None);
        assert_eq!(style.get_font_weight(), Some(400.));
        let existing = Style::new().font_family([Family::Named("Default Face".into())]);
        let bold = Font::default().apply(existing.clone(), true);
        assert_eq!(bold.get_font_family(), existing.get_font_family());
        assert_eq!(bold.get_font_weight(), Some(700.));
        for value in [
            json!(""),
            json!(" ,, '' , "),
            json!(false),
            json!(null),
            json!("'unfinished"),
        ] {
            let font = load(json!({
                "terminal.integrated.fontFamily":value,
                "editor.fontFamily":"Menlo, 'Courier New'",
                "editor.fontWeight":"bold"
            }));
            assert_eq!(&*font.families, &["Menlo", "Courier New", "monospace"]);
            assert_eq!(font.normal, 400);
        }
    }

    #[test]
    fn quoted_commas_escapes_and_missing_fonts_preserve_naming_and_order() {
        let font = load(json!({
            "terminal.integrated.fontFamily": r#" 'Missing, Mono', "A \"Font\"", 'O\'Brien', 字体, MISSING\, MONO, 字体, "#,
            "editor.fontFamily": "Ignored"
        }));
        assert_eq!(
            &*font.families,
            &[
                "Missing, Mono",
                "A \"Font\"",
                "O'Brien",
                "字体",
                "monospace"
            ]
        );
        assert_eq!(
            stack(" 'MonoSpace', After, MONOSPACE, after "),
            ["monospace", "After"]
        );
        assert_eq!(
            stack(" 'bad'junk, ok, bad\0name, x\nz, 'unterminated"),
            ["ok", "monospace"]
        );
    }

    #[test]
    fn configured_types_and_sgr_weights_apply_without_disturbing_geometry() {
        let font = load(json!({
            "terminal.integrated.fontFamily": "Test Face, MONOSPACE, system-ui, Serif, Sans-Serif, cursive, fantasy",
            "terminal.integrated.fontWeight":"bold",
            "terminal.integrated.fontWeightBold":"normal"
        }));
        let families = [
            Family::Named("Test Face".into()),
            Family::Mono,
            Family::System,
            Family::Serif,
            Family::Sans,
            Family::Cursive,
            Family::Fantasy,
        ];
        for (bold, expected) in [(false, 700.), (true, 400.)] {
            let style = font.apply(Style::new().letter_spacing(2.).font_weight(100.), bold);
            style.validate().unwrap();
            assert_eq!(style.get_font_family(), Some(families.as_slice()));
            assert_eq!(style.get_font_weight(), Some(expected));
            assert_eq!(style.get_letter_spacing(), Some(2.));
        }
    }

    #[test]
    fn weights_accept_the_full_glory_range_and_reject_invalid_values_independently() {
        for (regular, bold, expected) in [
            (json!(1), json!("1000"), (1, 1000)),
            (json!("0450"), json!(832.5), (450, 833)),
            (json!(0), json!("800"), (400, 800)),
            (json!("530"), json!(1000.01), (530, 700)),
            (json!(-1), json!("NaN"), (400, 700)),
            (json!("inf"), json!("heavy"), (400, 700)),
            (json!(null), json!(false), (400, 700)),
        ] {
            let font = load(json!({
                "terminal.integrated.fontWeight":regular,
                "terminal.integrated.fontWeightBold":bold,
            }));
            assert_eq!((font.normal, font.bold), expected);
        }
    }

    #[test]
    fn excessive_font_lists_stay_bounded_and_leave_room_for_fallback() {
        assert!(stack(&"X".repeat(16 * 1024 + 1)).is_empty());
        let long = "字".repeat(100);
        assert_eq!(stack(&format!("{long}, Next")), ["Next", "monospace"]);
        let list = (0..128)
            .map(|n| format!("Face {n}"))
            .collect::<Vec<_>>()
            .join(",");
        let names = stack(&list);
        assert_eq!(names.len(), MAX_FAMILIES);
        assert_eq!(names[0], "Face 0");
        assert_eq!(names.last().unwrap(), "monospace");
    }
}
