use super::*;
use std::ops::Range;

fn item(label: &str, replace: Range<usize>) -> Item {
    Item {
        label: label.to_owned(),
        insert: label.to_owned(),
        detail: "test".to_owned(),
        kind: Kind::Command,
        replace,
    }
}

#[test]
fn fuzzy_rank_rewards_matching_case_boundaries_and_stable_distinct_edits() {
    let labels = |items: &[&str], query: &str, limit: usize| {
        rank(items.iter().map(|s| item(s, 0..0)).collect(), query, limit)
            .into_iter()
            .map(|i| i.label)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        labels(
            &["Git", "git", "git", "github", "gItLab", "merge"],
            "git",
            3
        ),
        ["git", "Git", "github"]
    );
    assert_eq!(
        labels(&["gcc", "git-clone", "gitcommit", "foo"], "gc", 4),
        ["gcc", "git-clone", "gitcommit"]
    );
    assert_eq!(
        labels(&["_tmp", "z", ".abc", "a", "b", ";"], "", 9),
        ["a", ".abc", "b", "z", ";", "_tmp"]
    );
    assert_eq!(labels(&["界面", "écran", "文件"], "Éc", 2), ["écran"]);
    assert!(labels(&["git"], "git", 0).is_empty());
    let mut path = item("a b", 0..2);
    path.kind = Kind::File;
    path.insert = "'subfolder/a b'".into();
    assert!(rank(vec![path.clone()], "subfolder", 3).is_empty());
    assert_eq!(rank(vec![path.clone()], "ab", 3), [path]);
}

#[test]
fn history_ties_keep_recency_and_only_distinct_safe_edits_consume_the_limit() {
    let recent = |text: &str| Item {
        kind: Kind::History,
        ..item(text, 0..2)
    };
    let a = recent("zsh");
    let b = recent("bash");
    let another = Item {
        replace: 1..2,
        ..a.clone()
    };
    let candidates = vec![
        recent("\x1b[2J"),
        a.clone(),
        a.clone(),
        b.clone(),
        another.clone(),
        recent("ls"),
    ];
    assert_eq!(rank(candidates, "", 3), [a, b, another]);
    assert!(rank(vec![recent("ok")], &"x".repeat(MAX_BYTES + 1), 1).is_empty());
}
