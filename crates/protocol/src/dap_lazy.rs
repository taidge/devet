//! Resolve visible lazy results as background work. The trees themselves
//! are the queue: a collapsed row, stale key or replaced frame cannot start
//! a delayed request, and a failed row requires explicit Retry.
use super::*;

#[cfg(test)]
#[path = "dap_lazy_tests.rs"]
mod tests;

#[derive(Default)]
pub(super) struct Schedule {
    pub(super) variables: bool,
    pub(super) watches: bool,
}

// Independent windows prevent a slow watch from starving local variables.
// Reserve at least one request in each foreground window for user actions.
pub(super) fn slots(limit: usize, pending: usize, automatic: usize) -> usize {
    2usize
        .saturating_sub(automatic)
        .min(limit.saturating_sub(pending + 1))
}

impl Session {
    pub(super) fn auto_expand_lazy(&mut self, enabled: bool) {
        self.state.auto_expand_lazy = enabled;
        self.lazy = Schedule {
            variables: enabled,
            watches: enabled,
        };
        // Requests already sent still resolve. Their dispatch-time mode,
        // not the current preference, determines whether to open children.
    }

    pub(super) fn pump_lazy(&mut self) {
        if !self.state.auto_expand_lazy
            || self.ended
            || (!self.lazy.variables && !self.lazy.watches)
            || self.state.paused_at().and_then(|at| at.frame).is_none()
            || self.state.motion_pending
            || self.state.run_target.is_some()
            || self.state.value_pending()
        {
            return;
        }
        if self.lazy.variables {
            self.lazy.variables = self.pump_lazy_variables();
        }
        if self.lazy.watches {
            self.lazy.watches = self.pump_lazy_watches();
        }
    }
}
