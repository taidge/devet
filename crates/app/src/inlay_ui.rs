//! Read inlay hints without moving the editor selection. Commands retain the
//! identity of the rendered label part even if a newer response arrives.
use super::*;

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub struct HintRow {
    pub id: u64,
    pub part: usize,
    pub line: usize,
    pub column: usize,
    pub kind: u8,
    pub label: String,
    pub active: bool,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub struct HintDetail {
    pub id: u64,
    pub part: usize,
    pub title: String,
    pub description: String,
    pub source: String,
    pub status: String,
    pub can_open: bool,
    pub can_apply: bool,
    pub busy: bool,
}

#[derive(Clone, Copy)]
pub struct HintUi {
    pub focus: Node,
    list: Node,
    pub rows: Cage<Vec<HintRow>>,
    pub detail: Cage<HintDetail>,
}

fn position(rows: &[HintRow]) -> String {
    match rows.iter().position(|row| row.active) {
        Some(index) => format!("{} / {}", index + 1, rows.len()),
        None => rows.len().to_string(),
    }
}

fn line(s: &str) -> String {
    s.replace(['\r', '\n', '\u{2028}', '\u{2029}'], " ")
        .replace('\t', "    ")
}

// The keyboard stays on this control while the selection moves. Expose
// the source with its inserted hints without reading an entire minified file.
fn reading(detail: &HintDetail) -> String {
    let mut name = "Next inlay hint (↓)".to_owned();
    for field in [&detail.title, &detail.source] {
        if !field.is_empty() {
            name.push_str(". ");
            let mut chars = field.chars();
            name.extend(chars.by_ref().take(750));
            if chars.next().is_some() {
                name.push('…');
            }
        }
    }
    line(&name)
}

fn entry(row: HintRow, send: impl Fn(Action) + 'static) -> impl Widget {
    let (kind, style) = match row.kind {
        1 => ("Type", "ih-kind ih-type"),
        2 => ("Param", "ih-kind ih-param"),
        _ => ("Hint", "ih-kind"),
    };
    let label = line(&row.label);
    let selected = if row.active { "Selected, " } else { "" };
    sapid::button()
        .unstyled()
        .class(if row.active {
            "ih-row active"
        } else {
            "ih-row"
        })
        .name(format!(
            "{selected}{kind}, {label}, line {}, column {}",
            row.line, row.column
        ))
        .fill((
            text()
                .class("ih-pos")
                .content(format!("{}:{}", row.line, row.column)),
            text().class(style).content(kind),
            text().class("ih-label").content(label),
        ))
        .on_press(move || send(Action::Inlay(row.id, row.part, "select")))
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Commands {
    id: u64,
    part: usize,
    open: bool,
    apply: bool,
}

impl Commands {
    fn for_detail(detail: &HintDetail) -> Vec<Self> {
        if detail.title.is_empty() {
            return vec![];
        }
        vec![Self {
            id: detail.id,
            part: detail.part,
            open: detail.can_open && !detail.busy,
            apply: detail.can_apply && !detail.busy,
        }]
    }

    fn action(self, name: &'static str) -> Action {
        Action::Inlay(self.id, self.part, name)
    }

    fn widget(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let button = |label: &'static str, title: &'static str, action: &'static str| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .name(title)
                .class("ih-button")
                .label(label)
                .on_press(move || send(self.action(action)))
        };
        view().class("ih-actions").fill((
            button("Jump", "Jump to hint (Enter)", "jump"),
            button("Follow", "Follow hint target (F12)", "open").enabled(self.open),
            button("Apply", "Apply hint edits (Ctrl+Enter)", "apply")
                .class("ih-button ih-apply")
                .enabled(self.apply),
        ))
    }
}

fn preview(detail: HintDetail) -> impl Widget {
    let mut status = detail.status;
    if detail.busy && status.is_empty() {
        status = "Resolving hint…".into();
    }
    view().class("ih-preview scroll").fill((
        text()
            .class("ih-title")
            .selectable(true)
            .content(line(&detail.title)),
        view()
            .class(if detail.source.is_empty() {
                "hidden"
            } else {
                "ih-code scroll"
            })
            .fill(
                text()
                    .class("ih-source")
                    .selectable(true)
                    .content(line(&detail.source)),
            ),
        text()
            .class(if status.is_empty() {
                "hidden"
            } else if detail.busy {
                "ih-status busy"
            } else {
                "ih-status"
            })
            .selectable(true)
            .content(status),
        text()
            .class("ih-description")
            .selectable(true)
            .content(detail.description),
    ))
}

impl HintUi {
    pub fn new(s: &Scope) -> Self {
        Self {
            focus: s.cage(None),
            list: s.cage(None),
            rows: s.cage(vec![]),
            detail: s.cage(HintDetail::default()),
        }
    }

    pub fn scroll(self, scope: &Scope, index: usize) {
        if let Some(node) = self.list.get_untracked() {
            let _ = scope.action(glory::render::Action::ScrollTo {
                node,
                x: 0.,
                y: index.saturating_sub(2) as f64 * 26.,
            });
        }
    }

    pub fn widget(self, bus: &Bus, kind: Cage<String>) -> impl Widget {
        let bus = bus.clone();
        self.panel(kind, move |action| bus.send(action))
    }

    fn panel(self, kind: Cage<String>, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let nav = |icon: &'static str, title: &'static str, command: &'static str| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .class("tool")
                .name(title)
                .label(glyph(icon))
                .on_press(move || send(Action::Cmd(command.into())))
        };
        let commands = send.clone();
        let select = send.clone();
        view()
            .role(glory::render::Role::Group)
            .name("Inlay Hints")
            .class(kind.map(|k| if k == "inlay" { "ih-panel" } else { "hidden" }.to_owned()))
            .fill((
                view().class("ih-head").fill((
                    text().class("ih-heading").content("Inlay Hints"),
                    text()
                        .class("ih-count")
                        .content(self.rows.map(|rows| position(rows))),
                    nav("prev", "Previous inlay hint (↑)", "inlayPrev"),
                    nav("next", "Next inlay hint (↓)", "inlayNext")
                        .name(self.detail.map(reading))
                        .node_ref(self.focus),
                    view().class("spacer"),
                    each(self.detail.map(Commands::for_detail))
                        .key(Clone::clone)
                        .seed(move |c| c.widget(commands.clone())),
                    nav("close", "Close inlay hints (Esc)", "inlayClose"),
                )),
                view().class("ih-body").fill((
                    view().class("ih-list scroll").node_ref(self.list).fill(
                        each(self.rows)
                            .key(Clone::clone)
                            .seed(move |row| entry(row, select.clone())),
                    ),
                    // Reset the scroll position when moving between descriptions.
                    each(self.detail.map(|d| vec![d.clone()]))
                        .key(Clone::clone)
                        .seed(preview),
                )),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_uses_unicode_columns_and_includes_source() {
        let mut detail = HintDetail {
            title: "类型".into(),
            source: "let n: u32 = 4;".into(),
            ..Default::default()
        };
        assert!(reading(&detail).ends_with("类型. let n: u32 = 4;"));
        detail.source = "日".repeat(751);
        assert!(reading(&detail).ends_with(&format!(". {}…", "日".repeat(750))));
    }

    #[test]
    fn rendered_commands_keep_their_part_through_resolution_and_selection() {
        let mut d = HintDetail {
            id: 7,
            part: 2,
            title: "Result".into(),
            can_open: true,
            can_apply: true,
            busy: true,
            ..Default::default()
        };
        let pending = Commands::for_detail(&d)[0];
        assert!(!pending.open && !pending.apply);
        assert!(matches!(
            pending.action("jump"),
            Action::Inlay(7, 2, "jump")
        ));
        d.busy = false;
        let resolved = Commands::for_detail(&d)[0];
        assert!(resolved.open && resolved.apply);
        d.part = 3;
        let next = Commands::for_detail(&d)[0];
        assert!(matches!(
            resolved.action("apply"),
            Action::Inlay(7, 2, "apply")
        ));
        assert!(matches!(next.action("open"), Action::Inlay(7, 3, "open")));
        assert!(Commands::for_detail(&HintDetail::default()).is_empty());
    }

    #[test]
    fn navigation_focus_survives_empty_and_replaced_hints() {
        let app = glory::App::memory();
        let ui = HintUi::new(app.scope());
        let kind = app.scope().cage("inlay".to_owned());
        app.mount(ui.panel(kind, |_| {})).unwrap();
        app.flush().unwrap();
        let focus = ui.focus.get_untracked().unwrap();
        let row = HintRow {
            id: 4,
            label: "变量".into(),
            line: 2,
            column: 7,
            kind: 1,
            ..Default::default()
        };
        let rows = vec![
            row.clone(),
            HintRow {
                active: true,
                part: 1,
                ..row
            },
        ];
        assert_eq!(position(&rows), "2 / 2");
        set(ui.rows, rows);
        set(
            ui.detail,
            HintDetail {
                id: 4,
                part: 1,
                title: "变量".into(),
                source: "\tlet 变量 = 1;".into(),
                description: "first\nsecond".into(),
                ..Default::default()
            },
        );
        app.flush().unwrap();
        assert!(ui.list.get_untracked().is_some());
        assert_eq!(ui.focus.get_untracked(), Some(focus));
        set(ui.rows, vec![]);
        set(ui.detail, HintDetail::default());
        set(kind, "terminal".into());
        app.flush().unwrap();
        assert_eq!(ui.focus.get_untracked(), Some(focus));
        assert_eq!(line("\t变量\nλ"), "    变量 λ");
    }
}
