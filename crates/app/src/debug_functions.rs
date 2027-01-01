//! Function breakpoints belong to the workspace. Process attachment is
//! transient and always goes through the workbench review UI.
use super::*;

pub(super) fn enabled(points: &[FunctionBreakpoint]) -> Vec<dap::FunctionPoint> {
    points
        .iter()
        .filter(|p| p.enabled)
        .map(|p| dap::FunctionPoint {
            name: p.name.clone(),
            condition: p.condition.clone(),
            hit_condition: p.hit_condition.clone(),
        })
        .collect()
}

fn validate_pid(pid: u32) -> Result<(), String> {
    if pid == 0 || cfg!(unix) && pid > i32::MAX as u32 {
        return Err("Enter a positive process ID".into());
    }
    if pid == std::process::id() {
        return Err("Cannot attach the debugger to this editor".into());
    }
    Ok(())
}

impl App {
    pub(super) fn confirm_attach(&mut self, input: &str) -> Result<(), String> {
        if !input.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Enter a numeric process ID".into());
        }
        let pid = input
            .parse::<u32>()
            .map_err(|_| "Enter a positive process ID")?;
        self.confirm_process(pid, None)
    }

    pub(super) fn confirm_process(
        &mut self,
        pid: u32,
        selection: Option<&devet_processes::Process>,
    ) -> Result<(), String> {
        if self.launch_waiting() {
            return Err("A debug task is active".into());
        }
        validate_pid(pid)?;
        if let Some(process) = selection {
            if process.id.pid != pid {
                return Err("Process selection changed".into());
            }
            devet_processes::verify(process.id)?;
        }
        let (adapter, _) = adapter()?;
        let name = selection.map_or_else(String::new, |p| format!(" · {}", p.name.escape_debug()));
        let message = format!(
            "Attach the debugger to process {pid}{name}?\n\nAdapter  {}\n\nAttaching can pause the process and inspect its memory. A faulty adapter could terminate the target on detach.{}",
            adapter.display(),
            if cfg!(windows) {
                " On Windows Devet first tests detachment on a disposable child process."
            } else {
                ""
            }
        );
        self.review(
            Review::Attach {
                pid,
                adapter,
                expected: selection.map(|p| p.id),
            },
            "Attach to Process",
            message,
        );
        Ok(())
    }

    pub(in crate::app) fn review_attach(
        &mut self,
        pid: u32,
        approved: PathBuf,
        expected: Option<devet_processes::Identity>,
    ) -> Result<(), String> {
        validate_pid(pid)?;
        if let Some(id) = expected {
            if id.pid != pid {
                return Err("Process selection changed".into());
            }
            devet_processes::verify(id)?;
        }
        if self.debug.client.is_some() || self.launch_waiting() || self.git_writing() {
            return Err("End the current debug session and wait for Git to finish".into());
        }
        let (adapter, args) = adapter()?;
        if adapter != approved {
            return Err("Debug adapter changed. Review the attachment again.".into());
        }
        self.panel = "debugging";
        self.layout();
        self.focus(Focus::Code);
        // Do not inherit the last launch's program, arguments or environment.
        self.start_debug_session(
            dap::Launch {
                adapter,
                args,
                root: self.root.clone(),
                adapter_id: env::var("DEVET_DAP_ID").unwrap_or_else(|_| "lldb".into()),
                arguments: json!({"pid":pid}),
                points: self.debug.points.clone(),
            },
            Some(Attachment { pid, expected }),
            None,
        )
    }

    pub(super) fn function_command(&mut self, cmd: &str) -> Result<bool, String> {
        match cmd {
            "debugAttach" => {
                if self.debug.client.is_some() {
                    return Err("End the current debug session before attaching".into());
                }
                self.debug_prompt(cmd, String::new(), Prompt::Attach);
            }
            "debugAddFunction" => {
                self.debug_prompt(
                    cmd,
                    String::new(),
                    Prompt::Function {
                        original: None,
                        field: FunctionField::Name,
                    },
                );
            }
            "debugFunctions" => {
                self.debug_prompt(cmd, String::new(), Prompt::Functions);
            }
            _ => {
                let Some((action, name)) = cmd
                    .split_once(':')
                    .filter(|(action, _)| action.starts_with("debugFunction"))
                else {
                    return Ok(false);
                };
                let i = self
                    .debug
                    .functions
                    .iter()
                    .position(|p| p.name == name)
                    .ok_or("Function breakpoint no longer exists")?;
                let original = self.debug.functions[i].clone();
                match action {
                    "debugFunctionActions" => self.debug_prompt(
                        "debugFunctionActions",
                        String::new(),
                        Prompt::FunctionActions(name.to_owned()),
                    ),
                    "debugFunctionRemove" | "debugFunctionToggle" => {
                        let mut points = self.debug.functions.clone();
                        if action == "debugFunctionRemove" {
                            points.remove(i);
                        } else {
                            points[i].enabled = !points[i].enabled;
                        }
                        self.set_functions(points)?;
                    }
                    _ => {
                        let (field, mode, initial) = match action {
                            "debugFunctionName" => (
                                FunctionField::Name,
                                "debugFunctionName",
                                original.name.clone(),
                            ),
                            "debugFunctionCondition" => (
                                FunctionField::Condition,
                                "debugCondition",
                                original.condition.clone(),
                            ),
                            "debugFunctionHit" => (
                                FunctionField::Hits,
                                "debugHitCount",
                                original.hit_condition.clone(),
                            ),
                            _ => return Ok(false),
                        };
                        self.debug_prompt(
                            mode,
                            initial,
                            Prompt::Function {
                                original: Some(original),
                                field,
                            },
                        );
                    }
                }
            }
        }
        Ok(true)
    }

    pub(super) fn edit_function(
        &mut self,
        original: Option<FunctionBreakpoint>,
        field: FunctionField,
        value: &str,
    ) -> Result<(), String> {
        let mut points = self.debug.functions.clone();
        let index = if let Some(old) = original {
            points
                .iter()
                .position(|p| p == &old)
                .ok_or("Function breakpoint changed. Open it again.")?
        } else {
            points.push(FunctionBreakpoint::default());
            points.len() - 1
        };
        match field {
            FunctionField::Name => {
                if value.is_empty() {
                    return Err("Enter a function name".into());
                }
                if points
                    .iter()
                    .enumerate()
                    .any(|(i, p)| i != index && p.name == value)
                {
                    return Err("A breakpoint for this function already exists".into());
                }
                points[index].name = value.to_owned();
            }
            FunctionField::Condition => points[index].condition = value.to_owned(),
            FunctionField::Hits => points[index].hit_condition = value.to_owned(),
        }
        if !points[index].valid() {
            return Err("Hit count must be a positive integer".into());
        }
        self.set_functions(points)?;
        self.panel = "debugging";
        self.layout();
        self.focus(Focus::Code);
        self.ui.debug.show_functions();
        Ok(())
    }

    pub(super) fn set_functions(&mut self, points: Vec<FunctionBreakpoint>) -> Result<(), String> {
        if self.debug.muted
            && points.iter().any(|p| {
                p.enabled
                    && !self
                        .debug
                        .functions
                        .iter()
                        .any(|old| old.name == p.name && old.enabled)
            })
        {
            return self.activate_with_functions(points);
        }
        let next = enabled(&points);
        let previous = enabled(&self.debug.functions);
        if let Some(client) = &self.debug.client
            && next != previous
        {
            client.send(Control::Functions(next.clone()))?;
        }
        self.debug
            .state
            .verified_functions
            .retain(|name| next.iter().any(|p| p.name == *name && previous.contains(p)));
        self.debug.functions = points;
        self.debug_sidebar();
        self.status(format!(
            "{} function breakpoints · {} enabled",
            self.debug.functions.len(),
            next.len()
        ));
        Ok(())
    }
}
