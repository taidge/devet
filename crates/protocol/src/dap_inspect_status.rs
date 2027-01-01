//! Each lookup owns its failure. In particular, a console event or another
//! successful request must not turn a failed read back into a pending read.
use super::*;
use inspect::Lookup;

const TIMEOUT: Duration = Duration::from_secs(5);
const EXPIRED: &str = "Request timed out. Retry the inspection.";

impl Session {
    pub(super) fn inspection_failure(&mut self, lookup: &Lookup, reason: &str) {
        let detail: String = reason.trim().chars().take(1024).collect();
        let detail = if detail.is_empty() {
            "Request failed".to_owned()
        } else {
            detail
        };
        let command = match *lookup {
            Lookup::Info(target) => {
                self.state.data_error = Some((target, detail.clone()));
                "dataBreakpointInfo"
            }
            Lookup::Memory(target, offset) => {
                self.state.memory_error = Some((target, offset, detail.clone()));
                "readMemory"
            }
            Lookup::Instructions(_) => "disassemble",
        };
        let message = format!("{command}: {detail}");
        self.output(&message);
        self.state.info = message;
    }

    pub(super) fn inspection_expired(&mut self, lookup: &Lookup, since: Instant) -> bool {
        if since.elapsed() < TIMEOUT {
            return false;
        }
        self.inspection_failure(lookup, EXPIRED);
        true
    }

    pub(super) fn inspection_tick(&mut self) -> bool {
        let mut expired = Vec::new();
        self.pending.retain(|_, request| {
            if let Pending::Inspect(lookup, start) = request
                && start.elapsed() >= TIMEOUT
            {
                expired.push(*lookup);
                return false;
            }
            true
        });
        for lookup in &expired {
            self.inspection_failure(lookup, EXPIRED);
        }
        !expired.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::inspect_fixture;
    use super::*;

    fn expire(s: &mut Session) {
        for request in s.pending.values_mut() {
            if let Pending::Inspect(_, start) = request {
                *start = Instant::now() - TIMEOUT;
            }
        }
    }

    #[test]
    fn timeout_and_late_reply_only_affect_the_original_selection() {
        let (mut s, target) = inspect_fixture();
        s.control(Control::DataInfo(target));
        let info = s.take("dataBreakpointInfo");
        s.control(Control::ReadMemory {
            target,
            offset: MEMORY_PAGE,
        });
        let memory = s.take("readMemory");
        expire(&mut s);
        // Even if the reply beats the next timer tick, the deadline applies.
        s.reply(info, json!({"dataId":"late"}));
        assert!(s.state.data_info.is_none());
        assert_eq!(s.state.data_error, Some((target, EXPIRED.to_owned())));
        assert!(s.inspection_tick());
        assert!(!s.inspection_tick());
        assert_eq!(
            s.state.memory_error,
            Some((target, MEMORY_PAGE, EXPIRED.to_owned()))
        );
        s.control(Control::ReadMemory { target, offset: 0 });
        assert!(s.state.memory_error.is_none());
        s.answer("readMemory", json!({"address":"0x100","data":"AQID"}));
        s.reply(memory, json!({"address":"0x140","data":"BAUG"}));
        assert_eq!(s.state.memory.unwrap().bytes, [1, 2, 3]);
        assert_eq!(s.state.data_error, Some((target, EXPIRED.to_owned())));
    }

    #[test]
    fn failed_reply_is_scoped_to_target_and_clears_on_retry_or_frame_change() {
        let (mut s, target) = inspect_fixture();
        s.control(Control::DataInfo(target));
        let request = s.take("dataBreakpointInfo");
        s.receive(json!({"type":"response","request_seq":request["seq"],
            "command":"dataBreakpointInfo","success":false,"message":"no slots"}))
            .unwrap();
        assert_eq!(s.state.data_error, Some((target, "no slots".into())));
        s.control(Control::DataInfo(target));
        assert!(s.state.data_error.is_none());
        s.answer(
            "dataBreakpointInfo",
            json!({"dataId":null,"description":"unavailable"}),
        );
        s.control(Control::ReadMemory { target, offset: 0 });
        s.answer("readMemory", json!({"address":"0x1","data":"%%%"}));
        assert_eq!(s.state.data_error, Some((target, "unavailable".into())));
        assert!(matches!(s.state.memory_error, Some((t,0,_)) if t==target));
        s.control(Control::Frame(8));
        assert!(s.state.memory_error.is_none() && s.state.data_error.is_none());
    }
}
