use super::*;

#[derive(Clone, Copy)]
pub struct BatchUi {
    pub replace: Cage<String>,
    pub include: Cage<String>,
    pub exclude: Cage<String>,
    pub replace_node: Node,
    pub include_node: Node,
    pub exclude_node: Node,
    pub details: Cage<bool>,
    pub apply: Cage<String>,
    pub files: Cage<Vec<Item>>,
}

impl BatchUi {
    pub fn new(s: &Scope) -> Self {
        Self {
            replace: s.cage(String::new()),
            include: s.cage(String::new()),
            exclude: s.cage(String::new()),
            replace_node: s.cage(None),
            include_node: s.cage(None),
            exclude_node: s.cage(None),
            details: s.cage(false),
            apply: s.cage(String::new()),
            files: s.cage(vec![]),
        }
    }
}

fn search_field(
    node: Node,
    value: Cage<String>,
    name: &'static str,
    placeholder: &'static str,
    bus: &Bus,
    focus: Focus,
) -> impl Widget {
    // Keep the stable accessible name while exposing the history shortcut.
    tracked_field(node, value, name.into(), bus, focus, None).placeholder(placeholder)
}

fn preview_item(item: Item, bus: Bus) -> impl Widget {
    let action = item.action;
    if matches!(&action, Action::PreviewPage(..)) {
        return view().class("replace-nav").fill(
            sapid::button()
                .unstyled()
                .class("replace-page")
                .name(item.label.clone())
                .fill((
                    text().class("replace-name").content(item.label),
                    text().class("replace-count").content(item.detail),
                ))
                .on_press(move || bus.send(action.clone())),
        );
    }
    let mut row = view();
    let mixed = item.icon.starts_with("partial");
    let check_action = match &action {
        Action::PreviewRow(id, index, _) => {
            let expanded = item.icon.ends_with("-open");
            let page = Action::PreviewPage(*id, *index, if expanded { usize::MAX } else { 0 });
            let fold = bus.clone();
            row = row.class("replace-row replace-parent").fill(
                sapid::button()
                    .unstyled()
                    .class("replace-disclosure")
                    .name(format!(
                        "{} matches in {}",
                        if expanded { "Collapse" } else { "Expand" },
                        item.label
                    ))
                    .label(glyph(if expanded { "down" } else { "collapsed" }))
                    .on_press(move || fold.send(page.clone())),
            );
            Action::PreviewRow(*id, *index, true)
        }
        Action::PreviewMatch(id, index, hit, _) => {
            row = row.class(if item.icon == "focus" {
                "replace-row replace-match current"
            } else {
                "replace-row replace-match"
            });
            Action::PreviewMatch(*id, *index, *hit, true)
        }
        _ => unreachable!(),
    };
    let check = bus.clone();
    let parent = item.depth == 0;
    let class = if mixed {
        "check-file mixed"
    } else if item.active {
        "check-file checked"
    } else {
        "check-file"
    };
    let mark = if mixed {
        "−"
    } else if item.active {
        "✓"
    } else {
        ""
    };
    let state = if mixed {
        "partially included"
    } else if item.active {
        "included"
    } else {
        "excluded"
    };
    let show = sapid::button()
        .unstyled()
        .class(if parent {
            "replace-file-diff"
        } else {
            "replace-match-diff"
        })
        .name(format!("Preview {}, {}, {state}", item.label, item.detail))
        .fill((
            text().class("replace-name").content(item.label.clone()),
            text()
                .class(if parent {
                    "replace-count"
                } else {
                    "replace-context"
                })
                .content(item.detail),
        ));
    row.fill((
        sapid::button()
            .unstyled()
            .pressed(item.active && !mixed)
            .class(class)
            .name(format!("Include {}", item.label))
            .label(mark)
            .on_press(move || check.send(check_action.clone())),
        show.on_press(move || bus.send(action.clone())),
    ))
}

pub(super) fn pane(ui: Ui, bus: &Bus) -> impl Widget {
    let tool = toolbar(ui.product_icons);
    let batch = ui.batch;
    let preview = bus.clone();
    let toggle = bus.clone();
    let apply = bus.clone();
    let files = bus.clone();
    view().class("search-pane").fill((
        view().class("sidehead").fill((
            text().class("heading").content("Search"),
            tool(
                bus,
                "term-to-editor",
                "Open in Search Editor (Ctrl+Shift+Enter)",
                "search.action.openInEditor",
            ),
            tool(
                bus,
                "new",
                "New Search Editor from View",
                "search.action.openNewEditorFromView",
            ),
            tool(bus, "refresh", "Refresh results", "searchRefresh"),
        )),
        search_field(
            ui.search_node,
            ui.query,
            "Search in files",
            "Search in files · ↑↓ history",
            bus,
            Focus::Search,
        ),
        view().class("search-options").fill((
            match_options(ui, bus, true),
            view().class("spacer"),
            sapid::button()
                .unstyled()
                .name("Toggle files to include and exclude")
                .class("search-action")
                .label(batch.details.map(|v| {
                    if *v {
                        "Hide filters".to_string()
                    } else {
                        "Filters".to_string()
                    }
                }))
                .on_press(move || toggle.send(Action::Cmd("searchScope".into()))),
        )),
        view()
            .class(batch.details.map(|v| {
                if *v {
                    "search-details".to_string()
                } else {
                    "hidden".to_string()
                }
            }))
            .fill((
                search_field(
                    batch.include_node,
                    batch.include,
                    "Files to include · *.rs, src/**",
                    "Include · *.rs, src/** · ↑↓ history",
                    bus,
                    Focus::Include,
                ),
                search_field(
                    batch.exclude_node,
                    batch.exclude,
                    "Files to exclude · tests/**",
                    "Exclude · tests/** · ↑↓ history",
                    bus,
                    Focus::Exclude,
                ),
            )),
        search_field(
            batch.replace_node,
            batch.replace,
            "Replace with",
            "Replace with · ↑↓ history",
            bus,
            Focus::SearchReplace,
        ),
        view().class("search-buttons").fill((
            sapid::button()
                .unstyled()
                .name("Preview replacements")
                .class("search-action preview")
                .label("Preview")
                .on_press(move || preview.send(Action::Cmd("previewFiles".into()))),
            sapid::button()
                .unstyled()
                .name("Review selected replacements")
                .class(batch.apply.map(|s| {
                    if s.is_empty() {
                        "hidden".to_string()
                    } else {
                        "search-action apply".to_string()
                    }
                }))
                .label(batch.apply)
                .on_press(move || apply.send(Action::Cmd("applyFiles".into()))),
        )),
        text().class("summary").content(ui.summary),
        view().class("hits scroll").fill((
            each(batch.files)
                .key(Clone::clone)
                .seed(move |item| preview_item(item, files.clone())),
            each(ui.hits).key(Clone::clone).seed({
                let bus = bus.clone();
                move |item| item_button(item, bus.clone(), Some((ui.file_icons, ui.product_icons)))
            }),
        )),
    ))
}
