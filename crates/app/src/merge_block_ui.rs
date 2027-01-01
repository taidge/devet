//! Conflict actions use the identity captured when the widget was built.
//! An event from an old page must never act on the new active conflict.
use super::*;
use crate::git::merge_ranges::{Ranges, Resolution};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Badge {
    pub index: usize,
    pub active: bool,
    pub resolved: bool,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Block {
    pub epoch: u64,
    pub index: usize,
    pub line: usize,
    pub base: bool,
    pub restored: bool,
    pub accepted: [bool; 2],
    pub handled: [bool; 2],
    pub manual: bool,
    pub resolved: bool,
}

impl Block {
    fn new(epoch: u64, index: usize, line: usize, base: bool, span: &Resolution) -> Self {
        Self {
            epoch,
            index,
            line,
            base,
            restored: span.choice == Some(Choice::Base) && span.resolved && !span.manual,
            accepted: [span.includes(false), span.includes(true)],
            handled: span.handled,
            manual: span.manual,
            resolved: span.resolved,
        }
    }

    fn action(
        self,
        ui: MergeUi,
        send: &(impl Fn(Action) + Clone + 'static),
        cmd: &'static str,
    ) -> sapid::Button {
        let send = send.clone();
        let available = self.line != 0
            && match cmd {
                "mergeRemoveCurrent" => self.accepted[0] && (self.base || self.accepted[1]),
                "mergeRemoveIncoming" => self.accepted[1] && (self.base || self.accepted[0]),
                "mergeIgnoreCurrent" => !self.handled[0],
                "mergeIgnoreIncoming" => !self.handled[1],
                "mergeRestoreBase" => self.base && !self.restored,
                _ => true,
            };
        sapid::button()
            .unstyled()
            .class("merge-btn")
            .enabled(ui.checking.map(move |busy| {
                available && !*busy && (cmd != "mergeSmart" || ui.can_smart.get())
            }))
            .on_press(move || send(Action::MergeBlock(self.epoch, self.index, cmd)))
    }

    fn side(
        self,
        ui: MergeUi,
        send: &(impl Fn(Action) + Clone + 'static),
        i: usize,
    ) -> sapid::Button {
        let side = ["Current", "Incoming"][i];
        let (cmd, label, class) = if self.accepted[i] {
            (
                ["mergeRemoveCurrent", "mergeRemoveIncoming"][i],
                format!("Remove {side}"),
                "merge-block-btn merge-block-side taken",
            )
        } else if self.handled[i] {
            let status = if self.manual || self.restored || self.accepted.contains(&true) {
                "reviewed"
            } else {
                "ignored"
            };
            (
                ["mergeIgnoreCurrent", "mergeIgnoreIncoming"][i],
                format!("{side} · {status}"),
                "merge-block-btn merge-block-side reviewed",
            )
        } else {
            (
                ["mergeIgnoreCurrent", "mergeIgnoreIncoming"][i],
                format!("Ignore {side}"),
                "merge-block-btn merge-block-side",
            )
        };
        self.action(ui, send, cmd)
            .class(class)
            .name(label.clone())
            .label(label)
    }
}

impl MergeUi {
    pub(super) fn block_button(
        self,
        send: impl Fn(Action) + Clone + 'static,
        cmd: &'static str,
        build: impl Fn(sapid::Button) -> sapid::Button + 'static,
    ) -> impl Widget {
        each(self.block.map(|b| vec![*b]))
            .key(Clone::clone)
            .seed(move |b| build(b.action(self, &send, cmd)))
    }

    pub(super) fn block_strip(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let active = send.clone();
        let nearby = send.clone();
        view()
            .class(self.block.map(|b| {
                if b.line == 0 {
                    "hidden"
                } else {
                    "merge-block-strip"
                }
                .to_owned()
            }))
            .fill((
                each(self.block.map(|b| vec![*b]))
                    .key(Clone::clone)
                    .seed(move |b| {
                        let state = if b.manual {
                            "Manual"
                        } else if b.restored {
                            "Base"
                        } else if b.resolved {
                            "Resolved"
                        } else if b.handled == [true; 2] {
                            "Markers"
                        } else {
                            "Review"
                        };
                        view().class("merge-block-group active").fill((
                            b.action(self, &active, "mergeFocusBlock")
                                .class(if b.resolved {
                                    "merge-block-btn resolved"
                                } else {
                                    "merge-block-btn pending"
                                })
                                .name("Reveal active conflict")
                                .label(format!("#{} · {state}", b.index + 1)),
                            b.side(self, &active, 0),
                            b.side(self, &active, 1),
                            b.action(self, &active, "mergeRestoreBase")
                                .class("merge-block-btn")
                                .name("Restore Base")
                                .label(if b.base { "Restore Base" } else { "No Base" }),
                        ))
                    }),
                each(self.neighbours).key(Clone::clone).seed(move |b| {
                    let n = b.index + 1;
                    view().class("merge-block-group").fill((
                        b.action(self, &nearby, "mergeFocusBlock")
                            .class(if b.resolved {
                                "merge-block-btn resolved"
                            } else {
                                "merge-block-btn pending"
                            })
                            .name(format!("Reveal conflict {n}"))
                            .label(format!("#{n} · L{}", b.line)),
                        b.action(self, &nearby, "mergeCurrent")
                            .class("merge-block-btn")
                            .name(format!("Accept Current for conflict {n}"))
                            .label("Current"),
                        b.action(self, &nearby, "mergeIncoming")
                            .class("merge-block-btn")
                            .name(format!("Accept Incoming for conflict {n}"))
                            .label("Incoming"),
                    ))
                }),
            ))
    }

    // One gutter marker per physical row, even for multiple collapsed ranges.
    // The strip adds at most four groups, independent of the document size.
    pub(super) fn mark_blocks(
        self,
        spans: &Ranges,
        active: usize,
        data: &ResultBuffer,
        first: usize,
        slots: &mut [Slot],
    ) {
        let epoch = self.epoch.get_untracked();
        let span = &spans.0[active];
        let line = data.line(span.range.start);
        set(
            self.block,
            Block::new(epoch, active, line, self.has_base.get_untracked(), span),
        );
        let start = data.line_start(first);
        let from = spans
            .0
            .partition_point(|s| s.range.start < start && s.range.end <= start);
        let mut next = from;
        let lines = data.lines().len();
        for slot in slots {
            let Some(row) = slot.row else { continue };
            let end = if first + row == lines {
                usize::MAX
            } else {
                data.line_start(first + row + 1)
            };
            // Skip equal positions in one search: resolving many conflicts
            // to an empty string may collapse a whole page onto one seam.
            let count = spans.0[next..].partition_point(|s| s.range.start < end);
            if count > 0 {
                let index = if (next..next + count).contains(&active) {
                    active
                } else {
                    next
                };
                slot.badge = Some(Badge {
                    index,
                    active: index == active,
                    resolved: spans.0[index].resolved,
                });
                next += count;
            }
        }
        let begin = active
            .saturating_sub(2)
            .min(next.saturating_sub(5))
            .max(from);
        let nearby = (begin..next)
            .filter(|&i| i != active)
            .take(4)
            .map(|i| {
                let span = &spans.0[i];
                Block::new(epoch, i, data.line(span.range.start), false, span)
            })
            .collect();
        set(self.neighbours, nearby);
    }
}
