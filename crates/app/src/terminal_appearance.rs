//! Terminal tab pickers. A choice belongs to one PTY generation and filter revision.
use super::*;
use crate::terminal_style::{COLORS, ICONS};
use glory::render::TextSelection;

const RENAME: &str = "termRename";
const ICON: &str = "termChangeIcon";
const COLOR: &str = "termChangeColor";

pub(super) struct Picker {
    mode: &'static str,
    session: u64,
    token: u64,
    query: String,
    // Keep stable IDs for this menu, even if the extension registry changes.
    products: Vec<String>,
    focus: Focus,
}

impl App {
    pub(in crate::app) fn terminal_appearance_open(&self) -> bool {
        self.bottom
            .appearance
            .as_ref()
            .is_some_and(|picker| self.ui.palette.with_untracked(|mode| mode == picker.mode))
    }

    fn appearance_focus(&self) -> Focus {
        if self.ui.tools.find.open.get_untracked() {
            Focus::TermFind
        } else {
            Focus::Terminal
        }
    }

    pub(in crate::app) fn show_terminal_appearance(&mut self, cmd: &str) -> Result<(), String> {
        if self.review.is_some() || self.process_open() {
            return Err("Close the current dialog first".into());
        }
        self.bottom.current().ok_or("Open a terminal first")?;
        if !self.active_terminal_visible() {
            self.panel_command("showTerminal")?;
        }
        self.close_terminal_menu();
        self.dismiss_terminal_history();
        self.dismiss_terminal_appearance();
        self.hide_suggestions();
        self.hover_terminal_link(None);
        let focus = self.appearance_focus();
        let tab = &mut self.bottom.tabs[self.bottom.active];
        let mode = match cmd {
            RENAME => RENAME,
            COLOR => COLOR,
            ICON => ICON,
            "termResetName" => {
                tab.style.name = None;
                self.terminal_tabs();
                self.focus(focus);
                self.term_frame();
                return Ok(());
            }
            _ => return Err("Unknown terminal appearance command".into()),
        };
        let query = if mode == RENAME {
            tab.label_pair(&self.bottom.labels).0
        } else {
            String::new()
        };
        let products = if mode == ICON {
            self.ui.product_icons.with_untracked(|style| {
                let Some(theme) = &style.theme else {
                    return vec![];
                };
                theme
                    .definitions
                    .keys()
                    .chain(theme.aliases.keys())
                    .chain(theme.contributed.keys())
                    .filter(|name| {
                        crate::terminal_style::valid_icon_id(name)
                            && !ICONS.contains(&name.as_str())
                    })
                    .cloned()
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect()
            })
        } else {
            vec![]
        };
        self.bottom.appearance_serial += 1;
        self.bottom.appearance = Some(Picker {
            products,
            session: tab.id,
            mode,
            token: self.bottom.appearance_serial,
            query: query.clone(),
            focus,
        });
        self.choice = 0;
        set(self.ui.palette, mode.to_string());
        set(self.ui.filter, query.clone());
        self.focus(Focus::Palette);
        self.choices();
        if mode == RENAME
            && let Some(node) = self.ui.picker_node.get_untracked()
        {
            // Wait for Sapid to reconcile the new value before selecting its UTF-16 range.
            let ui = self.ui;
            let scope = self.scope.clone();
            let token = self.bottom.appearance_serial;
            let _ = self.scope.request(Query::Selection(node), move |reply| {
                if reply.is_ok()
                    && ui.picker_node.get_untracked() == Some(node)
                    && ui.palette.get_untracked() == RENAME
                    && ui.filter.with_untracked(|s| s == &query)
                    && ui.choices.with_untracked(|rows| {
                        rows.first()
                            .is_some_and(|row| row.action == Action::TerminalAppearance(token, 0))
                    })
                {
                    let _ = scope.set_input_selection(
                        node,
                        TextSelection {
                            start: 0,
                            end: query.encode_utf16().count(),
                            ..Default::default()
                        },
                    );
                }
            });
        }
        Ok(())
    }

    pub(in crate::app) fn terminal_appearance_choices(&mut self) -> bool {
        if !self.terminal_appearance_open() {
            return false;
        }
        let Some(tab) = self.bottom.tabs.get(self.bottom.active).filter(|tab| {
            self.bottom
                .appearance
                .as_ref()
                .is_some_and(|picker| picker.session == tab.id)
        }) else {
            self.dismiss_terminal_appearance();
            return true;
        };
        let picker = self.bottom.appearance.as_mut().unwrap();
        let query = self.ui.filter.get_untracked();
        if query != picker.query {
            self.bottom.appearance_serial += 1;
            picker.token = self.bottom.appearance_serial;
            picker.query = query;
            self.choice = 0;
        }
        let mode = picker.mode;
        let token = picker.token;
        let filter = picker.query.trim().to_lowercase();
        let mut rows = Vec::new();
        let mut add = |index, label: &str, detail: String, icon: &str| {
            if mode != RENAME
                && !label.to_lowercase().contains(&filter)
                && !detail.to_lowercase().contains(&filter)
            {
                return;
            }
            rows.push(Item {
                label: label.to_owned(),
                detail,
                icon: icon.to_owned(),
                action: Action::TerminalAppearance(token, index),
                depth: 0,
                active: false,
            });
        };
        if mode == RENAME {
            add(
                0,
                if filter.is_empty() {
                    "Keep Current Name"
                } else {
                    "Rename Terminal"
                },
                "Enter".into(),
                "rename",
            );
        } else {
            let style = &tab.style;
            let (values, current) = if mode == COLOR {
                (COLORS, style.color)
            } else {
                (ICONS, style.icon.as_deref())
            };
            for (index, value) in values.iter().copied().enumerate() {
                let mut detail = if mode == COLOR {
                    format!("terminal.ansi{value}")
                } else {
                    String::new()
                };
                if Some(value) == current {
                    if !detail.is_empty() {
                        detail.push_str(" · ");
                    }
                    detail.push_str("Current");
                }
                add(
                    index,
                    value,
                    detail,
                    if mode == COLOR { "term-swatch" } else { value },
                );
            }
            add(values.len(), "Reset to Default", String::new(), "refresh");
            // Keep a bounded list for a theme with thousands of definitions.
            // Filtering scans the entire set, independent of the display limit.
            for (index, name) in picker
                .products
                .iter()
                .enumerate()
                .filter(|(_, name)| name.to_lowercase().contains(&filter))
                .take(128)
            {
                let detail = if Some(name.as_str()) == current {
                    "Product icon · Current"
                } else {
                    "Product icon"
                };
                add(values.len() + 1 + index, name, detail.to_owned(), name);
            }
        }
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, rows);
        self.reveal_choice();
        true
    }

    pub(in crate::app) fn dismiss_terminal_appearance(&mut self) {
        if self.terminal_appearance_open() {
            set(self.ui.palette, String::new());
            set(self.ui.filter, String::new());
            set(self.ui.choices, Vec::new());
            self.choice = 0;
        }
        self.bottom.appearance = None;
    }

    pub(in crate::app) fn cancel_terminal_appearance(&mut self) -> bool {
        if !self.terminal_appearance_open() {
            return false;
        }
        let focus = self.bottom.appearance.as_ref().unwrap().focus;
        self.dismiss_terminal_appearance();
        self.focus(focus);
        true
    }

    pub(in crate::app) fn apply_terminal_appearance(&mut self, token: u64, index: usize) {
        let Some(picker) = self.bottom.appearance.as_ref() else {
            return;
        };
        if picker.token != token
            || !self.terminal_appearance_open()
            || !self.active_terminal_visible()
            || self
                .bottom
                .current()
                .is_none_or(|tab| tab.id != picker.session)
            || self
                .ui
                .filter
                .with_untracked(|value| *value != picker.query)
            || !self.ui.choices.with_untracked(|rows| {
                rows.iter()
                    .any(|row| row.action == Action::TerminalAppearance(token, index))
            })
        {
            return;
        }
        let style = &mut self.bottom.tabs[self.bottom.active].style;
        match picker.mode {
            RENAME => style.rename(&picker.query),
            COLOR => style.color = COLORS.get(index).copied(),
            ICON => {
                style.icon = if index <= ICONS.len() {
                    ICONS.get(index).map(|name| (*name).to_owned())
                } else {
                    let Some(id) = picker.products.get(index - ICONS.len() - 1) else {
                        return;
                    };
                    let available = self.ui.product_icons.with_untracked(|s| {
                        s.theme.as_ref().is_some_and(|t| {
                            t.definitions.contains_key(id)
                                || t.aliases.contains_key(id)
                                || t.contributed.contains_key(id)
                        })
                    });
                    if !available {
                        return;
                    }
                    Some(id.clone())
                };
            }
            _ => return,
        }
        self.cancel_terminal_appearance();
        self.terminal_tabs();
        self.term_frame();
    }
}
