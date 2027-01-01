use super::*;
use crate::terminal::mouse::{Action, Button, Event as MouseEvent, Modifiers, State};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct WheelSettings {
    pub(super) normal: f64,
    pub(super) fast: f64,
}

impl Default for WheelSettings {
    fn default() -> Self {
        Self {
            normal: 1.,
            fast: 5.,
        }
    }
}

impl WheelSettings {
    /// One wheel notch or 40 logical trackpad pixels moves 50 logical
    /// pixels before applying the chosen sensitivity and current row height.
    pub(super) fn lines(self, wheel: Wheel, metrics: Metrics, alt: bool) -> f64 {
        let units = match wheel {
            Wheel::Lines(delta) => delta,
            Wheel::Pixels(delta) => delta / 40.,
        };
        let sensitivity = if alt { self.fast } else { self.normal };
        if metrics.rh <= 0. || !metrics.rh.is_finite() {
            return 0.;
        }
        let lines = units * 50. * sensitivity / metrics.rh;
        if lines.is_finite() { lines } else { 0. }
    }
}

#[derive(Clone, Copy)]
pub(in crate::app) struct MouseCapture {
    pub(in crate::app) side: usize,
    pub(in crate::app) button: Button,
    session: u64,
    in_editor: bool,
    state: State,
    metrics: Metrics,
    sent: bool,
    // The popup must not see the release that opened it as an outside click.
    local_right: Option<LocalMenu>,
}

#[derive(Clone, Copy)]
enum LocalMenu {
    Grid((f64, f64), bool),
    Hint((f64, f64), crate::terminal::links::View, ui::HintHit),
    Command((f64, f64), command_actions::Hit),
    Sticky((f64, f64), crate::terminal::links::View),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WheelTarget {
    // A local scroll changes the offset and mouse epoch. Keep its fraction
    // across those changes unless the grid size or mode changes too.
    Local { mode: u32, rows: usize, cols: usize },
    // A report must belong to the exact TUI and mode that requested it.
    Program(State),
}

impl WheelTarget {
    fn new(state: State, live: bool) -> Self {
        if live && state.forwards_wheel() {
            Self::Program(state)
        } else {
            Self::Local {
                mode: state.mode.bits(),
                rows: state.rows,
                cols: state.cols,
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Pointer {
    last: Option<(State, MouseEvent)>,
    wheel_target: Option<WheelTarget>,
    remainder: f64,
}

impl Pointer {
    pub(super) fn reset_wheel(&mut self) {
        // The same pointer can lie in a different cell after a font change.
        self.last = None;
        self.wheel_target = None;
        self.remainder = 0.;
    }

    // Keep touchpad fractions per session. Crossing into another program
    // or returning from scrollback must not deliver an old partial gesture.
    fn lines(&mut self, target: WheelTarget, delta: f64) -> isize {
        if !delta.is_finite() || delta == 0. {
            return 0;
        }
        if self.wheel_target != Some(target) {
            self.wheel_target = Some(target);
            self.remainder = 0.;
        }
        let mut sum = self.remainder + delta;
        // Repeated sub-line deltas such as ten 0.1s can otherwise leave
        // a whole row pending until an eleventh input arrives.
        if (sum - sum.round()).abs() <= 8. * f64::EPSILON {
            sum = sum.round();
        }
        self.remainder = sum.fract();
        sum.clamp(-100., 100.) as isize
    }
}

impl MouseCapture {
    fn event(
        self,
        bounds: Rect,
        pointer: (f64, f64),
        action: Action,
        modifiers: Modifiers,
    ) -> MouseEvent {
        let (row, column) =
            self.metrics
                .mouse_cell(bounds, pointer, self.state.rows, self.state.cols);
        MouseEvent {
            action,
            button: self.button,
            row,
            column,
            modifiers,
        }
    }
}

impl App {
    pub(in crate::app) fn terminal_capture_current(&self, capture: MouseCapture) -> bool {
        capture.metrics == self.bottom.metrics
            && self
                .visible_terminal_index(capture.side)
                .is_some_and(|index| {
                    let tab = &self.bottom.tabs[index];
                    tab.id == capture.session
                        && tab.in_editor == capture.in_editor
                        && tab.exit.is_none()
                        && tab.term.mouse_state() == capture.state
                })
    }
    pub(in crate::app) fn has_terminal_link(&self, side: usize) -> bool {
        self.bottom
            .hot_link
            .as_ref()
            .is_some_and(|hot| hot.side == side)
    }

    pub(in crate::app) fn term_mouse_down(
        &mut self,
        side: usize,
        pointer: (f64, f64),
        button: Button,
        mods: Modifiers,
    ) -> Option<MouseCapture> {
        let index = self.visible_terminal_index(side)?;
        let tab = &self.bottom.tabs[index];
        let state = tab.term.mouse_state();
        let in_editor = tab.in_editor;
        if matches!(button, Button::Left | Button::Right)
            && self.slider_available()
            && let Some(hit) = self.terminal_hint_hit(side, pointer)
        {
            let session = tab.id;
            let view = self.ui.tools.panes[side].link_view();
            let local_right = if self.initial_hint_current(side, pointer, view) {
                self.hover_terminal_link(None);
                self.hover_terminal_guide(None);
                if self.bottom.active != index {
                    self.clear_term_selection();
                    self.bottom.select(index);
                    self.terminal_tabs();
                    self.sync_term_find();
                }
                self.set_workbench_focus(Focus::Terminal, false);
                Some(LocalMenu::Hint(pointer, view, hit))
            } else {
                None
            };
            return Some(MouseCapture {
                side,
                button,
                session,
                in_editor,
                state,
                metrics: self.bottom.metrics,
                sent: false,
                local_right,
            });
        }
        if self.over_terminal_sticky(side, pointer) {
            let session = tab.id;
            // Consume even a stale press. Never send it to the application
            // underneath, paste, or start a selection after a failed reveal.
            let local_right = match button {
                Button::Left => {
                    self.press_terminal_sticky(side, true);
                    None
                }
                Button::Right => self
                    .press_terminal_sticky(side, false)
                    .map(|view| LocalMenu::Sticky(pointer, view)),
                _ => None,
            };
            return Some(MouseCapture {
                side,
                button,
                session,
                in_editor,
                state,
                metrics: self.bottom.metrics,
                sent: false,
                local_right,
            });
        }
        let report = tab.exit.is_none() && state.reporting() && state.offset == 0;
        if !report
            && matches!(button, Button::Left | Button::Right)
            && self.slider_available()
            && let Some(hit) = self.finished_command_at(side, pointer)
        {
            let session = tab.id;
            tab.term.cancel_smooth_scroll();
            if tab.exit.is_some() {
                self.schedule_terminal_timeout();
            }
            self.hover_terminal_guide(None);
            self.hover_terminal_link(None);
            if self.bottom.active != index {
                self.bottom.select(index);
                self.terminal_tabs();
                self.sync_term_find();
            }
            // A native IME focus request can arrive after Sapid mounts
            // the menu, immediately dismissing it as an outside focus.
            self.set_workbench_focus(Focus::Terminal, false);
            return Some(MouseCapture {
                side,
                button,
                session,
                in_editor,
                state,
                metrics: self.bottom.metrics,
                sent: false,
                local_right: Some(LocalMenu::Command(pointer, hit)),
            });
        }
        if button == Button::Left && (!report || mods.shift) {
            return None;
        }
        if !report && button == Button::Right {
            let session = tab.id;
            if self.bottom.active != index {
                self.bottom.select(index);
                self.terminal_tabs();
                self.sync_term_find();
                self.render(false);
            }
            self.hover_terminal_link(None);
            self.focus(Focus::Terminal);
            return Some(MouseCapture {
                side,
                button,
                session,
                in_editor,
                state,
                metrics: self.bottom.metrics,
                sent: false,
                local_right: Some(LocalMenu::Grid(pointer, mods.shift)),
            });
        }
        self.hover_terminal_link(None);
        self.bottom.select(index);
        self.sync_term_find();
        self.terminal_tabs();
        self.focus(Focus::Terminal);
        self.render(false);
        let bounds = self.bottom.grid_bounds(side);
        let tab = &mut self.bottom.tabs[index];
        tab.mouse.last = None;
        let mut capture = MouseCapture {
            side,
            button,
            session: tab.id,
            in_editor: tab.in_editor,
            state,
            metrics: self.bottom.metrics,
            sent: false,
            local_right: None,
        };
        if report {
            let event = capture.event(bounds, pointer, Action::Down, mods);
            match tab.term.mouse(state, event) {
                Ok(sent) => capture.sent = sent,
                Err(e) => self.status(e),
            }
        }
        // Even a legacy coordinate outside the encoding range consumes the
        // gesture. Don't start a local drag or forward an unmatched release.
        Some(capture)
    }

    pub(in crate::app) fn term_mouse_move(
        &mut self,
        side: usize,
        pointer: (f64, f64),
        mods: Modifiers,
        capture: Option<MouseCapture>,
    ) {
        let Some(index) = self.visible_terminal_index(side) else {
            return;
        };
        if (self.bottom.active == index && self.bottom.selection.is_some())
            || (capture.is_none() && self.over_terminal_sticky(side, pointer))
        {
            return;
        }
        let tab = &self.bottom.tabs[index];
        let capture = capture.unwrap_or_else(|| MouseCapture {
            side,
            button: Button::None,
            session: tab.id,
            in_editor: tab.in_editor,
            state: tab.term.mouse_state(),
            metrics: self.bottom.metrics,
            sent: true,
            local_right: None,
        });
        if capture.side == side && capture.state.reporting() {
            self.term_pointer_report(capture, pointer, Action::Move, mods);
        }
    }

    pub(in crate::app) fn term_mouse_up(
        &mut self,
        capture: MouseCapture,
        pointer: (f64, f64),
        mods: Modifiers,
    ) {
        if capture.local_right.is_some()
            && (self.visible_terminal_index(capture.side).is_none()
                || capture.in_editor != (capture.side >= EDITOR_SIDE)
                || self.bottom.session_id(capture.side) != Some(capture.session))
        {
            return;
        }
        if let Some(LocalMenu::Hint(point, view, hit)) = capture.local_right {
            let side = capture.side;
            if self.focus == Focus::Terminal
                && self.slider_available()
                && self.bottom.side() == side
                && self.bottom.session_id(side) == Some(capture.session)
                && self.bottom.metrics == capture.metrics
                && self.initial_hint_current(side, point, view)
                && self.terminal_hint_hit(side, point) == Some(hit)
                && self.terminal_hint_hit(side, pointer) == Some(hit)
            {
                if capture.button == Button::Right {
                    self.present_terminal_menu(point, false, false, None, Some(view));
                } else {
                    self.focus(Focus::Terminal);
                    let result = match hit {
                        ui::HintHit::Suggest => self.trigger_term_suggest(),
                        ui::HintHit::Disable => self.disable_terminal_initial_hint(),
                        ui::HintHit::Dismiss => {
                            self.dismiss_terminal_initial_hint();
                            Ok(())
                        }
                    };
                    if let Err(err) = result {
                        self.status(err)
                    }
                }
            }
            return;
        }
        if let Some(LocalMenu::Command(point, hit)) = capture.local_right {
            let side = capture.side;
            if self.focus == Focus::Terminal
                && self.slider_available()
                && self.bottom.side() == side
                && self.bottom.session_id(side) == Some(capture.session)
                && self.bottom.metrics == capture.metrics
                && self.finished_command_at(side, pointer) == Some(hit)
                && self.finished_command_at(side, point) == Some(hit)
            {
                self.open_finished_command(point, hit, capture.button == Button::Right);
            }
            if self.focus == Focus::Terminal
                && self.slider_available()
                && self.bottom.side() == side
                && self.bottom.session_id(side) == Some(capture.session)
            {
                self.focus(Focus::Terminal);
            }
            return;
        }
        if let Some(LocalMenu::Sticky(point, view)) = capture.local_right {
            let side = capture.side;
            if self.focus == Focus::Terminal
                && self.bottom.side() == side
                && self.bottom.session_id(side) == Some(capture.session)
                && self.bottom.metrics == capture.metrics
                && self.over_terminal_sticky(side, pointer)
                && self.over_terminal_sticky(side, point)
                && self.sticky_target(side).is_some_and(|s| s.view == view)
            {
                self.open_sticky_menu(point);
            }
            return;
        }
        if let Some(LocalMenu::Grid(point, shift)) = capture.local_right {
            let bounds = self.bottom.bounds[capture.side];
            if capture.metrics == self.bottom.metrics
                && self.bottom.session_id(capture.side) == Some(capture.session)
                && self.bottom.side() == capture.side
                && (bounds.x..bounds.x + bounds.width).contains(&pointer.0)
                && (bounds.y..bounds.y + bounds.height).contains(&pointer.1)
                && self.active_terminal_visible()
                && self.ui.palette.get_untracked().is_empty()
                && self.focus == Focus::Terminal
                && self.bottom.term().is_some_and(|t| {
                    let state = t.mouse_state();
                    state == capture.state
                        && (self.term_exited() || !state.reporting() || state.offset > 0)
                })
            {
                self.terminal_right_click(capture.side, point, shift);
            }
            return;
        }
        self.term_pointer_report(capture, pointer, Action::Up, mods);
    }

    pub(in crate::app) fn cancel_term_mouse(
        &mut self,
        capture: MouseCapture,
        pointer: (f64, f64),
        mods: Modifiers,
    ) {
        // Release buttons already reported to a TUI, never open a local
        // menu or paste after cancellation or focus loss.
        self.term_pointer_report(capture, pointer, Action::Up, mods);
    }

    fn term_pointer_report(
        &mut self,
        capture: MouseCapture,
        pointer: (f64, f64),
        action: Action,
        mods: Modifiers,
    ) {
        // Releases close a gesture already sent to this session, even after a
        // panel switch. Never deliver new motion to a covered terminal.
        if action == Action::Move && self.visible_terminal_index(capture.side).is_none() {
            return;
        }
        let Some(index) = self.bottom.visible(capture.side) else {
            return;
        };
        let bounds = self.bottom.grid_bounds(capture.side);
        let tab = &mut self.bottom.tabs[index];
        if !capture.sent
            || tab.id != capture.session
            || (action == Action::Move && tab.in_editor != capture.in_editor)
            || tab.exit.is_some()
            || capture.metrics != self.bottom.metrics
        {
            return;
        }
        let event = capture.event(bounds, pointer, action, mods);
        let key = (capture.state, event);
        if action == Action::Move && tab.mouse.last == Some(key) {
            return;
        }
        match tab.term.mouse(capture.state, event) {
            Ok(sent) => tab.mouse.last = (action == Action::Move && sent).then_some(key),
            Err(e) => self.status(e),
        }
    }

    pub(super) fn apply_term_wheel(
        &mut self,
        side: usize,
        pointer: (f64, f64),
        delta: f64,
        mods: Modifiers,
        smooth: bool,
    ) {
        use crate::terminal::WheelMovement;
        let Some(index) = self.visible_terminal_index(side) else {
            return;
        };
        let tab = &mut self.bottom.tabs[index];
        let state = tab.term.mouse_state();
        let target = WheelTarget::new(state, tab.exit.is_none());
        let remainder = if tab.mouse.wheel_target == Some(target) {
            tab.mouse.remainder
        } else {
            0.
        };
        let lines = tab.mouse.lines(target, delta);
        if matches!(target, WheelTarget::Local { .. }) {
            let row_height = self.bottom.metrics.rh;
            let movement = if smooth {
                WheelMovement::Smooth
            } else {
                WheelMovement::Immediate {
                    pixels: delta * row_height,
                    row_height,
                    remainder,
                }
            };
            if let Some(carry) = tab.term.scroll_wheel(state, lines, movement) {
                tab.mouse.remainder = carry;
            }
            // Even a sub-row trackpad event can take over a pending wheel
            // target. Live PTYs keep their own animation clock.
            if tab.exit.is_some() {
                self.schedule_terminal_timeout();
            }
        }
        if lines == 0 {
            return;
        }
        self.reset_term_mark(side);
        if side == self.bottom.side() {
            self.clear_term_selection();
        }
        let term = &self.bottom.tabs[index].term;
        if let WheelTarget::Program(state) = target {
            let (row, col) = self.bottom.metrics.mouse_cell(
                self.bottom.grid_bounds(side),
                pointer,
                state.rows,
                state.cols,
            );
            if let Err(e) = term.wheel(state, col, row, lines, mods) {
                self.status(e);
            }
        }
    }
}

#[cfg(test)]
#[path = "terminal_mouse_tests.rs"]
mod tests;
