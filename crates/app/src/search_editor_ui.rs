//! The active search document owns the query strip. It is independent of the
//! sidebar search controls and the ordinary Find widget over the results.
use super::*;
use devet_search_document::Config;

#[derive(Clone, Copy)]
pub struct SearchEditorUi {
    controls: Cage<Config>,
    visible: Cage<bool>,
    running: Cage<bool>,
    summary: Cage<String>,
    query: Cage<String>,
    include: Cage<String>,
    exclude: Cage<String>,
    context: Cage<String>,
    nodes: [Node; 4],
}

impl SearchEditorUi {
    pub(super) fn new(s: &Scope) -> Self {
        Self {
            controls: s.cage(Config::default()),
            visible: s.cage(false),
            running: s.cage(false),
            summary: s.cage(String::new()),
            query: s.cage(String::new()),
            include: s.cage(String::new()),
            exclude: s.cage(String::new()),
            context: s.cage("0".to_owned()),
            nodes: std::array::from_fn(|_| s.cage(None)),
        }
    }

    pub(crate) fn reset(self) {
        set(self.visible, false);
        set(self.running, false);
    }

    pub(crate) fn show(self, config: Option<&Config>, summary: &str, running: bool) {
        let fresh = !self.visible.get_untracked();
        set(self.visible, config.is_some());
        set(self.running, running && config.is_some());
        set(self.summary, summary.to_owned());
        let Some(config) = config else { return };
        // The host can update the summary before a FieldChanged message has
        // drained. Never replay an unchanged model value over pending input.
        let (query, include, exclude, context, changed) = self.controls.with_untracked(|old| {
            (
                fresh || old.query != config.query,
                fresh || old.include != config.include,
                fresh || old.exclude != config.exclude,
                fresh || old.context != config.context,
                old != config,
            )
        });
        if query {
            set(self.query, config.query.clone());
        }
        if include {
            set(self.include, config.include.clone());
        }
        if exclude {
            set(self.exclude, config.exclude.clone());
        }
        if context {
            set(self.context, config.context.to_string());
        }
        if changed {
            set(self.controls, config.clone());
        }
    }

    pub(crate) fn config(self) -> Config {
        let mut config = self.controls.get_untracked();
        config.query = self.query.get_untracked();
        config.include = self.include.get_untracked();
        config.exclude = self.exclude.get_untracked();
        self.context.with_untracked(|value| {
            if *value != config.context.to_string() {
                config.context = value.trim().parse::<usize>().unwrap_or(0).min(1000);
            }
        });
        config
    }

    pub(crate) fn node(self, focus: Focus) -> Node {
        self.nodes[match focus {
            Focus::EditorQuery => 0,
            Focus::EditorContext => 1,
            Focus::EditorInclude => 2,
            Focus::EditorExclude => 3,
            _ => unreachable!("not a search editor input"),
        }]
    }

    pub(crate) fn running(self) -> bool {
        self.running.get_untracked()
    }

    pub(crate) fn details(self) -> bool {
        self.controls.with_untracked(|c| c.details)
    }

    pub(super) fn widget(self, bus: &Bus, icons: ProductIcons) -> impl Widget {
        let tool = toolbar(icons);
        let field = |focus, cage, name: &'static str, prompt: &'static str| {
            tracked_field(self.node(focus), cage, name.into(), bus, focus, None)
                .multiline(focus == Focus::EditorQuery)
                .placeholder(prompt)
        };
        let toggle = |label: &'static str,
                      name: &'static str,
                      cmd: &'static str,
                      active: fn(&Config) -> bool| {
            let send = bus.clone();
            sapid::button()
                .unstyled()
                .name(name)
                .fill(product::symbol(icons, product::option(cmd), label))
                .pressed(self.controls.map(active))
                .class(self.controls.map(move |config| {
                    if active(config) {
                        "se-option checked"
                    } else {
                        "se-option"
                    }
                    .to_owned()
                }))
                .on_press(move || send.send(Action::Cmd(cmd.into())))
        };
        let send = bus.clone();
        let select = bus.clone();
        view()
            .class(
                self.visible
                    .map(|on| if *on { "se-widget" } else { "hidden" }.to_owned()),
            )
            .fill((
                view().class("se-row").fill((
                    view()
                        .class(self.query.map(|query| {
                            if query.contains('\n') {
                                "se-query se-multi"
                            } else {
                                "se-query"
                            }
                            .to_owned()
                        }))
                        .fill((
                            field(
                                Focus::EditorQuery,
                                self.query,
                                "Search Editor Query",
                                "Search · Enter to run",
                            ),
                            toggle("Aa", "Match Case", "searchEditor.case", |c| {
                                c.case_sensitive
                            }),
                            toggle("ab", "Match Whole Word", "searchEditor.word", |c| {
                                c.whole_word
                            }),
                            toggle(".*", "Use Regular Expression", "searchEditor.regex", |c| {
                                c.regex
                            }),
                        )),
                    view().class("se-controls").fill((
                        toggle(
                            "Lines",
                            "Toggle Context Lines (Alt+L)",
                            "searchEditor.toggleContext",
                            |c| c.context > 0,
                        ),
                        view().class("se-count").fill(field(
                            Focus::EditorContext,
                            self.context,
                            "Search Editor Context Lines",
                            "0",
                        )),
                        toggle(
                            "Filters",
                            "Toggle Search Details",
                            "searchEditor.details",
                            |c| c.details,
                        ),
                        sapid::button()
                            .unstyled()
                            .class(self.running.map(|running| {
                                if *running { "se-run running" } else { "se-run" }.to_owned()
                            }))
                            .name(self.running.map(|running| {
                                if *running {
                                    "Cancel Search"
                                } else {
                                    "Run Search"
                                }
                                .to_owned()
                            }))
                            .label(self.running.map(|running| {
                                if *running { "Cancel" } else { "Search" }.to_owned()
                            }))
                            .on_press(move || {
                                let cmd = if self.running() {
                                    "searchEditor.cancel"
                                } else {
                                    "rerunSearchEditorSearch"
                                };
                                send.send(Action::Cmd(cmd.into()));
                            }),
                    )),
                )),
                view()
                    .class(
                        self.controls
                            .map(|c| if c.details { "se-row" } else { "hidden" }.to_owned()),
                    )
                    .fill((
                        view().class("se-scope").fill((
                            field(
                                Focus::EditorInclude,
                                self.include,
                                "Search Editor Include",
                                "Include · *.rs, src/**",
                            ),
                            toggle(
                                "Open only",
                                "Search Only Open Editors",
                                "searchEditor.onlyOpen",
                                |c| c.only_open,
                            ),
                        )),
                        view().class("se-scope").fill((
                            field(
                                Focus::EditorExclude,
                                self.exclude,
                                "Search Editor Exclude",
                                "Exclude · tests/**",
                            ),
                            toggle(
                                "Use ignores",
                                "Use Exclude Settings and Ignore Files",
                                "searchEditor.ignores",
                                |c| c.use_ignores,
                            ),
                        )),
                    )),
                view().class("se-status").fill((
                    text().class("se-summary").content(self.summary),
                    sapid::button()
                        .unstyled()
                        .class("se-option")
                        .name("Select All Search Matches (Ctrl+Shift+L)")
                        .label("Select all")
                        .on_press(move || {
                            select.send(Action::Cmd("selectAllSearchEditorMatches".into()))
                        }),
                    tool(
                        bus,
                        "prev",
                        "Previous Search Result (Shift+F4)",
                        "searchEditor.previous",
                    ),
                    tool(bus, "next", "Next Search Result (F4)", "searchEditor.next"),
                )),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_and_option_updates_preserve_pending_input_but_switching_files_resets_it() {
        let app = glory::App::memory();
        let bar = SearchEditorUi::new(app.scope());
        let mut config = Config {
            query: "file".into(),
            context: 1200,
            details: true,
            ..Config::default()
        };
        bar.show(Some(&config), "Ready", false);
        assert_eq!(bar.context.get_untracked(), "1200");
        set(bar.query, "files".to_owned());
        set(bar.include, "src/**".to_owned());
        config.regex = true;
        bar.show(Some(&config), "Searching…", true);
        let typed = bar.config();
        assert_eq!(typed.query, "files");
        assert_eq!(typed.include, "src/**");
        assert_eq!(typed.context, 1200);
        assert!(typed.regex && bar.running());
        set(bar.context, "1001".to_owned());
        assert_eq!(bar.config().context, 1000);
        set(bar.context, "-3".to_owned());
        assert_eq!(bar.config().context, 0);
        bar.reset();
        bar.show(Some(&config), "Done", false);
        assert_eq!(bar.config(), config);
        bar.show(None, "", false);
        assert!(!bar.visible.get_untracked());
    }
}
