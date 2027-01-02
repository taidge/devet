//! One native action strip per visible CodeLens line. Only labels that fit in
//! the pane need widgets. Overflow retains the identity of the entire group.
use super::{CELL, LensItem, at, x};
use crate::app::Action;
use glory::prelude::*;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct LensRow {
    indent: usize,
    width: usize,
    buttons: Vec<LensItem>,
    more: Option<(u64, usize)>,
}

fn title(raw: &str) -> String {
    // Use system glyphs for common leading codicons instead of requiring an
    // icon font. Preserve ordinary dollar expressions in the rest of the title.
    let clean = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let Some((name, rest)) = clean.strip_prefix("$(").and_then(|s| s.split_once(')')) else {
        return clean;
    };
    let icon = match name {
        "run" | "play" | "run-all" => "▶",
        "references" | "go-to-file" => "↗",
        "refresh" | "sync" => "↻",
        "check" | "pass" => "✓",
        "debug" | "debug-alt" | "beaker" | "testing" if !rest.trim().is_empty() => "",
        _ => return clean,
    };
    format!("{} {}", icon, rest.trim()).trim().to_owned()
}

impl LensRow {
    #[cfg(test)]
    pub(super) fn new(source: &str, left: usize, cols: usize, items: &[LensItem]) -> Self {
        Self::new_with_tab(source, left, cols, 4, items)
    }

    pub(super) fn new_with_tab(
        source: &str,
        left: usize,
        cols: usize,
        tab_width: usize,
        items: &[LensItem],
    ) -> Self {
        // Stop at the line boundary and avoid scanning huge runs of indentation.
        let indent = source
            .chars()
            .take(1024)
            .take_while(|&c| matches!(c, ' ' | '\t'))
            .map(|c| if c == '\t' { tab_width } else { 1 })
            .sum::<usize>()
            .saturating_sub(left)
            .min(cols.saturating_sub(12));
        let width = cols - indent;
        let available = width as f64 * CELL;
        let mut used = 0.;
        let mut buttons = Vec::new();
        let mut shown = 0;
        for (i, item) in items.iter().take(12).enumerate() {
            let text = title(&item.title);
            // 12px Consolas with horizontal padding and an inter-button divider.
            used += text.width() as f64 * CELL * 0.75 + 10. + if i == 0 { 0. } else { 9. };
            buttons.push(LensItem {
                id: item.id,
                title: text,
                enabled: item.enabled,
            });
            // When all actions fit, no room needs to be left for the menu.
            let reserve = if i + 1 < items.len() { 54. } else { 0. };
            if used + reserve <= available || (i == 0 && (reserve == 0. || available >= 94.)) {
                shown = i + 1;
            }
            if used > available {
                break;
            }
        }
        buttons.truncate(shown);
        let hidden = items.len() - buttons.len();
        Self {
            indent,
            width,
            buttons,
            more: (hidden > 0).then(|| (items[0].id, hidden)),
        }
    }

    pub(super) fn widget(
        self,
        number: usize,
        send: impl Fn(Action) + Clone + 'static,
    ) -> glory::ui::View {
        let mut strip = view()
            .role(glory::render::Role::Group)
            .name(format!("CodeLens, line {number}"))
            .class("dv-lens")
            .style(at(x(self.indent), 0.).width(Length::Px(self.width as f64 * CELL)));
        for (i, item) in self.buttons.into_iter().enumerate() {
            if i > 0 {
                strip = strip.fill(view().class("dv-lens-divider"));
            }
            let send = send.clone();
            strip = strip.fill(
                sapid::button()
                    .unstyled()
                    .class("dv-lens-item")
                    .name(format!("{}, line {number}", item.title))
                    .enabled(item.enabled)
                    .fill(
                        text()
                            .class("dv-lens-label")
                            .selectable(false)
                            .content(item.title),
                    )
                    .on_press(move || send(Action::Lens(item.id))),
            );
        }
        if let Some((id, count)) = self.more {
            strip = strip.fill(
                sapid::button()
                    .unstyled()
                    .class("dv-lens-more")
                    .name(format!(
                        "Show all CodeLens actions on line {number}, {count} more"
                    ))
                    .label(format!("+{count}"))
                    .on_press(move || send(Action::LensMenu(id))),
            );
        }
        view().class("dv-line").fill(strip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::Event;

    fn items() -> Vec<LensItem> {
        ["$(run) Run", "Debug", "3 references"]
            .into_iter()
            .enumerate()
            .map(|(i, title)| LensItem {
                id: 100 + i as u64,
                title: title.into(),
                enabled: i != 1,
            })
            .collect()
    }

    #[test]
    fn buttons_activate_only_their_bound_command_and_overflow_keeps_group_id() {
        for cols in [60, 14, 7] {
            let row = LensRow::new("\t  fn main()", 3, cols, &items());
            assert_eq!(row.indent, 3.min(cols.saturating_sub(12)));
            if cols == 60 {
                assert_eq!(row.buttons[0].title, "▶ Run");
                assert_eq!(row.more, None);
            } else {
                assert_eq!(row.more, Some((100, 3 - row.buttons.len())));
            }
            let app = glory::App::memory();
            let called = app.scope().cage(Vec::<u64>::new());
            app.mount(row.widget(4, move |action| {
                let key = match action {
                    Action::Lens(id) => id,
                    Action::LensMenu(id) => id + 1000,
                    _ => panic!("unexpected lens action"),
                };
                called.revise(|v| v.push(key));
            }))
            .unwrap();
            let buttons = {
                let tree = app.tree();
                let strip = tree.node(tree.roots()[0]).unwrap().children[0];
                tree.node(strip).unwrap().children.clone()
            };
            if cols == 60 {
                // Buttons alternate with narrow visual separators.
                for index in [0, 2, 4] {
                    app.dispatch(buttons[index], Event::Activate).unwrap();
                }
                assert_eq!(called.get_untracked(), [100, 102]);
            } else {
                app.dispatch(*buttons.last().unwrap(), Event::Activate)
                    .unwrap();
                assert_eq!(called.get_untracked(), [1100]);
            }
        }
    }
}
