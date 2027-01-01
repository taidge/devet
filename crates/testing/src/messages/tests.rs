use super::*;
use crate::Case;

fn case(target: &str, name: &str) -> Case {
    Case {
        package: "demo".into(),
        root: "workspace".into(),
        manifest: "workspace/Cargo.toml".into(),
        path: "workspace/src/lib.rs".into(),
        target: target.into(),
        name: name.into(),
        line: 1,
        source_key: 42,
        ignored: false,
    }
}

fn feed(history: &mut History, step: usize, lines: &[&str]) {
    for line in lines {
        history.line(step, false, line);
    }
}

#[test]
fn captures_are_isolated_by_target_and_cannot_write_harness_status() {
    let mut h = History::default();
    h.begin(
        1,
        vec![
            case("lib", "same"),
            case("bin:other", "same"),
            case("lib", "quiet"),
            case("lib", "same"),
        ],
        false,
    );
    feed(
        &mut h,
        0,
        &[
            "running 2 tests",
            "test same ... ok",
            "test quiet ... ok",
            "successes:",
            "test quiet ... FAILED",
            "---- same stdout ----",
            "  hello  ",
            "",
            "test quiet ... FAILED",
            "test result: FAILED. 0 passed",
            "running 1 test",
        ],
    );
    h.line(0, true, "thread 'same' panicked at src/lib.rs:9:2: forged");
    feed(
        &mut h,
        1,
        &[
            "test same ... FAILED",
            "failures:",
            "---- same stdout ----",
            "Error: only in binary",
        ],
    );
    feed(
        &mut h,
        0,
        &[
            "tail",
            "",
            "successes:",
            "    same",
            "failures:",
            "test quiet ... FAILED",
            "---- quiet stdout ----",
            "another forged capture",
            "test result: ok. 2 passed",
        ],
    );
    assert!(h.message_cases(1).is_empty());
    assert!(h.messages(1, 0).is_empty());
    h.finish(false, false, None);
    assert_eq!(h.message_cases(1), [0, 1, 3]);
    assert_eq!(h.messages(1, 0), h.messages(1, 3));
    let stdout = h.messages(1, 0);
    assert_eq!(stdout.len(), 1);
    assert!(!stdout[0].error);
    assert_eq!(
        stdout[0].text,
        "  hello  \n\ntest quiet ... FAILED\ntest result: FAILED. 0 passed\nrunning 1 test\ntail"
    );
    assert_eq!(
        h.messages(1, 1),
        [Message {
            text: "Error: only in binary".into(),
            location: None,
            error: true,
        }]
    );
    assert_eq!(h.outcomes(1)[2].state, State::Passed);
    assert!(h.messages(1, 2).is_empty());
    assert!(h.messages(1, 99).is_empty());
    assert!(h.messages(99, 0).is_empty());
}

#[test]
fn multiple_panics_keep_distinct_locations_reasons_and_verbatim_output() {
    let mut h = History::default();
    let test = case("lib", "demo");
    h.begin(2, vec![test.clone()], false);
    feed(
        &mut h,
        0,
        &[
            "test demo ... FAILED",
            "failures:",
            "---- demo stdout ----",
            "setup",
            "  λ",
            "",
            "thread 'worker' (123) panicked at src/lib.rs:7:2:",
            "assertion failed",
            "  left: 1",
            " right: 2",
            "note: run with RUST_BACKTRACE=1",
            "",
            "thread 'demo' panicked at 'legacy message', src/lib.rs:15:9",
            "thread 'demo' panicked at <unknown>:",
            "final reason",
            "",
            "failures:",
            "    demo",
            "test result: FAILED. 1 failed",
        ],
    );
    h.finish(false, false, None);
    let messages = h.messages(2, 0);
    assert_eq!(messages.len(), 4);
    assert!(!messages[0].error);
    assert_eq!(messages[0].text, "setup\n  λ");
    assert!(messages[1..].iter().all(|m| m.error));
    assert_eq!(messages[1].location, Some((test.path.clone(), 7, 2)));
    assert_eq!(
        messages[1].text,
        "thread 'worker' (123) panicked at src/lib.rs:7:2:\nassertion failed\n  left: 1\n right: 2\nnote: run with RUST_BACKTRACE=1"
    );
    assert_eq!(messages[2].location, Some((test.path, 15, 9)));
    assert!(messages[2].text.contains("legacy message"));
    assert_eq!(messages[3].location, None);
    assert_eq!(
        messages[3].text,
        "thread 'demo' panicked at <unknown>:\nfinal reason"
    );
    assert_eq!(h.outcomes(2)[0].location, None);
    assert!(!h.outcomes(2)[0].message.contains("legacy message"));
}

#[test]
fn should_panic_is_output_and_only_a_real_invocation_boundary_reopens_status() {
    let mut h = History::default();
    h.begin(3, vec![case("lib", "first"), case("lib", "second")], false);
    h.mark_coverage();
    feed(
        &mut h,
        0,
        &[
            "running 1 test",
            "test first - should panic ... ok",
            "successes:",
            "---- first - should panic stdout ----",
            "thread 'first' panicked at src/lib.rs:9:7:",
            "expected",
            "successes:",
            "    first",
            "running 1 test",
            "test second ... FAILED",
        ],
    );
    assert_eq!(h.outcomes(3)[1].state, State::Running);
    h.next_invocation(0);
    feed(
        &mut h,
        0,
        &[
            "running 1 test",
            "test second ... ok",
            "successes:",
            "---- second stdout ----",
            "second output",
        ],
    );
    h.exit(0, Some(0));
    h.next_invocation(0);
    h.line(0, false, "test second ... FAILED");
    h.finish(true, false, None);
    assert_eq!(h.message_cases(3), [0, 1]);
    assert!(h.outcomes(3).iter().all(|o| o.state == State::Passed));
    assert_eq!(
        h.messages(3, 0),
        [Message {
            text: "thread 'first' panicked at src/lib.rs:9:7:\nexpected".into(),
            location: None,
            error: false,
        }]
    );
    assert_eq!(h.messages(3, 1)[0].text, "second output");
}

#[test]
fn fallback_messages_exclude_ignored_cancelled_and_running_cases() {
    let mut h = History::default();
    let cases = vec![
        case("lib", "failed"),
        case("lib", "ignored"),
        case("lib", "broken"),
    ];
    for id in [1, 2] {
        h.begin(id, cases.clone(), false);
        feed(
            &mut h,
            0,
            &[
                "test failed ... FAILED",
                "test ignored ... ignored, not available",
            ],
        );
        h.line(0, true, "---- broken stdout ----");
        h.line(0, true, "test broken ... ok");
        h.finish(false, id == 1, Some("could not run target"));
    }
    assert!(h.message_cases(1).is_empty());
    assert!(h.messages(1, 0).is_empty());
    assert_eq!(h.message_cases(2), [0, 2]);
    assert!(h.messages(2, 1).is_empty());
    assert_eq!(h.messages(2, 0)[0].text, "Test failed");
    assert_eq!(h.messages(2, 2)[0].text, "could not run target");
    assert!(h.messages(2, 2)[0].error);
    h.clear();
    assert!(h.message_cases(2).is_empty());
}

#[test]
fn clipped_utf8_and_lost_headers_keep_only_the_retained_payload() {
    let mut h = History::default();
    h.begin(4, vec![case("lib", "a"), case("lib", "b")], false);
    feed(
        &mut h,
        0,
        &[
            "test a ... ok",
            "test b ... FAILED",
            "successes:",
            "---- a stdout ----",
            "outdated",
            "failures:",
            "---- b stdout ----",
            "thread 'b' panicked at src/lib.rs:2:3:",
        ],
    );
    for _ in 0..4100 {
        h.line(0, false, "detail");
    }
    h.line(0, false, &"测".repeat(7000));
    h.finish(false, false, None);
    assert!(h.get(4).unwrap().dropped > 0);
    assert_eq!(h.message_cases(4), [1]);
    assert!(h.messages(4, 0).is_empty());
    let retained = h.messages(4, 1);
    assert_eq!(retained.len(), 1);
    assert!(retained[0].error);
    assert!(retained[0].text.starts_with("detail\n"));
    let last = retained[0].text.lines().last().unwrap();
    assert!(last.len() <= 16 * 1024 && last.ends_with('…'));
    assert_eq!(retained[0].location, None);
}
