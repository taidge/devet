//! Deferred server-initiated workspace edits. The dispatcher owns the request
//! ID and the wire. The editor can claim a ticket, but never writes to stdio.
use super::{Event, Input, Receiver, Sender, Session, Value, json, mpsc};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, Ordering},
};

/// Invalidate outstanding offers as soon as the client goes away, even if
/// Stop or a transport error is queued behind other dispatcher work.
#[derive(Clone, Debug)]
pub(super) struct Channel {
    tx: Sender<Input>,
    closed: Arc<AtomicBool>,
}

impl Channel {
    pub(super) fn new() -> (Self, Receiver<Input>) {
        let (tx, rx) = mpsc::channel();
        (
            Self {
                tx,
                closed: Arc::default(),
            },
            rx,
        )
    }

    pub(super) fn send(&self, input: Input) -> Result<(), ()> {
        if matches!(input, Input::Stop | Input::Failed(_)) {
            self.closed.store(true, Ordering::Release);
        }
        self.tx.send(input).map_err(|_| ())
    }
}

const PENDING: u8 = 0;
const CLAIMED: u8 = 1;
const DONE: u8 = 2;

pub(super) struct Request {
    id: Value,
    state: Arc<AtomicU8>,
}

impl Drop for Request {
    fn drop(&mut self) {
        // Also cover early dispatcher exits such as a saturated wire queue.
        self.state.store(DONE, Ordering::Release);
    }
}

/// The single-use response handle carried by [Event::ApplyEdit].
#[derive(Debug)]
pub struct ApplyReply {
    channel: Channel,
    state: Arc<AtomicU8>,
}

impl ApplyReply {
    pub fn is_pending(&self) -> bool {
        self.state.load(Ordering::Acquire) == PENDING
            && !self.channel.closed.load(Ordering::Acquire)
    }

    /// Claim immediately before mutating any document or file. Cancellation
    /// races this exact transition, so only one side can win.
    pub fn try_claim(&self) -> bool {
        self.state
            .compare_exchange(PENDING, CLAIMED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
            && !self.channel.closed.load(Ordering::Acquire)
    }

    /// Finish after enqueueing any corresponding document notifications.
    pub fn finish(self, result: Result<(), String>) {
        self.answer(result);
    }

    fn answer(&self, result: Result<(), String>) {
        let previous = self.state.swap(DONE, Ordering::AcqRel);
        if previous != DONE && !self.channel.closed.load(Ordering::Acquire) {
            // Keep the slot occupied until this message reaches the dispatcher.
            // Earlier didChange/didOpen packets must precede the response.
            let result = if previous != CLAIMED && result.is_ok() {
                Err("Workspace edit was not claimed".into())
            } else {
                result
            };
            let _ = self.channel.send(Input::ApplyResult(result));
        }
    }
}

impl Drop for ApplyReply {
    fn drop(&mut self) {
        if self.state.load(Ordering::Acquire) != DONE {
            self.answer(Err("Workspace edit was not accepted".into()));
        }
    }
}

impl Session<'_> {
    pub(super) fn apply_edit(&mut self, id: Value, mut params: Value) -> Result<(), String> {
        if !(id.is_string() || id.is_i64() || id.is_u64()) {
            return self.send(json!({
                "jsonrpc": "2.0", "id": null,
                "error": {"code": -32600, "message": "Invalid workspace edit request ID"}
            }));
        }
        let reject = if self.sync.is_none() || self.replies.closed.load(Ordering::Acquire) {
            Some("Workspace is not available")
        } else if self.applying.is_some() {
            Some("Another workspace edit is already in progress")
        } else if !params["edit"].is_object()
            || !(params["label"].is_null() || params["label"].is_string())
        {
            Some("Invalid workspace edit parameters")
        } else {
            None
        };
        if let Some(reason) = reject {
            return self.send_apply_result(&id, Err(reason.into()));
        }
        let state = Arc::new(AtomicU8::new(PENDING));
        self.applying = Some(Request {
            id,
            state: state.clone(),
        });
        let label = match params.get_mut("label").map(Value::take) {
            Some(Value::String(label)) => Some(label),
            _ => None,
        };
        (self.notify)(Event::ApplyEdit {
            label,
            edit: params["edit"].take(),
            reply: ApplyReply {
                channel: self.replies.clone(),
                state,
            },
        });
        Ok(())
    }

    pub(super) fn cancel_apply(&mut self, id: &Value) -> Result<(), String> {
        if let Some(request) = &self.applying
            && request.id == *id
            && request
                .state
                .compare_exchange(PENDING, DONE, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            (self.notify)(Event::ApplyCancelled);
            self.apply_result(Err("Workspace edit cancelled by server".into()))?;
        }
        Ok(())
    }

    pub(super) fn apply_result(&mut self, result: Result<(), String>) -> Result<(), String> {
        if let Some(request) = self.applying.take() {
            self.send_apply_result(&request.id, result)?;
        }
        Ok(())
    }

    fn send_apply_result(&self, id: &Value, result: Result<(), String>) -> Result<(), String> {
        let body = match result {
            Ok(()) => json!({"applied": true}),
            Err(reason) => json!({"applied": false, "failureReason": reason}),
        };
        self.send(json!({"jsonrpc": "2.0", "id": id, "result": body}))
    }
}

#[cfg(test)]
#[path = "lsp_apply_tests.rs"]
mod tests;
