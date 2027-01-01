//! Hold a user file operation until interested language servers have replied.
use super::refactor::participant_edits::{Capture, prepare};
use super::*;
use crate::app::resource_buffers::BufferGroup;
use crate::lsp::files::Change;
use serde_json::Value;
use std::time::{Duration, Instant};
use workspace::ops::{Kind, Operation};

struct Proposal {
    root: PathBuf,
    ops: Vec<Operation>,
    buffers: Option<BufferGroup>,
    open_created: bool,
    active: Option<u64>,
    focus: Focus,
    generation: u64,
}

fn changes(ops: &[Operation]) -> Vec<Change> {
    ops.iter()
        .filter_map(|op| {
            Some(match op.kind {
                Kind::File | Kind::Folder | Kind::Copy => {
                    Change::Create(op.target.clone()?, op.directory)
                }
                Kind::Move => Change::Rename(op.source.clone()?, op.target.clone()?, op.directory),
                Kind::Trash => Change::Delete(op.source.clone()?, op.directory),
            })
        })
        .collect()
}

impl Proposal {
    fn check(&self, app: &App) -> Result<(), String> {
        if self.root != app.root
            || self.active != app.tabs.active
            || self.generation != app.file_generation()
            || app.quit
        {
            return Err("Workspace changed during file operation".into());
        }
        for op in &self.ops {
            let target = op
                .target
                .as_deref()
                .map(|p| relative(&self.root, p))
                .unwrap_or_default();
            if &Operation::prepare(&self.root, op.kind, op.source.as_deref(), &target)? != op {
                return Err("File operation changed during review".into());
            }
        }
        if let Some(group) = &self.buffers {
            group.validate(app, false)?;
        }
        Ok(())
    }

    fn resume(self, app: &mut App, merged: Option<BufferGroup>) -> Result<(), String> {
        let explorer = self.buffers.is_none();
        if self.focus == Focus::Explorer && app.panel == "explorer" {
            app.focus_tree();
        }
        app.resume_file_operation(
            self.ops,
            merged.or(self.buffers),
            self.open_created,
            explorer,
        )
    }

    fn describe(&self) -> String {
        let mut body = String::new();
        for op in &self.ops {
            let label = |p: &PathBuf| format!("{:?}", p.strip_prefix(&self.root).unwrap_or(p));
            body.push_str(&format!(
                "{:?} · {}\n",
                op.kind,
                op.source
                    .iter()
                    .chain(&op.target)
                    .map(label)
                    .collect::<Vec<_>>()
                    .join(" → ")
            ));
        }
        body
    }
}

struct Request {
    session: u64,
    token: u64,
    capture: Capture,
    result: Option<Value>,
}

pub(super) struct PendingFiles {
    review: u64,
    proposal: Proposal,
    requests: Vec<Request>,
    deadline: Instant,
    _timer: mpsc::Sender<()>,
}

pub(in crate::app) struct FileReviewPlan {
    proposal: Proposal,
    answers: Vec<(Capture, Value)>,
    expected: BufferGroup,
}

impl FileReviewPlan {
    pub(in crate::app) fn commit(self, app: &mut App) -> Result<(), String> {
        self.proposal.check(app)?;
        let (merged, _) = prepare(
            app,
            &self.proposal.ops,
            self.proposal.buffers.as_ref(),
            &self.answers,
        )?;
        if merged != self.expected {
            return Err("Language server edits changed during review".into());
        }
        self.proposal.resume(app, Some(merged))
    }
}

impl Services {
    fn file_packets(&self, ops: &[Operation], will: bool) -> Vec<(u64, &'static str, Value)> {
        if self.file_caps.is_empty() {
            return Vec::new();
        }
        let changes = changes(ops);
        let mut packets = Vec::new();
        for server in self.servers.values().filter(|s| s.state == "Ready") {
            if let Some(caps) = self.file_caps.get(&server.id) {
                packets.extend(
                    caps.packets(&changes, will)
                        .into_iter()
                        .map(|(method, data)| (server.id, method, data)),
                );
            }
        }
        packets.sort_by_key(|p| p.0);
        packets
    }
    fn file_client(&self, id: u64) -> Option<&Client> {
        self.servers
            .values()
            .find(|s| s.id == id)
            .map(|s| &s.client)
    }
}

impl App {
    pub(in crate::app) fn notify_file_operations(&self, ops: &[Operation]) {
        for (id, method, data) in self.services.file_packets(ops, false) {
            if let Some(client) = self.services.file_client(id) {
                client.notify_files(method, data);
            }
        }
    }

    pub(in crate::app) fn request_file_participants(
        &mut self,
        ops: Vec<Operation>,
        buffers: Option<BufferGroup>,
        open_created: bool,
    ) -> Result<(), String> {
        if self.services.file_request.is_some() {
            return Err("Another file operation is waiting".into());
        }
        let packets = self.services.file_packets(&ops, true);
        let proposal = Proposal {
            root: self.root.clone(),
            ops,
            buffers,
            open_created,
            active: self.tabs.active,
            focus: self.focus,
            generation: self.file_generation(),
        };
        if packets.is_empty() {
            return proposal.resume(self, None);
        }
        let timeout = devet_config::settings::load(&self.root)
            .unwrap_or_default()
            .get("files.participants.timeout")
            .and_then(Value::as_f64)
            .unwrap_or(60000.)
            .clamp(0., 86400000.) as u64;
        if timeout == 0 {
            return proposal.resume(self, None);
        }
        proposal.check(self)?;
        let delay = Duration::from_millis(timeout);
        let (timer, rx) = mpsc::channel();
        let bus = self.bus.clone();
        let id = self.review_id + 1;
        thread::Builder::new()
            .name("devet-file-timeout".into())
            .spawn(move || {
                if matches!(rx.recv_timeout(delay), Err(mpsc::RecvTimeoutError::Timeout)) {
                    bus.post(Message::FileParticipantTimeout(id));
                }
            })
            .map_err(|e| e.to_string())?;
        self.review(
            Review::WaitingFiles,
            "Waiting for language servers",
            format!("Waiting for language servers…\n{}", proposal.describe()),
        );
        let mut requests = Vec::new();
        for (session, method, data) in packets {
            let token = self.services.next();
            let capture = Capture::new(self, session);
            self.services
                .file_client(session)
                .expect("selected file service")
                .request(token, method, data);
            requests.push(Request {
                session,
                token,
                capture,
                result: None,
            });
        }
        self.services.file_request = Some(PendingFiles {
            review: id,
            proposal,
            requests,
            deadline: Instant::now() + delay,
            _timer: timer,
        });
        Ok(())
    }

    pub(in crate::app) fn cancel_file_participants(&mut self) {
        if let Some(pending) = self.services.file_request.take() {
            for req in pending.requests {
                if req.result.is_none()
                    && let Some(client) = self.services.file_client(req.session)
                {
                    client.cancel(req.token);
                }
            }
        }
    }
    pub(super) fn reset_file_participants(&mut self) {
        if matches!(
            self.review,
            Some(Review::WaitingFiles | Review::Participant(_))
        ) {
            let _ = self.finish_review(self.review_id, false);
        }
        self.cancel_file_participants();
        self.services.file_caps.clear();
    }
    pub(super) fn file_server_stopped(&mut self, session: u64) {
        self.services.file_caps.remove(&session);
        if self
            .services
            .file_request
            .as_ref()
            .is_some_and(|p| p.requests.iter().any(|r| r.session == session))
        {
            let _ = self.finish_review(self.review_id, false);
            self.cancel_file_participants();
        }
    }

    pub(in crate::app) fn file_participant_timeout(&mut self, id: u64) {
        if self
            .services
            .file_request
            .as_ref()
            .is_some_and(|p| p.review == id)
        {
            self.complete_participants(true);
        }
    }

    pub(super) fn file_participant_reply(
        &mut self,
        session: u64,
        token: u64,
        result: &Result<Value, String>,
    ) -> bool {
        let Some(pending) = self.services.file_request.as_mut() else {
            return false;
        };
        let Some(req) = pending
            .requests
            .iter_mut()
            .find(|r| r.session == session && r.token == token)
        else {
            return false;
        };
        if Instant::now() >= pending.deadline {
            self.complete_participants(true);
            return true;
        }
        if req.result.is_none() {
            req.result = Some(result.as_ref().cloned().unwrap_or(Value::Null));
        }
        if pending.requests.iter().all(|r| r.result.is_some()) {
            self.complete_participants(false);
        }
        true
    }

    fn complete_participants(&mut self, timed_out: bool) {
        let Some(pending) = self.services.file_request.take() else {
            return;
        };
        let mut answers = Vec::new();
        for req in pending.requests {
            match req.result {
                None => {
                    if let Some(client) = self.services.file_client(req.session) {
                        client.cancel(req.token)
                    }
                }
                Some(Value::Null) => {}
                Some(edit) => answers.push((req.capture, edit)),
            }
        }
        if pending.review != self.review_id
            || !matches!(self.review, Some(Review::WaitingFiles))
            || self.ui.palette.get_untracked() != "review"
        {
            return;
        }
        let _ = self.finish_review(pending.review, false);
        let proposal = pending.proposal;
        let result = (|| {
            proposal.check(self)?;
            if !answers.is_empty() {
                let (expected, preview) =
                    prepare(self, &proposal.ops, proposal.buffers.as_ref(), &answers)?;
                if !preview.is_empty() {
                    let body =
                        format!("{}\nSuggested text changes\n{preview}", proposal.describe());
                    self.review(
                        Review::Participant(Box::new(FileReviewPlan {
                            proposal,
                            answers,
                            expected,
                        })),
                        "Apply File and Text Changes",
                        body,
                    );
                    return Ok(());
                }
            }
            proposal.resume(self, None)?;
            if timed_out {
                self.status("File participant timed out · late replies ignored");
            }
            Ok::<(), String>(())
        })();
        if let Err(e) = result {
            self.status(e);
        }
    }
}
