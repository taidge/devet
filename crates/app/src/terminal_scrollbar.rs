//! Shared logical pixels for the terminal scrollbar and pointer hit testing.
use glory::render::Rect;

const GRID_TOP: f64 = 6.;
const MIN_SLIDER: f64 = 20.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Bar {
    pub track: Rect,
    pub slider: Rect,
    pub history: usize,
    pub top: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Visual {
    /// Slider within the terminal grid, relative to its top/right edges.
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub hovered: bool,
    pub dragging: bool,
}

impl Bar {
    pub fn new(
        bounds: Rect,
        row_height: f64,
        rows: usize,
        history: usize,
        offset: usize,
        width: f64,
    ) -> Option<Self> {
        if rows == 0
            || history == 0
            || row_height <= 0.
            || width <= 0.
            || bounds.width <= 0.
            || ![
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
                row_height,
                width,
            ]
            .into_iter()
            .all(f64::is_finite)
        {
            return None;
        }
        // The PTY can still have the old size while the grid is being resized.
        let width = width.min(bounds.width);
        let height = (rows as f64 * row_height).min(bounds.height - GRID_TOP);
        let track = Rect {
            x: bounds.x + (bounds.width - width),
            y: bounds.y + GRID_TOP,
            width,
            height,
        };
        if height <= MIN_SLIDER || !(track.x + width).is_finite() || !(track.y + height).is_finite()
        {
            return None;
        }

        let top = history.saturating_sub(offset);
        let size = (height * rows as f64 / (rows as f64 + history as f64))
            .floor()
            .max(MIN_SLIDER);
        let travel = height - size;
        if travel <= 0. {
            return None;
        }
        let shift = if top == history {
            travel
        } else {
            (travel * (top as f64 / history as f64)).round().min(travel)
        };
        let slider = Rect {
            y: track.y + shift,
            height: size,
            ..track
        };
        Some(Self {
            track,
            slider,
            history,
            top,
        })
    }

    pub fn contains(self, point: (f64, f64)) -> bool {
        hit(self.track, point)
    }

    pub fn on_slider(self, point: (f64, f64)) -> bool {
        hit(self.slider, point)
    }

    /// A track press centers the slider on the pointer, in window coordinates.
    pub fn position_at(self, y: f64) -> usize {
        if !y.is_finite() {
            return self.top;
        }
        let shift = y - self.track.y - self.slider.height / 2.;
        self.rows_for(shift)
    }

    /// Always use the original row and the total displacement since the press.
    /// A rounded pixel position alone can stand for many thousands of rows.
    pub fn position_dragged(self, delta_y: f64) -> usize {
        if !delta_y.is_finite() || delta_y == 0. {
            return self.top;
        }
        // The drawn thumb is rounded. Reaching either painted endpoint must
        // still reach the corresponding row even when one pixel spans a page.
        let shift = self.slider.y - self.track.y;
        let travel = self.track.height - self.slider.height;
        if delta_y <= -shift {
            return 0;
        }
        if delta_y >= travel - shift {
            return self.history;
        }
        let rows = self.rows_for(delta_y.abs());
        if delta_y < 0. {
            self.top.saturating_sub(rows)
        } else {
            self.top.saturating_add(rows).min(self.history)
        }
    }

    fn rows_for(self, pixels: f64) -> usize {
        let travel = self.track.height - self.slider.height;
        if pixels <= 0. {
            0
        } else if pixels >= travel {
            self.history
        } else {
            ((pixels / travel * self.history as f64).round() as usize).min(self.history)
        }
    }
}

fn hit(rect: Rect, (x, y): (f64, f64)) -> bool {
    (rect.x..rect.x + rect.width).contains(&x) && (rect.y..rect.y + rect.height).contains(&y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane() -> Rect {
        Rect {
            x: 34.,
            y: 80.,
            width: 640.,
            height: 219.,
        }
    }

    fn bar(history: usize, offset: usize) -> Bar {
        Bar::new(pane(), 20., 10, history, offset, 14.).unwrap()
    }

    #[test]
    fn track_is_aligned_to_the_rows_at_the_right_edge() {
        let bar = bar(30, 20);
        assert_eq!(bar.top, 10);
        assert_eq!(
            bar.track,
            Rect {
                x: 660.,
                y: 86.,
                width: 14.,
                height: 200.
            }
        );
        assert_eq!(
            bar.slider,
            Rect {
                x: 660.,
                y: 136.,
                width: 14.,
                height: 50.
            }
        );
        let narrow = Bar::new(pane(), 20., 10, 30, 20, 10.).unwrap();
        assert_eq!(narrow.track.x, 664.);
        assert_eq!(narrow.slider.width, 10.);
        assert_eq!(narrow.slider.y, bar.slider.y);
        assert_eq!(narrow.slider.height, bar.slider.height);
    }

    #[test]
    fn hit_testing_excludes_padding_and_uses_half_open_window_coordinates() {
        let bar = bar(30, 20);
        assert!(bar.contains((660., 86.)));
        assert!(bar.contains((673.5, 285.5)));
        assert!(!bar.contains((659.9, 150.)));
        assert!(!bar.contains((674., 150.)));
        assert!(!bar.contains((670., 85.5)));
        assert!(!bar.contains((670., 286.)));
        assert!(!bar.on_slider((660., 135.9)));
        assert!(bar.on_slider((660., 136.)));
        assert!(bar.on_slider((673.9, 185.9)));
        assert!(!bar.on_slider((660., 186.)));
        assert!(!bar.on_slider((674., 150.)));
    }

    #[test]
    fn presses_center_the_thumb_and_drags_keep_the_grab_offset() {
        let bar = bar(30, 20);
        assert_eq!(bar.position_at(86.), 0);
        assert_eq!(bar.position_at(111.), 0);
        assert_eq!(bar.position_at(161.), 10);
        assert_eq!(bar.position_at(186.), 15);
        assert_eq!(bar.position_at(261.), 30);
        assert_eq!(bar.position_at(286.), 30);
        for (delta, expected) in [
            (-1_000., 0),
            (-50., 0),
            (-20., 6),
            (-2., 10),
            (0., 10),
            (3., 11),
            (20., 14),
            (100., 30),
            (1_000., 30),
        ] {
            assert_eq!(bar.position_dragged(delta), expected, "{delta}");
        }
    }

    #[test]
    fn missing_or_non_scrollable_geometry_has_no_hit_target() {
        assert!(Bar::new(pane(), 20., 10, 0, 0, 14.).is_none());
        assert!(Bar::new(pane(), 20., 0, 10, 0, 14.).is_none());
        for invalid in [0., -1., f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(Bar::new(pane(), invalid, 10, 10, 0, 14.).is_none());
            assert!(Bar::new(pane(), 20., 10, 10, 0, invalid).is_none());
            for bounds in [
                Rect {
                    width: invalid,
                    ..pane()
                },
                Rect {
                    height: invalid,
                    ..pane()
                },
            ] {
                assert!(Bar::new(bounds, 20., 10, 10, 0, 14.).is_none());
            }
        }
        for height in [5., 6., 15., 26.] {
            assert!(Bar::new(Rect { height, ..pane() }, 20., 10, 30, 0, 14.).is_none());
        }
    }

    #[test]
    fn invalid_pointer_samples_do_not_change_position() {
        let bar = bar(30, 20);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(!bar.contains((bad, 140.)));
            assert!(!bar.on_slider((670., bad)));
            assert_eq!(bar.position_at(bad), bar.top);
            assert_eq!(bar.position_dragged(bad), bar.top);
            assert!(Bar::new(Rect { x: bad, ..pane() }, 20., 10, 30, 20, 14.).is_none());
            assert!(Bar::new(Rect { y: bad, ..pane() }, 20., 10, 30, 20, 14.).is_none());
        }
    }

    #[test]
    fn resized_pane_clips_a_stale_grid_and_respects_fractional_edges() {
        let bounds = Rect {
            width: 7.,
            height: 106.5,
            ..pane()
        };
        let bar = Bar::new(bounds, 20., 10, 30, 0, 14.).unwrap();
        assert_eq!(
            bar.track,
            Rect {
                x: 34.,
                y: 86.,
                width: 7.,
                height: 100.5
            }
        );
        assert_eq!(bar.slider.height, 25.);
        assert_eq!(bar.slider.y + bar.slider.height, bounds.y + bounds.height);
        assert_eq!(bar.position_dragged(-75.5), 0);
        let short = Bar::new(
            Rect {
                height: 27.,
                ..pane()
            },
            20.,
            2,
            30,
            30,
            14.,
        )
        .unwrap();
        assert_eq!(short.slider.height, 20.);
        assert_eq!(short.position_dragged(0.5), 15);
        assert_eq!(short.position_dragged(1.), 30);
    }

    #[test]
    fn stale_scrollback_is_clamped_and_a_single_history_row_is_reachable() {
        let first = bar(1, usize::MAX);
        assert_eq!(first.top, 0);
        assert_eq!(first.slider.y, first.track.y);
        assert_eq!(first.slider.height, 181.);
        assert_eq!(first.position_dragged(19.), 1);
        let last = bar(1, 0);
        assert_eq!(last.top, 1);
        assert_eq!(last.slider.y + last.slider.height, 286.);
        assert_eq!(last.position_dragged(-19.), 0);
    }

    #[test]
    fn very_long_history_preserves_original_row_and_reaches_both_ends() {
        for history in [1_000_003, usize::MAX] {
            let offset = history / 3 + history / 1000;
            let bar = bar(history, offset);
            assert_eq!(bar.slider.height, 20.);
            assert_eq!(bar.position_dragged(0.), history - offset);
            assert_eq!(bar.position_dragged(-0.), history - offset);
            assert_eq!(bar.position_dragged(bar.track.y - bar.slider.y), 0);
            assert_eq!(bar.position_dragged(266. - bar.slider.y), history);
            assert_eq!(bar.position_at(96.), 0);
            assert_eq!(bar.position_at(276.), history);
            assert_eq!(bar.position_dragged(f64::MAX), history);
            assert_eq!(bar.position_dragged(-f64::MAX), 0);
            let positions = (-200..=200).map(|n| bar.position_dragged(f64::from(n)));
            assert!(positions.is_sorted());
        }
    }
}
