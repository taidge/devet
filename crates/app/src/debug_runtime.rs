//! Adapter-owned instruction breakpoints and exception filters. No raw
//! address or filter ID from a text input is sent to the debugger.
use super::*;
use dap::{ExceptionFilter, InstructionBreakpoint, Snapshot};

#[cfg(test)]
#[path = "debug_runtime_tests.rs"]
mod tests;

#[derive(Clone, Copy)]
pub(super) enum Field {
    Condition,
    Hits,
    Exception,
}

pub(super) enum Dialog {
    Instructions,
    Instruction(u64),
    Exceptions,
    Exception(u64),
    Edit {
        token: u64,
        field: Field,
        initial: String,
    },
}

fn live(state: &Snapshot) -> Result<(), &'static str> {
    if matches!(
        state.phase,
        Phase::Starting | Phase::Paused | Phase::Running
    ) {
        Ok(())
    } else {
        Err("Start a debug session first")
    }
}

fn instruction(state: &Snapshot, token: u64) -> Result<&InstructionBreakpoint, &'static str> {
    live(state)?;
    state
        .instruction_breakpoints
        .iter()
        .find(|p| p.token == token)
        .ok_or("Instruction breakpoint is no longer available")
}

fn filter(state: &Snapshot, token: u64) -> Result<&ExceptionFilter, &'static str> {
    live(state)?;
    state
        .exception_filters
        .iter()
        .find(|p| p.token == token)
        .ok_or("Exception filter is no longer available")
}

fn setting(state: &Snapshot, token: u64, field: Field) -> Result<(&str, &str), &'static str> {
    match field {
        Field::Exception => {
            let f = filter(state, token)?;
            if !f.supports_condition {
                return Err("This exception filter does not support conditions");
            }
            Ok((&f.label, &f.condition))
        }
        Field::Condition | Field::Hits => {
            let p = instruction(state, token)?;
            if !state.supports_instructions {
                return Err("Instruction breakpoints are unavailable");
            }
            if matches!(field, Field::Hits) {
                if !state.supports_instruction_hits {
                    return Err("The adapter does not support instruction hit conditions");
                }
                Ok((&p.address, &p.hit_condition))
            } else {
                if !state.supports_instruction_conditions {
                    return Err("The adapter does not support conditional instruction breakpoints");
                }
                Ok((&p.address, &p.condition))
            }
        }
    }
}

fn update(
    state: &Snapshot,
    token: u64,
    field: Field,
    initial: &str,
    value: &str,
) -> Result<Option<Control>, &'static str> {
    let (_, old) = setting(state, token, field)?;
    if old != initial {
        return Err("Breakpoint changed. Reopen its settings");
    }
    if value.chars().count() > 1024 || value.chars().any(char::is_control) {
        return Err("Use a single line of up to 1024 characters without control characters");
    }
    if old == value {
        return Ok(None);
    }
    Ok(Some(match field {
        Field::Exception => Control::SetException {
            token,
            enabled: filter(state, token)?.enabled,
            condition: value.into(),
        },
        Field::Condition | Field::Hits => {
            let point = instruction(state, token)?;
            let mut condition = point.condition.clone();
            let mut hit_condition = point.hit_condition.clone();
            if matches!(field, Field::Hits) {
                hit_condition = value.into();
            } else {
                condition = value.into();
            }
            Control::EditInstruction {
                token,
                condition,
                hit_condition,
            }
        }
    }))
}

fn toggle(debug: &Debugger, key: &str) -> Result<Control, &'static str> {
    let state = &debug.state;
    if state.phase != Phase::Paused {
        return Err("Pause the program before toggling an instruction breakpoint");
    }
    if !state.supports_instructions || !state.supports_disassembly {
        return Err("The adapter does not support instruction breakpoints");
    }
    let stale = "Instruction selection expired. Refresh the disassembly";
    let Some(Control::Disassemble {
        stop_id,
        frame,
        offset,
    }) = &debug.inspection
    else {
        return Err(stale);
    };
    if *stop_id != state.stop_id
        || state.frame != Some(*frame)
        || !selected(state).is_some_and(|f| f.has_instructions)
    {
        return Err(stale);
    }
    // Match the exact action produced by this page. An old click cannot
    // target a new stop reusing the same frame ID or instruction address.
    let prefix = format!("{}:{stop_id}:{frame}:{offset}:", debug.serial);
    let address = key.strip_prefix(&prefix).ok_or(stale)?;
    let page = state
        .disassembly
        .as_ref()
        .filter(|p| p.offset == *offset)
        .ok_or(stale)?;
    let ins = page
        .instructions
        .iter()
        .find(|ins| ins.address == address)
        .ok_or(stale)?;
    if ins.address.is_empty()
        || ins.address == "<unavailable>"
        || ins.text.is_empty()
        || ins.text == "<unavailable>"
    {
        return Err("This instruction has no breakpoint location");
    }
    Ok(Control::ToggleInstruction {
        stop_id: *stop_id,
        frame: *frame,
        address: ins.address.clone(),
    })
}

pub(super) fn choices(
    debug: &Debugger,
    serial: u64,
    dialog: &Dialog,
    value: &str,
    row: &mut impl FnMut(String, String, String),
) {
    let state = &debug.state;
    let expired = || {
        (
            "This debug selection expired".to_owned(),
            "Return to Run and Debug".to_owned(),
            "debug".to_owned(),
        )
    };
    if debug.serial != serial || live(state).is_err() {
        let (a, b, c) = expired();
        row(a, b, c);
        return;
    }
    let search = value.to_lowercase();
    let mut offer = |title: String, detail: String, action: String| {
        if matches!(dialog, Dialog::Edit { .. })
            || title.to_lowercase().contains(&search)
            || detail.to_lowercase().contains(&search)
        {
            row(title, detail, action);
        }
    };
    let mut valid = true;
    match dialog {
        Dialog::Instructions => {
            for p in &state.instruction_breakpoints {
                let status: &str = if p.verified {
                    "Verified"
                } else if !p.message.is_empty() {
                    &p.message
                } else {
                    "Unverified"
                };
                let mut detail = status.to_owned();
                if !p.condition.is_empty() {
                    detail.push_str(&format!(" · if {}", p.condition));
                }
                if !p.hit_condition.is_empty() {
                    detail.push_str(&format!(" · hits {}", p.hit_condition));
                }
                offer(
                    p.address.clone(),
                    detail,
                    format!("debugInstructionActions:{}", p.token),
                );
            }
            if state.phase == Phase::Paused && state.supports_disassembly {
                offer(
                    "Show current frame instructions".into(),
                    "Toggle a breakpoint beside an address".into(),
                    "debugDisassemble".into(),
                );
            }
            if !state.instruction_breakpoints.is_empty() {
                offer(
                    "Clear instruction breakpoints".into(),
                    "This session".into(),
                    "debugInstructionsClear".into(),
                );
            }
            if state.instruction_breakpoints.is_empty()
                && (state.phase != Phase::Paused || !state.supports_disassembly)
            {
                offer(
                    "No instruction breakpoints".into(),
                    "Pause in a frame with disassembly".into(),
                    "debug".into(),
                );
            }
        }
        Dialog::Exceptions => {
            for f in &state.exception_filters {
                let status = if f.enabled { "Enabled" } else { "Disabled" };
                let description = if f.condition.is_empty() {
                    &f.description
                } else {
                    &f.condition
                };
                offer(
                    f.label.clone(),
                    format!("{status} · {description}"),
                    format!("debugExceptionActions:{}", f.token),
                );
            }
        }
        Dialog::Instruction(token) => {
            if let Ok(p) = instruction(state, *token) {
                if state.supports_instruction_conditions && state.supports_instructions {
                    offer(
                        "Edit condition…".into(),
                        p.condition.clone(),
                        format!("debugInstructionCondition:{token}"),
                    );
                }
                if state.supports_instruction_hits && state.supports_instructions {
                    offer(
                        "Edit hit condition…".into(),
                        p.hit_condition.clone(),
                        format!("debugInstructionHits:{token}"),
                    );
                }
                if state.supports_instructions
                    && ((!p.condition.is_empty() && !state.supports_instruction_conditions)
                        || (!p.hit_condition.is_empty() && !state.supports_instruction_hits))
                {
                    offer(
                        "Clear unsupported conditions".into(),
                        p.address.clone(),
                        format!("debugInstructionReset:{token}"),
                    );
                }
                offer(
                    "Remove instruction breakpoint".into(),
                    p.address.clone(),
                    format!("debugInstructionRemove:{token}"),
                );
            } else {
                valid = false;
            }
        }
        Dialog::Exception(token) => {
            if let Ok(f) = filter(state, *token) {
                if !f.supports_condition && !f.condition.is_empty() {
                    offer(
                        "Clear unsupported condition and disable filter".into(),
                        f.label.clone(),
                        format!("debugExceptionReset:{token}"),
                    );
                } else {
                    let action = if f.enabled { "Disable" } else { "Enable" };
                    offer(
                        format!("{action} · {}", f.label),
                        f.description.clone(),
                        format!("debugExceptionToggle:{token}"),
                    );
                }
                if f.supports_condition {
                    offer(
                        "Edit exception condition…".into(),
                        f.condition.clone(),
                        format!("debugExceptionCondition:{token}"),
                    );
                }
            } else {
                valid = false;
            }
        }
        Dialog::Edit {
            token,
            field,
            initial,
        } => {
            if let Ok((label, old)) = setting(state, *token, *field)
                && initial == old
            {
                let title = if value.is_empty() {
                    "Clear condition"
                } else if matches!(field, Field::Hits) {
                    "Set hit condition"
                } else {
                    "Set condition"
                };
                offer(title.into(), label.into(), "debugApply".into());
            } else {
                valid = false;
            }
        }
    }
    if !valid {
        let (a, b, c) = expired();
        row(a, b, c);
    }
}

impl App {
    pub(super) fn apply_runtime(
        &mut self,
        serial: u64,
        dialog: Dialog,
        value: &str,
    ) -> Result<(), String> {
        let Dialog::Edit {
            token,
            field,
            initial,
        } = dialog
        else {
            return Err("Select a breakpoint action".into());
        };
        if serial != self.debug.serial {
            return Err("The debug session changed".into());
        }
        if let Some(control) = update(&self.debug.state, token, field, &initial, value)? {
            self.debug_control(control)?;
        }
        self.panel = "debugging";
        self.layout();
        Ok(())
    }

    pub(super) fn runtime_command(&mut self, cmd: &str) -> Result<bool, String> {
        let (name, arg) = cmd.split_once(':').unwrap_or((cmd, ""));
        let id = || arg.parse::<u64>().map_err(|_| "Invalid debug selection");
        let state = &self.debug.state;
        let serial = self.debug.serial;
        let (mode, dialog) = match name {
            "debugInstructions" => {
                live(state)?;
                if !state.supports_instructions && state.instruction_breakpoints.is_empty() {
                    return Err("The adapter does not support instruction breakpoints".into());
                }
                ("debugInstructions", Dialog::Instructions)
            }
            "debugInstructionsClear" => {
                live(state)?;
                if state.instruction_breakpoints.is_empty() {
                    return Err("No instruction breakpoints in this session".into());
                }
                self.debug_control(Control::ClearInstructions)?;
                return Ok(true);
            }
            "debugInstructionToggle" => {
                let control = toggle(&self.debug, arg)?;
                self.debug_control(control)?;
                self.ui.debug.show_instructions();
                return Ok(true);
            }
            "debugInstructionRemove" => {
                let token = id()?;
                instruction(state, token)?;
                self.debug_control(Control::RemoveInstruction(token))?;
                return Ok(true);
            }
            "debugInstructionReset" => {
                let token = id()?;
                let point = instruction(state, token)?;
                let mut condition = point.condition.clone();
                let mut hit_condition = point.hit_condition.clone();
                if !state.supports_instruction_conditions {
                    condition.clear();
                }
                if !state.supports_instruction_hits {
                    hit_condition.clear();
                }
                if !state.supports_instructions
                    || (condition == point.condition && hit_condition == point.hit_condition)
                {
                    return Err("Instruction conditions changed. Reopen the breakpoint".into());
                }
                self.debug_control(Control::EditInstruction {
                    token,
                    condition,
                    hit_condition,
                })?;
                return Ok(true);
            }
            "debugInstructionActions" => {
                let token = id()?;
                instruction(state, token)?;
                ("debugInstructionActions", Dialog::Instruction(token))
            }
            "debugExceptions" => {
                live(state)?;
                if state.exception_filters.is_empty() {
                    return Err("The adapter did not provide any exception filters".into());
                }
                ("debugExceptions", Dialog::Exceptions)
            }
            "debugExceptionActions" => {
                let token = id()?;
                filter(state, token)?;
                ("debugExceptionActions", Dialog::Exception(token))
            }
            "debugExceptionToggle" => {
                let token = id()?;
                let f = filter(state, token)?;
                if !f.supports_condition && !f.condition.is_empty() {
                    return Err("Clear the unsupported condition in Exception Filters first".into());
                }
                self.debug_control(Control::SetException {
                    token,
                    enabled: !f.enabled,
                    condition: f.condition.clone(),
                })?;
                return Ok(true);
            }
            "debugExceptionReset" => {
                let token = id()?;
                let f = filter(state, token)?;
                if f.supports_condition || f.condition.is_empty() {
                    return Err("Exception filter changed. Reopen the filter".into());
                }
                self.debug_control(Control::SetException {
                    token,
                    enabled: false,
                    condition: String::new(),
                })?;
                return Ok(true);
            }
            "debugExceptionInfo" => {
                if state.phase != Phase::Paused || state.exception.is_none() {
                    return Err("No exception details for the current stop".into());
                }
                self.panel = "debugging";
                self.debug_sidebar();
                self.ui.debug.show_exception();
                self.layout();
                self.focus(Focus::Code);
                return Ok(true);
            }
            "debugInstructionCondition" | "debugInstructionHits" | "debugExceptionCondition" => {
                let token = id()?;
                let field = match name {
                    "debugExceptionCondition" => Field::Exception,
                    "debugInstructionHits" => Field::Hits,
                    _ => Field::Condition,
                };
                let (_, initial) = setting(state, token, field)?;
                (
                    if matches!(field, Field::Hits) {
                        "debugHitCount"
                    } else {
                        "debugCondition"
                    },
                    Dialog::Edit {
                        token,
                        field,
                        initial: initial.to_owned(),
                    },
                )
            }
            _ => return Ok(false),
        };
        let input = if let Dialog::Edit { initial, .. } = &dialog {
            initial.clone()
        } else {
            String::new()
        };
        self.debug_prompt(mode, input, Prompt::Runtime { serial, dialog });
        Ok(true)
    }
}
