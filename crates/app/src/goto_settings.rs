//! Symbol navigation preferences.
use super::*;
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Multiple {
    #[default]
    Peek,
    Goto,
    GotoAndPeek,
}

impl Multiple {
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "peek" => Some(Self::Peek),
            "goto" => Some(Self::Goto),
            "gotoAndPeek" => Some(Self::GotoAndPeek),
            _ => None,
        }
    }
}

const KINDS: [&str; 5] = [
    "Definition",
    "TypeDefinition",
    "Declaration",
    "Implementation",
    "Reference",
];

// Only these built-in commands can be dispatched on a self-hit. Never pass
// through an arbitrary command string read from a workspace.
const REFERENCES: &str = "editor.action.goToReferences";
const COMMANDS: [&str; 11] = [
    "editor.action.referenceSearch.trigger",
    REFERENCES,
    "editor.action.peekImplementation",
    "editor.action.goToImplementation",
    "editor.action.peekTypeDefinition",
    "editor.action.goToTypeDefinition",
    "editor.action.peekDeclaration",
    "editor.action.revealDeclaration",
    "editor.action.peekDefinition",
    "editor.action.revealDefinitionAside",
    "editor.action.revealDefinition",
];

fn command(value: &str) -> Option<u8> {
    COMMANDS.iter().position(|&id| id == value).map(|i| i as u8)
}

// Options are copied when projecting a pane. Keep small indices here rather
// than allocating or cloning command names during each render.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Navigation {
    multiple: [Multiple; KINDS.len()],
    alternatives: [Option<u8>; KINDS.len()],
    link_peek: bool,
}

impl Default for Navigation {
    fn default() -> Self {
        let references = command(REFERENCES);
        Self {
            multiple: [Multiple::Peek; KINDS.len()],
            alternatives: [references, references, references, None, None],
            link_peek: false,
        }
    }
}

impl Navigation {
    pub(super) fn update(&mut self, map: &Map<String, Value>) {
        for (index, kind) in KINDS.iter().enumerate() {
            if let Some(mode) = map
                .get(&format!("editor.gotoLocation.multiple{kind}s"))
                .and_then(Value::as_str)
                .and_then(Multiple::parse)
            {
                self.multiple[index] = mode;
            }
            if let Some(value) = map
                .get(&format!("editor.gotoLocation.alternative{kind}Command"))
                .and_then(Value::as_str)
            {
                // Empty explicitly disables an inherited alternative. A
                // malformed override instead leaves the previous scope alone.
                if value.is_empty() {
                    self.alternatives[index] = None;
                } else if let Some(id) = command(value) {
                    self.alternatives[index] = Some(id);
                }
            }
        }
        if let Some(enabled) = map
            .get("editor.definitionLinkOpensInPeek")
            .and_then(Value::as_bool)
        {
            self.link_peek = enabled;
        }
    }

    fn multiple(&self, kind: &str) -> Multiple {
        KINDS
            .iter()
            .position(|&key| key == kind)
            .map_or(Multiple::Peek, |i| self.multiple[i])
    }

    fn alternative(&self, kind: &str) -> Option<&'static str> {
        let i = KINDS.iter().position(|&key| key == kind)?;
        Some(COMMANDS[self.alternatives[i]? as usize])
    }
}

impl App {
    pub(super) fn symbol_multiple(&self, kind: &str) -> Multiple {
        self.editor_options
            .navigation(self.tabs.current())
            .multiple(kind)
    }

    pub(super) fn symbol_alternative(&self, kind: &str) -> Option<&'static str> {
        self.editor_options
            .navigation(self.tabs.current())
            .alternative(kind)
    }

    pub(super) fn definition_link_peek(&self) -> bool {
        self.editor_options
            .navigation(self.tabs.current())
            .link_peek
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_follow_each_symbols_self_hit_policy() {
        let nav = Navigation::default();
        for kind in KINDS {
            assert_eq!(nav.multiple(kind), Multiple::Peek);
            let fallback = matches!(kind, "Definition" | "Declaration" | "TypeDefinition");
            assert_eq!(nav.alternative(kind), fallback.then_some(REFERENCES));
        }
        assert!(!nav.link_peek);
        assert_eq!(nav.multiple("Definitions"), Multiple::Peek);
        assert_eq!(nav.alternative(""), None);
    }

    #[test]
    fn all_five_settings_are_independent_and_accept_only_known_commands() {
        for kind in KINDS {
            let mut nav = Navigation::default();
            let modes = format!("editor.gotoLocation.multiple{kind}s");
            let actions = format!("editor.gotoLocation.alternative{kind}Command");
            for (name, expected) in [
                ("goto", Multiple::Goto),
                ("gotoAndPeek", Multiple::GotoAndPeek),
                ("peek", Multiple::Peek),
            ] {
                nav.update(json!({(modes.clone()): name}).as_object().unwrap());
                assert_eq!(nav.multiple(kind), expected);
                for other in KINDS.into_iter().filter(|&other| other != kind) {
                    assert_eq!(nav.multiple(other), Multiple::Peek);
                }
            }
            for id in COMMANDS {
                nav.update(json!({(actions.clone()): id}).as_object().unwrap());
                assert_eq!(nav.alternative(kind), Some(id));
            }
            nav.update(json!({(actions): ""}).as_object().unwrap());
            assert_eq!(nav.alternative(kind), None);
            for other in KINDS.into_iter().filter(|&other| other != kind) {
                assert_eq!(
                    nav.alternative(other),
                    Navigation::default().alternative(other)
                );
            }
        }
    }

    #[test]
    fn invalid_values_do_not_replace_inherited_policy_or_dispatch_untrusted_commands() {
        let mut nav = Navigation::default();
        nav.update(
            json!({
                "editor.gotoLocation.multipleDeclarations": "goto",
                "editor.gotoLocation.alternativeDeclarationCommand": "editor.action.peekDefinition",
                "editor.definitionLinkOpensInPeek": true
            })
            .as_object()
            .unwrap(),
        );
        let inherited = nav;
        for invalid in [
            json!("workbench.action.terminal.new"),
            json!("editor.action.revealDefinition "),
            json!("gotoandpeek"),
            json!(false),
            json!(null),
            json!([1]),
            json!({}),
        ] {
            nav.update(
                json!({
                    "editor.gotoLocation.multipleDeclarations": invalid,
                    "editor.gotoLocation.alternativeDeclarationCommand": invalid,
                    "editor.definitionLinkOpensInPeek": "false",
                    "editor.gotoLocation.multiple": "gotoAndPeek"
                })
                .as_object()
                .unwrap(),
            );
            assert_eq!(nav, inherited);
        }
    }
}
