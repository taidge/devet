//! Expandable local history below the Explorer outline.
use super::*;

#[derive(Clone, Copy)]
pub struct Timeline {
    pub open: Cage<bool>,
    pub rows: Cage<Vec<Item>>,
    pub title: Cage<String>,
    pub note: Cage<String>,
}

impl Timeline {
    pub(super) fn new(s: &Scope) -> Self {
        Self {
            open: s.cage(false),
            rows: s.cage(Vec::new()),
            title: s.cage(String::new()),
            note: s.cage(String::new()),
        }
    }
    pub(super) fn widget(self, bus: &Bus, icons: ProductIcons) -> impl Widget {
        let tool = toolbar(icons);
        let expand = bus.clone();
        let select = bus.clone();
        let rows = each(self.rows).key(Clone::clone).seed(move |entry| {
            let select = select.clone();
            sapid::button()
                .unstyled()
                .class("tl-entry")
                .name(format!("{} · {}", entry.label, entry.detail))
                .fill((
                    text().class("tl-name").content(entry.label),
                    text().class("tl-date").content(entry.detail),
                ))
                .on_press(move || select.send(entry.action.clone()))
        });
        view()
            .class(
                self.open
                    .map(|v| if *v { "tl-panel open" } else { "tl-panel" }.to_owned()),
            )
            .role(glory::render::Role::Group)
            .name("Local History")
            .fill((
                view().class("tl-head").fill((
                    sapid::button()
                        .unstyled()
                        .class("tl-toggle")
                        .name(self.open.map(|v| {
                            if *v {
                                "Collapse Timeline"
                            } else {
                                "Expand Timeline"
                            }
                            .to_owned()
                        }))
                        .fill((
                            text()
                                .class("glyph")
                                .content(self.open.map(|v| if *v { "" } else { "" }.to_owned())),
                            text().class("tl-caption").content("Timeline"),
                            text().class("tl-file").content(self.title),
                        ))
                        .on_press(move || expand.send(Action::Cmd("toggleTimeline".into()))),
                    view().class("tl-tools").fill((
                        tool(
                            bus,
                            "new",
                            "Create Local History Entry",
                            "workbench.action.localHistory.create",
                        ),
                        tool(
                            bus,
                            "search",
                            "Find Local History Entry",
                            "workbench.action.localHistory.restoreViaPicker",
                        ),
                        tool(bus, "refresh", "Refresh Timeline", "refreshTimeline"),
                    )),
                )),
                view().class("tl-list scroll").fill((
                    text()
                        .class(self.note.map(|note| {
                            if note.is_empty() { "hidden" } else { "tl-note" }.to_owned()
                        }))
                        .content(self.note),
                    rows,
                )),
            ))
    }
}
