//! A non-modal popover tied to one physical editor pane.
use super::*;
use crate::ui::set;
use glory::render::{FocusMode, NodeId, Rect, Role};

#[cfg(test)]
#[path = "hover_ui_tests.rs"]
mod tests;

#[derive(Clone, Copy)]
pub(crate) struct HoverUi {
    bounds: Cage<Rect>,
    signature: Cage<Vec<SignatureLine>>,
    body: Cage<Option<NodeId>>,
    reveal: Cage<Option<NodeId>>,
    controls: Cage<Option<u64>>,
    rows: Cage<Vec<(usize, &'static str, String)>>,
    title: Cage<String>,
    pub(crate) problem: Cage<Option<u64>>,
    pub(crate) node: Cage<Option<NodeId>>,
}

fn signature_row(line: SignatureLine, target: Option<Cage<Option<NodeId>>>) -> impl Widget {
    let full = format!("{}{}{}", line.before, line.active, line.after);
    let mut row = view();
    if let Some(target) = target {
        row = row.node_ref(target);
    }
    row.class("dv-signature")
        .role(Role::Group)
        .name(full)
        .fill((
            text()
                .class("dv-sig-part")
                .selectable(true)
                .content(line.before),
            text()
                .class("dv-sig-part parameter")
                .selectable(true)
                .content(line.active),
            text()
                .class("dv-sig-part")
                .selectable(true)
                .content(line.after),
        ))
}

impl HoverUi {
    pub(super) fn new(s: &Scope) -> Self {
        let ui = Self {
            bounds: s.cage(Rect::default()),
            signature: s.cage(Vec::new()),
            body: s.cage(None),
            reveal: s.cage(None),
            controls: s.cage(None),
            rows: s.cage(Vec::new()),
            title: s.cage(String::new()),
            problem: s.cage(None),
            node: s.cage(None),
        };
        let scope = s.downgrade();
        s.owner().effect(move || {
            // Scroll only this card. ScrollIntoView would also translate
            // clipped ancestors such as the References Peek editor.
            let active = ui.reveal.get();
            // Two overloads can have identical labels while their docs and
            // scroll extents differ. The highlighted node then stays mounted.
            let _request = ui.controls.get();
            let visible = ui.title.with(|title| !title.is_empty());
            if let Some(node) = ui.body.get()
                && visible
                && let Some(scope) = scope.upgrade()
            {
                let index = active
                    .and_then(|_| {
                        ui.signature
                            .with(|lines| lines.iter().position(|line| !line.active.is_empty()))
                    })
                    .unwrap_or_default();
                // Allow for the 27px header, two borders and body padding.
                let rows = ((ui.bounds.get().height - 41.) / 20.) as usize;
                let y = index.saturating_sub(rows.saturating_sub(1)) as f64 * 20.;
                let _ = scope.action(glory::render::Action::ScrollTo { node, x: 0., y });
            }
        });
        ui
    }

    pub(crate) fn widget(self, bus: &crate::app::Bus) -> impl Widget + use<> {
        let bus = bus.clone();
        self.widget_with(move |action| bus.send(action))
    }

    pub(crate) fn widget_with(
        self,
        send: impl Fn(crate::app::Action) + Clone + 'static,
    ) -> impl Widget {
        let cycle = send.clone();
        let controls = each(self.controls.map(|t| t.iter().copied().collect::<Vec<_>>()))
            .key(Clone::clone)
            .seed(move |token| {
                let button = |name: &'static str, label: &'static str, forward| {
                    let cycle = cycle.clone();
                    sapid::button()
                        .unstyled()
                        .class("dv-sig-cycle")
                        .focus(FocusMode::Programmatic)
                        .name(name)
                        .label(label)
                        .on_press(move || cycle(crate::app::Action::SignatureCycle(token, forward)))
                };
                view().class("dv-sig-controls").fill((
                    button("Previous Signature", "↑", false),
                    button("Next Signature", "↓", true),
                ))
            });
        let signature = each(self.signature.map(|lines| {
            let first = lines
                .iter()
                .position(|line| !line.active.is_empty())
                .unwrap_or_default();
            lines
                .iter()
                .cloned()
                .enumerate()
                .map(|(i, line)| (i, line, i == first))
                .collect::<Vec<_>>()
        }))
        .key(Clone::clone)
        .seed(move |(_, line, first)| signature_row(line, first.then_some(self.reveal)));
        view()
            .node_ref(self.node)
            .role(Role::Group)
            .name(
                self.title
                    .map(|title| if title.is_empty() { "" } else { "Editor Hover" }.to_owned()),
            )
            .class(
                self.title
                    .map(|s| if s.is_empty() { "hidden" } else { "dv-hover" }.to_owned()),
            )
            .style(self.bounds.map(|r| {
                at(r.x, r.y)
                    .width(Length::Px(r.width))
                    .height(Length::Px(r.height))
            }))
            .fill((
                view().class("dv-hover-header").fill((
                    text().class("dv-hover-title").content(self.title),
                    controls,
                    each(
                        self.problem
                            .map(|token| token.iter().copied().collect::<Vec<_>>()),
                    )
                    .key(Clone::clone)
                    .seed(move |token| {
                        let send = send.clone();
                        sapid::button()
                            .unstyled()
                            .class("dv-hover-problem")
                            .name("View Problem")
                            .label("View Problem")
                            .on_press(move || {
                                send(crate::app::Action::Cmd(format!("problemHover:{token}")))
                            })
                    }),
                )),
                view()
                    .class("dv-hover-body")
                    .node_ref(self.body)
                    .fill(signature)
                    .fill(each(self.rows).key(Clone::clone).seed(|(_, kind, line)| {
                        text()
                            .class(format!("dv-hover-row {kind}"))
                            .selectable(true)
                            .content(line)
                    })),
            ))
    }

    pub(crate) fn show(self, rect: Rect, title: String, lines: Vec<(usize, &'static str, String)>) {
        set(self.controls, None);
        set(self.signature, Vec::new());
        self.present(rect, title, lines);
    }

    pub(crate) fn show_signature(
        self,
        rect: Rect,
        title: String,
        signature: Vec<SignatureLine>,
        docs: Vec<(usize, &'static str, String)>,
        controls: Option<u64>,
    ) {
        set(self.problem, None);
        set(self.signature, signature);
        set(self.controls, controls);
        self.present(rect, title, docs);
    }

    fn present(self, rect: Rect, title: String, lines: Vec<(usize, &'static str, String)>) {
        set(self.bounds, rect);
        set(self.rows, lines);
        set(self.title, title);
    }

    pub(crate) fn clear(self) {
        set(self.problem, None);
        set(self.controls, None);
        set(self.signature, Vec::new());
        set(self.title, String::new());
        set(self.rows, Vec::new());
    }

    pub(crate) fn visible(self) -> bool {
        self.title.with_untracked(|v| !v.is_empty())
    }

    pub(crate) fn contains(self, (x, y): (f64, f64)) -> bool {
        self.visible()
            && self
                .bounds
                .with_untracked(|r| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height)
    }
}
