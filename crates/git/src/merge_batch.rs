//! Plan a merge operation against a fixed draft, with raw byte offsets.
use crate::{
    merge::{Choice, Conflict, Merge},
    merge_ranges::{Ranges, Resolution, has_markers},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Batch {
    Ignore(usize, bool),
    Remove(usize, bool),
    RestoreBase(usize),
    Take(usize, Choice),
    AddCurrent,
    AddIncoming,
    UnresolvedCurrent,
    UnresolvedIncoming,
    ToggleCurrent(usize),
    ToggleIncoming(usize),
    Smart(usize, bool),
    SmartAll(bool),
    Reset,
}

impl Batch {
    pub fn target(self) -> Option<usize> {
        match self {
            Self::Ignore(i, _)
            | Self::Remove(i, _)
            | Self::RestoreBase(i)
            | Self::Take(i, _)
            | Self::ToggleCurrent(i)
            | Self::ToggleIncoming(i)
            | Self::Smart(i, _) => Some(i),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub text: String,
    pub spans: Ranges,
    pub changed: usize,
    pub manual: usize,
    pub reset: bool,
}

const MAX_BYTES: usize = 2 * 1024 * 1024;

enum Update {
    Keep,
    Acknowledge(bool),
    Accept(Choice),
    Unresolved,
}

fn update(op: Batch, i: usize, block: &Conflict, state: &Resolution) -> Update {
    use Batch::*;
    use Choice::*;
    use Update::*;
    if op.target().is_some_and(|index| index != i) {
        return Keep;
    }
    let (input, toggle) = match op {
        Ignore(_, incoming) => return Acknowledge(incoming),
        Remove(_, incoming) => {
            return Accept(if state.includes(!incoming) {
                if incoming { Current } else { Incoming }
            } else {
                Base
            });
        }
        RestoreBase(_) => return Accept(Base),
        Take(_, choice) => return Accept(choice),
        SmartAll(_) if state.is_handled() || state.resolved || state.manual => return Keep,
        Batch::Smart(_, incoming_first) | SmartAll(incoming_first) => {
            return Accept(if incoming_first {
                SmartIncomingFirst
            } else {
                Choice::Smart
            });
        }
        Reset => {
            return if block.current == block.incoming
                || block.base.as_ref() == Some(&block.incoming)
            {
                Accept(Current)
            } else if block.base.as_ref() == Some(&block.current) {
                Accept(Incoming)
            } else {
                Unresolved
            };
        }
        UnresolvedCurrent | UnresolvedIncoming if state.resolved || state.is_handled() => {
            return Keep;
        }
        UnresolvedCurrent => return Accept(Current),
        UnresolvedIncoming => return Accept(Incoming),
        AddCurrent => (Current, false),
        AddIncoming => (Incoming, false),
        ToggleCurrent(_) => (Current, true),
        ToggleIncoming(_) => (Incoming, true),
    };
    match state.choice {
        Some(Both | IncomingFirst | Choice::Smart | SmartIncomingFirst) if toggle => {
            Accept(if input == Current { Incoming } else { Current })
        }
        Some(Both | IncomingFirst | Choice::Smart | SmartIncomingFirst) => Keep,
        Some(existing) if existing == input => {
            if toggle {
                Unresolved
            } else {
                Keep
            }
        }
        Some(Current) => Accept(Both),
        Some(Incoming) => Accept(IncomingFirst),
        None | Some(Base) => Accept(input),
    }
}

fn append(result: &mut String, part: &str) -> Result<(), String> {
    if part.len() > MAX_BYTES - result.len() {
        return Err("Merge result exceeds the 2 MiB file size limit".into());
    }
    if part.contains('\0') {
        return Err("Merge result contains NUL".into());
    }
    result.push_str(part);
    Ok(())
}

/// Plan a single undoable edit. Only reset reads its intervening context from
/// the original worktree snapshot. All other actions preserve the draft gaps.
pub fn plan(file: &Merge, text: &str, spans: &Ranges, op: Batch) -> Result<Plan, String> {
    build(&file.original, &file.conflicts, text, spans, op)
}

fn build(
    original: &str,
    conflicts: &[Conflict],
    text: &str,
    spans: &Ranges,
    op: Batch,
) -> Result<Plan, String> {
    const INVALID: &str = "Invalid merge conflict range";
    if conflicts.len() != spans.0.len() {
        return Err("Expected one result range per conflict".into());
    }
    if op.target().is_some_and(|index| index >= conflicts.len()) {
        return Err("Invalid active conflict".into());
    }
    if let Batch::Remove(index, incoming) = op
        && !spans.0[index].includes(incoming)
    {
        return Err("This input is not part of the merge result".into());
    }
    let bom = if original.starts_with('\u{feff}') {
        3
    } else {
        0
    };
    if bom != 0 && !text.starts_with('\u{feff}') {
        return Err("The merge draft lost its byte order mark".into());
    }
    if original.len() > MAX_BYTES
        || text.len() > MAX_BYTES
        || original.contains('\0')
        || text.contains('\0')
    {
        return Err("Invalid merge input · text exceeds 2 MiB or contains NUL".into());
    }
    let reset = op == Batch::Reset;
    let mut result = Plan {
        text: String::with_capacity(if reset { original.len() } else { text.len() }),
        spans: Ranges(Vec::with_capacity(conflicts.len())),
        changed: 0,
        manual: 0,
        reset,
    };
    // Walk each source once in conflict order. Replacing by descending
    // offsets instead would be ambiguous when empty blocks share an anchor.
    let mut source_end: usize = 0;
    let mut draft_end: usize = 0;
    let mut budget = crate::merge_smart::Budget::default();
    for (i, (block, old)) in conflicts.iter().zip(&spans.0).enumerate() {
        if block.range.start < source_end.max(bom)
            || block.range.is_empty()
            || old.range.start < draft_end.max(bom)
        {
            return Err(INVALID.into());
        }
        let raw = original.get(block.range.clone()).ok_or(INVALID)?;
        let previous = text.get(old.range.clone()).ok_or(INVALID)?;
        let gap = if reset {
            &original[source_end..block.range.start]
        } else {
            &text[draft_end..old.range.start]
        };
        append(&mut result.text, gap)?;
        let start = result.text.len();
        let mut next = old.clone();
        match update(op, i, block, old) {
            Update::Keep => append(&mut result.text, previous)?,
            Update::Acknowledge(incoming) => {
                append(&mut result.text, previous)?;
                next.ignore(incoming, previous);
            }
            Update::Unresolved => {
                append(&mut result.text, block.base.as_deref().unwrap_or(raw))?;
                next = Resolution::pending(old.range.clone());
                next.choice = block.base.as_ref().map(|_| Choice::Base);
            }
            Update::Accept(choice) => {
                let replacement = if let Batch::SmartAll(incoming_first) = op {
                    budget
                        .combine(block, incoming_first)
                        .filter(|s| !has_markers(s))
                } else {
                    Some(block.replacement(choice)?)
                };
                if let Some(value) = replacement {
                    append(&mut result.text, &value)?;
                    next.decide(Some(choice), &value);
                } else {
                    append(&mut result.text, previous)?;
                }
            }
        }
        // A changed decision counts even when the chosen side is empty.
        // A shift due solely to an earlier block never does.
        if &next != old || &result.text[start..] != previous {
            result.changed += 1;
            result.manual += usize::from(old.manual && !next.manual);
        }
        next.range = start..result.text.len();
        result.spans.0.push(next);
        source_end = block.range.end;
        draft_end = old.range.end;
    }
    append(
        &mut result.text,
        if reset {
            &original[source_end..]
        } else {
            &text[draft_end..]
        },
    )?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct File {
        original: String,
        conflicts: Vec<Conflict>,
    }

    impl File {
        fn new(sides: &[(&str, Option<&str>, &str)]) -> Self {
            let mut original = String::from("\u{feff}head\r\n");
            let mut conflicts = Vec::new();
            for &(current, base, incoming) in sides {
                let start = original.len();
                original.push_str("<<<<<<< HEAD\r\n");
                original.push_str(current);
                if let Some(value) = base {
                    original.push_str("||||||| base\r\n");
                    original.push_str(value);
                }
                original.push_str("=======\n");
                original.push_str(incoming);
                original.push_str(">>>>>>> topic\n");
                conflicts.push(Conflict {
                    line: 2,
                    range: start..original.len(),
                    current: current.into(),
                    incoming: incoming.into(),
                    base: base.map(str::to_owned),
                    current_label: "HEAD".into(),
                    incoming_label: "topic".into(),
                });
            }
            original.push_str("tail\n");
            Self {
                original,
                conflicts,
            }
        }

        fn initial(&self) -> Plan {
            Plan {
                text: self.original.clone(),
                spans: Ranges(
                    self.conflicts
                        .iter()
                        .map(|c| Resolution::pending(c.range.clone()))
                        .collect(),
                ),
                changed: 0,
                manual: 0,
                reset: false,
            }
        }

        fn apply(&self, draft: &Plan, op: Batch) -> Result<Plan, String> {
            build(
                &self.original,
                &self.conflicts,
                &draft.text,
                &draft.spans,
                op,
            )
        }
    }

    #[test]
    fn additions_preserve_each_existing_order_and_do_not_repeat() {
        let file = File::new(&[("猫\r\n", None, "B\n"), ("C\n", None, "D\r\n")]);
        let first = file
            .apply(&file.initial(), Batch::ToggleCurrent(0))
            .unwrap();
        let next = file.apply(&first, Batch::AddIncoming).unwrap();
        assert_eq!(next.text, "\u{feff}head\r\n猫\r\nB\nD\r\ntail\n");
        let both = file.apply(&next, Batch::AddCurrent).unwrap();
        assert_eq!(both.changed, 1);
        assert_eq!(both.spans.0[0].choice, Some(Choice::Both));
        assert_eq!(both.spans.0[1].choice, Some(Choice::IncomingFirst));
        assert_eq!(both.text, "\u{feff}head\r\n猫\r\nB\nD\r\nC\ntail\n");
        for op in [Batch::AddCurrent, Batch::AddIncoming] {
            let again = file.apply(&both, op).unwrap();
            assert_eq!(again.changed, 0);
            assert_eq!(again.spans, both.spans);
            assert_eq!(again.text, both.text);
        }
    }

    #[test]
    fn toggle_removes_one_side_then_restores_unresolved_base_or_markers() {
        let file = File::new(&[("A\n", Some("base\n"), "B\n"), ("C\n", None, "D\n")]);
        let one = file.apply(&file.initial(), Batch::AddCurrent).unwrap();
        let both = file.apply(&one, Batch::ToggleIncoming(0)).unwrap();
        let incoming = file.apply(&both, Batch::ToggleCurrent(0)).unwrap();
        assert_eq!(incoming.spans.0[0].choice, Some(Choice::Incoming));
        let base = file.apply(&incoming, Batch::ToggleIncoming(0)).unwrap();
        assert_eq!(base.text, "\u{feff}head\r\nbase\nC\ntail\n");
        assert_eq!(base.spans.0[0].choice, Some(Choice::Base));
        assert!(!base.spans.0[0].resolved);
        let raw = file.apply(&base, Batch::ToggleCurrent(1)).unwrap();
        let second = &raw.spans.0[1];
        assert_eq!(
            &raw.text[second.range.clone()],
            &file.original[file.conflicts[1].range.clone()]
        );
        assert!(second.choice.is_none() && !second.manual && !second.resolved);
        let fixed = file.apply(&raw, Batch::UnresolvedIncoming).unwrap();
        assert_eq!(fixed.changed, 2);
        assert_eq!(fixed.text, "\u{feff}head\r\nB\nD\ntail\n");
    }

    #[test]
    fn colocated_empty_ranges_expand_in_conflict_order_and_count_state_only_changes() {
        let file = File::new(&[("", None, "one\n"), ("", None, "two\n"), ("", None, "")]);
        let empty = file.apply(&file.initial(), Batch::AddCurrent).unwrap();
        let at = "\u{feff}head\r\n".len();
        assert!(
            empty
                .spans
                .0
                .iter()
                .all(|s| s.range == (at..at) && s.resolved)
        );
        let expanded = file.apply(&empty, Batch::AddIncoming).unwrap();
        assert_eq!(expanded.changed, 3);
        assert_eq!(expanded.text, "\u{feff}head\r\none\ntwo\ntail\n");
        assert_eq!(expanded.spans.0[0].range, at..at + 4);
        assert_eq!(expanded.spans.0[1].range, at + 4..at + 8);
        assert_eq!(expanded.spans.0[2].range, at + 8..at + 8);
        let toggle = file.apply(&expanded, Batch::ToggleCurrent(2)).unwrap();
        assert_eq!(toggle.changed, 1);
        assert_eq!(toggle.text, expanded.text);
        assert_eq!(toggle.spans.0[2].choice, Some(Choice::Incoming));
    }

    #[test]
    fn unresolved_only_preserves_manual_success_and_context_while_add_counts_overwrites() {
        let file = File::new(&[("A\n", None, "B\n"), ("C\n", None, "D\n")]);
        let mut draft = file.initial();
        draft.text = "\u{feff}new\r\nhand\ncontext\n=======\nend".into();
        for (i, part) in ["hand\n", "=======\n"].into_iter().enumerate() {
            let at = draft.text.find(part).unwrap();
            let span = &mut draft.spans.0[i];
            span.range = at..at + part.len();
            span.manual = true;
            span.resolved = i == 0;
        }
        let fixed = file.apply(&draft, Batch::UnresolvedCurrent).unwrap();
        assert_eq!((fixed.changed, fixed.manual), (1, 1));
        assert_eq!(fixed.text, "\u{feff}new\r\nhand\ncontext\nC\nend");
        assert_eq!(fixed.spans.0[0], draft.spans.0[0]);
        let accepted = file.apply(&fixed, Batch::AddCurrent).unwrap();
        assert_eq!((accepted.changed, accepted.manual), (1, 1));
        assert_eq!(accepted.text, "\u{feff}new\r\nA\ncontext\nC\nend");
        assert!(accepted.spans.0.iter().all(|s| s.resolved && !s.manual));
        let reset = file.apply(&draft, Batch::Reset).unwrap();
        assert_eq!(reset.manual, 2);
        assert_eq!(reset.text, file.original);
    }

    #[test]
    fn reset_keeps_equal_edits_once_and_only_the_side_that_differs_from_base() {
        let file = File::new(&[
            ("same\n", None, "same\n"),
            ("base\n", Some("base\n"), "incoming\n"),
            ("current\n", Some("base\n"), "base\n"),
            ("ours\n", Some("base\n"), "theirs\n"),
            ("a\n", None, "b\n"),
        ]);
        let mut result = file.apply(&file.initial(), Batch::Reset).unwrap();
        let raw = &file.original[file.conflicts[4].range.clone()];
        assert_eq!(
            result.text,
            format!("\u{feff}head\r\nsame\nincoming\ncurrent\nbase\n{raw}tail\n")
        );
        assert_eq!(result.changed, 4);
        assert!(result.reset);
        assert_eq!(result.spans.0[0].choice, Some(Choice::Current));
        assert_eq!(result.spans.0[1].choice, Some(Choice::Incoming));
        assert_eq!(result.spans.0[2].choice, Some(Choice::Current));
        assert!(result.spans.0[..3].iter().all(|s| s.resolved));
        assert!(result.spans.0[3..].iter().all(|s| !s.resolved));
        result.text.push_str("manual context");
        let again = file.apply(&result, Batch::Reset).unwrap();
        assert_eq!(again.changed, 0);
        assert!(again.text.ends_with("tail\n"));
        assert_eq!(again.spans, result.spans);
    }

    #[test]
    fn reject_invalid_ranges_bad_bom_and_oversized_result_before_publication() {
        let file = File::new(&[("A\n", None, "B\n"), ("猫\n", None, "incoming\n")]);
        let mut draft = file.initial();
        assert!(file.apply(&draft, Batch::ToggleCurrent(2)).is_err());
        draft.spans.0.pop();
        assert!(file.apply(&draft, Batch::Reset).is_err());
        let mut draft = file.initial();
        draft.spans.0[1].range.start -= 1;
        assert!(file.apply(&draft, Batch::AddCurrent).is_err());
        let mut draft = file.initial();
        draft.spans.0[0].range.start = 0;
        assert!(file.apply(&draft, Batch::AddCurrent).is_err());
        draft.spans.0[0].range = 3..draft.text.find('猫').unwrap() + 1;
        assert!(file.apply(&draft, Batch::Reset).is_err());
        let mut draft = file.initial();
        draft.text.remove(0);
        assert!(
            file.apply(&draft, Batch::Reset)
                .unwrap_err()
                .contains("mark")
        );
        let mut draft = file.initial();
        draft.text = format!("\u{feff}{}", "x".repeat(MAX_BYTES - 3));
        for span in &mut draft.spans.0 {
            span.range = MAX_BYTES..MAX_BYTES;
        }
        assert!(
            file.apply(&draft, Batch::AddIncoming)
                .unwrap_err()
                .contains("2 MiB")
        );
        assert_eq!(draft.text.len(), MAX_BYTES);
    }

    #[test]
    fn smart_all_skips_unavailable_manual_and_already_resolved_blocks() {
        let file = File::new(&[
            ("甲乙\r\n", Some("甲甲\r\n"), "丙甲\r\n"),
            ("A\n", Some("B\n"), "C\n"),
            ("a\n", None, "b\n"),
            ("1\n", Some(""), "2\n"),
            ("M\n", Some(""), "N\n"),
            ("same\n", None, "same\n"),
        ]);
        let mut draft = file
            .apply(&file.initial(), Batch::ToggleCurrent(3))
            .unwrap();
        // The user touched an unresolved block without removing all markers.
        draft.spans.0[4].manual = true;
        let result = file.apply(&draft, Batch::SmartAll(false)).unwrap();
        assert_eq!((result.changed, result.manual), (2, 0));
        assert!(result.text.starts_with("\u{feff}head\r\n丙乙\r\n"));
        assert!(result.text.ends_with("same\ntail\n"));
        for i in [1, 2, 3, 4] {
            let old = &draft.spans.0[i];
            let new = &result.spans.0[i];
            assert_eq!(
                &draft.text[old.range.clone()],
                &result.text[new.range.clone()]
            );
            assert_eq!(new.choice, old.choice);
            assert_eq!(new.manual, old.manual);
            assert_eq!(new.resolved, old.resolved);
        }
        assert_eq!(
            file.apply(&result, Batch::SmartAll(true)).unwrap().changed,
            0
        );
        assert!(file.apply(&result, Batch::Smart(1, false)).is_err());
        assert!(file.apply(&result, Batch::Smart(2, false)).is_err());
        assert!(file.apply(&result, Batch::Smart(6, true)).is_err());
        let replace = file.apply(&result, Batch::Smart(4, true)).unwrap();
        assert_eq!((replace.changed, replace.manual), (1, 1));
        assert_eq!(&replace.text[replace.spans.0[4].range.clone()], "N\nM\n");
        assert!(replace.spans.0[4].resolved && !replace.spans.0[4].manual);
    }

    #[test]
    fn smart_counts_as_both_for_add_and_toggle_in_either_order() {
        let file = File::new(&[("aXb\n", Some("ab\n"), "aYb\n")]);
        for (first, expected, choice) in [
            (false, "aXYb\n", Choice::Smart),
            (true, "aYXb\n", Choice::SmartIncomingFirst),
        ] {
            let combined = file.apply(&file.initial(), Batch::SmartAll(first)).unwrap();
            assert_eq!(combined.spans.0[0].choice, Some(choice));
            assert_eq!(&combined.text[combined.spans.0[0].range.clone()], expected);
            for action in [Batch::AddIncoming, Batch::AddCurrent] {
                let repeated = file.apply(&combined, action).unwrap();
                assert_eq!(repeated.changed, 0);
                assert_eq!(repeated.text, combined.text);
                assert_eq!(repeated.spans, combined.spans);
            }
            let one = file.apply(&combined, Batch::ToggleCurrent(0)).unwrap();
            assert_eq!(one.spans.0[0].choice, Some(Choice::Incoming));
            let two = file.apply(&combined, Batch::ToggleIncoming(0)).unwrap();
            assert_eq!(two.spans.0[0].choice, Some(Choice::Current));
        }
    }

    #[test]
    fn ignored_sides_preserve_delimiters_and_are_not_reopened_by_pending_only_commands() {
        let file = File::new(&[("aXb\n", Some("ab\n"), "aYb\n")]);
        let draft = file.initial();
        let one = file.apply(&draft, Batch::Ignore(0, true)).unwrap();
        assert_eq!(one.text, draft.text);
        assert_eq!(one.spans.0[0].handled, [false, true]);
        assert!(!one.spans.0[0].resolved);
        assert_eq!((one.changed, one.manual), (1, 0));
        let repeated = file.apply(&one, Batch::Ignore(0, true)).unwrap();
        assert_eq!(repeated.changed, 0);
        assert_eq!(repeated.spans, one.spans);
        let both = file.apply(&one, Batch::Ignore(0, false)).unwrap();
        assert_eq!(both.text, draft.text);
        assert!(both.spans.0[0].is_handled());
        assert!(!both.spans.0[0].resolved);
        for op in [
            Batch::SmartAll(true),
            Batch::UnresolvedIncoming,
            Batch::UnresolvedCurrent,
        ] {
            let skipped = file.apply(&both, op).unwrap();
            assert_eq!(skipped.changed, 0);
            assert_eq!(skipped.spans, both.spans);
            assert_eq!(skipped.text, both.text);
        }
        let selected = file.apply(&both, Batch::Take(0, Choice::Smart)).unwrap();
        assert_eq!(selected.text, "\u{feff}head\r\naXYb\ntail\n");
        assert!(selected.spans.0[0].resolved && selected.spans.0[0].is_handled());
    }

    #[test]
    fn ignoring_short_manual_remnants_never_requests_an_overwrite_or_resolves_them() {
        let file = File::new(&[("a\n", Some("base\n"), "b\n")]);
        for value in [
            "<<< ours\n===\n>>> topic\n",
            "=====\r\n",
            "||| base\n",
            ">>>>>>> topic",
        ] {
            let mut draft = file.initial();
            let range = draft.spans.0[0].range.clone();
            draft.text.replace_range(range.clone(), value);
            draft.spans = draft
                .spans
                .edited(&draft.text, range, value.len(), 0, None)
                .unwrap();
            assert_eq!(draft.spans.0[0].handled, [false, false]);
            let one = file.apply(&draft, Batch::Ignore(0, false)).unwrap();
            let both = file.apply(&one, Batch::Ignore(0, true)).unwrap();
            assert_eq!((one.manual, both.manual), (0, 0));
            assert_eq!(both.text, draft.text);
            let span = &both.spans.0[0];
            assert_eq!(span.range, draft.spans.0[0].range);
            assert!(span.is_handled() && span.manual && !span.resolved);
            let take = file
                .apply(&both, Batch::Take(0, Choice::IncomingFirst))
                .unwrap();
            assert_eq!(take.manual, 1);
            assert!(take.spans.0[0].resolved && !take.spans.0[0].manual);
            assert_eq!(&take.text[take.spans.0[0].range.clone()], "b\na\n");
            assert_eq!(file.apply(&both, Batch::RestoreBase(0)).unwrap().manual, 1);
        }
    }

    #[test]
    fn restoring_or_acknowledging_empty_base_is_a_state_change_distinct_from_reset() {
        let file = File::new(&[("L\n", Some(""), "R\n"), ("X\n", Some(""), "Y\n")]);
        let reset = file.apply(&file.initial(), Batch::Reset).unwrap();
        assert_eq!(reset.spans.0[0].range, reset.spans.0[1].range);
        assert!(
            reset
                .spans
                .0
                .iter()
                .all(|s| s.handled == [false; 2] && !s.resolved)
        );
        let one = file.apply(&reset, Batch::Ignore(1, false)).unwrap();
        assert_eq!(one.spans.0[1].handled, [true, false]);
        assert!(!one.spans.0[1].resolved);
        let both = file.apply(&one, Batch::Ignore(1, true)).unwrap();
        assert_eq!(both.spans.0[0], reset.spans.0[0]);
        assert!(both.spans.0[1].resolved && both.spans.0[1].is_handled());
        let restored = file.apply(&both, Batch::RestoreBase(0)).unwrap();
        assert_eq!(restored.text, reset.text);
        assert_eq!(restored.changed, 1);
        assert!(
            restored
                .spans
                .0
                .iter()
                .all(|s| s.resolved && s.is_handled())
        );
        let again = file.apply(&restored, Batch::Reset).unwrap();
        assert_eq!(again.changed, 2);
        assert_eq!(again.spans, reset.spans);
    }

    #[test]
    fn removing_from_either_combination_preserves_the_other_side_then_accepts_base() {
        let file = File::new(&[("aXb\r\n", Some("ab\r\n"), "aYb\r\n")]);
        for choice in [
            Choice::Both,
            Choice::IncomingFirst,
            Choice::Smart,
            Choice::SmartIncomingFirst,
        ] {
            let both = file.apply(&file.initial(), Batch::Take(0, choice)).unwrap();
            assert!(both.spans.0[0].includes(true) && both.spans.0[0].includes(false));
            for incoming in [false, true] {
                let single = file.apply(&both, Batch::Remove(0, incoming)).unwrap();
                let span = &single.spans.0[0];
                assert!(!span.includes(incoming) && span.includes(!incoming));
                assert_eq!(
                    &single.text[span.range.clone()],
                    if incoming { "aXb\r\n" } else { "aYb\r\n" }
                );
                assert!(file.apply(&single, Batch::Remove(0, incoming)).is_err());
                let base = file.apply(&single, Batch::Remove(0, !incoming)).unwrap();
                let span = &base.spans.0[0];
                assert_eq!(&base.text[span.range.clone()], "ab\r\n");
                assert!(span.resolved && span.is_handled());
                assert!(!span.includes(false) && !span.includes(true));
                assert_eq!(span.choice, Some(Choice::Base));
            }
        }
    }

    #[test]
    fn no_ancestor_rejects_last_removal_but_toggle_can_reopen_markers() {
        let file = File::new(&[("", None, "right\n")]);
        let initial = file.initial();
        let both = file.apply(&initial, Batch::Take(0, Choice::Both)).unwrap();
        let left = file.apply(&both, Batch::Remove(0, true)).unwrap();
        assert!(left.spans.0[0].range.is_empty() && left.spans.0[0].resolved);
        for op in [
            Batch::Remove(0, false),
            Batch::RestoreBase(0),
            Batch::Take(0, Choice::Base),
        ] {
            assert!(file.apply(&left, op).is_err());
        }
        let reopened = file.apply(&left, Batch::ToggleCurrent(0)).unwrap();
        assert_eq!(reopened.text, initial.text);
        assert_eq!(reopened.spans, initial.spans);
    }

    #[test]
    fn every_single_target_is_validated_before_use() {
        let file = File::new(&[("left\n", None, "right\n")]);
        for op in [
            Batch::Ignore(1, true),
            Batch::Remove(1, false),
            Batch::RestoreBase(1),
            Batch::Take(1, Choice::Current),
            Batch::ToggleCurrent(1),
            Batch::ToggleIncoming(1),
            Batch::Smart(1, true),
        ] {
            assert_eq!(op.target(), Some(1));
            assert!(file.apply(&file.initial(), op).is_err());
        }
        for op in [
            Batch::Reset,
            Batch::AddCurrent,
            Batch::AddIncoming,
            Batch::SmartAll(false),
            Batch::UnresolvedCurrent,
            Batch::UnresolvedIncoming,
        ] {
            assert_eq!(op.target(), None);
        }
    }
}
