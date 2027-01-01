//! Byte ranges in the editable merge result, including original line endings.
use crate::merge::{Choice, Merge, marker};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolution {
    pub range: Range<usize>,
    pub choice: Option<Choice>,
    pub manual: bool,
    /// Review state of Current and Incoming. Acknowledging a side alone
    /// never changes the draft or permits writing remaining delimiters.
    pub handled: [bool; 2],
    pub resolved: bool,
}
impl Resolution {
    pub(super) fn pending(range: Range<usize>) -> Self {
        Self {
            range,
            choice: None,
            manual: false,
            handled: [false; 2],
            resolved: false,
        }
    }

    pub fn is_handled(&self) -> bool {
        self.handled == [true; 2]
    }
    pub fn includes(&self, incoming: bool) -> bool {
        matches!(
            self.choice,
            Some(Choice::Both | Choice::IncomingFirst | Choice::Smart | Choice::SmartIncomingFirst)
        ) || self.choice
            == Some(if incoming {
                Choice::Incoming
            } else {
                Choice::Current
            })
    }

    pub(super) fn decide(&mut self, choice: Option<Choice>, text: &str) {
        self.choice = choice;
        self.manual = false;
        self.handled = [choice.is_some(); 2];
        self.resolved = self.is_handled() && !has_markers(text);
    }

    pub(super) fn ignore(&mut self, incoming: bool, text: &str) {
        let side = usize::from(incoming);
        if self.handled[side] {
            return;
        }
        self.handled[side] = true;
        // A manually edited block can contain just one short delimiter or
        // separator. A trusted Base can itself contain a Markdown underline.
        self.resolved = self.is_handled()
            && if self.manual || self.choice.is_none() {
                delimiters(text).next().is_none()
            } else {
                !has_markers(text)
            };
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ranges(pub Vec<Resolution>);

fn delimiters(text: &str) -> impl Iterator<Item = (u8, usize)> + '_ {
    text.strip_prefix('\u{feff}')
        .unwrap_or(text)
        .split(['\r', '\n'])
        .filter_map(|line| {
            marker(line.trim_start_matches([' ', '\t'])).map(|(kind, width, _)| (kind, width))
        })
}

/// Final check for pasted markers anywhere in the result. Outside a tracked
/// conflict, a lone equals line can be a Markdown heading underline, and
/// short ">>>" lines can be examples. Require a matching short opener.
pub fn has_markers(text: &str) -> bool {
    let mut short_open = [false; 7];
    for (kind, width) in delimiters(text) {
        if width >= 7 {
            if kind != b'=' {
                return true;
            }
        } else if kind == b'<' {
            short_open[width] = true;
        } else if short_open[width] {
            return true;
        }
    }
    false
}

impl Ranges {
    pub fn new(file: &Merge) -> Self {
        Self(
            file.conflicts
                .iter()
                .map(|c| Resolution::pending(c.range.clone()))
                .collect(),
        )
    }

    /// Map a single raw UTF-8 splice. The first touched conflict owns the
    /// replacement, while later conflicts keep only their surviving suffix.
    /// This leaves even fully deleted conflicts addressable for Reset.
    pub fn edited(
        &self,
        after: &str,
        old: Range<usize>,
        inserted: usize,
        active: usize,
        decision: Option<Option<Choice>>,
    ) -> Result<Self, String> {
        const INVALID: &str = "Invalid merge edit range";
        let new_end = old.start.checked_add(inserted).ok_or(INVALID)?;
        if old.start > old.end || after.get(old.start..new_end).is_none() {
            return Err(INVALID.into());
        }
        let old_len = old.end.checked_add(after.len() - new_end).ok_or(INVALID)?;
        let selected = &self.0.get(active).ok_or("Invalid active conflict")?.range;
        let owner = if decision.is_some() {
            if selected != &old {
                return Err("Merge choice no longer matches the active conflict".into());
            }
            Some(active)
        } else if old.is_empty()
            && (selected.start..=selected.end).contains(&old.start)
            && (selected.is_empty()
                || old.start != selected.end
                || !after[..old.start].ends_with(['\r', '\n']))
        {
            // Prefer the active block at an insertion boundary, including
            // several empty blocks anchored at the same byte. The start of
            // the following context line is independent of this decision.
            Some(active)
        } else {
            self.0
                .iter()
                .position(|item| item.range.start < old.end && item.range.end > old.start)
        };
        let mut result = Vec::with_capacity(self.0.len());
        let mut previous_end = 0;
        for (index, item) in self.0.iter().enumerate() {
            let range = &item.range;
            if range.start < previous_end || range.start > range.end || range.end > old_len {
                return Err(INVALID.into());
            }
            previous_end = range.end;
            let mut mapped = item.clone();
            let before = if old.is_empty()
                && let Some(owner) = owner
            {
                index < owner
            } else {
                range.end <= old.start
            };
            if !before {
                // Both additions are bounded by after.len() via old_len.
                let start = if owner == Some(index) {
                    range.start.min(old.start)
                } else {
                    new_end + range.start.saturating_sub(old.end)
                };
                let end = new_end + range.end.saturating_sub(old.end);
                mapped.range = start..end;
            }
            let text = after.get(mapped.range.clone()).ok_or(INVALID)?;
            let touched = !before && (owner == Some(index) || range.start < old.end);
            if touched {
                if let Some(choice) = decision {
                    mapped.decide(choice, text);
                } else if !old.is_empty() || inserted != 0 {
                    mapped.choice = None;
                    mapped.manual = true;
                    // Inside a hand-edited block even a lone separator or
                    // a short custom diff3 marker may be all that remains.
                    mapped.resolved = delimiters(text).next().is_none();
                    mapped.handled = [mapped.resolved; 2];
                }
            }
            result.push(mapped);
        }
        Ok(Self(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: &str = "<<<<<<< HEAD\r\n猫\r\n||||||| base\r\nold\r\n=======\r\n>>>>>>> topic\r\n";

    fn blocks<const N: usize>(ranges: [Range<usize>; N]) -> Ranges {
        Ranges(ranges.into_iter().map(Resolution::pending).collect())
    }

    #[test]
    fn decisions_and_reset_keep_repeated_blocks_bom_and_line_endings() {
        let original = format!("\u{feff}{BLOCK}gap\n{BLOCK}");
        let second = original.len() - BLOCK.len();
        let initial = blocks([3..3 + BLOCK.len(), second..original.len()]);
        let after = format!("\u{feff}猫\r\ngap\n{BLOCK}");
        let chosen = initial
            .edited(
                &after,
                initial.0[0].range.clone(),
                "猫\r\n".len(),
                0,
                Some(Some(Choice::Current)),
            )
            .unwrap();
        assert_eq!(&after[chosen.0[0].range.clone()], "猫\r\n");
        assert_eq!(&after[chosen.0[1].range.clone()], BLOCK);
        assert!(chosen.0[0].resolved && !chosen.0[0].manual);
        assert!(!chosen.0[1].resolved);
        let reset = chosen
            .edited(
                &original,
                chosen.0[0].range.clone(),
                BLOCK.len(),
                0,
                Some(None),
            )
            .unwrap();
        assert_eq!(reset, initial);
        let prefixed = format!("\u{feff}标题\n猫\r\ngap\n{BLOCK}");
        let moved = chosen
            .edited(&prefixed, 3..3, "标题\n".len(), 1, None)
            .unwrap();
        assert_eq!(moved.0[0].choice, Some(Choice::Current));
        assert_eq!(&prefixed[moved.0[0].range.clone()], "猫\r\n");
        assert_eq!(&prefixed[moved.0[1].range.clone()], BLOCK);
    }

    #[test]
    fn empty_choices_share_an_anchor_but_insertion_belongs_only_to_active() {
        let initial = blocks([0..BLOCK.len(), BLOCK.len()..2 * BLOCK.len()]);
        let empty = Some(Some(Choice::Incoming));
        let one = initial.edited(BLOCK, 0..BLOCK.len(), 0, 0, empty).unwrap();
        let two = one.edited("", 0..BLOCK.len(), 0, 1, empty).unwrap();
        assert!(two.0.iter().all(|c| c.range == (0..0) && c.resolved));
        let typed = two.edited("🦀", 0..0, 4, 1, None).unwrap();
        assert_eq!(typed.0[0], two.0[0]);
        assert_eq!(typed.0[1].range, 0..4);
        assert!(typed.0[1].manual && typed.0[1].resolved && typed.0[1].choice.is_none());
        let right = format!("{BLOCK}🦀");
        let reset = typed
            .edited(&right, 0..0, BLOCK.len(), 0, Some(None))
            .unwrap();
        assert!(!reset.0[0].resolved && !reset.0[0].manual);
        assert_eq!(&right[reset.0[1].range.clone()], "🦀");
        let insert_left = two.edited("L", 0..0, 1, 0, None).unwrap();
        assert_eq!(insert_left.0[0].range, 0..1);
        assert_eq!(insert_left.0[1].range, 1..1);
        assert_eq!(insert_left.0[1].choice, Some(Choice::Incoming));
    }

    #[test]
    fn cross_block_replacement_keeps_each_surviving_fragment_once() {
        // AAA<>BBB<>CCC -> A猫C
        let before = blocks([0..3, 5..8, 10..13]);
        let after = before.edited("A猫C", 1..12, 3, 2, None).unwrap();
        assert_eq!(after.0[0].range, 0..4);
        assert_eq!(after.0[1].range, 4..4);
        assert_eq!(after.0[2].range, 4..5);
        assert!(after.0.iter().all(|c| c.manual && c.resolved));
        let restored = format!("A猫{BLOCK}C");
        let mapped = after
            .edited(&restored, 4..4, BLOCK.len(), 1, Some(None))
            .unwrap();
        assert_eq!(&restored[mapped.0[0].range.clone()], "A猫");
        assert_eq!(&restored[mapped.0[1].range.clone()], BLOCK);
        assert_eq!(&restored[mapped.0[2].range.clone()], "C");
        let cleared = mapped.edited("", 0..restored.len(), 0, 0, None).unwrap();
        assert!(
            cleared
                .0
                .iter()
                .all(|c| c.range == (0..0) && c.manual && c.resolved)
        );
    }

    #[test]
    fn residual_delimiters_inside_a_hand_edited_block_still_need_resolution() {
        let initial = blocks([0..BLOCK.len()]);
        for fragment in [
            "<<<<<<< HEAD",
            "||||||| base\r\n",
            "=======\n",
            ">>>>>>> topic",
            "=====",
        ] {
            let changed = initial
                .edited(fragment, 0..BLOCK.len(), fragment.len(), 0, None)
                .unwrap();
            assert!(changed.0[0].manual && !changed.0[0].resolved, "{fragment}");
            let fixed = changed
                .edited("🍎\n", 0..fragment.len(), 5, 0, None)
                .unwrap();
            assert!(fixed.0[0].resolved && fixed.0[0].manual);
        }
        let both = initial
            .edited("a\nb\n", 0..BLOCK.len(), 4, 0, Some(Some(Choice::Both)))
            .unwrap();
        let manual = both.edited("a\nç\n", 2..3, 2, 0, None).unwrap();
        assert!(manual.0[0].manual && manual.0[0].choice.is_none() && manual.0[0].resolved);
    }

    #[test]
    fn whole_document_check_respects_marker_syntax_and_markdown() {
        for text in [
            BLOCK,
            "\u{feff}<<<<<<< HEAD",
            "old\r||||||| base",
            "  >>>>>>>> branch",
            "<<< a\n===\n>>> b",
        ] {
            assert!(has_markers(text), "{text:?}");
        }
        for text in [
            "",
            "Title\n========\n",
            "let help = \"<<<<<<< HEAD\";",
            "a >>>>>>> b",
            ">>> prompt",
            "======== not a separator",
            "<<<<<<<example",
        ] {
            assert!(!has_markers(text), "{text:?}");
        }
    }

    #[test]
    fn rejects_stale_decisions_and_invalid_or_overlapping_byte_ranges() {
        let state = blocks([0..1, 2..3]);
        assert!(
            state
                .edited("abc", 0..1, 1, 1, Some(Some(Choice::Base)))
                .is_err()
        );
        assert!(state.edited("abc", 3..3, 0, 2, None).is_err());
        assert!(state.edited("abc", 1..1, usize::MAX, 0, None).is_err());
        assert!(state.edited("猫", 1..1, 0, 0, None).is_err());
        assert!(state.edited("a", 0..1, 1, 0, None).is_err());
        assert!(
            blocks([0..2, 1..3])
                .edited("abc", 0..0, 0, 0, None)
                .is_err()
        );
    }

    #[test]
    fn every_splice_across_touching_and_empty_blocks_stays_ordered() {
        let before = blocks([0..2, 2..2, 2..4, 5..5, 6..8]);
        for active in 0..before.0.len() {
            for start in 0..=8 {
                for end in start..=8 {
                    for replacement in ["", "猫\r\n"] {
                        let mut text = "01234567".to_owned();
                        text.replace_range(start..end, replacement);
                        let mapped = before
                            .edited(&text, start..end, replacement.len(), active, None)
                            .unwrap();
                        let mut last = 0;
                        for item in mapped.0 {
                            assert!(last <= item.range.start);
                            assert!(text.get(item.range.clone()).is_some());
                            last = item.range.end;
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn manual_edits_recompute_just_the_touched_reviews_and_preserve_other_ignores() {
        let mut draft = blocks([0..BLOCK.len(), BLOCK.len()..2 * BLOCK.len()]);
        draft.0[1].ignore(true, BLOCK);
        let edited = format!("first\r\n{BLOCK}");
        let first = draft.edited(&edited, 0..BLOCK.len(), 7, 0, None).unwrap();
        assert!(first.0[0].is_handled() && first.0[0].manual && first.0[0].resolved);
        assert_eq!(first.0[1].handled, [false, true]);
        let partial = first
            .edited("first\r\n===\n", first.0[1].range.clone(), 4, 1, None)
            .unwrap();
        assert_eq!(partial.0[1].handled, [false; 2]);
        assert!(!partial.0[1].resolved);
        let empty = partial.edited("", 0..11, 0, 0, None).unwrap();
        assert!(
            empty
                .0
                .iter()
                .all(|s| s.is_handled() && s.resolved && s.range.is_empty())
        );
    }

    #[test]
    fn explicit_choice_handles_both_sides_while_reopening_clears_review() {
        let initial = blocks([0..BLOCK.len()]);
        let chosen = initial
            .edited("", 0..BLOCK.len(), 0, 0, Some(Some(Choice::Current)))
            .unwrap();
        assert!(chosen.0[0].is_handled() && chosen.0[0].includes(false));
        assert!(!chosen.0[0].includes(true));
        let reopened = chosen
            .edited(BLOCK, 0..0, BLOCK.len(), 0, Some(None))
            .unwrap();
        assert_eq!(reopened, initial);
        let marked = initial
            .edited(
                BLOCK,
                0..BLOCK.len(),
                BLOCK.len(),
                0,
                Some(Some(Choice::Both)),
            )
            .unwrap();
        assert!(marked.0[0].is_handled() && !marked.0[0].resolved);
    }
}
