//! Navigation after an LSP response or an explicit list of local locations.
use super::*;

impl Kind {
    fn setting(self) -> &'static str {
        match self {
            Self::Definition => "Definition",
            Self::Declaration => "Declaration",
            Self::Type => "TypeDefinition",
            Self::Implementation => "Implementation",
            Self::References => "Reference",
        }
    }
}

impl Lookup {
    pub(super) fn new(kind: Kind, mode: Mode, right: bool) -> Self {
        Self {
            kind,
            mode,
            right,
            visited: 0,
            at: None,
        }
    }

    // The request can finish long after the caller returns. Carry the chain
    // with that request, never in a global command stack.
    pub(super) fn alternative(self, id: &str) -> Option<Self> {
        let (kind, mode) = action(id)?;
        let bit = |kind: Kind, mode: Mode| 1u16 << (kind as u16 * 3 + mode as u16);
        let visited = self.visited | bit(self.kind, self.mode);
        (visited & bit(kind, mode) == 0).then_some(Self {
            kind,
            mode,
            visited,
            ..self
        })
    }
}

impl Navigation {
    fn label(&self) -> String {
        format!(
            "Symbol {} of {}, {} for next",
            self.index + 1,
            self.model.items.len(),
            self.key
        )
    }
}

impl App {
    pub(in crate::app::services) fn definition_at(
        &mut self,
        at: (usize, usize),
        side: bool,
    ) -> Result<(), String> {
        self.cancel_symbols();
        self.close_reference();
        let mode = if side {
            Mode::Side
        } else if self.definition_link_peek() {
            Mode::Peek
        } else {
            Mode::Go
        };
        let mut lookup = Lookup::new(Kind::Definition, mode, self.panes.right);
        lookup.at = Some(at);
        self.send_request(Request::Lookup(lookup), false)
    }
    pub(in crate::app) fn has_symbol_navigation(&self) -> bool {
        self.services.navigation.is_some()
    }

    pub(in crate::app) fn cancel_symbols(&mut self) -> bool {
        let Some(nav) = self.services.navigation.take() else {
            return false;
        };
        if self.ui.status.get_untracked() == nav.label() {
            self.status("Ready");
        }
        true
    }

    pub(super) fn follow_symbols(&mut self) {
        let Some(nav) = self.services.navigation.as_ref() else {
            return;
        };
        if self.diff_open()
            || self.terminal_editor_id().is_some()
            || self.panes.right != nav.right
            || !self
                .tabs
                .current()
                .is_some_and(|doc| doc.id == nav.doc && doc.revision == nav.revision)
            || !self.location().is_some_and(|loc| nav.model.contains(&loc))
        {
            self.cancel_symbols();
        }
    }

    fn remember_symbols(&mut self, model: Model, index: usize) {
        if let Some(doc) = self.tabs.current() {
            let key = self
                .bindings
                .shortcut("editor.gotoNextSymbolFromResult")
                .unwrap_or("F12")
                .to_owned();
            let nav = Navigation {
                model,
                index,
                right: self.panes.right,
                doc: doc.id,
                revision: doc.revision,
                key,
            };
            self.status(nav.label());
            self.services.navigation = Some(nav);
        }
    }

    pub(super) fn next_symbol(&mut self) -> Result<(), String> {
        self.follow_symbols();
        let Some(nav) = self.services.navigation.take() else {
            return Ok(());
        };
        let index = nav.model.cycle(nav.index, false);
        let result = self.visit_reference(&nav.model.items[index], false, Visit::Navigate);
        if result.is_ok() {
            self.remember_symbols(nav.model, index);
        } else {
            self.services.navigation = Some(nav);
            self.follow_symbols();
        }
        result
    }

    pub(in crate::app::services) fn reference_reply(
        &mut self,
        lookup: Lookup,
        value: &Value,
    ) -> Result<(), String> {
        let model = reference_model::parse(value).map_err(|_| match lookup.kind {
            Kind::Definition => "No definition found",
            Kind::Declaration => "No declaration found",
            Kind::Type => "No type definition found",
            Kind::Implementation => "No implementation found",
            Kind::References => "No references found",
        })?;
        if lookup.kind == Kind::References && lookup.mode == Mode::Go && model.provided == 2 {
            // Retry without declarations, retaining the first response until
            // we know that the provider returned exactly one valid use.
            return self.send_request(Request::Compact(lookup, Box::new(model)), false);
        }
        self.resolve_symbol(lookup, model)
    }

    pub(in crate::app::services) fn compact_reply(
        &mut self,
        lookup: Lookup,
        original: Model,
        result: Option<&Value>,
    ) -> Result<(), String> {
        let chosen = result
            .and_then(|v| reference_model::parse(v).ok())
            .filter(|m| m.provided == 1)
            .unwrap_or(original);
        self.resolve_symbol(lookup, chosen)
    }

    fn resolve_symbol(&mut self, lookup: Lookup, model: Model) -> Result<(), String> {
        let kind = lookup.kind.setting();
        if model.items.len() == 1
            && model.contains(&self.location().ok_or(STALE)?)
            && let Some(id) = self.symbol_alternative(kind)
            && let Some(next) = lookup.alternative(id)
        {
            return self.send_request(Request::Lookup(next), false);
        }
        self.apply_locations(lookup, model, self.symbol_multiple(kind), lookup.title())
    }

    pub(in crate::app::services) fn show_locations(
        &mut self,
        value: &Value,
        force_peek: bool,
        multiple: Option<&str>,
    ) -> Result<(), String> {
        let model = reference_model::parse(value)?;
        let multiple = match multiple {
            Some(s) => Multiple::parse(s).unwrap_or(Multiple::Peek),
            None => self.symbol_multiple("Reference"),
        };
        let lookup = Lookup::new(
            Kind::References,
            if force_peek { Mode::Peek } else { Mode::Go },
            self.panes.right,
        );
        self.close_reference();
        self.apply_locations(lookup, model, multiple, "Locations")
    }

    fn apply_locations(
        &mut self,
        mut lookup: Lookup,
        model: Model,
        multiple: Multiple,
        title: &str,
    ) -> Result<(), String> {
        self.cancel_symbols();
        let many = model.items.len() > 1;
        let first = model.first;
        if lookup.mode == Mode::Peek || many && multiple == Multiple::Peek {
            return self.open_reference_peek(lookup, model, title, None);
        }
        let peek = many && multiple == Multiple::GotoAndPeek;
        self.visit_reference(
            &model.items[first],
            lookup.mode == Mode::Side,
            if peek { Visit::Navigate } else { Visit::Jump },
        )?;
        if peek {
            lookup.mode = Mode::Go;
            lookup.right = self.panes.right;
            return self.open_reference_peek(lookup, model, title, Some(first));
        }
        if many && multiple == Multiple::Goto {
            self.remember_symbols(model, first);
        }
        Ok(())
    }
}
