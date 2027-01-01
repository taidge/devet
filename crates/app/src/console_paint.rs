//! Byte ranges for one console field. The source link and output text are
//! separate fields, so neither needs artificial offsets in the renderer.
use crate::dap::{ConsoleColor, ConsoleSpan, ConsoleStyle};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub range: Range<usize>,
    pub style: ConsoleStyle,
    pub hit: bool,
    pub current: bool,
}

/// Search establishes the minimum number of nodes. ANSI can subdivide those
/// nodes, but cannot consume a search stop. A renderer must mask hidden text
/// even when hit/current override the usual foreground and background.
pub fn runs(
    content: &str,
    spans: &[ConsoleSpan],
    highlights: &[Range<usize>],
    current: Option<&Range<usize>>,
    budget: usize,
) -> Vec<Run> {
    let mut plain = Vec::new();
    let mut at = 0;
    for range in highlights {
        if range.start < at || range.is_empty() || content.get(range.clone()).is_none() {
            continue;
        }
        push(
            &mut plain,
            at..range.start,
            ConsoleStyle::default(),
            false,
            false,
        );
        // A fuzzy match is one stop covering several disjoint painted runs.
        let selected = current.is_some_and(|c| c.start <= range.start && range.end <= c.end);
        push(
            &mut plain,
            range.clone(),
            ConsoleStyle::default(),
            true,
            selected,
        );
        at = range.end;
    }
    push(
        &mut plain,
        at..content.len(),
        ConsoleStyle::default(),
        false,
        false,
    );
    if plain.is_empty() || spans.is_empty() {
        return plain;
    }

    // Protocol spans are sparse, ordered, and disjoint. Never slice invalid
    // UTF-8 or accidentally expose a concealed range on malformed input.
    let mut end = 0;
    let valid = spans.iter().all(|span| {
        let r = &span.range;
        let ok = end <= r.start && !r.is_empty() && content.get(r.clone()).is_some();
        end = r.end;
        ok
    });
    let limit = plain.len().saturating_add(budget);
    if budget != 0
        && valid
        && let Some(painted) = overlay(&plain, spans, limit, false)
    {
        return painted;
    }
    if !spans.iter().any(|span| span.style.hidden) {
        return plain;
    }
    // Preserve precise concealment before resorting to a coarser mask.
    if budget != 0
        && valid
        && let Some(masked) = overlay(&plain, spans, limit, true)
    {
        return masked;
    }
    for span in spans
        .iter()
        .filter(|s| s.style.hidden && !s.range.is_empty())
    {
        let first = plain.partition_point(|r| r.range.end <= span.range.start);
        for run in plain[first..]
            .iter_mut()
            .take_while(|r| r.range.start < span.range.end)
        {
            run.style.hidden = true;
        }
    }
    plain
}

fn push(out: &mut Vec<Run>, range: Range<usize>, style: ConsoleStyle, hit: bool, current: bool) {
    if range.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.style == style
        && last.hit == hit
        && last.current == current
    {
        last.range.end = range.end;
    } else {
        out.push(Run {
            range,
            style,
            hit,
            current,
        });
    }
}

// Sweep both sorted lists once. Stop at the first over-budget run rather
// than materializing every style change on a densely colored line.
fn overlay(
    plain: &[Run],
    spans: &[ConsoleSpan],
    limit: usize,
    masks_only: bool,
) -> Option<Vec<Run>> {
    let mut styles = spans
        .iter()
        .filter(|s| !masks_only || s.style.hidden)
        .peekable();
    let mut out = Vec::with_capacity(plain.len());
    for run in plain {
        let mut start = run.range.start;
        while start < run.range.end {
            let mut end = run.range.end;
            let mut style = ConsoleStyle::default();
            if let Some(span) = styles.peek() {
                if span.range.start > start {
                    end = end.min(span.range.start);
                } else {
                    end = end.min(span.range.end);
                    if masks_only {
                        style.hidden = true;
                    } else {
                        style = span.style;
                    }
                    if end == span.range.end {
                        styles.next();
                    }
                }
            }
            push(&mut out, start..end, style, run.hit, run.current);
            if out.len() > limit {
                return None;
            }
            start = end;
        }
    }
    Some(out)
}

/// Same 16 theme colors, xterm cube and grayscale ramp as the terminal.
pub fn rgb(color: ConsoleColor) -> (u8, u8, u8) {
    match color {
        ConsoleColor::Rgb(r, g, b) => (r, g, b),
        ConsoleColor::Indexed(i) => devet_terminal::indexed_rgb(i),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ConsoleColor::{Indexed, Rgb};

    fn span(range: Range<usize>, index: u8, hidden: bool) -> ConsoleSpan {
        ConsoleSpan {
            range,
            style: ConsoleStyle {
                foreground: Some(Indexed(index)),
                hidden,
                ..Default::default()
            },
        }
    }

    fn check_partition(content: &str, runs: &[Run]) {
        let mut start = 0;
        for run in runs {
            assert_eq!(run.range.start, start);
            assert!(!run.range.is_empty());
            assert!(content.get(run.range.clone()).is_some());
            assert!(!run.current || run.hit);
            start = run.range.end;
        }
        assert_eq!(start, content.len());
    }

    #[test]
    fn sparse_styles_split_unicode_search_hits_without_losing_their_focus() {
        let text = "a界bcδz";
        let mut spans = [span(1..5, 1, false), span(5..8, 2, false)];
        spans[0].style.inverse = true;
        spans[0].style.underline_color = Some(Rgb(12, 13, 14));
        spans[1].style.italic = true;
        let painted = runs(text, &spans, &[0..1, 4..6], Some(&(4..6)), 2);
        check_partition(text, &painted);
        assert_eq!(
            painted
                .iter()
                .map(|r| (&text[r.range.clone()], r.hit, r.current))
                .collect::<Vec<_>>(),
            [
                ("a", true, false),
                ("界", false, false),
                ("b", true, true),
                ("c", true, true),
                ("δ", false, false),
                ("z", false, false)
            ]
        );
        assert_eq!(painted[2].style, spans[0].style);
        assert_eq!(painted[3].style, spans[1].style);
        assert_eq!(painted[5].style, ConsoleStyle::default());
    }

    #[test]
    fn fuzzy_current_only_includes_matched_segments_even_without_ansi_budget() {
        let text = "a.b.c.d";
        let spans = [span(1..5, 5, false), span(6..7, 7, false)];
        for budget in [0, 1, 48] {
            let painted = runs(
                text,
                &spans,
                &[0..1, 2..3, 4..5, 6..7],
                Some(&(2..7)),
                budget,
            );
            check_partition(text, &painted);
            assert_eq!(
                painted
                    .iter()
                    .filter(|r| r.current)
                    .map(|r| r.range.clone())
                    .collect::<Vec<_>>(),
                [2..3, 4..5, 6..7]
            );
            assert!(painted[0].hit && !painted[0].current);
            assert_eq!(
                painted[3].style.foreground,
                (budget != 0).then_some(Indexed(5))
            );
        }
    }

    #[test]
    fn adjacent_styles_combine_but_current_remains_distinct_from_another_hit() {
        let spans = [
            span(0..1, 3, false),
            span(1..2, 3, false),
            span(2..4, 3, false),
        ];
        let painted = runs("abcd", &spans, &[0..1, 1..2, 2..4], Some(&(2..4)), 1);
        assert_eq!(painted.len(), 2);
        assert_eq!(painted[0].range, 0..2);
        assert_eq!(painted[1].range, 2..4);
        assert!(painted.iter().all(|r| r.hit && r.style == spans[0].style));
        assert!(!painted[0].current && painted[1].current);
        assert!(runs("", &[], &[], None, 0).is_empty());
    }

    #[test]
    fn concealment_survives_style_overflow_and_zero_budget_on_the_current_match() {
        let text = "psecretq";
        let spans = [
            span(0..1, 1, false),
            span(1..3, 2, true),
            span(3..5, 3, true),
            span(5..7, 4, true),
            span(7..8, 5, false),
        ];
        let painted = runs(text, &spans, &[], None, 2);
        assert_eq!(painted.len(), 3);
        assert_eq!(painted[1].range, 1..7);
        assert!(painted[1].style.hidden);
        assert!(!painted[0].style.hidden && !painted[2].style.hidden);
        for budget in [0, 1, 2, 8] {
            let painted = runs(text, &spans, &[0..1, 3..5], Some(&(3..5)), budget);
            check_partition(text, &painted);
            assert!(painted.len() <= 4 + budget);
            assert!(!painted[0].style.hidden);
            assert!(painted.iter().any(|r| r.current && r.style.hidden));
            assert!(
                painted
                    .iter()
                    .filter(|r| r.range.start < 7 && r.range.end > 1)
                    .all(|r| r.style.hidden)
            );
        }
    }

    #[test]
    fn invalid_utf8_boundaries_cannot_expose_a_hidden_character() {
        let painted = runs(
            "a🦀b",
            &[span(2..4, 1, true)],
            &[0..1, 1..5, 5..6],
            Some(&(1..5)),
            10,
        );
        check_partition("a🦀b", &painted);
        assert_eq!(painted.len(), 3);
        assert!(painted[1].current && painted[1].style.hidden);
        assert!(!painted[0].style.hidden && !painted[2].style.hidden);
    }

    #[test]
    fn dense_styles_cannot_displace_search_or_truncate_the_line() {
        let content = "界".repeat(1024);
        let spans: Vec<_> = (0..1024)
            .map(|i| span(i * 3..i * 3 + 3, i as u8, i == 1023))
            .collect();
        let hits: Vec<_> = (0..32).map(|i| i * 90..i * 90 + 6).collect();
        let plain = runs(&content, &[], &hits, hits.last(), 0);
        for budget in [0, 1, 48, usize::MAX] {
            let painted = runs(&content, &spans, &hits, hits.last(), budget);
            check_partition(&content, &painted);
            assert!(painted.len() <= plain.len().saturating_add(budget));
            assert!(painted.last().unwrap().style.hidden);
            assert_eq!(
                painted
                    .iter()
                    .filter(|r| r.hit)
                    .map(|r| r.range.len())
                    .sum::<usize>(),
                32 * 6
            );
            assert_eq!(
                painted
                    .iter()
                    .filter(|r| r.current)
                    .map(|r| r.range.len())
                    .sum::<usize>(),
                6
            );
        }
    }

    #[test]
    fn color_values_match_terminal_theme_cube_grayscale_and_true_color() {
        assert_eq!(rgb(Indexed(1)), (0xee, 0x78, 0x84));
        assert_eq!(rgb(Indexed(8)), (0x78, 0x84, 0x9a));
        assert_eq!(rgb(Indexed(15)), (255, 255, 255));
        assert_eq!(rgb(Indexed(16)), (0, 0, 0));
        assert_eq!(rgb(Indexed(67)), (95, 135, 175));
        assert_eq!(rgb(Indexed(231)), (255, 255, 255));
        assert_eq!(rgb(Indexed(232)), (8, 8, 8));
        assert_eq!(rgb(Indexed(255)), (238, 238, 238));
        assert_eq!(rgb(Rgb(7, 8, 9)), (7, 8, 9));
    }
}
