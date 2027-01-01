//! Project only the worker's local snapshot. Filtering a branch never fetches
//! refs, resolves a revision, or changes the operation that will be reviewed.
use super::*;
use std::collections::BTreeMap;

const PAGE_SIZE: usize = 100;

fn notice(label: &str, detail: &str) -> Entry {
    Entry {
        label: label.into(),
        detail: detail.into(),
        pick: Pick::Notice,
    }
}

fn page<T>(items: Vec<T>, start: usize, make: impl Fn(T) -> Entry) -> Vec<Entry> {
    let total = items.len();
    let last = total.saturating_sub(1) / PAGE_SIZE * PAGE_SIZE;
    let start = (start / PAGE_SIZE * PAGE_SIZE).min(last);
    let mut rows: Vec<_> = items
        .into_iter()
        .skip(start)
        .take(PAGE_SIZE)
        .map(make)
        .collect();
    let link = |title: &str, index: usize| Entry {
        label: title.into(),
        detail: format!(
            "{}–{} of {total}",
            index + 1,
            (index + PAGE_SIZE).min(total)
        ),
        pick: Pick::Page(index),
    };
    if start > 0 {
        rows.push(link("Previous Page", start - PAGE_SIZE));
    }
    if start < last {
        rows.push(link("Next Page", start + PAGE_SIZE));
    }
    rows
}

fn upstream(d: &Dialog) -> Option<(usize, &str)> {
    let name = d
        .upstream
        .strip_prefix("refs/remotes/")
        .unwrap_or(&d.upstream);
    // A remote itself can have slash-separated components.
    d.remotes
        .iter()
        .enumerate()
        .filter_map(|(index, r)| {
            let branch = name.strip_prefix(r.name.as_str())?.strip_prefix('/')?;
            (!branch.is_empty()).then_some((index, branch))
        })
        .max_by_key(|(index, _)| d.remotes[*index].name.len())
}

fn available(r: &Remote) -> bool {
    r.problem.is_empty() && !r.url.is_empty()
}

fn remotes(d: &Dialog, words: &[&str]) -> Vec<Entry> {
    let tracked = upstream(d);
    let mut matches = Vec::new();
    for (index, remote) in d.remotes.iter().enumerate() {
        let enabled = available(remote);
        let upstream = tracked.filter(|(i, _)| *i == index);
        let detail = if !enabled {
            if remote.problem.is_empty() {
                "Unavailable · Missing URL".into()
            } else {
                format!("Unavailable · {}", remote.problem)
            }
        } else {
            // url already reflects the operation's fetch/push direction, with
            // credentials removed before it left the Git worker.
            let count = remote.branches.len();
            let prefix = if let Some((_, branch)) = upstream {
                format!("Upstream · {}/{branch}", remote.name)
            } else if count == 1 {
                "1 tracking branch".into()
            } else {
                format!("{count} tracking branches")
            };
            format!("{prefix} · {}", address_preview(&remote.url, 21, 18))
        };
        if !words.is_empty() {
            let url = if enabled { remote.url.as_str() } else { "" };
            let info = format!("{} {detail} {url}", remote.name).to_lowercase();
            if !words.iter().all(|word| {
                info.contains(*word)
                    || enabled
                        && remote
                            .branches
                            .iter()
                            .any(|b| b.name.to_lowercase().contains(*word) || b.oid.contains(*word))
            }) {
                continue;
            }
        }
        let exact = words.len() == 1 && remote.name.to_lowercase() == words[0];
        matches.push((
            (
                !enabled,
                !exact,
                upstream.is_none(),
                remote.name != "origin",
                remote.name.as_str(),
            ),
            index,
            detail,
        ));
    }
    if matches.is_empty() {
        return vec![if d.remotes.is_empty() {
            notice(
                "No remotes configured",
                "Add a remote in Git, then try again",
            )
        } else {
            notice(
                "No matching remotes",
                "Search by name, URL or tracking branch",
            )
        }];
    }
    matches.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    page(matches, d.start, |(_, index, detail)| {
        let remote = &d.remotes[index];
        Entry {
            label: remote.name.clone(),
            detail,
            pick: if available(remote) {
                Pick::Remote(index)
            } else {
                Pick::Notice
            },
        }
    })
}

use super::super::valid_ref_name as valid;

fn branches(d: &Dialog, index: usize, words: &[&str]) -> Vec<Entry> {
    let Some(remote) = d.remotes.get(index).filter(|r| available(r)) else {
        return vec![notice("Remote unavailable", "Choose a different remote")];
    };
    let tracked = upstream(d)
        .filter(|(i, _)| *i == index)
        .map(|(_, name)| name);
    let mut names = BTreeMap::new();
    for b in &remote.branches {
        if valid(&b.name) {
            names.insert(b.name.as_str(), Some(b.oid.as_str()));
        }
    }
    if matches!(d.op, RemoteOp::Push | RemoteOp::Publish) && valid(&d.branch) {
        names.entry(d.branch.as_str()).or_insert(None);
    }
    if let Some(name) = tracked.filter(|name| valid(name)) {
        names.entry(name).or_insert(None);
    }
    let typed = d.query.as_str();
    let custom = valid(typed) && !names.contains_key(typed);
    let url = remote.url.to_lowercase();
    let mut matches = Vec::new();
    for (name, oid) in names {
        let current = name == d.branch;
        let upstream = Some(name) == tracked;
        let (primary, secondary) = if d.op == RemoteOp::Pull || d.fetch == FetchMode::Branch {
            (upstream, current)
        } else {
            (current, upstream)
        };
        let qualified = format!("{}/{name}", remote.name);
        let mut detail = qualified.clone();
        if upstream {
            detail.push_str(" · Upstream");
        }
        if current {
            detail.push_str(" · Current branch");
        }
        if let Some(id) = oid {
            detail.push_str(" · ");
            detail.push_str(id.get(..8).unwrap_or(id));
        } else {
            detail.push_str(" · Not tracked locally");
        }
        if !words.is_empty() {
            let info = detail.to_lowercase();
            if !words.iter().all(|w| {
                info.contains(*w) || url.contains(*w) || oid.is_some_and(|id| id.contains(*w))
            }) {
                continue;
            }
        }
        // A branch-name hit should win over the same word occurring in the
        // URL, the remote prefix or a decoration such as "Current branch".
        let rank = if typed == name {
            0
        } else if typed == qualified {
            1
        } else if words.len() == 1 && name.to_lowercase().contains(words[0]) {
            2
        } else {
            3
        };
        matches.push(((rank, !primary, !secondary, name), detail));
    }
    matches.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut result = page(matches, d.start, |((_, _, _, name), detail)| Entry {
        label: name.into(),
        detail,
        pick: Pick::Branch(name.into()),
    });
    // Typing a prefix is normally a search. Keep the typed destination
    // available without displacing an existing match as the default action.
    if custom {
        let entry = Entry {
            label: typed.into(),
            detail: format!(
                "{}/{typed} · Use typed branch · Not tracked locally",
                remote.name
            ),
            pick: Pick::Branch(typed.into()),
        };
        let at = result
            .iter()
            .position(|r| matches!(r.pick, Pick::Page(_)))
            .unwrap_or(result.len());
        result.insert(at, entry);
    }
    if result.is_empty() {
        result.push(if typed.is_empty() {
            notice(
                "No tracking branches",
                if d.fetch == FetchMode::Branch {
                    "Enter a remote branch name without refs/heads/"
                } else {
                    "Enter a branch name or fetch this remote"
                },
            )
        } else {
            notice(
                "No matching branches",
                "Enter a valid branch name or change the search",
            )
        });
    }
    result
}

pub(super) fn rows(d: &Dialog) -> Vec<Entry> {
    let query = d.query.to_lowercase();
    let words = query.split_whitespace().collect::<Vec<_>>();
    if let Some(index) = d.selected
        && d.needs_branch()
    {
        let mut list = branches(d, index, &words);
        list.push(Entry {
            label: "Back to Remotes".into(),
            detail: d
                .remotes
                .get(index)
                .map(|r| r.name.clone())
                .unwrap_or_default(),
            pick: Pick::Back,
        });
        list
    } else {
        remotes(d, &words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(name: &str, branches: &[&str]) -> Remote {
        Remote {
            name: name.into(),
            url: format!("https://example.org/{name}.git"),
            problem: String::new(),
            branches: branches
                .iter()
                .map(|&name| git::Branch {
                    name: name.into(),
                    remote: true,
                    oid: "abcde".repeat(8),
                    upstream: String::new(),
                })
                .collect(),
        }
    }

    fn dialog(op: RemoteOp) -> Dialog {
        Dialog {
            root: PathBuf::from("project"),
            head: "0".repeat(40),
            branch: "main".into(),
            upstream: "team/trunk".into(),
            op,
            fetch: FetchMode::Single,
            remotes: vec![
                remote("archive", &[]),
                remote("origin", &["main"]),
                remote("team", &["feature/ui", "trunk", "current-work"]),
            ],
            selected: None,
            start: 0,
            query: String::new(),
            ticket: 1,
            rows: Vec::new(),
        }
    }

    #[test]
    fn prune_reuses_fetch_destinations_but_never_its_prepared_job() {
        let mut d = dialog(RemoteOp::Fetch);
        d.fetch = FetchMode::Prune;
        d.query = "origin".into();
        assert_eq!(d.mode(), "gitFetchPrune");
        assert_eq!(rows(&d)[0].pick, Pick::Remote(1));
        let spec = d.request(1, String::new()).unwrap();
        assert_eq!(spec.op, RemoteOp::Fetch);
        assert_eq!(spec.remote, "origin");
        assert!(spec.branch.is_empty() && spec.tracked_oid.is_none());
        let prune = Job::PlanFetch(
            FetchRequest::Prune(spec.clone()),
            d.branch.clone(),
            d.head.clone(),
        );
        let single = Job::Prepare(Request::Remote(spec), d.branch.clone(), d.head.clone());
        let all = Job::PlanFetch(FetchRequest::All, d.branch.clone(), d.head.clone());
        let read = Job::Remotes(RemoteOp::Fetch);
        assert!(d.pending(&read, Stage::Reading, 1));
        assert!(d.pending(&prune, Stage::Preparing, 1));
        assert!(!d.pending(&prune, Stage::Selecting, 1));
        assert!(!d.pending(&prune, Stage::Preparing, 2));
        assert!(!d.pending(&single, Stage::Preparing, 1));
        assert!(!d.pending(&all, Stage::Preparing, 1));
        d.fetch = FetchMode::All;
        assert_eq!(d.mode(), "gitFetchAll");
        assert!(d.pending(&all, Stage::Preparing, 1));
        assert!(!d.pending(&read, Stage::Reading, 1));
        assert!(!d.pending(&prune, Stage::Preparing, 1));
        d.head.push('0');
        assert!(!d.pending(&all, Stage::Preparing, 1));
    }

    #[test]
    fn bulk_fetch_commands_follow_existing_actions_even_without_a_branch() {
        for (branch, head) in [("main", "(initial)"), ("Detached · 123", "123")] {
            let s = Status {
                operation: None,
                rebase: None,
                root: "project".into(),
                branch: branch.into(),
                head: head.into(),
                upstream: String::new(),
                ahead: 0,
                behind: 0,
                changes: vec![],
            };
            let items = menu(&s, "");
            assert_eq!(items.len(), 10);
            assert!(items[6].action == Action::Cmd("gitRemoveRemote".into()));
            assert!(items[7].action == Action::Cmd("gitFetchAll".into()));
            assert!(items[8].action == Action::Cmd("gitFetchPrune".into()));
            assert!(items[9].action == Action::Cmd("gitFetchRef".into()));
            let filtered = menu(&s, "prUne fetch");
            assert_eq!(filtered.len(), 1);
            assert!(filtered[0].action == Action::Cmd("gitFetchPrune".into()));
        }
    }

    #[test]
    fn sync_menu_distinguishes_local_rebase_from_push_and_requires_tracking() {
        let mut s = Status {
            operation: None,
            rebase: None,
            root: "project".into(),
            branch: "main".into(),
            head: "f".repeat(40),
            upstream: "origin/main".into(),
            ahead: 1,
            behind: 2,
            changes: vec![],
        };
        let items = menu(&s, "");
        assert!(items[9].action == Action::Cmd("gitFetchRef".into()));
        assert!(items[10].action == Action::Cmd("gitPullRebase".into()));
        assert!(!items[10].detail.contains("push"));
        assert!(items[11].action == Action::Cmd("gitSync".into()));
        assert!(items[12].action == Action::Cmd("gitSyncRebase".into()));
        let filtered = menu(&s, "sync rebase");
        assert_eq!(filtered.len(), 1);
        assert!(filtered[0].detail.contains("push"));
        s.operation = Some(git::integration::Kind::Rebase);
        assert!(menu(&s, "sync").is_empty());
        s.operation = None;
        s.upstream.clear();
        assert!(menu(&s, "sync").is_empty());
    }

    #[test]
    fn single_branch_fetch_pins_known_target_and_accepts_unfetched_names() {
        let mut d = dialog(RemoteOp::Fetch);
        d.fetch = FetchMode::Branch;
        assert_eq!(d.mode(), "gitFetchRef");
        assert_eq!(rows(&d)[0].pick, Pick::Remote(2));
        d.selected = Some(2);
        assert_eq!(d.mode(), "gitFetchBranch");
        let first = rows(&d);
        assert_eq!(first[0].pick, Pick::Branch("trunk".into()));
        assert_eq!(first.last().unwrap().pick, Pick::Back);
        let spec = d.request(2, "trunk".into()).unwrap();
        assert_eq!(spec.remote, "team");
        assert_eq!(spec.op, RemoteOp::Fetch);
        assert_eq!(spec.tracked_oid, Some("abcde".repeat(8)));
        let job = Job::PlanFetch(FetchRequest::Branch(spec), d.branch.clone(), d.head.clone());
        assert!(d.pending(&job, Stage::Preparing, d.ticket));
        assert!(!d.pending(&job, Stage::Preparing, d.ticket + 1));
        d.selected = Some(0);
        assert!(!d.pending(&job, Stage::Preparing, d.ticket));
        d.query = "新分支/topic".into();
        assert_eq!(rows(&d)[0].pick, Pick::Branch(d.query.clone()));
        assert_eq!(d.request(0, d.query.clone()).unwrap().tracked_oid, None);
        for invalid in ["", "refs/heads/main", "HEAD", "bad..ref", "x:y"] {
            d.query = invalid.into();
            assert_eq!(rows(&d)[0].pick, Pick::Notice);
            assert!(d.request(0, d.query.clone()).is_err());
        }
        d.selected = None;
        assert_eq!(d.mode(), "gitFetchRef");
    }

    #[test]
    fn long_url_keeps_project_name_visible_and_hidden_middle_searchable() {
        let mut d = dialog(RemoteOp::Fetch);
        d.remotes[1].url = format!(
            "https://example.org/{}/distinguish/{}/编辑器.git",
            "x".repeat(35),
            "y".repeat(30)
        );
        d.query = "distinguish".into();
        let list = rows(&d);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].label, "origin");
        assert!(list[0].detail.ends_with("编辑器.git"));
        assert!(!list[0].detail.contains("distinguish"));
        assert!(list[0].detail.contains("example.org"));
    }

    #[test]
    fn remote_order_filter_and_disabled_notices_preserve_worker_indices() {
        let mut d = dialog(RemoteOp::Fetch);
        d.remotes.push(Remote {
            problem: "Multiple URLs".into(),
            url: "do-not-display".into(),
            ..remote("bad", &[])
        });
        d.selected = Some(1);
        let list = rows(&d);
        assert_eq!(
            list.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
            ["team", "origin", "archive", "bad"]
        );
        assert_eq!(list[0].pick, Pick::Remote(2));
        assert!(list[0].detail.contains("team/trunk"));
        assert_eq!(list[3].pick, Pick::Notice);
        assert!(list[3].detail.contains("Multiple URLs"));
        assert!(!list[3].detail.contains("do-not-display"));
        d.query = "EXAMPLE.ORG FEature/UI upstream".into();
        let list = rows(&d);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].pick, Pick::Remote(2));
        d.query = "do-not-display".into();
        assert_eq!(rows(&d)[0].label, "No matching remotes");
        d.remotes.clear();
        assert_eq!(rows(&d)[0].pick, Pick::Notice);
    }

    #[test]
    fn push_and_publish_offer_current_first_and_custom_without_hiding_known_matches() {
        for op in [RemoteOp::Push, RemoteOp::Publish] {
            let mut d = dialog(op);
            if op == RemoteOp::Publish {
                d.upstream.clear();
            }
            d.selected = Some(2);
            let list = rows(&d);
            assert_eq!(list[0].pick, Pick::Branch("main".into()));
            assert!(list[0].detail.contains("Not tracked locally"));
            assert_eq!(list.last().unwrap().pick, Pick::Back);
            d.query = "current".into();
            assert_eq!(rows(&d)[0].label, "current-work");
            d.query = "feature".into();
            let list = rows(&d);
            assert_eq!(list[0].label, "feature/ui");
            assert_eq!(list[1].pick, Pick::Branch("feature".into()));
            d.query = "feature/ui".into();
            let list = rows(&d);
            assert_eq!(list.len(), 2);
            assert!(list[0].detail.contains("abcdeabc"));
            d.query = "功能/新版".into();
            assert_eq!(rows(&d)[0].pick, Pick::Branch(d.query.clone()));
        }
    }

    #[test]
    fn pull_prioritizes_upstream_even_when_missing_then_allows_typed_source() {
        let mut d = dialog(RemoteOp::Pull);
        d.remotes.push(remote("team/work", &["main"]));
        d.upstream = "refs/remotes/team/work/release/v1".into();
        assert_eq!(rows(&d)[0].pick, Pick::Remote(3));
        d.selected = Some(3);
        assert_eq!(rows(&d)[0].pick, Pick::Branch("release/v1".into()));
        d.query = "unfetched".into();
        assert_eq!(rows(&d)[0].pick, Pick::Branch("unfetched".into()));
        d.selected = Some(0);
        for name in [
            "-x",
            "refs/heads/x",
            "@",
            "HEAD",
            "x..y",
            "x/.bad",
            "x.lock",
            "x//y",
            "x\\y",
            "x~1",
            "bad name",
            "x@{1}",
            "x:other",
            "foo*",
            "x.",
        ] {
            d.query = name.into();
            let list = rows(&d);
            assert_eq!(list[0].pick, Pick::Notice, "{name}");
            assert_eq!(list[1].pick, Pick::Back);
        }
        d.selected = Some(999);
        assert_eq!(rows(&d)[0].pick, Pick::Notice);
    }

    #[test]
    fn pages_keep_absolute_remote_indices_and_branch_navigation_at_the_end() {
        let mut d = dialog(RemoteOp::Pull);
        d.remotes = (0..205)
            .rev()
            .map(|i| remote(&format!("r{i:03}"), &[]))
            .collect();
        d.start = PAGE_SIZE;
        let list = rows(&d);
        assert_eq!(list[0].label, "r100");
        assert_eq!(list[0].pick, Pick::Remote(104));
        assert_eq!(list[100].pick, Pick::Page(0));
        assert_eq!(list[101].pick, Pick::Page(200));
        d.selected = Some(104);
        d.remotes[104].branches = (0..205)
            .map(|i| git::Branch {
                name: format!("b{i:03}"),
                remote: true,
                oid: "a".repeat(40),
                upstream: String::new(),
            })
            .collect();
        let list = rows(&d);
        assert_eq!(list[0].pick, Pick::Branch("b100".into()));
        assert_eq!(list[101].pick, Pick::Page(200));
        assert_eq!(list[102].pick, Pick::Back);
        d.start = usize::MAX;
        let list = rows(&d);
        assert_eq!(list[4].label, "b204");
        assert_eq!(list[5].pick, Pick::Page(100));
        assert_eq!(list[6].pick, Pick::Back);
    }
}
