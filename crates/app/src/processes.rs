//! A short-lived sampler per open dialog. The epoch protects against queued
//! events from a previous dialog. Row actions also carry the creation stamp.
use super::*;
use devet_processes::{Identity, Model, Process, Row, Sampler, Sort, View};
use std::time::Duration;
use wingy::keyboard::{Key, ModifiersState, NamedKey as K};

const PAGE: usize = 80;

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
#[cfg(test)]
pub(super) use tests::pick_child;

#[derive(Default)]
pub(in crate::app) struct Explorer {
    epoch: u64,
    refresh: Option<mpsc::SyncSender<()>>,
    model: Model,
    own: bool,
    sort: Sort,
    limit: usize,
    rows: Vec<Row>,
    busy: bool,
    error: Option<String>,
    notice: String,
    previous: Option<Focus>,
}

impl Explorer {
    fn selected(&self) -> Option<Identity> {
        self.rows
            .iter()
            .take(self.limit)
            .find(|row| row.selected)
            .map(|row| row.id)
    }

    fn index(&self) -> Option<usize> {
        self.rows.iter().position(|row| row.selected)
    }

    fn visible(&self, id: Identity) -> bool {
        self.rows.iter().take(self.limit).any(|r| r.id == id)
    }
}

impl App {
    pub(in crate::app) fn process_open(&self) -> bool {
        self.processes.refresh.is_some()
    }

    pub(in crate::app) fn open_processes(&mut self, own: bool) -> Result<(), String> {
        if self.process_open() {
            return Ok(());
        }
        if !own && (self.debug.client.is_some() || self.launch_waiting()) {
            return Err("End the current debug session before attaching".into());
        }
        let epoch = self.processes.epoch.wrapping_add(1);
        let (tx, rx) = mpsc::sync_channel(1);
        let bus = self.bus.clone();
        thread::Builder::new()
            .name("devet-processes".into())
            .spawn(move || {
                let mut sampler = Sampler::default();
                loop {
                    let result = sampler.sample();
                    bus.post(Message::Processes(epoch, result));
                    if matches!(
                        rx.recv_timeout(Duration::from_secs(1)),
                        Err(mpsc::RecvTimeoutError::Disconnected)
                    ) {
                        break;
                    }
                }
            })
            .map_err(|e| format!("Could not open Process Explorer: {e}"))?;
        self.hide_suggestions();
        self.processes = Explorer {
            epoch,
            refresh: Some(tx),
            own,
            busy: true,
            limit: PAGE,
            previous: Some(self.focus),
            ..Default::default()
        };
        set(self.ui.processes.query, String::new());
        self.show_processes(true);
        self.focus(Focus::Processes);
        Ok(())
    }

    pub(in crate::app) fn close_processes(&mut self) {
        if !self.process_open() {
            return;
        }
        let previous = self.processes.previous.unwrap_or(Focus::Code);
        // Dropping the only sender wakes the sampler immediately.
        self.processes = Explorer {
            epoch: self.processes.epoch,
            ..Default::default()
        };
        self.ui.processes.update(None);
        set(self.ui.processes.query, String::new());
        self.focus(previous);
    }

    pub(in crate::app) fn process_result(
        &mut self,
        epoch: u64,
        result: Result<Vec<Process>, String>,
    ) {
        if !self.process_open() || self.processes.epoch != epoch {
            return;
        }
        let p = &mut self.processes;
        p.busy = false;
        match result {
            Ok(samples) => {
                p.error = None;
                let previous = p.model.selected();
                p.model.replace(samples);
                if previous.is_some() && p.model.selected().is_none() {
                    p.notice = "Selection expired · select a process again".into();
                }
            }
            Err(e) => p.error = Some(e),
        }
        self.show_processes(false);
    }

    pub(in crate::app) fn filter_processes(&mut self) {
        self.processes.limit = PAGE;
        self.processes.notice.clear();
        self.show_processes(true);
    }

    fn show_processes(&mut self, reveal: bool) {
        let p = &mut self.processes;
        let ui = self.ui.processes;
        let query = ui.query.get_untracked();
        p.rows = p.model.rows(&query, p.own.then(std::process::id), p.sort);
        let index = p.index();
        if let Some(i) = index {
            p.limit = p.limit.max(i + 1);
        }
        let selected = p.selected();
        let blocked = if self.debug.client.is_some() || self.launch_waiting() {
            Some("End the debug session before attaching")
        } else if self.git_writing() {
            Some("Wait for Git to finish")
        } else if selected.is_some_and(|id| id.pid == std::process::id()) {
            Some("Cannot attach Devet to itself")
        } else if selected.is_some_and(|id| id.started == 0) {
            Some("Cannot verify process identity")
        } else {
            None
        };
        let p = &self.processes;
        let status = if let Some(e) = &p.error {
            format!("Refresh failed · {e}")
        } else if !p.notice.is_empty() {
            p.notice.clone()
        } else if let Some(reason) = blocked {
            reason.into()
        } else if p.busy {
            "Refreshing…".into()
        } else if p.rows.is_empty() {
            "No matching processes".into()
        } else {
            "↑ ↓ Select   ·   Enter Review   ·   F5 Refresh   ·   Esc Close".into()
        };
        ui.update(Some(View {
            epoch: p.epoch,
            rows: p.rows.iter().take(p.limit).cloned().collect(),
            total: p.rows.len(),
            status,
            busy: p.busy,
            own: p.own,
            sort: p.sort,
            can_attach: selected.is_some() && blocked.is_none() && p.error.is_none() && !p.busy,
        }));
        if reveal && let Some(node) = ui.list.get_untracked() {
            let _ = self.scope.action(glory::render::Action::ScrollTo {
                node,
                x: 0.,
                y: index.unwrap_or(0).saturating_sub(1) as f64 * 26.,
            });
        }
    }

    pub(in crate::app) fn process_action(&mut self, epoch: u64, id: Option<Identity>, cmd: &str) {
        if !self.process_open() || epoch != self.processes.epoch {
            return;
        }
        let p = &mut self.processes;
        let mut reveal = false;
        p.notice.clear();
        match cmd {
            "close" => return self.close_processes(),
            "refresh" => {
                if let Some(tx) = &p.refresh {
                    match tx.try_send(()) {
                        Err(mpsc::TrySendError::Disconnected(_)) => {
                            p.error = Some("Sampler stopped · reopen Process Explorer".into())
                        }
                        _ => p.busy = true,
                    }
                }
            }
            "scope" => {
                p.own = !p.own;
                p.limit = PAGE;
                reveal = true;
            }
            "sort" => {
                p.sort = match p.sort {
                    Sort::Name => Sort::Pid,
                    Sort::Pid => Sort::Cpu,
                    Sort::Cpu => Sort::Memory,
                    Sort::Memory => Sort::Name,
                };
                reveal = true;
            }
            "more" => p.limit = p.limit.saturating_add(PAGE),
            "toggle" | "select" => {
                let Some(id) = id.filter(|id| p.visible(*id)) else {
                    return;
                };
                if cmd == "toggle" {
                    if self.ui.processes.query.get_untracked().trim().is_empty() {
                        p.model.toggle(id);
                    } else {
                        p.notice = "Clear the filter to collapse branches".into();
                    }
                } else {
                    p.model.select(id);
                }
            }
            "attach" => {
                let Some(id) = id.filter(|id| Some(*id) == p.selected()) else {
                    return;
                };
                if p.busy || p.error.is_some() || self.debug.client.is_some() || self.git_writing()
                {
                    return;
                }
                let Some(process) = self.processes.model.get(id).cloned() else {
                    return;
                };
                match self.confirm_process(id.pid, Some(&process)) {
                    Ok(()) => return,
                    Err(e) => self.processes.notice = e,
                }
            }
            _ => return,
        }
        self.show_processes(reveal);
        self.focus(Focus::Processes);
    }

    pub(in crate::app) fn process_key(
        &mut self,
        key: &Key,
        mods: ModifiersState,
        repeat: bool,
    ) -> bool {
        let Key::Named(key) = key else {
            return false;
        };
        let p = &mut self.processes;
        let ctrl = mods.control_key() || mods.meta_key();
        let n = p.rows.len();
        let current = p.index();
        let next = match key {
            K::ArrowDown => current.map_or(0, |i| i + 1),
            K::ArrowUp => current.unwrap_or(n).saturating_sub(1),
            K::PageDown => current.map_or(0, |i| i + 10),
            K::PageUp => current.unwrap_or(n).saturating_sub(10),
            K::Home if ctrl => 0,
            K::End if ctrl => n.saturating_sub(1),
            K::ArrowLeft | K::ArrowRight if mods.alt_key() => {
                let Some(i) = current else {
                    return true;
                };
                let row = &p.rows[i];
                let right = *key == K::ArrowRight;
                if row.branch && right == row.collapsed {
                    let (epoch, id) = (p.epoch, row.id);
                    self.process_action(epoch, Some(id), "toggle");
                    return true;
                }
                if right && row.branch {
                    i + 1
                } else if !right && row.depth > 0 {
                    (0..i)
                        .rev()
                        .find(|j| p.rows[*j].depth < row.depth)
                        .unwrap_or(i)
                } else {
                    i
                }
            }
            K::Escape | K::F5 | K::Enter => {
                if !repeat {
                    let (epoch, id) = (p.epoch, p.selected());
                    let cmd = match key {
                        K::Escape => "close",
                        K::F5 => "refresh",
                        _ => "attach",
                    };
                    self.process_action(epoch, id, cmd);
                }
                return true;
            }
            _ => return false,
        };
        if let Some(row) = p.rows.get(next.min(n.saturating_sub(1))) {
            p.model.select(row.id);
            p.notice.clear();
            self.show_processes(true);
        }
        true
    }
}
