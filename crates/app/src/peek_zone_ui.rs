//! Shared clipping for native controls in a source view zone.
use super::*;
use glory::render::{Rect, Role};

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) struct Frame {
    pub bounds: Rect,
    pub offset: f64,
    pub full_height: f64,
}

impl Frame {
    pub(crate) fn content_style(self) -> Style {
        Style::new()
            .position(Position::Absolute)
            .left(Length::Px(0.))
            .top(Length::Px(-self.offset))
            .width(Length::Px(self.bounds.width))
            .height(Length::Px(self.full_height))
    }
}

/// Only the active pane may publish the card. Keep the backing session
/// when scrolled away and avoid cloning large reports on unchanged frames.
pub(crate) fn present<T: Clone + PartialEq + 'static>(
    panes: [Cage<Option<T>>; 2],
    right: bool,
    frame: Option<Frame>,
    card: &mut T,
    place: impl FnOnce(&mut T, Frame),
) {
    let pane = right as usize;
    set(panes[1 - pane], None);
    let data = panes[pane];
    let Some(frame) = frame else {
        set(data, None);
        return;
    };
    place(card, frame);
    if data.with_untracked(|old| old.as_ref() != Some(card)) {
        set(data, Some(card.clone()));
    }
}

pub(crate) fn clip<T: Clone + 'static>(
    name: &'static str,
    data: Cage<Option<T>>,
    geometry: fn(&T) -> Frame,
    content: impl Widget,
) -> impl Widget {
    view()
        .role(Role::Group)
        .name(name)
        .class("dv-preview-clip")
        .style(data.map(move |p| {
            let r = p.as_ref().map(geometry).unwrap_or_default().bounds;
            Style::new()
                .position(Position::Absolute)
                .left(Length::Px(r.x))
                .top(Length::Px(r.y))
                .width(Length::Px(r.width))
                .height(Length::Px(r.height))
        }))
        .fill(content)
}
