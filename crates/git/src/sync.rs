//! Synchronization is a sequence of separately reviewed operations.
use super::{remote, sync_transport::Upstream};
use crate::{Status, integration};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    PullRebase,
    Sync,
    SyncRebase,
}
enum Step {
    Fetch,
    Integrate(Box<integration::Plan>, Delta),
    Push(Delta, String),
}

const STALE: &str = "Repository, branch or upstream changed. Start synchronization again.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Delta {
    ahead: usize,
    behind: usize,
}

pub struct Plan {
    mode: Mode,
    step: Step,
    root: PathBuf,
    branch: String,
    head: String,
    upstream: Upstream,
}

pub struct Progress {
    pub status: Status,
    pub next: Option<Plan>,
    pub warning: Option<String>,
    pub message: String,
}

impl Plan {
    pub fn title(&self) -> &'static str {
        match &self.step {
            Step::Fetch => "Fetch Upstream",
            Step::Integrate(p, _) => p.request.title(),
            Step::Push(..) => "Push Synced Branch",
        }
    }
    pub fn writing(&self) -> bool {
        matches!(self.step, Step::Integrate(..))
    }
    pub fn current(&self, now: &Status) -> bool {
        self.root == now.root && self.branch == now.branch && self.head == now.head
    }
    pub fn describe(&self) -> String {
        let action = match self.mode {
            Mode::Sync => "Sync · Merge",
            Mode::SyncRebase => "Sync · Rebase",
            Mode::PullRebase => "Pull with Rebase",
        };
        let mut lines = vec![action.to_owned()];
        if !self.writing() {
            lines.push(self.root.display().to_string());
            lines.push(format!("Local: {} · {}", self.branch, self.head));
        }
        lines.push(self.upstream.describe());
        if let Step::Integrate(_, d) | Step::Push(d, _) = &self.step {
            lines.push(format!("Ahead {} · Behind {}", d.ahead, d.behind));
        }
        match &self.step {
            Step::Fetch => {
                lines.push("Fetch only the upstream branch and update its tracking ref. Local integration requires a separate review.".into());
                lines.push(
                    if self.mode == Mode::PullRebase {
                        "No push will run."
                    } else {
                        "Any push requires a separate confirmation."
                    }
                    .into(),
                );
            }
            Step::Integrate(plan, _) => {
                lines.push(plan.describe());
                if self.mode != Mode::PullRebase {
                    lines.push("Review outgoing commits separately after integration. A conflict stops synchronization.".into());
                }
            }
            Step::Push(_, summary) => {
                lines.push(format!("Publish the reviewed local tip to the upstream branch.\nOutgoing commits · latest first (up to 20)\n{summary}"));
            }
        }
        lines.join("\n")
    }
}

fn check(now: &Status) -> Result<(), String> {
    if !integration::oid(&now.head)
        || now.branch.starts_with("Detached · ")
        || now.branch.is_empty()
    {
        return Err("Check out a local branch with a commit before synchronizing.".into());
    }
    if !now.changes.is_empty() {
        return Err(
            "A clean worktree is required. Commit, stash or move local changes first.".into(),
        );
    }
    integration::require_idle(&now.root)?;
    Ok(())
}

pub(crate) fn prepare(root: &Path, mode: Mode, branch: &str, head: &str) -> Result<Plan, String> {
    let now = remote::status(root)?;
    if now.branch != branch || now.head != head || now.root != root {
        return Err(STALE.into());
    }
    check(&now)?;
    let upstream = Upstream::inspect(root, branch, mode != Mode::PullRebase)?;
    Ok(Plan {
        mode,
        step: Step::Fetch,
        root: root.into(),
        branch: branch.into(),
        head: head.into(),
        upstream,
    })
}

// Explicit endpoints also work for an upstream whose tracking ref was
// missing before fetch. Never infer a push target from a display label.
fn distance(now: &Status, tip: &str) -> Result<Delta, String> {
    if !integration::oid(tip) || !integration::oid(&now.head) {
        return Err(STALE.into());
    }
    let range = format!("{}...{tip}", now.head);
    let counts = remote::read(
        &now.root,
        &[
            "--no-replace-objects",
            "rev-list",
            "--left-right",
            "--count",
            &range,
            "--",
        ],
        false,
    )?;
    let mut nums = counts.split_ascii_whitespace();
    let mut count = || {
        nums.next()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or(STALE)
    };
    Ok(Delta {
        ahead: count()?,
        behind: count()?,
    })
}

fn outgoing(now: &Status, tip: &str) -> Result<String, String> {
    let range = format!("{tip}..{}", now.head);
    let log = remote::read(
        &now.root,
        &[
            "--no-replace-objects",
            "-c",
            "log.showSignature=false",
            "log",
            "-20",
            "--no-decorate",
            "--no-notes",
            "--no-patch",
            "--format=%H  %s",
            &range,
            "--",
        ],
        false,
    )?;
    Ok(log
        .lines()
        .map(|s| {
            s.chars()
                .filter(|c| !c.is_control())
                .take(210)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

impl Progress {
    fn stop(status: Status, message: &str, warning: Option<String>) -> Self {
        Self {
            status,
            message: message.into(),
            next: None,
            warning,
        }
    }
}

fn next(
    mode: Mode,
    now: Status,
    upstream: Upstream,
    after_integration: bool,
) -> Result<Progress, String> {
    check(&now)?;
    // Fetch returns its verified tracking snapshot. Local hooks may have
    // changed upstream settings during integration, so re-read them here.
    if after_integration
        && Upstream::inspect(&now.root, &now.branch, mode != Mode::PullRebase)? != upstream
    {
        return Err(STALE.into());
    }
    let tip = upstream.oid().ok_or(STALE)?;
    let d = distance(&now, tip)?;
    let (step, message) = if d.behind > 0 {
        if after_integration {
            return Err(STALE.into());
        }
        let kind = if mode == Mode::Sync {
            integration::Kind::Merge
        } else {
            integration::Kind::Rebase
        };
        let id = upstream.tracking();
        let reference = crate::history::Reference {
            id: id.into(),
            oid: tip.into(),
            kind: crate::history::RefKind::Remote,
            name: id.strip_prefix("refs/remotes/").ok_or(STALE)?.into(),
        };
        let req = integration::Request::Start(kind, crate::RefSource::Reference(reference));
        let plan = integration::prepare(&now.root, &req, &now.branch, &now.head)?;
        (
            Step::Integrate(Box::new(plan), d),
            "Fetched upstream · Review local integration",
        )
    } else if d.ahead > 0 && mode != Mode::PullRebase {
        (
            Step::Push(d, outgoing(&now, tip)?),
            "Upstream integrated · Review outgoing commits",
        )
    } else {
        let message = if mode == Mode::PullRebase {
            if after_integration {
                "Pull with Rebase complete"
            } else {
                "Already up to date · No rebase needed"
            }
        } else {
            "Branch synchronized"
        };
        return Ok(Progress::stop(now, message, None));
    };
    let plan = Plan {
        root: now.root.clone(),
        head: now.head.clone(),
        branch: now.branch.clone(),
        mode,
        step,
        upstream,
    };
    Ok(Progress {
        status: now,
        next: Some(plan),
        warning: None,
        message: message.into(),
    })
}

pub(crate) fn execute(root: &Path, plan: &Plan) -> Result<Progress, String> {
    if root != plan.root {
        return Err(STALE.into());
    }
    let current = remote::status(root)?;
    if !plan.current(&current) {
        return Err(STALE.into());
    }
    check(&current)?;
    let (now, upstream) = match &plan.step {
        Step::Fetch => {
            let upstream = plan.upstream.fetch(root)?;
            let now = remote::status(root)?;
            if !plan.current(&now) || !plan.upstream.same_config(&upstream) {
                return Err(STALE.into());
            }
            (now, upstream)
        }
        Step::Integrate(local, _) => {
            let upstream = Upstream::inspect(root, &plan.branch, plan.mode != Mode::PullRebase)?;
            if upstream != plan.upstream {
                return Err(STALE.into());
            }
            let (now, warning) = integration::execute(root, local)?;
            if warning.is_some() || now.operation.is_some() {
                return Ok(Progress::stop(now, "Sync stopped before push", warning));
            }
            if now.branch != plan.branch || now.root != plan.root {
                return Err(STALE.into());
            }
            (now, upstream)
        }
        Step::Push(expected, _) => {
            let tip = plan.upstream.oid().ok_or(STALE)?;
            if expected.behind != 0 || expected.ahead == 0 || distance(&current, tip)? != *expected
            {
                return Err(STALE.into());
            }
            plan.upstream.push(root, &plan.head)?;
            let now = remote::status(root)?;
            let verified = Upstream::inspect(root, &plan.branch, true)?;
            if !plan.current(&now)
                || !plan.upstream.same_config(&verified)
                || verified.oid() != Some(plan.head.as_str())
            {
                return Ok(Progress::stop(now,"Push finished",Some("Push finished, but local tracking changed. Refresh and verify the upstream.".into())));
            }
            return Ok(Progress::stop(now, "Sync complete · Pushed upstream", None));
        }
    };
    // Fetch and integration have already changed the repository. Publish its
    // new status even if preparing the next confirmation fails.
    Ok(next(plan.mode, now.clone(), upstream, plan.writing())
        .unwrap_or_else(|error| Progress::stop(now, "Sync stopped", Some(error))))
}
