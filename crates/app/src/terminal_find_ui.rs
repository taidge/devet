//! One search field shared by panel and editor panes. The active pane supplies
//! the count and error while the field keeps its own focus and caret.
use super::tools_ui::overlay_color;
use super::*;
use crate::terminal::{search::SearchOptions, theme::Palette};

#[derive(Clone, Copy)]
pub struct FindUi {
    pub node: Node,
    pub query: Cage<String>,
    pub open: Cage<bool>,
    pub count: Cage<String>,
    pub error: Cage<String>,
    pub options: Cage<SearchOptions>,
    focused: Cage<bool>,
}

impl FindUi {
    pub fn new(s: &Scope) -> Self {
        Self {
            node: s.cage(None),
            query: s.cage(String::new()),
            open: s.cage(false),
            count: s.cage(String::new()),
            error: s.cage(String::new()),
            options: s.cage(SearchOptions::default()),
            focused: s.cage(false),
        }
    }

    pub(super) fn widget(
        self,
        bus: &Bus,
        side: Cage<usize>,
        themes: [Cage<(Palette, bool)>; 4],
        icons: ProductIcons,
    ) -> impl Widget {
        let colors = move |index: &usize| themes[(*index).min(3)].get().0.overlays;
        let tool = product_buttons(icons, false, move |_, _| colors(&side.get()).widget_fg);
        let label =
            move || side.map(move |i| Style::new().color(overlay_color(colors(i).widget_fg)));
        let toggle = |label: &'static str,
                      title: &'static str,
                      command: &'static str,
                      enabled: fn(&SearchOptions) -> bool| {
            let bus = bus.clone();
            sapid::button()
                .unstyled()
                .name(title)
                .fill(product::picture(
                    icons,
                    product::option(command),
                    16.,
                    move |_| {
                        let o = colors(&side.get());
                        if self.options.with(enabled) {
                            o.option_fg
                        } else {
                            o.widget_fg
                        }
                    },
                    move || text().selectable(false).content(label),
                ))
                .class(self.options.map(move |options| {
                    if enabled(options) {
                        "match-opt enabled"
                    } else {
                        "match-opt"
                    }
                    .to_owned()
                }))
                .style(self.options.map(move |options| {
                    let o = colors(&side.get());
                    if enabled(options) {
                        Style::new()
                            .background(overlay_color(o.option_bg))
                            .border_color(overlay_color(o.option_border))
                            .color(overlay_color(o.option_fg))
                    } else {
                        Style::new().color(overlay_color(o.widget_fg))
                    }
                }))
                .on_press(move || bus.send(Action::Cmd(command.to_owned())))
        };
        view()
            .class(
                self.open
                    .map(|open| if *open { "term-find open" } else { "term-find" }.to_owned()),
            )
            .style(side.map(move |i| {
                let o = colors(i);
                Style::new()
                    .background(overlay_color(o.widget_bg))
                    .border_color(overlay_color(o.widget_border))
            }))
            .fill((
                text()
                    .class("term-find-label")
                    .content("Terminal")
                    .style(side.map(move |i| {
                        let o = colors(i);
                        Style::new()
                            .color(overlay_color(o.widget_fg))
                            .border_color(overlay_color(o.focus))
                    })),
                view().class("spacer"),
                text()
                    .class(self.error.map(|error| {
                        if error.is_empty() {
                            "term-find-keys"
                        } else {
                            "hidden"
                        }
                        .to_owned()
                    }))
                    .style(label())
                    .content("Enter ↓    Shift+Enter ↑"),
                view()
                    .class(self.error.map(|error| {
                        if error.is_empty() {
                            "term-find-input"
                        } else {
                            "term-find-input invalid"
                        }
                        .to_owned()
                    }))
                    .fill(
                        tracked_field(
                            self.node,
                            self.query,
                            "Find in terminal".into(),
                            bus,
                            Focus::TermFind,
                            Some(self.focused),
                        )
                        .style(side.map(move |i| {
                            let o = colors(i);
                            let border = if !self.error.with(String::is_empty) {
                                o.error
                            } else if self.focused.get() {
                                o.focus
                            } else {
                                o.input_border
                            };
                            Style::new()
                                .background(overlay_color(o.input_bg))
                                .color(overlay_color(o.input_fg))
                                .border_color(overlay_color(border))
                        })),
                    ),
                view().class("match-options").fill((
                    toggle("Aa", "Match Case (Alt+C)", "termCase", |o| o.case_sensitive),
                    toggle("ab", "Match Whole Word (Alt+W)", "termWord", |o| {
                        o.whole_word
                    }),
                    toggle(".*", "Use Regular Expression (Alt+R)", "termRegex", |o| {
                        o.regex
                    }),
                )),
                view()
                    .class(self.error.map(|error| {
                        if error.is_empty() {
                            "term-find-status"
                        } else {
                            "term-find-status invalid"
                        }
                        .to_owned()
                    }))
                    .fill((
                        text()
                            .class(self.query.map(|query| {
                                if query.is_empty() {
                                    "hidden"
                                } else {
                                    "term-find-count"
                                }
                                .to_owned()
                            }))
                            .style(label())
                            .content(self.count),
                        text()
                            .class("term-find-error")
                            .selectable(true)
                            .style(
                                side.map(move |i| {
                                    Style::new().color(overlay_color(colors(i).error))
                                }),
                            )
                            .content(self.error),
                    )),
                view().class("term-find-actions").fill((
                    tool(
                        bus,
                        "prev",
                        "Previous Terminal Match (Shift+Enter)",
                        "termPrev",
                    )
                    .style(label()),
                    tool(bus, "next", "Next Terminal Match (Enter)", "termNext").style(label()),
                    tool(
                        bus,
                        "close",
                        "Close Terminal Find (Escape)",
                        "termFindClose",
                    )
                    .style(label()),
                )),
            ))
    }
}
