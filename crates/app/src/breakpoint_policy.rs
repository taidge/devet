//! Individual enablement is persistent. Muting temporarily changes which
//! requests reach the adapter without rewriting those individual choices.
use super::*;

pub(super) struct Configuration {
    pub(super) points: dap::Points,
    pub(super) settings: dap::PointSettings,
    functions: Vec<FunctionBreakpoint>,
    pub(super) muted: bool,
}

impl From<&Debugger> for Configuration {
    fn from(debug: &Debugger) -> Self {
        Self {
            points: debug.points.clone(),
            settings: debug.settings.clone(),
            functions: debug.functions.clone(),
            muted: debug.muted,
        }
    }
}

impl App {
    // Publish one complete change before committing it locally. A full or
    // closing worker channel cannot leave half the breakpoint types enabled.
    pub(super) fn commit_breakpoints(
        &mut self,
        mut next: Configuration,
        all: Option<bool>,
    ) -> Result<(), String> {
        let debug = &mut self.debug;
        triggers::reconcile(&mut next.settings);
        if let Some(client) = &debug.client {
            let command = if all.is_some() || next.muted != debug.muted {
                Control::BreakpointPolicy {
                    muted: next.muted,
                    enable_all: all,
                    points: next.points.clone(),
                    settings: next.settings.clone(),
                    functions: functions::enabled(&next.functions),
                }
            } else {
                Control::ConfigurePoints(next.points.clone(), next.settings.clone())
            };
            client.send(command)?;
        }
        if next.muted || all == Some(false) {
            debug.state.verified.clear();
            debug.state.verified_inline.clear();
            debug.state.verified_functions.clear();
        }
        if debug.points != next.points
            || debug.settings != next.settings
            || debug.muted != next.muted
        {
            debug.point_epoch += 1;
        }
        debug.points = next.points;
        debug.settings = next.settings;
        debug.functions = next.functions;
        debug.muted = next.muted;
        debug.state.breakpoints_muted = next.muted;
        self.debug_sidebar();
        self.render(false);
        Ok(())
    }

    pub(super) fn apply_breakpoint_policy(
        &mut self,
        muted: bool,
        all: Option<bool>,
    ) -> Result<(), String> {
        let mut next = Configuration::from(&self.debug);
        next.muted = muted;
        if let Some(enable) = all {
            for (path, lines) in &next.points {
                for &line in lines {
                    next.settings
                        .lines
                        .entry(path.clone())
                        .or_default()
                        .entry(line)
                        .or_default()
                        .disabled = !enable;
                }
            }
            for point in next
                .settings
                .inline
                .values_mut()
                .flat_map(|rows| rows.values_mut())
            {
                point.disabled = !enable;
            }
            next.settings.lines.retain(|_, rows| {
                rows.retain(|_, o| o != &PointOptions::default());
                !rows.is_empty()
            });
            for f in &mut next.functions {
                f.enabled = enable;
            }
        }
        self.commit_breakpoints(next, all)?;
        self.status(match all {
            Some(true) => "All breakpoints enabled · exception filters unchanged",
            Some(false) => "All breakpoints disabled · exception filters unchanged",
            None if muted => "Breakpoints deactivated · individual settings preserved",
            None => "Breakpoints activated",
        });
        Ok(())
    }

    pub(super) fn activate_with_functions(
        &mut self,
        functions: Vec<FunctionBreakpoint>,
    ) -> Result<(), String> {
        let mut next = Configuration::from(&self.debug);
        next.muted = false;
        next.functions = functions;
        self.commit_breakpoints(next, None)
    }

    pub(super) fn install_point(
        &mut self,
        path: PathBuf,
        line: usize,
        options: PointOptions,
    ) -> Result<(), String> {
        let mut next = Configuration::from(&self.debug);
        let lines = next.points.entry(path.clone()).or_default();
        let new = match lines.binary_search(&line) {
            Ok(_) => false,
            Err(i) => {
                lines.insert(i, line);
                true
            }
        };
        if !options.disabled && (new || self.debug.options(&path, line).disabled) {
            next.muted = false;
        }
        store_options(&mut next.settings, &path, line, options);
        self.commit_breakpoints(next, None)
    }

    pub(in crate::app) fn toggle_point(
        &mut self,
        path: PathBuf,
        line: usize,
    ) -> Result<(), String> {
        if line == 0 {
            return Err("Breakpoints need a source line".into());
        }
        let path = self
            .debug
            .points
            .keys()
            .find(|p| same_path(p, &path))
            .cloned()
            .unwrap_or(path);
        let Some(index) = self
            .debug
            .points
            .get(&path)
            .and_then(|v| v.binary_search(&line).ok())
        else {
            return self.install_point(path, line, PointOptions::default());
        };
        let mut next = Configuration::from(&self.debug);
        let lines = next.points.get_mut(&path).unwrap();
        lines.remove(index);
        if lines.is_empty() {
            next.points.remove(&path);
        }
        store_options(&mut next.settings, &path, line, PointOptions::default());
        self.commit_breakpoints(next, None)
    }

    pub(in crate::app) fn source_point(
        &mut self,
        serial: u64,
        path: PathBuf,
        line: usize,
        mut options: PointOptions,
        enable: Option<bool>,
    ) -> Result<(), String> {
        if serial != self.debug.serial
            || self.debug.options(&path, line) != options
            || !self
                .debug
                .points
                .get(&path)
                .is_some_and(|rows| rows.binary_search(&line).is_ok())
        {
            return Err("Breakpoint changed. Select it again.".into());
        }
        if let Some(enabled) = enable {
            if options.disabled != enabled {
                return Err("Breakpoint already changed".into());
            }
            options.disabled = !enabled;
            self.install_point(path, line, options)
        } else {
            self.toggle_point(path, line)
        }
    }
}
