use super::*;
use crate::model::Tabs;

fn fixture(raw: &str) -> (Editor, Document) {
    let mut tabs = Tabs::default();
    tabs.open("sample.main.rs".into(), raw.into());
    let doc = tabs.docs.pop().unwrap();
    let mut editor = Editor::default();
    editor.set_head(doc.text.len(), false);
    (editor, doc)
}

#[test]
fn tab_order_mirrors_and_explicit_final_position_use_bytes() {
    let (mut ed, mut doc) = fixture("🦀 ");
    ed.insert_snippet(&mut doc, "$3 ${1:猫} ${3:yes} $1 $0!")
        .unwrap();
    assert_eq!(doc.text, "🦀 yes 猫 yes 猫 !");
    assert_eq!(ed.selected(&doc), "猫");
    let active: Vec<_> = ed
        .snippet_ranges(&doc)
        .into_iter()
        .filter_map(|(r, on)| on.then_some(&doc.text[r]))
        .collect();
    assert_eq!(active, ["猫", "猫"]);
    ed.type_text(&mut doc, "a");
    ed.insert(&mut doc, "👩‍💻");
    assert_eq!(doc.text, "🦀 yes a👩‍💻 yes a👩‍💻 !");
    ed.backspace(&mut doc);
    assert_eq!(doc.text, "🦀 yes a yes a !");
    assert!(ed.snippet_step(&doc, false));
    assert_eq!(ed.selected(&doc), "yes");
    assert!(ed.snippet_step(&doc, true));
    assert_eq!(ed.selected(&doc), "a");
    assert!(ed.snippet_step(&doc, false));
    ed.delete(&mut doc);
    assert_eq!(doc.text, "🦀  a  a !");
    assert!(ed.snippet_step(&doc, false));
    assert!(!ed.snippet_active(&doc));
    assert_eq!(ed.head, doc.text.find('!').unwrap());
}

#[test]
fn adjacent_empty_stops_and_implicit_end_keep_their_order() {
    let (mut ed, mut doc) = fixture("");
    ed.insert_snippet(&mut doc, "$1$2$1.").unwrap();
    ed.type_text(&mut doc, "x");
    assert_eq!(doc.text, "xx.");
    assert!(ed.snippet_step(&doc, false));
    ed.type_text(&mut doc, "y");
    assert_eq!(doc.text, "xyx.");
    ed.snippet_step(&doc, false);
    assert_eq!(ed.head, 4);
    assert!(!ed.snippet_active(&doc));
    ed.insert_snippet(&mut doc, "($0)").unwrap();
    assert_eq!(ed.head, 5);
    assert!(!ed.snippet_active(&doc));
}

#[test]
fn nested_defaults_remain_live_unless_overwritten() {
    let (mut ed, mut doc) = fixture("");
    ed.insert_snippet(&mut doc, "${1:fn ${2:name}()} = $1; ${3:end}")
        .unwrap();
    assert_eq!(ed.selected(&doc), "fn name()");
    ed.set_head(0, false);
    ed.insert(&mut doc, "pub ");
    ed.snippet_step(&doc, false);
    assert_eq!(ed.selected(&doc), "name");
    ed.insert(&mut doc, "run");
    assert_eq!(doc.text, "pub fn run() = pub fn run(); end");
    ed.snippet_step(&doc, true);
    assert_eq!(ed.selected(&doc), "pub fn run()");
    ed.insert(&mut doc, "other");
    ed.snippet_step(&doc, false);
    assert_eq!(ed.selected(&doc), "end");
    assert_eq!(doc.text, "other = other; end");
}

#[test]
fn choices_cycle_both_directions_escapes_and_regex_transforms_follow_the_value() {
    let (mut ed, mut doc) = fixture("");
    ed.insert_snippet(
        &mut doc,
        r"${1|a\,b,c\|d,é|} $1 ${1/(.+)/${1:/upcase}/} \$1 \} \\",
    )
    .unwrap();
    assert_eq!(doc.text, r"a,b a,b A,B $1 } \");
    assert!(ed.snippet_cycle(&mut doc, false));
    assert_eq!(ed.selected(&doc), "c|d");
    assert_eq!(doc.text, r"c|d c|d C|D $1 } \");
    ed.snippet_cycle(&mut doc, true);
    ed.snippet_cycle(&mut doc, true);
    assert_eq!(ed.selected(&doc), "é");
    assert_eq!(doc.text, r"é é É $1 } \");
    ed.undo(&mut doc);
    assert_eq!(doc.text, r"a,b a,b A,B $1 } \");
    assert!(!ed.snippet_active(&doc));
}

#[test]
fn variables_indentation_and_transformed_prefix_relocate_the_active_stop() {
    let (mut ed, mut doc) = fixture("line\r\n  word");
    let start = doc.text.find("word").unwrap();
    ed.set_head(start, false);
    ed.set_head(doc.text.len(), true);
    ed.insert_snippet(&mut doc,
        "${TM_FILENAME/(.*)\\..+$/$1/} $TM_FILENAME_BASE $TM_LINE_NUMBER $TM_SELECTED_TEXT\n${UNKNOWN:${1/(.*)/${1:/pascalcase}/}} ${1:hello_world}").unwrap();
    assert_eq!(
        doc.disk_text(),
        "line\r\n  sample.main sample.main 2 word\r\n  HelloWorld hello_world"
    );
    ed.insert(&mut doc, "test_value");
    assert!(doc.text.ends_with("TestValue test_value"));
    assert_eq!(ed.head, doc.text.len());
    ed.insert(&mut doc, "s");
    assert!(doc.text.ends_with("TestValues test_values"));
    ed.undo(&mut doc);
    assert!(doc.text.ends_with("TestValue test_value"));
    ed.undo(&mut doc);
    ed.undo(&mut doc);
    assert_eq!(doc.text, "line\n  word");
    assert_eq!(ed.selected(&doc), "word");
}

#[test]
fn regex_flags_conditions_and_forward_references() {
    let (mut ed, mut doc) = fixture("");
    ed.insert_snippet(&mut doc, r"${1/(a)?b/${1:?hit:miss}/gi}:${1:Ab b}")
        .unwrap();
    assert_eq!(doc.text, "hit miss:Ab b");
    ed.insert(&mut doc, "ab ab");
    assert_eq!(doc.text, "hit hit:ab ab");
    assert_eq!(ed.head, doc.text.len());
}

#[test]
fn stale_sessions_do_not_leak_across_views_or_outside_the_active_field() {
    let (mut ed, mut doc) = fixture("");
    ed.insert_snippet(&mut doc, "(${1:x}+$1)").unwrap();
    let mut peer = Editor::default();
    ed.swap_view(&mut peer);
    assert!(!ed.snippet_active(&doc));
    assert!(peer.snippet_active(&doc));
    ed.set_head(0, false);
    ed.insert(&mut doc, "!");
    assert!(!peer.snippet_active(&doc));
    assert!(peer.snippet_ranges(&doc).is_empty());
    assert!(!peer.snippet_step(&doc, false));
    peer.resync(&doc);
    peer.set_head(0, false);
    peer.insert_snippet(&mut doc, "${1:x}-$1 ").unwrap();
    peer.move_cursor(&doc, Motion::Finish, false, 1);
    assert!(!peer.snippet_active(&doc));
    peer.insert_snippet(&mut doc, "${1:a}").unwrap();
    peer.set_head(0, false);
    assert!(!peer.snippet_active(&doc));
}

#[test]
fn mirrors_are_replaced_in_a_single_revision_and_undo_ends_the_session() {
    let (mut ed, mut doc) = fixture("");
    ed.insert_snippet(&mut doc, "${1:abc} => $1").unwrap();
    ed.paste(&mut doc, "a\r\nb", &[], 100).unwrap();
    assert_eq!(doc.text, "a\nb => a\nb");
    assert_eq!(doc.revision, 2);
    ed.undo(&mut doc);
    assert!(!ed.snippet_active(&doc));
    assert_eq!(doc.text, "abc => abc");
    ed.redo(&mut doc);
    assert_eq!(doc.text, "a\nb => a\nb");
    assert!(!ed.snippet_active(&doc));
    ed.undo(&mut doc);
    ed.undo(&mut doc);
    assert!(!doc.dirty());
}

#[test]
fn bad_templates_and_out_of_bounds_edits_do_not_touch_the_document() {
    let (mut ed, mut doc) = fixture("keep");
    for template in [
        "${1:missing",
        "${1|a,b}",
        "${1:[${2:$1}]}",
        "${1/(/x/}",
        "${999999999999999999999}",
    ] {
        assert!(ed.insert_snippet(&mut doc, template).is_err(), "{template}");
    }
    assert!(
        ed.insert_snippet_edit(&mut doc, 0..5, "$1", true, [])
            .is_err()
    );
    assert!(
        ed.insert_snippet_edit(&mut doc, 0..2, "$1", true, [(1..3, "x")])
            .is_err()
    );
    assert_eq!(doc.text, "keep");
    assert_eq!(doc.revision, 0);
}
