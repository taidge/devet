//! Scope headers for a particular editor view.
use crate::{
    folding::Folds,
    kernel::{Editor, ScreenRow},
    model::Document,
    outline::{self, Symbol},
};

const MAX_HEADERS: usize = 5;

/// Return physical header lines, outermost first, for a proposed screen-row
/// origin. No scrolling or fold state is changed. The overlay uses at most a
/// quarter of the visible rows (rounded to the nearest whole row).
pub fn headers(
    doc: &Document,
    ed: &Editor,
    symbols: &[Symbol],
    top: usize,
    visible: usize,
) -> Vec<usize> {
    let limit = (visible.saturating_add(2) / 4).min(MAX_HEADERS);
    if limit == 0 || top == 0 {
        return Vec::new();
    }

    // A split may be stale after an edit in the other pane. Build one
    // temporary projection for this call, not a fresh one for each slot.
    let mut fresh;
    let view = if ed.folds().current(doc) {
        ed
    } else {
        fresh = Editor::default();
        let (width, _) = ed.layout_key();
        fresh.configure_wrap(doc, (width != 0).then_some(width), ed.wrap_rules());
        &fresh
    };
    let mut pinned = Vec::new();
    for slot in 0..limit {
        // The first overlay obscures a row, so the next header is eligible
        // one row sooner. Conversely, reaching a scope's closing line in
        // this slot pushes it out, even if its parent can still stick.
        let Some(row) = view.screen_row(doc, top.saturating_add(slot)) else {
            break;
        };
        let Some(header) = next_header(view.folds(), symbols, row, &pinned, doc.text.len()) else {
            break;
        };
        pinned.push(header);
    }
    pinned
}

fn next_header(
    folds: &Folds,
    symbols: &[Symbol],
    row: ScreenRow,
    pinned: &[usize],
    bytes: usize,
) -> Option<usize> {
    let mut path = if symbols.is_empty() {
        folds.scope_path(row.line)
    } else {
        // The declaration can have attributes or a documentation prefix.
        // Pin the selection (identifier) line, not the start of the range.
        let mut path = outline::path(symbols, row.start);
        path.retain_mut(|index| {
            let symbol = &symbols[*index];
            if symbol.range.end > bytes || !symbol.range.contains(&symbol.target) {
                return false;
            }
            let start = folds.line_of(symbol.target);
            let end = folds.line_of(symbol.range.end);
            *index = start;
            end > start + 1
                && row.line < end
                && !folds.hidden(start)
                && !matches!(folds.marker(start), Some(n) if n > 0)
        });
        // Same-line children contribute their descendants but not another
        // copy of the enclosing declaration.
        path.dedup();
        path
    };
    // A wrapped continuation is already below the header's first screen
    // row. The first row itself is still visible and must not be duplicated.
    path.retain(|&line| line < row.line || line == row.line && !row.first);
    path.strip_prefix(pinned)?.first().copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;
    use std::ops::Range;

    const SOURCE: &str =
        "mod m {\n    fn f() {\n        a();\n        b();\n    }\n    tail();\n}\nend";

    fn fixture(text: &str) -> (Document, Editor) {
        let mut tabs = Tabs::default();
        tabs.open("file.rs".into(), text.into());
        let doc = tabs.docs.pop().unwrap();
        let mut ed = Editor::default();
        ed.resync(&doc);
        (doc, ed)
    }

    fn symbol(range: Range<usize>, target: usize, parent: Option<usize>) -> Symbol {
        Symbol {
            detail: String::new(),
            name: "test".into(),
            kind: 12,
            range,
            target,
            parent,
        }
    }

    fn scopes() -> Vec<Symbol> {
        let child = SOURCE.find("fn").unwrap();
        vec![
            symbol(0..SOURCE.rfind('}').unwrap() + 1, 4, None),
            symbol(child..SOURCE.find('}').unwrap() + 1, child + 3, Some(0)),
        ]
    }

    #[test]
    fn nested_slots_push_out_at_each_closing_line() {
        let (doc, ed) = fixture(SOURCE);
        assert_eq!(ed.folds().regions().collect::<Vec<_>>(), [(0, 5), (1, 3)]);
        let outline = scopes();
        for symbols in [outline.as_slice(), &[]] {
            assert!(headers(&doc, &ed, symbols, 0, 24).is_empty());
            assert_eq!(headers(&doc, &ed, symbols, 1, 24), [0, 1]);
            assert_eq!(headers(&doc, &ed, symbols, 2, 24), [0, 1]);
            assert_eq!(headers(&doc, &ed, symbols, 3, 24), [0]);
            assert_eq!(headers(&doc, &ed, symbols, 5, 24), [0]);
            assert!(headers(&doc, &ed, symbols, 6, 24).is_empty());
            assert!(headers(&doc, &ed, symbols, usize::MAX, 24).is_empty());
        }
        assert_eq!(ed.top, 0);
    }

    #[test]
    fn outline_uses_identifier_lines_and_keeps_grandchildren_on_duplicate_starts() {
        let prefix = "// 模块\n";
        let (doc, ed) = fixture(&format!("{prefix}{SOURCE}"));
        let mut symbols = scopes();
        for s in &mut symbols {
            s.range = s.range.start + prefix.len()..s.range.end + prefix.len();
            s.target += prefix.len();
        }
        let mut outer = symbols[0].clone();
        outer.range.start = 0;
        symbols[0].parent = Some(0);
        symbols[1].parent = Some(1);
        symbols.insert(0, outer);
        assert!(headers(&doc, &ed, &symbols, 1, 20).is_empty());
        assert_eq!(headers(&doc, &ed, &symbols, 2, 20), [1, 2]);
        // A nonempty semantic outline takes precedence over indentation.
        assert_eq!(headers(&doc, &ed, &symbols[..1], 2, 20), [1]);
    }

    #[test]
    fn collapsed_scopes_and_their_children_never_stick() {
        let (doc, mut ed) = fixture(SOURCE);
        let outline = scopes();
        assert!(ed.fold_at(&doc, 1, "fold"));
        for symbols in [outline.as_slice(), &[]] {
            assert_eq!(headers(&doc, &ed, symbols, 1, 24), [0]);
            assert_eq!(headers(&doc, &ed, symbols, 3, 24), [0]);
            assert!(headers(&doc, &ed, symbols, 4, 24).is_empty());
        }
        assert!(ed.fold_at(&doc, 0, "fold"));
        assert!(headers(&doc, &ed, &outline, 1, 24).is_empty());
        assert!(headers(&doc, &ed, &[], 1, 24).is_empty());
        assert!(ed.fold_at(&doc, 0, "unfoldAll"));
        assert_eq!(headers(&doc, &ed, &[], 1, 24), [0, 1]);
    }

    #[test]
    fn wrapped_header_and_last_body_continuation_use_screen_rows() {
        let (doc, mut ed) = fixture("fn very_long_name() {\n    abcdefghijklmnop\n}\n");
        ed.set_wrap(&doc, Some(8));
        assert!(!ed.screen_row(&doc, 1).unwrap().first);
        let close = ed.row_at(&doc, doc.text.find('}').unwrap());
        let scope = symbol(0..doc.text.find('}').unwrap() + 1, 3, None);
        for symbols in [std::slice::from_ref(&scope), &[]] {
            assert_eq!(headers(&doc, &ed, symbols, 1, 12), [0]);
            assert_eq!(headers(&doc, &ed, symbols, close - 1, 12), [0]);
            assert!(headers(&doc, &ed, symbols, close, 12).is_empty());
        }
        assert!(ed.fold_at(&doc, 0, "fold"));
        assert!(headers(&doc, &ed, &[scope], 1, 12).is_empty());
    }

    #[test]
    fn quarter_height_limit_rounds_and_caps_at_five() {
        let (doc, ed) = fixture(&format!("{}x\n{}", "a {\n".repeat(8), "}\n".repeat(8)));
        for (visible, limit) in [
            (0, 0),
            (1, 0),
            (2, 1),
            (5, 1),
            (6, 2),
            (14, 4),
            (18, 5),
            (100, 5),
        ] {
            assert_eq!(
                headers(&doc, &ed, &[], 1, visible),
                (0..limit).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn stale_split_and_ended_sibling_do_not_hide_an_outer_scope() {
        let (doc, _) = fixture("mod x {\nfn f() {\na\n}\nfn g() {\nb\nc\n}\n}\n");
        let ed = Editor::default();
        assert_eq!(headers(&doc, &ed, &[], 3, 20), [0]);
        assert_eq!(headers(&doc, &ed, &[], 4, 20), [0, 4]);
        assert!(!ed.folds().current(&doc));
    }
}
