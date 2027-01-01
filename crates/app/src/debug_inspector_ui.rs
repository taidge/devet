//! Read-only rendering for the active stop. Only the adapter knows the opaque
//! references behind variable, watch and frame actions.
use super::*;
use crate::dap::{DataBreakpoint, INSPECTION_PAGES, INSTRUCTION_PAGE, MEMORY_PAGE, MemoryPage};
use std::fmt::Write as _;

pub(super) fn variable_button(
    icons: DebugIcons,
    bus: &Bus,
    var: &Variable,
    memory: bool,
) -> sapid::Button {
    let bus = bus.clone();
    let (cmd, action, label) = if memory {
        ("debugMemory", "Inspect memory of", "0x")
    } else {
        ("debugDataBreak", "Add data breakpoint on", "◉")
    };
    let cmd = format!("{cmd}:{}", var.target);
    sapid::button()
        .unstyled()
        .class("dbg-var-tool")
        .name(format!("{action} {}", var.name))
        .fill(debug_symbol(
            icons,
            if memory {
                "debug-inspect-memory"
            } else {
                "debug-breakpoint-data"
            },
            label,
        ))
        .on_press(move || bus.send(Action::Cmd(cmd.clone())))
}

pub(super) fn data_rows(
    icons: DebugIcons,
    bus: &Bus,
    rows: runtime::Rows<DataBreakpoint>,
) -> impl Widget {
    let bus = bus.clone();
    each(rows).key(Clone::clone).seed(move |(p, status)| {
        let remove = bus.clone();
        let cmd = format!("debugDataRemove:{}", p.token);
        let kind = match p.access_type.as_str() {
            "readWrite" => "read/write",
            s => s,
        };
        let mut point = view().class("dbg-point").fill(
            view()
                .class(format!("dbg-point-row dbg-fn-{status}"))
                .fill((
                    debug_picture(icons, PointKind::Data.icon(status), 14., true, move || {
                        text().class("dbg-data-icon").content(if p.disabled {
                            "⊖"
                        } else {
                            "◉"
                        })
                    }),
                    text()
                        .class("dbg-location-name")
                        .selectable(true)
                        .content(p.name.clone()),
                    text()
                        .class("dbg-fn-status")
                        .content(format!("{kind} · {status}")),
                    sapid::button()
                        .unstyled()
                        .class("dbg-remove")
                        .name(format!("Remove data breakpoint on {}", p.name))
                        .fill(symbol(icons, "close", "×"))
                        .on_press(move || remove.send(Action::Cmd(cmd.clone()))),
                )),
        );
        if !p.message.is_empty() && p.message != status && !matches!(status, "Muted" | "Disabled") {
            point = point.fill(
                text()
                    .class("dbg-condition")
                    .selectable(true)
                    .content(p.message),
            );
        }
        point
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Row {
    index: usize,
    current: bool,
    point: Option<(String, &'static str)>,
    address: String,
    bytes: String,
    detail: String,
    symbol: String,
}

fn memory_rows(page: &MemoryPage) -> Vec<Row> {
    let address = &page.address;
    let base = match address
        .strip_prefix("0x")
        .or_else(|| address.strip_prefix("0X"))
    {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => address.parse::<u64>().ok(),
    };
    let length = page
        .bytes
        .len()
        .saturating_add(page.unreadable)
        .min(MEMORY_PAGE);
    (0..length)
        .step_by(16)
        .map(|index| {
            let mut bytes = String::new();
            let mut detail = String::new();
            for n in index..(index + 16).min(length) {
                if n == index + 8 {
                    bytes.push(' ');
                }
                if let Some(b) = page.bytes.get(n) {
                    write!(bytes, "{b:02X} ").unwrap();
                    detail.push(if b.is_ascii_graphic() || *b == b' ' {
                        char::from(*b)
                    } else {
                        '.'
                    });
                } else {
                    bytes.push_str("?? ");
                    detail.push('?');
                }
            }
            let address = base
                .and_then(|a| a.checked_add(index as u64))
                .map(|a| format!("0x{a:08X}"))
                .unwrap_or_else(|| format!("+0x{:04X}", page.offset.saturating_add(index)));
            Row {
                index,
                current: false,
                point: None,
                address,
                bytes,
                detail,
                symbol: String::new(),
            }
        })
        .collect()
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
struct Preview {
    title: String,
    hint: String,
    page: Option<usize>,
    memory: bool,
    rows: Vec<Row>,
}

// The distinctive field or subscript often comes last. Do not copy long
// adapter expressions into a toolbar rendered on every debugger update.
fn compact(text: &str, limit: usize) -> String {
    let mut value: String = text.chars().take(limit).collect();
    if value.len() < text.len() && limit >= 3 {
        let tail = limit / 3;
        value = value.chars().take(limit - tail - 1).collect();
        value.push('…');
        if let Some((start, _)) = text.char_indices().rev().nth(tail - 1) {
            value.push_str(&text[start..]);
        }
    }
    value.replace(char::is_control, " ")
}

fn memory_label(state: &Snapshot, target: u64) -> Option<String> {
    let label = compact(state.inspection_label(target, true)?, 40);
    if state.variables.iter().any(|v| v.target == target) {
        return Some(label);
    }
    let (watch, child) = state.watch_row(state.paused_at()?, state.watch_version, target)?;
    if child.is_some_and(|c| c.evaluate_name().is_none()) {
        Some(format!(
            "Watch · {} › {label}",
            compact(&watch.expression, 24)
        ))
    } else {
        Some(format!("Watch · {label}"))
    }
}

impl Preview {
    fn new(state: &Snapshot, request: Option<&Control>) -> Self {
        let mut preview = Self::default();
        if state.phase != Phase::Paused {
            preview.hint = "Pause the program to inspect memory or instructions.".into();
            return preview;
        }
        match request {
            Some(Control::ReadMemory { target, offset }) => {
                preview.memory = true;
                if !state.supports_memory {
                    preview.hint = "This adapter does not support reading memory.".into();
                    return preview;
                }
                if state.restart_pending
                    || state.motion_pending
                    || state.run_target.is_some()
                    || state.value_pending()
                {
                    preview.hint = "Wait for the current debug action to finish.".into();
                    return preview;
                }
                if !offset.is_multiple_of(MEMORY_PAGE) || offset / MEMORY_PAGE >= INSPECTION_PAGES {
                    preview.hint = "Page outside the inspection range.".into();
                    return preview;
                }
                let Some(label) = memory_label(state, *target) else {
                    preview.hint =
                        "Memory reference expired. Choose a visible variable or watch.".into();
                    return preview;
                };
                preview.page = Some(offset / MEMORY_PAGE);
                preview.title = format!("{label} · +0x{offset:X}");
                if let Some((id, location, error)) = &state.memory_error
                    && id == target
                    && location == offset
                {
                    preview.hint = if error.trim().is_empty() {
                        "Could not read this page of memory.".into()
                    } else {
                        compact(error, 512)
                    };
                    return preview;
                }
                if let Some(memory) = state
                    .memory
                    .as_ref()
                    .filter(|p| p.target == *target && p.offset == *offset)
                {
                    preview.rows = memory_rows(memory);
                    preview.title = format!(
                        "{label} · {} · {} B",
                        compact(&memory.address, 32),
                        memory.bytes.len()
                    );
                    if memory.unreadable > 0 {
                        preview.hint = format!("{} unreadable bytes marked ??", memory.unreadable);
                    } else if preview.rows.is_empty() {
                        preview.hint = "The adapter returned no readable bytes.".into();
                    }
                } else {
                    preview.hint = "Reading memory…".into();
                }
            }
            Some(Control::Disassemble {
                stop_id,
                frame,
                offset,
            }) => {
                let Some(frame) = state.frames.iter().find(|f| {
                    f.id == *frame
                        && Some(f.id) == state.frame
                        && f.has_instructions
                        && *stop_id == state.stop_id
                }) else {
                    preview.hint = "Instruction reference expired. Select a stack frame.".into();
                    return preview;
                };
                if !state.supports_disassembly {
                    preview.hint = "This adapter does not support disassembly.".into();
                    return preview;
                }
                preview.page = Some(offset / INSTRUCTION_PAGE);
                preview.title = format!("{} · +{offset}", frame.name);
                if let Some(page) = state.disassembly.as_ref().filter(|p| p.offset == *offset) {
                    preview.rows = page
                        .instructions
                        .iter()
                        .take(INSTRUCTION_PAGE)
                        .enumerate()
                        .map(|(index, ins)| Row {
                            index,
                            current: *offset == 0 && index == 0,
                            point: None,
                            address: ins.address.clone(),
                            bytes: ins.bytes.clone(),
                            detail: ins.text.clone(),
                            symbol: ins.symbol.clone(),
                        })
                        .collect();
                    if preview.rows.is_empty() {
                        preview.hint = "The adapter returned no instructions.".into();
                    } else if !state.supports_instructions {
                        preview.hint =
                            "This adapter does not support instruction breakpoints.".into();
                    }
                } else {
                    preview.hint = state
                        .info
                        .strip_prefix("disassemble: ")
                        .unwrap_or("Loading instructions…")
                        .to_owned();
                }
            }
            _ => {
                preview.hint = "Select Memory or Instructions to inspect the current frame.".into()
            }
        }
        preview
    }
}

#[derive(Clone, Copy)]
pub(super) struct Inspector {
    title: Cage<String>,
    hint: Cage<String>,
    page: Cage<Option<usize>>,
    memory: Cage<bool>,
    rows: Cage<Vec<Row>>,
}

impl Inspector {
    pub(super) fn new(s: &Scope) -> Self {
        Self {
            title: s.cage(String::new()),
            hint: s.cage(String::new()),
            page: s.cage(None),
            memory: s.cage(false),
            rows: s.cage(vec![]),
        }
    }
}

// Match the adapter's address syntax. Placeholders and symbol names are
// useful to display, but do not identify a breakpoint location.
fn instruction_address(address: &str) -> bool {
    if address.is_empty() || address.len() > 128 {
        return false;
    }
    match address
        .strip_prefix("0x")
        .or_else(|| address.strip_prefix("0X"))
    {
        Some(hex) => !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        None => address.bytes().all(|b| b.is_ascii_digit()),
    }
}

impl DebugUi {
    pub fn update_inspector(self, state: &Snapshot, request: Option<&Control>, serial: u64) {
        let mut p = Preview::new(state, request);
        if state.supports_instructions
            && let Some(Control::Disassemble {
                stop_id,
                frame,
                offset,
            }) = request
        {
            for row in &mut p.rows {
                if !instruction_address(&row.address)
                    || row.detail == "<unavailable>"
                    || row.detail.is_empty()
                {
                    continue;
                }
                let status = state
                    .instruction_breakpoints
                    .iter()
                    .find(|point| point.address == row.address)
                    .map_or("Off", |point| {
                        runtime::status(state, point.disabled, point.verified, &point.message)
                    });
                let cmd = format!(
                    "debugInstructionToggle:{serial}:{stop_id}:{frame}:{offset}:{}",
                    row.address
                );
                row.point = Some((cmd, status));
            }
        }
        let ui = self.inspector;
        set(ui.title, p.title);
        set(ui.hint, p.hint);
        set(ui.page, p.page);
        set(ui.memory, p.memory);
        set(ui.rows, p.rows);
    }

    pub fn inspector(self, bus: &Bus) -> impl Widget {
        let ui = self.inspector;
        let actions = bus.clone();
        let rows = each(ui.rows).key(Clone::clone).seed(move |row| {
            let class = if row.current {
                "dbg-ins-row dbg-ins-current"
            } else {
                "dbg-ins-row"
            };
            let mut gutter = view().class("dbg-ins-gutter");
            if let Some((cmd, status)) = row.point {
                let actions = actions.clone();
                let verb = if status == "Off" { "Add" } else { "Remove" };
                let glyph = match status {
                    "Verified" => "●",
                    "Pending" => "◌",
                    "Unverified" => "◉",
                    "Muted" => "●",
                    "Disabled" => "⊖",
                    _ => "○",
                };
                gutter = gutter.fill(
                    sapid::button()
                        .unstyled()
                        .class(format!("dbg-ins-toggle dbg-ins-{status}"))
                        .name(format!(
                            "{verb} instruction breakpoint at {} · {status}",
                            row.address
                        ))
                        .fill(debug_symbol(
                            self.icons,
                            PointKind::Source.icon(status),
                            glyph,
                        ))
                        .on_press(move || actions.send(Action::Cmd(cmd.clone()))),
                );
            }
            let mut marker = view().class("dbg-ins-marker");
            if row.current {
                marker = marker.fill(debug_symbol(self.icons, "debug-stackframe", "▶"));
            }
            view().class(class).fill((
                gutter,
                marker,
                text()
                    .class("dbg-ins-address")
                    .selectable(true)
                    .content(row.address),
                text()
                    .class("dbg-ins-bytes")
                    .selectable(true)
                    .content(row.bytes),
                text()
                    .class("dbg-ins-detail")
                    .selectable(true)
                    .content(row.detail),
                text()
                    .class("dbg-ins-symbol")
                    .selectable(true)
                    .content(row.symbol),
            ))
        });
        view().class("dbg-inspector").fill((
            view().class("dbg-ins-tools").fill((
                command(bus, "debugMemory", "Inspect Variable or Watch Memory")
                    .class("dbg-ins-action")
                    .fill(symbol(self.icons, "debug-inspect-memory", "Memory…")),
                command(
                    bus,
                    "debugDisassemble",
                    "Show Instructions at Current Frame",
                )
                .class("dbg-ins-action")
                .fill(symbol(
                    self.icons,
                    "disassembly-editor-label-icon",
                    "Instructions",
                )),
                text()
                    .class("dbg-ins-title")
                    .selectable(true)
                    .content(ui.title),
                command(bus, "debugInspectPrev", "Previous Page")
                    .class("dbg-ins-action")
                    .label("‹ Prev")
                    .enabled(ui.page.map(|page| page.is_some_and(|n| n > 0))),
                text().class("dbg-ins-page").content(
                    ui.page
                        .map(|page| page.map_or_else(String::new, |n| format!("{}", n + 1))),
                ),
                command(bus, "debugInspectNext", "Next Page")
                    .class("dbg-ins-action")
                    .label("Next ›")
                    .enabled(
                        ui.page
                            .map(|page| page.is_some_and(|n| n + 1 < INSPECTION_PAGES)),
                    ),
                command(bus, "debugInspectRefresh", "Refresh This Page")
                    .class("dbg-ins-action")
                    .fill(symbol(self.icons, "refresh", "Refresh"))
                    .enabled(ui.page.map(|page| page.is_some())),
            )),
            view()
                .class(ui.memory.map(|memory| {
                    if *memory {
                        "dbg-ins-scroll dbg-ins-hex"
                    } else {
                        "dbg-ins-scroll"
                    }
                    .to_owned()
                }))
                .fill((
                    text()
                        .class(ui.hint.map(|hint| {
                            if hint.is_empty() {
                                "hidden"
                            } else {
                                "dbg-ins-hint"
                            }
                            .to_owned()
                        }))
                        .selectable(true)
                        .content(ui.hint),
                    rows,
                )),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dap::{DisassemblyPage, Frame, Instruction, Watch, WatchChild, WatchNode};

    #[test]
    fn hex_preview_formats_addresses_and_marks_unreadable_bytes_without_padding() {
        let page = MemoryPage {
            target: 22,
            address: "0x1010".into(),
            offset: 64,
            bytes: (0x41..=0x51).collect(),
            unreadable: 3,
            ..Default::default()
        };
        let mut s = Snapshot {
            phase: Phase::Paused,
            supports_memory: true,
            variables: vec![Variable {
                target: 22,
                has_memory: true,
                ..Default::default()
            }],
            memory: Some(page),
            ..Default::default()
        };
        let request = Control::ReadMemory {
            target: 22,
            offset: 64,
        };
        let p = Preview::new(&s, Some(&request));
        assert_eq!(p.page, Some(1));
        assert_eq!(p.rows.len(), 2);
        assert_eq!(p.rows[0].detail, "ABCDEFGHIJKLMNOP");
        assert!(p.rows[0].bytes.contains("48  49"));
        assert_eq!(p.rows[1].address, "0x00001020");
        assert_eq!(p.rows[1].bytes, "51 ?? ?? ?? ");
        assert_eq!(p.rows[1].detail, "Q???");
        assert!(p.hint.contains("3 unreadable"));
        s.memory.as_mut().unwrap().offset = 0;
        assert!(Preview::new(&s, Some(&request)).rows.is_empty());
        s.memory = None;
        s.memory_error = Some((22, 64, "protected page".into()));
        assert_eq!(Preview::new(&s, Some(&request)).hint, "protected page");
        for (target, offset) in [(22, 0), (23, 64)] {
            s.memory_error = Some((target, offset, "stale page".into()));
            s.info = "readMemory: unrelated read".into();
            assert_eq!(Preview::new(&s, Some(&request)).hint, "Reading memory…");
        }
        s.variables.clear();
        assert!(Preview::new(&s, Some(&request)).page.is_none());
    }

    #[test]
    fn watch_memory_uses_value_keys_and_keeps_pages_and_errors_separate() {
        let mut state = Snapshot {
            phase: Phase::Paused,
            frame: Some(9),
            thread: Some(3),
            frames: vec![Frame {
                id: 9,
                ..Default::default()
            }],
            supports_memory: true,
            watch_version: 2,
            watches: vec![Watch {
                expression: "order".into(),
                value: Some("Order".into()),
                node: WatchNode {
                    key: 50,
                    target: 700,
                    has_memory: true,
                    expanded: true,
                    ..Default::default()
                },
                children: vec![WatchChild {
                    name: "price".into(),
                    node: WatchNode {
                        key: 51,
                        has_memory: true,
                        ..Default::default()
                    },
                    ..Default::default()
                }],
                ..Default::default()
            }],
            variables: vec![Variable {
                name: "price".into(),
                target: 7,
                has_memory: true,
                ..Default::default()
            }],
            memory: Some(MemoryPage {
                target: 51,
                name: "previous cached label".into(),
                address: "0x10".into(),
                offset: MEMORY_PAGE,
                bytes: vec![b'A', b'B'],
                ..Default::default()
            }),
            ..Default::default()
        };
        let inspect = |s: &Snapshot, target, offset| {
            Preview::new(s, Some(&Control::ReadMemory { target, offset }))
        };
        let parent = inspect(&state, 50, 0);
        assert_eq!(parent.title, "Watch · order · +0x0");
        assert!(parent.rows.is_empty());
        assert_eq!(parent.page, Some(0));
        let child = inspect(&state, 51, MEMORY_PAGE);
        assert_eq!(child.title, "Watch · order › price · 0x10 · 2 B");
        assert_eq!(child.rows[0].detail, "AB");
        assert_eq!(child.page, Some(1));
        assert_eq!(inspect(&state, 7, MEMORY_PAGE).title, "price · +0x40");
        assert!(inspect(&state, 7, MEMORY_PAGE).rows.is_empty());
        assert!(inspect(&state, 700, MEMORY_PAGE).page.is_none());
        assert!(inspect(&state, 51, 1).page.is_none());
        assert!(
            inspect(&state, 51, INSPECTION_PAGES * MEMORY_PAGE)
                .page
                .is_none()
        );
        let end = (INSPECTION_PAGES - 1) * MEMORY_PAGE;
        assert_eq!(inspect(&state, 51, end).page, Some(INSPECTION_PAGES - 1));

        state.watches[0].children[0].expression =
            Some(format!("order.{}\r\n.price", "字段".repeat(500)).into());
        let long = inspect(&state, 51, MEMORY_PAGE);
        assert!(long.title.starts_with("Watch · order."));
        assert!(long.title.contains('…') && long.title.contains(".price"));
        assert!(!long.title.contains(char::is_control));
        assert!(long.title.chars().count() < 80);
        state.memory_error = Some((51, end, "protected".into()));
        assert_eq!(inspect(&state, 51, end).hint, "protected");
        assert_eq!(inspect(&state, 51, MEMORY_PAGE).rows, child.rows);
        assert_eq!(inspect(&state, 50, end).hint, "Reading memory…");
        state.memory_error = Some((51, MEMORY_PAGE, "page expired".into()));
        let failed = inspect(&state, 51, MEMORY_PAGE);
        assert!(failed.rows.is_empty());
        assert_eq!(failed.hint, "page expired");
        assert_eq!(failed.page, Some(1));
        state.watches[0].children[0].node.key = 52;
        let stale = inspect(&state, 51, MEMORY_PAGE);
        assert!(stale.hint.contains("expired"));
        assert!(stale.rows.is_empty() && stale.page.is_none() && stale.title.is_empty());
        state.watches[0].error = true;
        assert!(inspect(&state, 52, 0).page.is_none());
        state.watches[0].error = false;
        state.watches[0].children.clear();
        assert!(inspect(&state, 52, 0).page.is_none());
    }

    #[test]
    fn current_instruction_marker_is_scoped_to_the_selected_stop() {
        let mut state = Snapshot {
            phase: Phase::Paused,
            supports_disassembly: true,
            frame: Some(8),
            stop_id: 5,
            frames: vec![Frame {
                id: 8,
                name: "main".into(),
                has_instructions: true,
                ..Default::default()
            }],
            disassembly: Some(DisassemblyPage {
                offset: 0,
                instructions: vec![
                    Instruction {
                        address: "0x200".into(),
                        text: "ret".into(),
                        ..Default::default()
                    };
                    2
                ],
            }),
            ..Default::default()
        };
        let mut cmd = Control::Disassemble {
            stop_id: 5,
            frame: 8,
            offset: 0,
        };
        let p = Preview::new(&state, Some(&cmd));
        assert!(p.rows[0].current);
        assert!(!p.rows[1].current);
        assert_eq!(p.rows[0].detail, "ret");
        let app = glory::App::memory();
        let ui = DebugUi::new(app.scope());
        ui.update_inspector(&state, Some(&cmd), 7);
        assert!(ui.inspector.rows.get_untracked()[0].point.is_none());
        state.supports_instructions = true;
        state.disassembly.as_mut().unwrap().instructions[1].address = "<unavailable>".into();
        state
            .instruction_breakpoints
            .push(crate::dap::InstructionBreakpoint {
                address: "0x200".into(),
                message: "Pending".into(),
                ..Default::default()
            });
        for (verified, message, status) in [
            (false, "Pending", "Pending"),
            (false, "Rejected", "Unverified"),
            (true, "", "Verified"),
        ] {
            state.instruction_breakpoints[0].verified = verified;
            state.instruction_breakpoints[0].message = message.into();
            ui.update_inspector(&state, Some(&cmd), 7);
            let rows = ui.inspector.rows.get_untracked();
            assert_eq!(
                rows[0].point,
                Some(("debugInstructionToggle:7:5:8:0:0x200".into(), status))
            );
            assert!(rows[1].point.is_none());
        }
        state.breakpoints_muted = true;
        for (disabled, status) in [(false, "Muted"), (true, "Disabled")] {
            state.instruction_breakpoints[0].disabled = disabled;
            ui.update_inspector(&state, Some(&cmd), 7);
            assert_eq!(
                ui.inspector.rows.get_untracked()[0]
                    .point
                    .as_ref()
                    .unwrap()
                    .1,
                status
            );
        }
        state.instruction_breakpoints.clear();
        ui.update_inspector(&state, Some(&cmd), 7);
        assert_eq!(
            ui.inspector.rows.get_untracked()[0]
                .point
                .as_ref()
                .unwrap()
                .1,
            "Off"
        );
        if let Control::Disassemble { offset, .. } = &mut cmd {
            *offset = INSTRUCTION_PAGE;
        }
        state.disassembly.as_mut().unwrap().offset = INSTRUCTION_PAGE;
        assert!(!Preview::new(&state, Some(&cmd)).rows[0].current);
        state.stop_id += 1;
        assert!(Preview::new(&state, Some(&cmd)).rows.is_empty());
        ui.update_inspector(&state, Some(&cmd), 7);
        assert!(ui.inspector.rows.get_untracked().is_empty());
        state.phase = Phase::Running;
        assert!(Preview::new(&state, Some(&cmd)).hint.contains("Pause"));
    }
}
