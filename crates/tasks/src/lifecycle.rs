//! Transitions are scoped to the actual task id and debug session id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Ignore,
    Launch,
    Ask,
    RunPost,
    Finish(Outcome),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Pre(u64),
    Decision,
    Ready,
    Debug(u64),
    QueuedPost,
    Post(u64),
}

/// One launch and its optional tasks. Move to the next phase before
/// returning an effect, so duplicate completion events cannot issue it twice.
/// The caller owns job/session IDs and associates prompts with this launch.
#[derive(Default)]
pub struct Flow {
    phase: Phase,
    has_post: bool,
}

impl Flow {
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// A pre-launch job, when supplied, has already been started by the host.
    pub fn begin(&mut self, pre_job: Option<u64>, has_post: bool) -> Effect {
        if self.phase != Phase::Idle {
            return Effect::Ignore;
        }
        self.has_post = has_post;
        if let Some(job) = pre_job {
            self.phase = Phase::Pre(job);
            Effect::Ignore
        } else {
            self.ready()
        }
    }

    pub fn task_done(&mut self, id: u64, result: Outcome) -> Effect {
        match self.phase {
            Phase::Pre(job) if job == id => match result {
                Outcome::Success => self.ready(),
                Outcome::Failed => {
                    self.phase = Phase::Decision;
                    Effect::Ask
                }
                Outcome::Cancelled => self.finish(result),
            },
            Phase::Post(job) if job == id => self.finish(result),
            _ => Effect::Ignore,
        }
    }

    pub fn decide(&mut self, proceed: bool) -> Effect {
        if self.phase != Phase::Decision {
            Effect::Ignore
        } else if proceed {
            self.ready()
        } else {
            self.finish(Outcome::Cancelled)
        }
    }

    pub fn launched(&mut self, serial: u64) -> bool {
        if self.phase != Phase::Ready {
            return false;
        }
        self.phase = Phase::Debug(serial);
        true
    }

    pub fn ended(&mut self, serial: u64) -> Effect {
        if self.phase != Phase::Debug(serial) {
            Effect::Ignore
        } else if self.has_post {
            self.phase = Phase::QueuedPost;
            Effect::RunPost
        } else {
            self.finish(Outcome::Success)
        }
    }

    pub fn post_started(&mut self, job: u64) -> bool {
        if self.phase != Phase::QueuedPost {
            return false;
        }
        self.phase = Phase::Post(job);
        true
    }

    /// Invalidate outstanding callbacks. Stopping a debugger normally uses
    /// ended(), whereas cancelling the entire chain suppresses cleanup tasks.
    pub fn cancel(&mut self) -> Effect {
        if self.phase == Phase::Idle {
            Effect::Ignore
        } else {
            self.finish(Outcome::Cancelled)
        }
    }

    fn ready(&mut self) -> Effect {
        self.phase = Phase::Ready;
        Effect::Launch
    }

    fn finish(&mut self, result: Outcome) -> Effect {
        *self = Self::default();
        Effect::Finish(result)
    }
}

#[cfg(test)]
mod tests {
    use super::{Effect::*, Flow, Outcome::*, Phase};

    #[test]
    fn prelaunch_and_session_completions_are_consumed_once() {
        let mut flow = Flow::default();
        assert_eq!(flow.begin(Some(4), true), Ignore);
        assert_eq!(flow.begin(None, false), Ignore);
        assert_eq!(flow.task_done(3, Success), Ignore);
        assert!(!flow.launched(1));
        assert_eq!(flow.phase(), Phase::Pre(4));
        assert_eq!(flow.task_done(4, Success), Launch);
        assert_eq!(flow.task_done(4, Failed), Ignore);
        assert_eq!(flow.ended(9), Ignore);
        assert_eq!(flow.phase(), Phase::Ready);
        assert!(flow.launched(9));
        assert!(!flow.launched(10));
        assert_eq!(flow.ended(10), Ignore);
        assert_eq!(flow.task_done(9, Cancelled), Ignore);
        assert_eq!(flow.phase(), Phase::Debug(9));
        assert!(!flow.post_started(5));
        assert_eq!(flow.ended(9), RunPost);
        assert_eq!(flow.ended(9), Ignore);
        assert_eq!(flow.task_done(5, Success), Ignore);
        assert_eq!(flow.phase(), Phase::QueuedPost);
        assert!(flow.post_started(5));
        assert!(!flow.post_started(6));
        assert_eq!(flow.task_done(4, Cancelled), Ignore);
        assert_eq!(flow.phase(), Phase::Post(5));
        assert_eq!(flow.task_done(5, Success), Finish(Success));
        assert_eq!(flow.task_done(5, Success), Ignore);
        assert_eq!(flow.phase(), Phase::Idle);
    }

    #[test]
    fn only_a_failed_prelaunch_prompts_and_only_approval_continues() {
        let mut flow = Flow::default();
        for proceed in [false, true] {
            let job = if proceed { 8 } else { 7 };
            assert_eq!(flow.begin(Some(job), true), Ignore);
            assert_eq!(flow.decide(true), Ignore);
            assert_eq!(flow.task_done(job, Failed), Ask);
            assert_eq!(flow.task_done(job, Success), Ignore);
            assert_eq!(flow.phase(), Phase::Decision);
            assert!(!flow.launched(11));
            let result = flow.decide(proceed);
            assert_eq!(flow.decide(!proceed), Ignore);
            if proceed {
                assert_eq!(result, Launch);
                assert!(flow.launched(11));
                assert_eq!(flow.ended(11), RunPost);
                assert!(flow.post_started(9));
                assert_eq!(flow.task_done(9, Failed), Finish(Failed));
            } else {
                assert_eq!(result, Finish(Cancelled));
                assert!(!flow.launched(11));
                assert_eq!(flow.ended(11), Ignore);
            }
            assert_eq!(flow.phase(), Phase::Idle);
        }
    }

    #[test]
    fn task_cancellation_does_not_prompt_or_leak_into_the_next_launch() {
        let mut flow = Flow::default();
        flow.begin(Some(1), true);
        assert_eq!(flow.task_done(1, Cancelled), Finish(Cancelled));
        assert_eq!(flow.begin(None, true), Launch);
        assert!(flow.launched(1));
        assert_eq!(flow.ended(1), RunPost);
        assert!(flow.post_started(2));
        assert_eq!(flow.task_done(2, Cancelled), Finish(Cancelled));
        assert_eq!(flow.begin(None, false), Launch);
        assert_eq!(flow.task_done(2, Failed), Ignore);
        assert!(flow.launched(2));
        assert_eq!(flow.ended(1), Ignore);
        assert_eq!(flow.ended(2), Finish(Success));
        assert_eq!(flow.ended(2), Ignore);
        assert_eq!(flow.phase(), Phase::Idle);
    }

    #[test]
    fn cancelling_at_each_boundary_invalidates_late_callbacks() {
        for phase in [
            Phase::Pre(1),
            Phase::Decision,
            Phase::Ready,
            Phase::Debug(3),
            Phase::QueuedPost,
            Phase::Post(2),
        ] {
            let mut flow = Flow {
                phase,
                has_post: true,
            };
            assert_eq!(flow.cancel(), Finish(Cancelled));
            assert_eq!(flow.cancel(), Ignore);
            assert_eq!(flow.phase(), Phase::Idle);
            assert!(!flow.has_post);
            flow.begin(Some(5), false);
            assert_eq!(flow.task_done(1, Success), Ignore);
            assert_eq!(flow.task_done(2, Failed), Ignore);
            assert_eq!(flow.decide(true), Ignore);
            assert!(!flow.launched(3));
            assert_eq!(flow.ended(3), Ignore);
            assert!(!flow.post_started(2));
            assert_eq!(flow.task_done(5, Success), Launch);
            assert!(flow.launched(6));
            assert_eq!(flow.ended(6), Finish(Success));
        }
    }
}
