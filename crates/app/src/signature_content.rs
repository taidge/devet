//! LSP signature help for the main editor, splits and previews. All positions are relative to
//! the original label, before wrapping it for display.
use super::reference_model::byte;
use crate::viewport::SignatureLine;
use serde_json::Value;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

// Match the read-only hover renderer's input limit. Don't truncate a label
// since a parameter could refer to the omitted part of the signature.
const MAX_TEXT: usize = 16 * 1024;
const MAX_LINES: usize = 100;
const MAX_ANNOUNCEMENT: usize = 1024;

pub(super) struct Signature {
    pub title: String,
    pub label: String,
    pub parameter: Option<String>,
    // The same spelling can occur several times. Never rediscover this
    // position in the wrapped label or by searching for the selected text.
    span: Option<Range<usize>>,
    pub docs: Vec<String>,
    pub index: usize,
    pub raw_index: usize,
    pub count: usize,
}

fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

impl Signature {
    pub(super) fn lines(&self, columns: usize) -> Vec<SignatureLine> {
        if columns == 0 {
            return Vec::new();
        }
        let empty = || SignatureLine {
            before: String::new(),
            active: String::new(),
            after: String::new(),
        };
        let mut rows = Vec::new();
        let mut row = empty();
        let mut width = 0;
        for (start, g) in self.label.grapheme_indices(true) {
            if matches!(g, "\r\n" | "\n" | "\r" | "\u{2028}" | "\u{2029}") {
                rows.push(row);
                if rows.len() == MAX_LINES {
                    return rows;
                }
                row = empty();
                width = 0;
                continue;
            }
            let end = start + g.len();
            let text = if g == "\t" { "    " } else { g };
            if text.len() > 128 || text.chars().any(hidden) {
                continue;
            }
            let cells = text.width();
            let bytes = row.before.len() + row.active.len() + row.after.len();
            if bytes > 0 && (width + cells > columns || bytes + text.len() > 512) {
                rows.push(row);
                if rows.len() == MAX_LINES {
                    return rows;
                }
                row = empty();
                width = 0;
            }
            // A UTF-16 boundary can lie between a base and a combining
            // mark. Style the intersecting grapheme as one unit on screen.
            match &self.span {
                Some(span) if start >= span.end => row.after.push_str(text),
                Some(span) if end > span.start => row.active.push_str(text),
                _ => row.before.push_str(text),
            }
            width += cells;
        }
        rows.push(row);
        rows
    }

    pub(super) fn announcement(&self) -> Option<String> {
        const SUFFIX: &str = ", hint";
        let mut result = String::new();
        let parameter = self.parameter.as_deref()?;
        for part in std::iter::once(parameter).chain(self.docs.iter().map(String::as_str)) {
            let mut first = true;
            let mut space = false;
            for g in part.graphemes(true) {
                if g.chars().all(char::is_whitespace) {
                    space = true;
                    continue;
                }
                if g.len() > 128 || g.chars().any(hidden) {
                    continue;
                }
                let separator = if result.is_empty() {
                    ""
                } else if first {
                    ", "
                } else if space {
                    " "
                } else {
                    ""
                };
                if result.len() + separator.len() + g.len() + SUFFIX.len() + '…'.len_utf8()
                    > MAX_ANNOUNCEMENT
                {
                    result.push('…');
                    result.push_str(SUFFIX);
                    return Some(result);
                }
                result.push_str(separator);
                result.push_str(g);
                first = false;
                space = false;
            }
            if result.is_empty() {
                return None;
            }
        }
        result.push_str(SUFFIX);
        Some(result)
    }
}

pub(super) fn signature(value: &Value, selected: Option<usize>) -> Option<Signature> {
    let overloads = value["signatures"].as_array()?;
    let active = value["activeSignature"].as_u64().unwrap_or(0);
    // The server indexes the raw array. Navigation indexes only displayable
    // overloads, so an invalid entry cannot trap the user while cycling.
    let mut count = 0;
    let mut choice = None;
    for (raw, item) in overloads.iter().enumerate() {
        let Some(label) = item["label"].as_str() else {
            continue;
        };
        if label.len() > MAX_TEXT || label.trim().is_empty() || label.contains('\0') {
            continue;
        }
        if choice.is_none() || selected.map_or(raw as u64 <= active, |index| count <= index) {
            choice = Some((count, raw, item, label));
        }
        count += 1;
    }
    let (index, raw_index, item, label) = choice?;
    let title = if count == 1 {
        "Signature".to_owned()
    } else {
        let digits = count.to_string().len();
        format!("Signature · {:0digits$}/{count}", index + 1)
    };
    let parameters = item["parameters"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let active = item["activeParameter"]
        .as_u64()
        .or_else(|| value["activeParameter"].as_u64())
        .and_then(|i| usize::try_from(i).ok())
        .filter(|&i| i < parameters.len());
    let active_parameter = active.map(|i| &parameters[i]);
    let span = active.and_then(|i| {
        let value = &parameters[i]["label"];
        let occurrence = value.as_str().map_or(0, |name| {
            parameters[..i]
                .iter()
                .filter(|p| p["label"].as_str() == Some(name))
                .count()
        });
        parameter_range(label, value, occurrence)
    });
    let parameter = span.clone().map(|range| label[range].to_owned());
    let docs = active_parameter
        .into_iter()
        .chain(std::iter::once(item))
        .filter_map(|item| documentation(&item["documentation"]))
        .collect();
    Some(Signature {
        title,
        label: label.to_owned(),
        parameter,
        span,
        docs,
        raw_index,
        index,
        count,
    })
}

fn parameter_range(label: &str, parameter: &Value, occurrence: usize) -> Option<Range<usize>> {
    if let Some(name) = parameter.as_str() {
        if name.len() > label.len() || name.trim().is_empty() {
            return None;
        }
        // Mirror JavaScript's ASCII word boundaries, treating the parameter
        // name literally even when it contains regex punctuation.
        let word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
        return label
            .match_indices(name)
            .filter_map(|(start, text)| {
                let before = label.as_bytes()[..start].last();
                let after = label.as_bytes().get(start + text.len());
                (!before.is_some_and(word) && !after.is_some_and(word))
                    .then_some(start..start + text.len())
            })
            .nth(occurrence);
    }
    let [start, end] = parameter.as_array()?.as_slice() else {
        return None;
    };
    // LSP offsets are zero-based UTF-16. The reference position decoder
    // takes one-based columns and rejects partial surrogate pairs.
    let offset = |value: &Value| {
        let units = usize::try_from(value.as_u64()?).ok()?;
        byte(label, units.checked_add(1)?).ok()
    };
    let range = offset(start)?..offset(end)?;
    (!label.get(range.clone())?.trim().is_empty()).then_some(range)
}

#[cfg(test)]
fn parameter_text<'a>(label: &'a str, parameter: &Value) -> Option<&'a str> {
    label.get(parameter_range(label, parameter, 0)?)
}

fn documentation(value: &Value) -> Option<String> {
    let raw = value.as_str().or_else(|| value["value"].as_str())?;
    let text = &raw[..raw.floor_char_boundary(MAX_TEXT)];
    if text.trim().is_empty() || text.contains('\0') {
        return None;
    }
    // Markdown is display-only. Keep newlines and indentation intact.
    Some(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(before: &str, active: &str, after: &str) -> SignatureLine {
        SignatureLine {
            before: before.into(),
            active: active.into(),
            after: after.into(),
        }
    }

    #[test]
    fn second_identical_parameter_keeps_its_position_after_wrapping() {
        let mut value = json!({"activeParameter":1,"signatures":[{
            "label":"f(😀, 😀)", "parameters":[{"label":"😀"},{"label":[6,8]}]
        }]});
        let sig = signature(&value, None).unwrap();
        assert_eq!(sig.span, Some(8..12));
        assert_eq!(sig.lines(6), [row("f(😀, ", "", ""), row("", "😀", ")")]);
        value["signatures"][0]["parameters"][1]["label"] = json!("😀");
        let literal = signature(&value, None).unwrap();
        assert_eq!(literal.lines(30), [row("f(😀, ", "😀", ")")]);
        assert_eq!(literal.lines(6), sig.lines(6));
    }

    #[test]
    fn crlf_tabs_wide_letters_and_combining_marks_keep_original_offsets() {
        let sig = signature(
            &json!({"activeParameter":0,"signatures":[{
                "label":"f(甲\r\n\t乙e\u{301})", "parameters":[{"label":[2,9]}]
            }]}),
            None,
        )
        .unwrap();
        assert_eq!(
            sig.lines(4),
            [
                row("f(", "甲", ""),
                row("", "    ", ""),
                row("", "乙e\u{301}", ")"),
            ]
        );
        assert_eq!(sig.announcement().as_deref(), Some("甲 乙e\u{301}, hint"));
        let accent = signature(
            &json!({"activeParameter":0,"signatures":[{
                "label":"f(e\u{301})", "parameters":[{"label":[2,3]}]
            }]}),
            None,
        )
        .unwrap();
        assert_eq!(accent.span, Some(2..3));
        assert_eq!(
            accent.lines(3),
            [row("f(", "e\u{301}", ""), row("", "", ")")]
        );
    }

    #[test]
    fn signature_is_literal_and_nonprinting_controls_do_not_move_the_range() {
        let sig = signature(
            &json!({"activeParameter":0,"signatures":[{
                "label":"---\r\r\nf(\u{7}x\u{202e})","parameters":[{"label":[9,10]}]
            }]}),
            None,
        )
        .unwrap();
        assert_eq!(
            sig.lines(64),
            [row("---", "", ""), row("", "", ""), row("f(", "x", ")"),]
        );
        let plain = signature(&json!({"signatures":[{"label":"😀\n---"}]}), None).unwrap();
        assert_eq!(plain.lines(1)[0], row("😀", "", ""));
        assert!(plain.lines(0).is_empty());
        assert_eq!(plain.announcement(), None);
    }

    #[test]
    fn announcement_reads_parameter_then_docs_without_untrusted_controls() {
        let sig = signature(
            &json!({"activeParameter":0,"signatures":[{
                "label":"f(arg)","parameters":[{"label":"arg",
                    "documentation":{"kind":"plaintext","value":"\tArgument\n  text\u{7}"}}],
                "documentation":"\u{202e}Function\r\n docs "
            }]}),
            None,
        )
        .unwrap();
        assert_eq!(
            sig.announcement().as_deref(),
            Some("arg, Argument text, Function docs, hint")
        );
        let invalid = signature(
            &json!({"activeParameter":0,"signatures":[{
                "label":"f(x)", "parameters":[{"label":[50,60]}], "documentation":"docs"
            }]}),
            None,
        )
        .unwrap();
        assert_eq!(invalid.announcement(), None);
    }

    #[test]
    fn long_labels_and_announcements_have_grapheme_safe_limits() {
        let sig = signature(
            &json!({"activeParameter":0,"signatures":[{
                "label":"f(x)".repeat(500), "parameters":[{"label":[2,3]}],
                "documentation":"e\u{301}".repeat(2000)
            }]}),
            None,
        )
        .unwrap();
        assert_eq!(sig.lines(2).len(), MAX_LINES);
        let spoken = sig.announcement().unwrap();
        assert!(spoken.len() <= MAX_ANNOUNCEMENT);
        assert!(spoken.ends_with("e\u{301}…, hint"));
        let many = signature(&json!({"signatures":[{"label":"x\n".repeat(101)}]}), None).unwrap();
        assert_eq!(many.lines(90).len(), MAX_LINES);
    }

    #[test]
    fn signature_specific_parameter_and_docs_follow_the_selected_overload() {
        let value = json!({
            "activeSignature": 1,
            "activeParameter": 0,
            "signatures": [
                {"label":"f(x)", "parameters":[{"label":"x","documentation":"plain"}]},
                {
                    "label":"f(😀, 变量)", "activeParameter":1,
                    "parameters":[{"label":"😀"}, {
                        "label":[6, 8],
                        "documentation":{"kind":"markdown","value":"**参数**\n    example"}
                    }],
                    "documentation":{"kind":"plaintext","value":"Function docs"}
                }
            ]
        });
        let active = signature(&value, None).unwrap();
        assert_eq!((active.index, active.count), (1, 2));
        assert_eq!(active.title, "Signature · 2/2");
        assert_eq!(active.label, "f(😀, 变量)");
        assert_eq!(active.parameter.as_deref(), Some("变量"));
        assert_eq!(active.docs, ["**参数**\n    example", "Function docs"]);
        let other = signature(&value, Some(0)).unwrap();
        assert_eq!((other.index, other.count), (0, 2));
        assert_eq!(other.parameter.as_deref(), Some("x"));
        assert_eq!(other.docs, ["plain"]);
    }

    #[test]
    fn empty_and_malformed_entries_do_not_create_unreachable_overloads() {
        for value in [
            Value::Null,
            json!({"signatures":{}}),
            json!({"signatures":[]}),
            json!({"signatures":[null,{},{"label":42},{"label":" \t"},{"label":"a\0b"}]}),
        ] {
            assert!(signature(&value, None).is_none());
        }
        let value = json!({
            "activeSignature":2,
            "signatures":[{},{"label":"a()"},{"label":"b()"},null,{"label":"c()"}]
        });
        let picked = signature(&value, None).unwrap();
        assert_eq!(
            (picked.index, picked.count, picked.label.as_str()),
            (1, 3, "b()")
        );
        assert_eq!(signature(&value, Some(0)).unwrap().label, "a()");
        assert_eq!(signature(&value, Some(2)).unwrap().label, "c()");
    }

    #[test]
    fn overload_number_is_padded_and_out_of_bounds_is_clamped() {
        let value = json!({
            "activeSignature": u64::MAX,
            "signatures":vec![json!({"label":"f()"});10]
        });
        assert_eq!(signature(&value, None).unwrap().title, "Signature · 10/10");
        assert_eq!(
            signature(&value, Some(0)).unwrap().title,
            "Signature · 01/10"
        );
        assert_eq!(signature(&value, Some(usize::MAX)).unwrap().index, 9);
    }

    #[test]
    fn literal_parameters_require_a_whole_word_or_a_literal_expression() {
        let label = "foo(aa: number, _a: string, [x]?: T)";
        for absent in ["", "a", "fo", "num", "string2", ".*"] {
            assert!(parameter_text(label, &json!(absent)).is_none());
        }
        assert_eq!(parameter_text(label, &json!("[x]?: T")), Some("[x]?: T"));
        assert_eq!(parameter_text("f(aa, a)", &json!("a")), Some("a"));
    }

    #[test]
    fn utf16_offsets_span_unicode_scalars_and_line_breaks_but_not_half_a_pair() {
        let label = "f(\n😀e\u{301})";
        assert_eq!(parameter_text(label, &json!([3, 7])), Some("😀e\u{301}"));
        assert_eq!(parameter_text(label, &json!([7, 8])), Some(")"));
        for invalid in [
            json!([4, 7]),
            json!([3, 4]),
            json!([0, 9]),
            json!([5, 3]),
            json!([3, 3]),
            json!([3]),
            json!([3, 5, 7]),
            json!([-1, 5]),
            json!([0, u64::MAX]),
            json!([3, null]),
            json!(false),
        ] {
            assert_eq!(parameter_text(label, &invalid), None);
        }
    }

    #[test]
    fn bad_highlight_keeps_docs_and_missing_parameter_does_not_select_zero() {
        let mut value = json!({"signatures":[{
            "label":"f(😀)",
            "parameters":[{"label":[2,3],"documentation":"Argument"}],
            "documentation":"Function"
        }]});
        for index in [Value::Null, json!(7), json!(-1), json!("0")] {
            value["activeParameter"] = index;
            let shown = signature(&value, None).unwrap();
            assert_eq!(shown.title, "Signature");
            assert!(shown.parameter.is_none());
            assert_eq!(shown.docs, ["Function"]);
        }
        value["activeParameter"] = json!(0);
        let shown = signature(&value, None).unwrap();
        assert!(shown.parameter.is_none());
        assert_eq!(shown.docs, ["Argument", "Function"]);
    }

    #[test]
    fn oversized_fields_are_bounded_before_copying() {
        let large = "界".repeat(MAX_TEXT);
        let value = json!({"activeParameter":0,"signatures":[
            {"label":large},
            {"label":"f(x)", "documentation":large,
             "parameters":[{"label":large,"documentation":{"value":false}}]}
        ]});
        let shown = signature(&value, None).unwrap();
        assert_eq!(shown.count, 1);
        assert_eq!(shown.label, "f(x)");
        assert!(shown.parameter.is_none());
        assert_eq!(shown.docs, ["界".repeat(MAX_TEXT / 3)]);
    }
}
