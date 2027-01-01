use super::*;
use crate::results::{MAX_RUNS, tests::suite};
use CoverageScope::{All, Case, Step};

fn key(run: u64, scope: CoverageScope) -> CoverageKey {
    CoverageKey { run, scope }
}

#[test]
fn command_keys_preserve_the_original_zero_based_indices() {
    assert_eq!(key(4, All).to_string(), "4:all");
    assert_eq!(key(4, Step(0)).to_string(), "4:step:0");
    assert_eq!(key(4, Case(23)).to_string(), "4:case:23");
}

fn reports() -> Reports {
    Reports {
        all: Arc::default(),
        targets: vec![(1, Arc::default())],
        individual: vec![(1, Arc::default())],
    }
}

fn collect(history: &mut History, id: u64, reports: Reports) {
    history.begin(id, suite(), false);
    history.mark_coverage();
    history.finish(true, false, None);
    history.attach_coverage(id, reports).unwrap();
}

#[test]
fn sparse_scopes_bind_to_the_original_run_not_their_vector_position() {
    let mut h = History::default();
    let mut batch = reports();
    batch.individual.push((2, Arc::default()));
    batch.individual.reverse();
    let target = batch.targets[0].1.clone();
    let case = batch.individual[1].1.clone();
    collect(&mut h, 1, batch);
    assert_eq!(h.selected_coverage(), Some(key(1, All)));
    assert!(std::ptr::eq(
        h.report(key(1, Step(1))).unwrap(),
        target.as_ref()
    ));
    assert!(std::ptr::eq(
        h.report(key(1, Case(1))).unwrap(),
        case.as_ref()
    ));
    assert!(h.get(1).unwrap().report(Case(2)).is_some());
    h.select_coverage(Some(key(1, Step(1)))).unwrap();
    for missing in [key(1, Step(0)), key(1, Case(0)), key(8, All)] {
        assert!(h.select_coverage(Some(missing)).is_err());
        assert_eq!(h.selected_coverage(), Some(key(1, Step(1))));
    }
    h.begin_debug(2, suite());
    assert_eq!(h.selected_coverage(), Some(key(1, Step(1))));
    h.finish(false, true, None);
    assert!(h.selected_coverage().is_none());
    collect(&mut h, 3, reports());
    assert_eq!(h.selected_coverage(), Some(key(3, All)));
    h.select_coverage(Some(key(1, Case(1)))).unwrap();
    assert!(std::ptr::eq(
        h.report(h.selected_coverage().unwrap()).unwrap(),
        case.as_ref()
    ));
    h.select_coverage(None).unwrap();
    assert!(h.selected_coverage().is_none());
    assert!(h.report(key(3, All)).is_some());
}

#[test]
fn accepts_failed_assertions_but_not_wrong_runs_incomplete_runs_or_errors() {
    let mut h = History::default();
    assert!(h.attach_coverage(1, reports()).is_err());
    h.begin(1, suite(), false);
    h.finish(true, false, None);
    assert!(h.attach_coverage(1, reports()).is_err());
    for (id, success, cancelled, error) in [
        (2, true, false, None),
        (3, false, true, None),
        (4, false, false, Some("export failed")),
        (5, false, false, None),
    ] {
        h.begin(id, suite(), false);
        h.mark_coverage();
        h.finish(success, cancelled, error);
        if id != 2 {
            assert!(h.attach_coverage(id, reports()).is_err());
        }
    }
    h.begin(6, suite(), false);
    h.mark_coverage();
    assert!(h.attach_coverage(6, reports()).is_err());
    h.exit(0, Some(0));
    h.line(1, false, "test tests::same ... FAILED");
    h.exit(1, Some(101));
    h.finish(false, false, None);
    assert!(h.attach_coverage(2, reports()).is_err());
    h.attach_coverage(6, reports()).unwrap();
    assert_eq!(h.get(6).unwrap().status, Status::Failed);
    h.select_coverage(Some(key(6, Case(1)))).unwrap();
    assert!(h.attach_coverage(6, reports()).is_err());
    assert_eq!(h.selected_coverage(), Some(key(6, Case(1))));
    h.clear_coverage();
    assert!(h.selected_coverage().is_none());
    assert!(h.get(6).unwrap().reports().is_none());
    assert!(h.get(6).unwrap().coverage);
    assert_eq!(h.outcomes(6)[1].state, State::Failed);
    assert_eq!(h.get(6).unwrap().lines.len(), 3);
    assert!(h.attach_coverage(6, reports()).is_err());
}

#[test]
fn invalid_indices_do_not_publish_any_part_or_change_the_selection() {
    let mut h = History::default();
    collect(&mut h, 1, reports());
    h.begin(2, suite(), false);
    h.mark_coverage();
    h.finish(true, false, None);
    h.select_coverage(Some(key(1, All))).unwrap();
    for bad in [Step(1), Step(2), Case(1), Case(3), Case(usize::MAX)] {
        let mut batch = reports();
        match bad {
            Step(i) => batch.targets.push((i, Arc::default())),
            Case(i) => batch.individual.push((i, Arc::default())),
            All => unreachable!(),
        }
        assert!(h.attach_coverage(2, batch).is_err());
        assert_eq!(h.selected_coverage(), Some(key(1, All)));
        assert!(h.get(2).unwrap().reports().is_none());
    }
    h.attach_coverage(2, reports()).unwrap();
    assert_eq!(h.selected_coverage(), Some(key(2, All)));
    h.clear_coverage();
    assert!(h.runs().iter().all(|record| record.reports().is_none()));
}

#[test]
fn run_and_report_eviction_are_independent_and_clear_stale_keys() {
    let mut h = History::default();
    let initial = reports();
    let weak = Arc::downgrade(&initial.all);
    collect(&mut h, 0, initial);
    for id in 1..=MAX_ARCHIVES {
        collect(&mut h, id as u64, reports());
    }
    assert!(weak.upgrade().is_none());
    assert!(h.get(0).unwrap().reports().is_none());
    assert_eq!(
        h.runs().iter().filter(|r| r.reports().is_some()).count(),
        MAX_ARCHIVES
    );
    for id in MAX_ARCHIVES + 1..=MAX_RUNS {
        h.begin(id as u64, suite(), false);
        h.finish(true, false, None);
    }
    h.select_coverage(Some(key(1, All))).unwrap();
    h.begin(MAX_RUNS as u64 + 1, suite(), false);
    assert!(h.get(1).is_none());
    assert!(h.selected_coverage().is_none());
    h.select_coverage(Some(key(2, All))).unwrap();
    h.clear();
    assert!(h.selected_coverage().is_none());
    assert_eq!(h.runs().len(), 1);
    assert_eq!(h.runs()[0].status, Status::Running);
}

#[test]
fn budget_counts_shared_arcs_once_and_preserves_the_complete_latest_archive() {
    let lines = Arc::new(
        (1..=1024)
            .map(|i| (i, Line::default()))
            .collect::<BTreeMap<_, _>>(),
    );
    let report = || {
        let mut r = Report::default();
        r.files.insert(
            "src/lib.rs".into(),
            File {
                lines: lines.clone(),
                functions: vec![Function {
                    label: "example::main".into(),
                    line: 1,
                    end: None,
                    stats: Default::default(),
                    hits: 1,
                }],
                ..File::default()
            },
        );
        Arc::new(r)
    };
    let shared = report();
    let archive = || Reports {
        all: shared.clone(),
        targets: vec![(0, shared.clone())],
        individual: vec![(2, report())],
    };
    let mut h = History::default();
    collect(&mut h, 1, archive());
    collect(&mut h, 2, archive());
    let mut usage = Footprint::default();
    for run in h.runs() {
        usage.add(run.reports().unwrap());
    }
    assert_eq!(usage.reports.len(), 3);
    assert_eq!(usage.lines.len(), 1);
    h.trim_archives(usage.bytes);
    assert!(h.report(key(1, Case(2))).is_some());
    h.select_coverage(Some(key(1, All))).unwrap();
    h.trim_archives(usage.bytes - 1);
    assert!(h.selected_coverage().is_none());
    assert!(h.get(1).unwrap().reports().is_none());
    h.trim_archives(1);
    for scope in [All, Step(0), Case(2)] {
        assert!(h.report(key(2, scope)).is_some());
    }
}
