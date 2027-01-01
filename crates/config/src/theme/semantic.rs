//! Semantic selectors and style precedence.
use super::{Ink, Rgba, color};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rules {
    by_kind: BTreeMap<String, Vec<Rule>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Rule {
    language: Option<String>,
    modifiers: Vec<String>,
    order: usize,
    fg: Option<Rgba>,
    // None inherits, Some(false) explicitly removes that effect.
    effects: [Option<bool>; 4],
}

const FLAGS: [&str; 4] = ["bold", "italic", "underline", "strikethrough"];

fn name(s: &str) -> bool {
    !s.is_empty()
        && !s.contains(['.', ':', '*', '[', ']'])
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

impl Rule {
    fn parse<'a>(selector: &'a str, value: &Value, order: usize) -> Option<(&'a str, Self)> {
        let (selector, language) = match selector.split_once(':') {
            Some((s, lang)) if name(lang) => (s, Some(lang.to_owned())),
            Some(_) => return None,
            None => (selector, None),
        };
        let mut parts = selector.split('.');
        let kind = parts.next()?;
        if kind != "*" && !name(kind) {
            return None;
        }
        let mut modifiers = Vec::new();
        for part in parts {
            // The LSP bitset addresses at most 32 distinct modifiers.
            if !name(part) || modifiers.len() == 32 || modifiers.iter().any(|m| m == part) {
                return None;
            }
            modifiers.push(part.to_owned());
        }
        let fg = value
            .as_str()
            .or_else(|| value["foreground"].as_str())
            .and_then(color);
        let effects = if let Some(font) = value["fontStyle"].as_str() {
            // A fontStyle sets all four properties, including the omitted
            // ones. RSCode accepts adjacent words such as "bolditalic".
            FLAGS.map(|flag| Some(font.contains(flag)))
        } else {
            FLAGS.map(|flag| value[flag].as_bool())
        };
        if fg.is_none() && effects.iter().all(Option::is_none) {
            return None;
        }
        Some((
            kind,
            Self {
                language,
                modifiers,
                order,
                fg,
                effects,
            },
        ))
    }

    fn score(
        &self,
        language: &str,
        modifiers: &[&str],
        type_score: usize,
    ) -> Option<(usize, usize)> {
        if self
            .language
            .as_deref()
            .is_some_and(|lang| lang != language)
            || !self
                .modifiers
                .iter()
                .all(|m| modifiers.contains(&m.as_str()))
        {
            return None;
        }
        let score =
            type_score + self.modifiers.len() * 100 + usize::from(self.language.is_some()) * 10;
        Some((score, self.order))
    }
}

impl Rules {
    pub fn read(sections: &[&Value]) -> Self {
        let mut rules = Self::default();
        rules.append(sections);
        rules
    }
    pub(super) fn append(&mut self, sections: &[&Value]) {
        let offset = self
            .by_kind
            .values()
            .flatten()
            .map(|r| r.order + 1)
            .max()
            .unwrap_or(0);
        for (order, (selector, settings)) in sections
            .iter()
            .filter_map(|section| section["rules"].as_object())
            .flat_map(|entries| entries.iter())
            .enumerate()
        {
            if let Some((kind, rule)) = Rule::parse(selector, settings, order + offset) {
                self.by_kind.entry(kind.to_owned()).or_default().push(rule);
            }
        }
    }

    pub fn resolve(
        &self,
        language: &str,
        kind: &str,
        modifiers: &[&str],
        mut base: Ink,
    ) -> Option<Ink> {
        if self.by_kind.is_empty() || kind.is_empty() {
            return None;
        }
        // Each property competes independently. The original declaration
        // index breaks ties even when selectors came from different buckets.
        let mut best = [(0, 0); 5];
        let mut matched = false;
        // member is the legacy subtype of method in the built-in registry.
        let parent = (kind == "member").then_some(("method", 99));
        for (bucket, type_score) in [("*", 0), (kind, 100)].into_iter().chain(parent) {
            let Some(entries) = self.by_kind.get(bucket) else {
                continue;
            };
            for rule in entries {
                let Some(rank) = rule.score(language, modifiers, type_score) else {
                    continue;
                };
                matched = true;
                if let Some(fg) = rule.fg
                    && rank >= best[0]
                {
                    best[0] = rank;
                    base.fg = Some(fg);
                }
                let targets = [
                    &mut base.bold,
                    &mut base.italic,
                    &mut base.underline,
                    &mut base.strike,
                ];
                for ((value, target), score) in rule.effects.iter().zip(targets).zip(&mut best[1..])
                {
                    if let Some(flag) = value
                        && rank >= *score
                    {
                        *score = rank;
                        *target = *flag;
                    }
                }
            }
        }
        matched.then_some(base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rules(value: Value) -> Rules {
        Rules::read(&[&json!({"rules":value})])
    }

    #[test]
    fn properties_compete_separately_with_specificity_and_language() {
        let rules = rules(json!({
            "variable": {"foreground":"#abc","italic":true},
            "variable:rust": {"foreground":"#bcd","bold":true},
            "*.readonly": {"underline":true},
            "variable.readonly": {"foreground":"#3456","italic":false},
            "*.declaration.readonly:rust": {"strikethrough":true, "bold":false},
            "*.declaration": {"foreground":"#fff"}
        }));
        let value = rules
            .resolve(
                "rust",
                "variable",
                &["readonly", "static", "declaration"],
                Ink::default(),
            )
            .unwrap();
        assert_eq!(
            value,
            Ink {
                fg: color("#3456"),
                bold: false,
                italic: false,
                underline: true,
                strike: true,
            }
        );
        let value = rules
            .resolve("rust", "variable", &[], Ink::default())
            .unwrap();
        assert_eq!(value.fg, color("#bcd"));
        assert!(value.bold && value.italic && !value.underline && !value.strike);
        let value = rules
            .resolve("go", "variable", &["readonly"], Ink::default())
            .unwrap();
        assert!(value.underline && !value.strike);
        assert!(
            rules
                .resolve("rust", "function", &[], Ink::default())
                .is_none()
        );
    }

    #[test]
    fn tie_between_type_and_modifier_uses_declaration_order_across_sections() {
        let first = json!({"rules":{"*.static":"#111","class":"#222"}});
        let reversed = json!({"rules":{"class":"#222","*.static":"#111"}});
        let named = json!({"rules":{"class":{"foreground":"#333","bold":true}}});
        let read = |rules: &Rules| {
            rules
                .resolve("ts", "class", &["static"], Ink::default())
                .unwrap()
        };
        let a = Rules::read(&[&first]);
        let b = Rules::read(&[&reversed]);
        assert_ne!(a, b);
        assert_eq!(read(&a).fg, color("#222"));
        assert_eq!(read(&b).fg, color("#111"));
        let winner = read(&Rules::read(&[&reversed, &named]));
        assert_eq!(winner.fg, color("#333"));
        assert!(winner.bold);
    }

    #[test]
    fn legacy_member_inherits_method_but_direct_style_is_stronger() {
        let rules = rules(json!({
            "member": "#fff",
            "method": {"italic":true, "foreground":"#111"},
            "method.static": {"bold":true}
        }));
        let value = rules
            .resolve("go", "member", &["static"], Ink::default())
            .unwrap();
        assert_eq!(value.fg, color("#fff"));
        assert!(value.italic && value.bold);
        assert_eq!(
            rules
                .resolve("go", "method", &[], Ink::default())
                .unwrap()
                .fg,
            color("#111")
        );
    }

    #[test]
    fn explicit_false_and_font_style_reset_individual_effects() {
        let inherited = Ink {
            fg: color("#fff"),
            bold: true,
            italic: true,
            underline: true,
            strike: true,
        };
        let rules = rules(json!({
            "special": {"bold":false},
            "special.base": {"fontStyle":"", "bold":true},
            "special.base:rust": {"fontStyle":"bolditalic strikethrough", "underline":true}
        }));
        assert_eq!(
            rules.resolve("go", "special", &[], inherited),
            Some(Ink {
                bold: false,
                ..inherited
            })
        );
        assert_eq!(
            rules.resolve("go", "special", &["base"], inherited),
            Some(Ink {
                fg: inherited.fg,
                ..Default::default()
            })
        );
        assert_eq!(
            rules.resolve("rust", "special", &["base"], inherited),
            Some(Ink {
                underline: false,
                ..inherited
            })
        );
    }

    #[test]
    fn invalid_and_unmatched_selectors_do_not_claim_a_custom_type() {
        let rules = rules(json!({
            "*":"invalid", "*.":"#fcc", ".*":"#f00", "":"#ccc", "x:":"#777",
            "[Theme]":"#f00", "x.a.a":"#aab", "x.a:r:go":"#aaa", "x": {"bold":42},
            "x.a:go":{"underline":true}
        }));
        assert_eq!(rules.resolve("rust", "x", &["a"], Ink::default()), None);
        assert_eq!(rules.resolve("go", "x", &[], Ink::default()), None);
        assert!(
            rules
                .resolve("go", "x", &["a"], Ink::default())
                .unwrap()
                .underline
        );
    }
}
