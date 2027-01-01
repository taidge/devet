//! Session-scoped debugger inspection. Commands carry only opaque variable or watch keys
//! and page deltas. Addresses shown by the adapter are never accepted as input.
use super::*;
use dap::{INSPECTION_PAGES, INSTRUCTION_PAGE, MEMORY_PAGE, Snapshot};

fn paused(state: &Snapshot) -> Result<(), &'static str> {
    if state.phase == Phase::Paused {
        Ok(())
    } else {
        Err("Pause the program first")
    }
}

#[path = "debug_inspect_picker.rs"]
mod picker;
pub(super) use picker::Picker;

/// An older debugger snapshot can still carry a valid Variables result
/// when local Watch changes have invalidated every watch key.
pub(super) fn keep_variable_inspections(state: &mut Snapshot) {
    let local = |target| {
        state
            .variables
            .iter()
            .any(|v| v.target == target && target != 0)
    };
    state.data_info = state.data_info.take().filter(|info| local(info.target));
    state.memory = state.memory.take().filter(|page| local(page.target));
    state.data_error = state.data_error.take().filter(|(id, _)| local(*id));
    state.memory_error = state.memory_error.take().filter(|(id, _, _)| local(*id));
}

fn available(state: &Snapshot, memory: bool) -> Result<(), &'static str> {
    paused(state)?;
    if state.restart_pending
        || state.motion_pending
        || state.run_target.is_some()
        || state.value_pending()
    {
        return Err("Wait for the current debug action to finish");
    }
    if memory && !state.supports_memory {
        return Err("The debug adapter does not support reading memory");
    }
    if !memory && !state.supports_data {
        return Err("The debug adapter does not support data breakpoints");
    }
    if state.frame.is_none() {
        return Err("Select a stack frame first");
    }
    Ok(())
}

fn check_variable(state: &Snapshot, memory: bool, target: Option<u64>) -> Result<(), &'static str> {
    available(state, memory)?;
    let valid = match target {
        Some(key) => state.inspection_label(key, memory).is_some(),
        None => picker::targets(state, memory).next().is_some(),
    };
    if !valid {
        return Err(if memory {
            "No memory reference for this selection. Choose a visible variable or watch"
        } else {
            "Choose a visible variable or watch in the current frame"
        });
    }
    Ok(())
}

fn access_types(info: &dap::DataInfo) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
    [
        ("write", "Write"),
        ("read", "Read"),
        ("readWrite", "Read or write"),
    ]
    .into_iter()
    .filter(|(kind, _)| info.access_types.iter().any(|v| v == *kind))
}

fn page_offset(offset: usize, size: usize, delta: isize) -> Result<usize, &'static str> {
    (offset / size)
        .checked_add_signed(delta)
        .filter(|page| *page < INSPECTION_PAGES)
        .map(|page| page * size)
        .ok_or("No more inspection pages in this direction")
}

fn page(state: &Snapshot, request: &Control, delta: isize) -> Result<Control, &'static str> {
    paused(state)?;
    match *request {
        Control::ReadMemory { target, offset } => {
            check_variable(state, true, Some(target))?;
            Ok(Control::ReadMemory {
                target,
                offset: page_offset(offset, MEMORY_PAGE, delta)?,
            })
        }
        Control::Disassemble {
            stop_id,
            frame,
            offset,
        } => {
            if !state.supports_disassembly {
                return Err("The debug adapter does not support disassembly");
            }
            let selected = selected(state)
                .filter(|f| state.stop_id == stop_id && frame == f.id)
                .ok_or("Choose a frame in the current call stack")?;
            if !selected.has_instructions {
                return Err("No instruction reference for this stack frame");
            }
            Ok(Control::Disassemble {
                stop_id,
                frame,
                offset: page_offset(offset, INSTRUCTION_PAGE, delta)?,
            })
        }
        _ => Err("Choose a variable or stack frame first"),
    }
}

fn token(value: &str) -> Result<u64, &'static str> {
    value.parse().map_err(|_| "Invalid debugger selection")
}

impl App {
    fn show_page(&mut self, request: Control, delta: isize) -> Result<(), String> {
        let next = page(&self.debug.state, &request, delta)?;
        self.debug_control(next.clone())?;
        if matches!(next, Control::ReadMemory { .. }) {
            self.debug.state.memory = None;
            self.debug.state.memory_error = None;
        } else {
            self.debug.state.disassembly = None;
        }
        self.debug.inspection = Some(next);
        self.debug_sidebar();
        self.open_inspector();
        Ok(())
    }

    pub(super) fn inspect_command(&mut self, cmd: &str) -> Result<bool, String> {
        let (name, arg) = cmd.split_once(':').unwrap_or((cmd, ""));
        if self.debug.stopping
            && matches!(
                name,
                "debugMemory"
                    | "debugDataBreak"
                    | "debugAddData"
                    | "debugInspectPrev"
                    | "debugInspectNext"
                    | "debugInspectRefresh"
            )
        {
            return Err("The debugging session is ending".into());
        }
        let state = &self.debug.state;
        match name {
            "debugMemory" | "debugDataBreak" => {
                let memory = name == "debugMemory";
                let target = (!arg.is_empty()).then(|| token(arg)).transpose()?;
                check_variable(state, memory, target)?;
                match target {
                    None => self.pick_inspection(memory),
                    Some(target) if memory => {
                        self.show_page(Control::ReadMemory { target, offset: 0 }, 0)?
                    }
                    Some(target) => {
                        self.debug_control(Control::DataInfo(target))?;
                        self.debug.state.data_info = None;
                        self.debug.state.data_error = None;
                        self.debug_prompt(
                            "debugDataAccess",
                            String::new(),
                            Prompt::Inspect(target),
                        );
                    }
                }
            }
            "debugDisassemble" => {
                paused(state)?;
                let frame = state.frame.ok_or("Select a stack frame first")?;
                self.show_page(
                    Control::Disassemble {
                        stop_id: state.stop_id,
                        frame,
                        offset: 0,
                    },
                    0,
                )?;
            }
            "debugInspectPrev" | "debugInspectNext" | "debugInspectRefresh" => {
                let request = self
                    .debug
                    .inspection
                    .clone()
                    .ok_or("Choose a variable or stack frame first")?;
                let delta = match name {
                    "debugInspectPrev" => -1,
                    "debugInspectNext" => 1,
                    _ => 0,
                };
                self.show_page(request, delta)?;
            }
            "debugInspectShow" => {
                self.debug_sidebar();
                self.open_inspector();
            }
            "debugInspectClose" => {
                self.debug.inspection = None;
                self.close_inspector();
                self.debug_sidebar();
            }
            "debugAddData" => {
                let (id, kind) = arg
                    .split_once(':')
                    .ok_or("Select a data breakpoint access type")?;
                let token = token(id)?;
                let info = state
                    .data_info
                    .as_ref()
                    .filter(|i| i.token == token)
                    .ok_or("This data breakpoint selection expired")?;
                check_variable(state, false, Some(info.target))?;
                if !access_types(info).any(|(k, _)| k == kind) {
                    return Err("Unsupported data breakpoint access type".into());
                }
                self.debug_control(Control::AddData {
                    token,
                    access_type: kind.into(),
                })?;
                self.debug.state.data_info = None;
                self.ui.debug.show_data();
                self.panel = "debugging";
                self.layout();
            }
            "debugDataRemove" => {
                let id = token(arg)?;
                if !state.data_breakpoints.iter().any(|p| p.token == id) {
                    return Err("Data breakpoint no longer exists".into());
                }
                self.debug_control(Control::RemoveData(id))?;
            }
            "debugDataClear" => {
                if state.data_breakpoints.is_empty() {
                    return Err("No data breakpoints in this session".into());
                }
                self.debug_control(Control::ClearData)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_paging_is_bounded_and_rechecks_the_target_and_frame() {
        let mut state = Snapshot {
            phase: Phase::Paused,
            stop_id: 12,
            frame: Some(6),
            supports_memory: true,
            supports_disassembly: true,
            variables: vec![dap::Variable {
                target: 17,
                has_memory: true,
                ..Default::default()
            }],
            frames: vec![dap::Frame {
                id: 6,
                has_instructions: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mem = Control::ReadMemory {
            target: 17,
            offset: 0,
        };
        let asm = Control::Disassemble {
            frame: 6,
            stop_id: 12,
            offset: 0,
        };
        for (request, step) in [(&mem, MEMORY_PAGE), (&asm, INSTRUCTION_PAGE)] {
            assert!(page(&state, request, -1).is_err());
            assert_eq!(page(&state, request, 0).as_ref(), Ok(request));
            let second = page(&state, request, 1).unwrap();
            let (Control::ReadMemory { offset, .. } | Control::Disassemble { offset, .. }) = second
            else {
                panic!()
            };
            assert_eq!(offset, step);
            assert_eq!(page(&state, &second, -1).as_ref(), Ok(request));
            let last = page(&state, request, INSPECTION_PAGES as isize - 1).unwrap();
            assert!(page(&state, &last, 1).is_err());
        }
        state.variables.clear();
        state.stop_id += 1;
        assert!(page(&state, &mem, 1).is_err());
        assert!(page(&state, &asm, 0).is_err());
    }
}
