//! The inputs share one line grid. Mixed mode omits result-only/source-only
//! gaps from the other grid, so the common row numbers need projecting.
use super::*;
use glory::render::{Action as HostAction, Query, QueryValue, ScrollAck};

const ROW: f64 = 22.;
const RESULT: usize = 3;

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Grid {
    pub sources: Vec<usize>,
    pub result: Vec<usize>,
    pub result_rows: Vec<usize>,
    pub linked: bool,
}

impl Grid {
    fn project(&self, from: usize, to: usize, top: f64) -> Option<f64> {
        if (from == RESULT) == (to == RESULT) {
            return Some(top);
        }
        if !self.linked {
            return None;
        }
        let (a, b) = if from == RESULT {
            (&self.result, &self.sources)
        } else {
            (&self.sources, &self.result)
        };
        let row = (top / ROW).floor() as usize;
        let common = *a.get(row)?;
        // For a removed run use the same seam throughout the gap. Jittering
        // fractional offsets would otherwise keep scrolling its neighbour.
        Some(match b.binary_search(&common) {
            Ok(i) => i as f64 * ROW + top % ROW,
            Err(i) => i as f64 * ROW,
        })
    }
}

#[derive(Default)]
struct Motion {
    top: [f64; 4],
    pending: [Option<f64>; 4],
    generation: u64,
}

impl Motion {
    fn moved(&mut self, pane: usize, y: f64, ack: Option<ScrollAck>) -> bool {
        let old = std::mem::replace(&mut self.top[pane], y);
        if let (Some(expected), Some(ack)) = (self.pending[pane], ack)
            && (ack.requested.y - expected).abs() < 0.01
        {
            self.pending[pane] = None;
            // Native clamping is an acknowledgement too. A wheel movement
            // arriving in the same observation must still become the driver.
            if (ack.y - y).abs() < 0.01 {
                return false;
            }
        }
        (old - y).abs() > 0.01
    }
}

#[derive(Clone, Copy)]
pub(super) struct Sync {
    scope: Cage<Scope>,
    grid: Cage<Grid>,
    motion: Cage<Motion>,
}

impl Sync {
    pub(super) fn new(s: &Scope) -> Self {
        Self {
            scope: s.cage(s.clone()),
            grid: s.cage(Grid::default()),
            motion: s.cage(Motion::default()),
        }
    }
    pub(super) fn clear(self) {
        set(self.grid, Grid::default());
        self.motion.revise(|m| *m = Motion::default());
    }
    pub(super) fn install(self, grid: Grid) -> bool {
        let changed = self.grid.with_untracked(|g| *g != grid);
        if changed {
            self.grid.revise(|g| *g = grid);
            self.motion.revise(|m| m.generation += 1);
        }
        changed
    }
}

impl MergeUi {
    fn pane(self, side: usize) -> Option<NodeId> {
        if side == 1 && (!self.has_base.get_untracked() || !self.layout.get_untracked().show_base) {
            return None;
        }
        if side == RESULT {
            self.result_node
        } else {
            self.source_nodes[side]
        }
        .get_untracked()
    }

    pub(super) fn on_scroll(self, side: usize) -> impl Fn(Event) {
        move |event| {
            if let Event::Scroll {
                y, ack, viewport, ..
            } = event
                && viewport.height > 0.
                && self.pane(side).is_some()
                && self.sync.motion.revise(|m| m.moved(side, y, ack))
            {
                self.follow_scroll(side, y);
            }
        }
    }

    fn follow_scroll(self, from: usize, y: f64) {
        let scope = self.sync.scope.get_untracked();
        let epoch = self.epoch.get_untracked();
        let generation = self.sync.motion.revise(|m| {
            m.generation += 1;
            m.generation
        });
        for to in 0..4 {
            if from == to {
                continue;
            }
            let Some(node) = self.pane(to) else { continue };
            let Some(top) = self.sync.grid.with_untracked(|g| g.project(from, to, y)) else {
                continue;
            };
            let target = scope.clone();
            // Read each target's own horizontal offset. Acknowledged native
            // scrolling can differ from both a prior event and our request.
            let _ = scope.request(Query::ScrollMetrics(node), move |reply| {
                let Ok(QueryValue::ScrollMetrics(m)) = reply else {
                    return;
                };
                if self.epoch.get_untracked() != epoch
                    || self.pane(to) != Some(node)
                    || self.sync.motion.with_untracked(|s| s.generation) != generation
                    || m.viewport_height <= 0.
                {
                    return;
                }
                let top = top.min((m.content_height - m.viewport_height).max(0.));
                if (m.y - top).abs() > 0.01 {
                    self.sync.motion.revise(|s| s.pending[to] = Some(top));
                    let _ = target.action(HostAction::ScrollTo {
                        node,
                        x: m.x,
                        y: top,
                    });
                }
            });
        }
    }

    pub fn resync(self) {
        let epoch = self.epoch.get_untracked();
        let Some(node) = self.pane(RESULT) else {
            return;
        };
        let _ = self
            .sync
            .scope
            .get_untracked()
            .request(Query::ScrollMetrics(node), move |reply| {
                if let Ok(QueryValue::ScrollMetrics(m)) = reply
                    && epoch == self.epoch.get_untracked()
                    && self.pane(RESULT) == Some(node)
                    && m.viewport_height > 0.
                {
                    let y = m.y.min((m.content_height - m.viewport_height).max(0.));
                    if y != m.y {
                        let _ = self
                            .sync
                            .scope
                            .get_untracked()
                            .action(HostAction::ScrollTo { node, x: m.x, y });
                    }
                    self.follow_scroll(RESULT, y);
                }
            });
    }

    pub fn scroll(self, scope: &Scope, reveal: Option<usize>) {
        if self
            .result
            .reveal(scope, self.epoch, self.result_node, move |top| {
                self.follow_scroll(RESULT, top)
            })
        {
            return;
        }
        self.sync.motion.revise(|m| m.generation += 1);
        let row = reveal.unwrap_or_default();
        let y = self
            .sync
            .grid
            .with_untracked(|g| g.result_rows.get(row).copied().unwrap_or(row))
            .saturating_sub(2) as f64
            * ROW;
        for side in 0..4 {
            if let Some(node) = self.pane(side) {
                let top = self
                    .sync
                    .grid
                    .with_untracked(|g| g.project(RESULT, side, y))
                    .unwrap_or(0.);
                self.sync.motion.revise(|m| m.pending[side] = Some(top));
                let _ = scope.action(HostAction::ScrollTo {
                    node,
                    x: 0.,
                    y: top,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::ScrollRequest;

    #[test]
    fn mixed_layout_maps_both_directions_and_preserves_subrow_offsets() {
        let mut grid = Grid {
            sources: vec![0, 2, 3, 4, 6],
            result: vec![0, 1, 2, 4, 5, 6],
            linked: true,
            ..Default::default()
        };
        assert_eq!(grid.project(3, 0, 44.5), Some(22.5));
        assert_eq!(grid.project(0, 3, 22.5), Some(44.5));
        assert_eq!(grid.project(0, 3, 51.), Some(66.));
        assert_eq!(grid.project(3, 2, 25.), Some(22.));
        grid.linked = false;
        assert_eq!(grid.project(2, 3, 13.), None);
        assert_eq!(grid.project(2, 1, 13.), Some(13.));
    }

    #[test]
    fn a_clamped_ack_is_not_a_scroll_but_superimposed_wheel_movement_is() {
        let mut motion = Motion::default();
        let ack = Some(ScrollAck {
            requested: ScrollRequest { x: 10., y: 100. },
            x: 10.,
            y: 60.,
        });
        motion.pending[2] = Some(100.);
        assert!(!motion.moved(2, 60., ack));
        assert!(!motion.moved(2, 60., ack));
        assert!(motion.moved(2, 34., ack));
        motion.pending[2] = Some(100.);
        assert!(motion.moved(2, 47., ack));
        assert_eq!(motion.pending[2], None);
    }
}
