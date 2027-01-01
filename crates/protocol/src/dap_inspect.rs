//! Inspection is tied to references actually supplied for a visible variable,
//! watch result or selected frame. The UI never submits an address or dataId.
use super::*;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use std::sync::atomic::AtomicU64;

pub(super) fn token() -> u64 {
    // Keep old UI callbacks harmless even across a debugger restart.
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn reference(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 4096 && !s.contains('\0'))
}

#[derive(Clone, Copy)]
pub(super) enum Lookup {
    Info(u64),
    Memory(u64, usize),
    Instructions(usize),
}

#[derive(Clone)]
pub(super) struct Binding {
    data_id: String,
    adapter_id: Option<i64>,
    row: DataBreakpoint,
}

#[derive(Default)]
pub(super) struct Inspection {
    pub(super) instructions: HashMap<i64, String>,
    candidate: Option<(u64, String)>, // target, opaque dataId
    requested: Vec<Binding>,
    applied: Vec<Binding>,
}

fn page_offset(offset: usize, size: usize) -> Result<(), String> {
    if !offset.is_multiple_of(size) || offset / size >= INSPECTION_PAGES {
        return Err("Page outside the inspection range".into());
    }
    Ok(())
}

fn memory_page(
    body: &Value,
    target: u64,
    name: String,
    offset: usize,
) -> Result<MemoryPage, String> {
    let address = reference(&body["address"]).ok_or("Missing memory address")?;
    let encoded = match &body["data"] {
        Value::Null => "",
        Value::String(data) if data.len() <= MEMORY_PAGE.div_ceil(3) * 4 => data,
        _ => return Err("Invalid or oversized memory response".into()),
    };
    let bytes = STANDARD
        .decode(encoded)
        .or_else(|_| STANDARD_NO_PAD.decode(encoded))
        .map_err(|_| "Invalid base64 memory data")?;
    if bytes.len() > MEMORY_PAGE {
        return Err("Memory response exceeds one page".into());
    }
    // DAP can describe a hole extending past the requested page. Bound its
    // displayed extent to this page. Never synthesize zeroes for missing bytes.
    let unreadable = match &body["unreadableBytes"] {
        Value::Null if bytes.is_empty() => MEMORY_PAGE,
        Value::Null => 0,
        n => n
            .as_u64()
            .ok_or("Invalid unreadable byte count")?
            .min((MEMORY_PAGE - bytes.len()) as u64) as usize,
    };
    Ok(MemoryPage {
        target,
        name,
        address: address.to_owned(),
        offset,
        bytes,
        unreadable,
    })
}

fn disassembly_page(body: &Value, offset: usize) -> Result<DisassemblyPage, String> {
    let mut instructions = Vec::new();
    for item in items(body, "instructions").iter().take(INSTRUCTION_PAGE) {
        let invalid = item["presentationHint"] == "invalid";
        let address = label(&item["address"]);
        let text = if invalid {
            "<unavailable>".to_owned()
        } else {
            label(&item["instruction"])
        };
        if !invalid && (address.is_empty() || text.is_empty()) {
            return Err("Malformed disassembly response".into());
        }
        instructions.push(Instruction {
            address,
            text,
            bytes: label(&item["instructionBytes"]),
            symbol: label(&item["symbol"]),
        });
    }
    if instructions.is_empty() {
        return Err("No instructions at this location".into());
    }
    Ok(DisassemblyPage {
        offset,
        instructions,
    })
}

impl Session {
    pub(super) fn inspection_capabilities(&mut self, caps: &Value) {
        if let Some(data) = caps["supportsDataBreakpoints"].as_bool() {
            self.state.supports_data = data;
            if !data {
                self.clear_lookup(&Lookup::Info(0));
                self.pending
                    .retain(|_, p| !matches!(p, Pending::SetData(_)));
                self.inspection.requested.clear();
                self.inspection.applied.clear();
                self.state.data_breakpoints.clear();
            }
        }
        if let Some(memory) = caps["supportsReadMemoryRequest"].as_bool() {
            self.state.supports_memory = memory;
            if !memory {
                self.clear_lookup(&Lookup::Memory(0, 0));
            }
        }
        if let Some(code) = caps["supportsDisassembleRequest"].as_bool() {
            self.state.supports_disassembly = code;
            if !code {
                self.clear_lookup(&Lookup::Instructions(0));
            }
        }
    }

    fn clear_lookup(&mut self, lookup: &Lookup) {
        self.pending.retain(|_, p| {
            !matches!(p,Pending::Inspect(old,_)
            if std::mem::discriminant(old)==std::mem::discriminant(lookup))
        });
        match lookup {
            Lookup::Info(_) => {
                self.inspection.candidate = None;
                self.state.data_info = None;
                self.state.data_error = None;
            }
            Lookup::Memory(..) => {
                self.state.memory = None;
                self.state.memory_error = None;
            }
            Lookup::Instructions(_) => self.state.disassembly = None,
        }
    }

    pub(super) fn clear_inspection(&mut self) {
        self.pending
            .retain(|_, p| !matches!(p, Pending::Inspect(..)));
        self.inspection.candidate = None;
        self.state.data_info = None;
        self.state.data_error = None;
        self.state.memory = None;
        self.state.memory_error = None;
        self.state.disassembly = None;
    }

    pub(super) fn prune_inspection(&mut self) {
        self.pending.retain(|_, p| match p {
            Pending::Inspect(Lookup::Info(t), _) => {
                self.state.inspection_label(*t, false).is_some()
            }
            Pending::Inspect(Lookup::Memory(t, _), _) => {
                self.state.inspection_label(*t, true).is_some()
            }
            _ => true,
        });
        if self
            .inspection
            .candidate
            .as_ref()
            .is_some_and(|(t, _)| self.state.inspection_label(*t, false).is_none())
        {
            self.inspection.candidate = None;
            self.state.data_info = None;
        }
        if self
            .state
            .memory
            .as_ref()
            .is_some_and(|m| self.state.inspection_label(m.target, true).is_none())
        {
            self.state.memory = None;
        }
        if self
            .state
            .data_error
            .as_ref()
            .is_some_and(|(t, _)| self.state.inspection_label(*t, false).is_none())
        {
            self.state.data_error = None;
        }
        if self
            .state
            .memory_error
            .as_ref()
            .is_some_and(|(t, _, _)| self.state.inspection_label(*t, true).is_none())
        {
            self.state.memory_error = None;
        }
    }

    pub(super) fn invalidate_memory(&mut self, body: &Value) {
        let changed = reference(&body["memoryReference"]);
        let matches = |target| changed.is_none() || self.memory_reference(target) == changed;
        let affected = self
            .state
            .memory
            .as_ref()
            .filter(|m| matches(m.target))
            .map(|m| (m.target, m.offset))
            .or_else(|| {
                self.pending.values().find_map(|request| match request {
                    Pending::Inspect(Lookup::Memory(target, offset), _) if matches(*target) => {
                        Some((*target, *offset))
                    }
                    _ => None,
                })
            });
        if let Some((target, offset)) = affected {
            self.clear_lookup(&Lookup::Memory(0, 0));
            self.state.memory_error = Some((
                target,
                offset,
                "Memory changed. Refresh to read this page again.".into(),
            ));
        }
    }

    fn variable(&self, target: u64) -> Option<(&Variable, &Handle)> {
        if target == 0 {
            return None;
        }
        let i = self
            .state
            .variables
            .iter()
            .position(|v| v.target == target)?;
        Some((&self.state.variables[i], self.handles.get(i)?))
    }

    fn memory_reference(&self, target: u64) -> Option<&str> {
        self.variable(target)
            .and_then(|(_, handle)| handle.memory.as_deref())
            .or_else(|| self.watch_tree.memory(target))
    }

    // lldb-dap interprets a name without variablesReference as an address.
    // Only use a local for a root expression if its opaque memory reference
    // and expression both match in this frame. Do not infer an address.
    fn lldb_watch_parent(&self, watch: &Watch, child: Option<&WatchChild>) -> Option<(i64, &str)> {
        if let Some(child) = child {
            let binding = self.watch_tree.data_parent(child.node.key)?;
            let ambiguous = watch.children.iter().any(|other| {
                other.node.key != child.node.key
                    && self.watch_tree.data_parent(other.node.key) == Some(binding)
            });
            return (!ambiguous).then_some(binding);
        }
        let memory = self.watch_tree.memory(watch.node.key)?;
        let mut matching = self
            .state
            .variables
            .iter()
            .zip(&self.handles)
            .filter_map(|(v, h)| {
                let name = h.name.as_deref()?;
                let expression = v.tree.expression.as_deref().unwrap_or(name);
                (!v.tree.lazy
                    && v.has_parent
                    && h.parent > 0
                    && expression == watch.expression
                    && h.memory.as_deref() == Some(memory))
                .then_some((h.parent, name))
            });
        let binding = matching.next()?;
        matching.next().is_none().then_some(binding)
    }

    fn data_arguments(&self, target: u64) -> Result<Value, String> {
        let frame = self.state.frame.ok_or("No selected stack frame")?;
        let missing = "Variable has no data breakpoint context";
        if let Some((row, handle)) = self.variable(target) {
            if row.tree.lazy || !row.has_parent || handle.parent <= 0 {
                return Err(missing.into());
            }
            let name = handle.name.as_deref().ok_or(missing)?;
            return Ok(json!({"name":name,"variablesReference":handle.parent,"frameId":frame}));
        }
        let at = self.state.paused_at().ok_or(missing)?;
        let (watch, child) = self
            .state
            .watch_row(at, self.state.watch_version, target)
            .ok_or(missing)?;
        if watch.error || watch.value.is_none() {
            return Err(missing.into());
        }
        if self
            .launch
            .adapter
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| stem.eq_ignore_ascii_case("lldb-dap"))
        {
            let (parent, name) = self.lldb_watch_parent(watch, child)
                .ok_or("LLDB needs an unambiguous variable reference. Expand the matching variable in Variables.")?;
            return Ok(json!({"name":name,"variablesReference":parent,"frameId":frame}));
        }
        // A watch expression belongs to the frame. A child either supplies
        // its own expression or needs the adapter's exact name and parent.
        if let Some(child) = child {
            if !child.node.inspectable(false) {
                return Err(missing.into());
            }
            if let Some(name) = child.evaluate_name() {
                return Ok(json!({"name":name,"frameId":frame}));
            }
            let (parent, name) = self.watch_tree.data_parent(target).ok_or(missing)?;
            return Ok(json!({"name":name,"variablesReference":parent,"frameId":frame}));
        }
        if !watch.node.inspectable(false) || !values::valid_name(&watch.expression) {
            return Err(missing.into());
        }
        Ok(json!({"name":watch.expression,"frameId":frame}))
    }

    fn inspect_error(&mut self, message: String) {
        self.output(&message);
        self.state.info = message;
    }

    pub(super) fn inspect(&mut self, control: Control) {
        let lookup = match &control {
            Control::DataInfo(t) => Some((Lookup::Info(*t), *t, false)),
            Control::ReadMemory { target, offset } => {
                Some((Lookup::Memory(*target, *offset), *target, true))
            }
            _ => None,
        };
        // Reject callbacks from replaced rows before clearing a newer
        // request or publishing an error for a different selection.
        if let Some((_, target, memory)) = lookup
            && self.state.inspection_label(target, memory).is_none()
        {
            return;
        }
        if let Err(error) = self.inspect_request(control) {
            if let Some((query, ..)) = lookup {
                self.inspection_failure(&query, &error);
            } else {
                self.inspect_error(error);
            }
        }
    }

    fn inspect_request(&mut self, control: Control) -> Result<(), String> {
        if matches!(control, Control::RemoveData(_) | Control::ClearData) {
            if let Control::RemoveData(token) = control {
                self.inspection.requested.retain(|b| b.row.token != token);
            } else {
                self.clear_lookup(&Lookup::Info(0));
                self.inspection.requested.clear();
            }
            self.sync_data();
            return Ok(());
        }
        if self.state.phase != Phase::Paused
            || self.state.frame.is_none()
            || self.pending.values().any(|p| matches!(p, Pending::Resume))
        {
            return Err("Select a paused stack frame first".into());
        }
        match control {
            Control::DataInfo(target) => {
                let lookup = Lookup::Info(target);
                self.clear_lookup(&lookup);
                if !self.state.supports_data {
                    return Err("Adapter does not support data breakpoints".into());
                }
                let args = self.data_arguments(target)?;
                self.request(
                    "dataBreakpointInfo",
                    args,
                    Pending::Inspect(lookup, Instant::now()),
                );
            }
            Control::AddData { token, access_type } => self.add_data(token, access_type)?,
            Control::ReadMemory { target, offset } => {
                let lookup = Lookup::Memory(target, offset);
                self.clear_lookup(&lookup);
                if !self.state.supports_memory {
                    return Err("Adapter does not support memory reads".into());
                }
                page_offset(offset, MEMORY_PAGE)?;
                let reference = self
                    .memory_reference(target)
                    .ok_or("Variable has no memory reference")?;
                let args = json!({"memoryReference":reference,"offset":offset,"count":MEMORY_PAGE});
                self.request("readMemory", args, Pending::Inspect(lookup, Instant::now()));
            }
            Control::Disassemble {
                frame,
                stop_id,
                offset,
            } => {
                let lookup = Lookup::Instructions(offset);
                self.clear_lookup(&lookup);
                if !self.state.supports_disassembly {
                    return Err("Adapter does not support disassembly".into());
                }
                if self.state.frame != Some(frame) || self.state.stop_id != stop_id {
                    return Err("The selected frame changed".into());
                }
                page_offset(offset, INSTRUCTION_PAGE)?;
                let reference = self
                    .inspection
                    .instructions
                    .get(&frame)
                    .ok_or("Frame has no instruction pointer")?;
                let args = json!({"memoryReference":reference,"offset":0,"instructionOffset":offset,
                    "instructionCount":INSTRUCTION_PAGE,"resolveSymbols":true});
                self.request(
                    "disassemble",
                    args,
                    Pending::Inspect(lookup, Instant::now()),
                );
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    pub(super) fn inspection_reply(&mut self, lookup: Lookup, body: &Value) {
        if let Err(error) = self.publish_inspection(lookup, body) {
            self.inspection_failure(&lookup, &error);
        }
    }

    fn publish_inspection(&mut self, lookup: Lookup, body: &Value) -> Result<(), String> {
        match lookup {
            Lookup::Info(target) => {
                let Some(name) = self
                    .state
                    .inspection_label(target, false)
                    .map(str::to_owned)
                else {
                    return Ok(());
                };
                let description = label(&body["description"]);
                let Some(data_id) = reference(&body["dataId"]) else {
                    return Err(if description.is_empty() {
                        format!("No data breakpoint for {name}")
                    } else {
                        description
                    });
                };
                let mut access_types = vec![];
                if body["accessTypes"].is_null() {
                    access_types.push("write".to_owned());
                }
                for access in items(body, "accessTypes").iter().filter_map(Value::as_str) {
                    if matches!(access, "write" | "read" | "readWrite")
                        && !access_types.iter().any(|s| s == access)
                    {
                        access_types.push(access.to_owned());
                    }
                }
                if access_types.is_empty() {
                    return Err("No supported data access types".into());
                }
                self.inspection.candidate = Some((target, data_id.to_owned()));
                self.state.data_info = Some(DataInfo {
                    token: token(),
                    target,
                    name,
                    description,
                    access_types,
                });
                self.state.info = "Select a data breakpoint access type".into();
            }
            Lookup::Memory(target, offset) => {
                let Some(name) = self.state.inspection_label(target, true).map(str::to_owned)
                else {
                    return Ok(());
                };
                let page = memory_page(body, target, name, offset)?;
                self.state.info = format!(
                    "{} · {} bytes read · {} unreadable",
                    page.name,
                    page.bytes.len(),
                    page.unreadable
                );
                self.state.memory = Some(page);
            }
            Lookup::Instructions(offset) => {
                let page = disassembly_page(body, offset)?;
                self.state.info = format!("Disassembly · {} instructions", page.instructions.len());
                self.state.disassembly = Some(page);
            }
        }
        Ok(())
    }

    fn add_data(&mut self, token: u64, access_type: String) -> Result<(), String> {
        let stale = "Request data breakpoint information again";
        let info = self
            .state
            .data_info
            .as_ref()
            .filter(|i| i.token == token)
            .ok_or(stale)?;
        if !info.access_types.contains(&access_type) {
            return Err("Unsupported data breakpoint access type".into());
        }
        let (target, data_id) = self.inspection.candidate.as_ref().ok_or(stale)?;
        if *target != info.target || self.state.inspection_label(*target, false).is_none() {
            return Err(stale.into());
        }
        let binding = Binding {
            data_id: data_id.clone(),
            adapter_id: None,
            row: DataBreakpoint {
                disabled: false,
                token,
                name: info.name.clone(),
                access_type,
                message: "Pending".into(),
                verified: false,
            },
        };
        let requested = &mut self.inspection.requested;
        if let Some(old) = requested.iter_mut().find(|b| b.data_id == binding.data_id) {
            *old = binding;
        } else {
            if requested.len() >= 64 {
                return Err("Too many data breakpoints".into());
            }
            requested.push(binding);
        }
        self.clear_lookup(&Lookup::Info(0));
        self.sync_data();
        Ok(())
    }

    pub(super) fn data_policy(&mut self, enable_all: Option<bool>) {
        if let Some(enabled) = enable_all {
            for binding in &mut self.inspection.requested {
                binding.row.disabled = !enabled;
            }
        }
        self.sync_data();
    }

    fn data_pending(&self) -> bool {
        self.pending
            .values()
            .any(|p| matches!(p, Pending::SetData(_)))
    }

    fn enabled_data(&self) -> impl Iterator<Item = &Binding> {
        self.inspection
            .requested
            .iter()
            .filter(|b| !self.state.breakpoints_muted && !b.row.disabled)
    }

    // The adapter acknowledges only the projected rows. Keep disabled entries
    // and their relative order in the UI, matching acknowledgements by token.
    fn publish_data(&mut self) {
        let pending = self.data_pending();
        self.state.data_breakpoints = self
            .inspection
            .requested
            .iter()
            .map(|b| {
                let mut row = b.row.clone();
                row.verified = false;
                row.message = if row.disabled {
                    "Disabled".into()
                } else if self.state.breakpoints_muted {
                    "Muted".into()
                } else if pending {
                    "Pending".into()
                } else if let Some(ack) = self
                    .inspection
                    .applied
                    .iter()
                    .find(|a| a.row.token == row.token)
                {
                    return ack.row.clone();
                } else {
                    "Unverified".into()
                };
                row
            })
            .collect();
    }

    // setDataBreakpoints replaces the complete list. Serialize replacements
    // so that clearing a pending addition cannot resurrect it via a late reply.
    fn sync_data(&mut self) {
        if !self.state.supports_data
            || !self.configuring
            || self.data_pending()
            || self.enabled_data().map(|b| b.row.token).eq(self
                .inspection
                .applied
                .iter()
                .map(|b| b.row.token))
        {
            self.publish_data();
            return;
        }
        let requested: Vec<_> = self.enabled_data().cloned().collect();
        let list: Vec<_> = requested
            .iter()
            .map(|b| json!({"dataId":b.data_id,"accessType":b.row.access_type}))
            .collect();
        self.request(
            "setDataBreakpoints",
            json!({"breakpoints":list}),
            Pending::SetData(requested),
        );
        self.publish_data();
    }

    /// Return false for superseded requests so their errors aren't surfaced
    /// as failures of the current policy.
    pub(super) fn data_reply(&mut self, mut sent: Vec<Binding>, body: Option<&Value>) -> bool {
        let current = self
            .enabled_data()
            .map(|b| b.row.token)
            .eq(sent.iter().map(|b| b.row.token));
        if let Some(body) = body {
            for (i, b) in sent.iter_mut().enumerate() {
                let point = &body["breakpoints"][i];
                b.adapter_id = point["id"].as_i64();
                b.row.verified = point["verified"] == true;
                b.row.message = label(&point["message"]);
                if !b.row.verified && b.row.message.is_empty() {
                    b.row.message = "Unverified".into();
                }
            }
            self.inspection.applied = sent;
            if current {
                let points = &self.inspection.applied;
                self.state.info = match points.len() {
                    1 => "1 data breakpoint".into(),
                    n => format!("{n} data breakpoints"),
                };
                if cfg!(windows)
                    && self.launch.adapter_id.eq_ignore_ascii_case("lldb")
                    && points
                        .iter()
                        .any(|b| b.row.verified && b.row.access_type != "read")
                {
                    self.state.info.push_str(
                        " · Windows LLDB 23 may exit on write. Remove before continuing.",
                    );
                }
            }
        } else if current {
            // A rejected removal can leave a live watchpoint. Restore its
            // control, without dropping muted or individually disabled rows.
            let requested = &mut self.inspection.requested;
            for old in &self.inspection.applied {
                if !requested.iter().any(|b| b.data_id == old.data_id) && requested.len() < 64 {
                    requested.push(old.clone());
                }
            }
            self.publish_data();
            // Do not loop on a rejected replacement. The next edit can retry.
            return true;
        }
        self.sync_data();
        current
    }

    pub(super) fn data_hit(&self, body: &Value) -> Option<String> {
        if self.data_pending() {
            return None;
        }
        let ids = body["hitBreakpointIds"].as_array()?;
        let point = self.inspection.applied.iter().find(|b| {
            b.adapter_id
                .is_some_and(|id| ids.iter().any(|v| v.as_i64() == Some(id)))
                && self
                    .enabled_data()
                    .any(|current| current.row.token == b.row.token)
        })?;
        let access = match point.row.access_type.as_str() {
            "readWrite" => "read or write",
            other => other,
        };
        Some(format!(
            "Paused · Data breakpoint · {} ({access})",
            point.row.name
        ))
    }

    pub(super) fn data_event(&mut self, id: i64, point: &Value, removed: bool) -> bool {
        if self.data_pending() || self.state.breakpoints_muted {
            return false;
        }
        let Some(binding) = self
            .inspection
            .applied
            .iter_mut()
            .find(|b| b.adapter_id == Some(id))
        else {
            return false;
        };
        binding.row.verified = !removed && point["verified"] == true;
        binding.row.message = if removed {
            "Removed by adapter".into()
        } else {
            label(&point["message"])
        };
        self.publish_data();
        true
    }
}
