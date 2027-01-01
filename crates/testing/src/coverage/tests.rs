use super::*;
use std::{collections::HashSet, fs, path::Path};
use tempfile::tempdir;

fn source(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "\u{feff}first\r\nsecond\r\nthird\nfourth\nlast").unwrap();
    dunce::canonicalize(path).unwrap()
}

fn count(covered: u64, total: u64) -> Count {
    Count { covered, total }
}

fn record(name: &str, details: &str) -> String {
    format!("SF:{name}\n{details}\nend_of_record\n")
}

#[test]
fn merges_detailed_records_by_source_line_symbol_and_branch_identity() {
    let dir = tempdir().unwrap();
    let file = source(dir.path(), "源 files/lib.rs");
    let first = record(
        "lib.rs",
        "\
FN:1,3,_ZN3foo3barE
FN:4,other::<A,B>
FNDA:2,_ZN3foo3barE
FNDA:0,other::<A,B>
BRDA:2,0,0,-
BRDA:2,0,1,2
DA:1,18446744073709551615,checksum
DA:2,1
DA:3,0
LF:3
LH:2
FNF:2
FNH:1
BRF:2
BRH:1",
    );
    let second = record(
        &file.to_string_lossy(),
        "\
FN:1,_ZN3foo3barE
FNDA:3,_ZN3foo3barE
DA:1,1
DA:2,4
DA:4,0
BRDA:2,0,0,1
BRDA:2,0,1,0
BRDA:2,1,1,0",
    );
    let text = format!("\u{feff}TN:one\n{first}TN:two\n{second}").replace('\n', "\r\n");
    let report = Report::parse(dir.path(), file.parent().unwrap(), &text).unwrap();
    assert_eq!(report.files.len(), 1);
    let info = &report.files[&file];
    assert_eq!(
        info.source_key,
        crate::decorations::source_key("first\nsecond\nthird\nfourth\nlast")
    );
    assert_eq!(info.lines[&1].hits, u64::MAX);
    assert_eq!(info.lines[&2].hits, 5);
    assert_eq!(info.lines[&2].branches, count(2, 3));
    assert!(info.lines[&2].missed());
    assert!(!info.lines[&1].missed());
    assert_eq!(report.stats.lines, count(2, 4));
    assert_eq!(report.stats.functions, count(1, 2));
    assert_eq!(report.stats.branches, count(2, 3));
    assert_eq!(report.stats.total(), count(5, 9));
    assert_eq!(info.functions[0].label, "foo::bar");
    assert_eq!(info.functions[0].hits, 5);
    assert_eq!(info.functions[0].stats.lines, count(2, 3));
    assert_eq!(info.functions[0].stats.branches, count(2, 3));
    assert_eq!(info.functions[1].label, "other::<A,B>");
}

#[test]
fn branches_without_da_are_navigable_without_inflating_statement_counts() {
    let dir = tempdir().unwrap();
    let file = source(dir.path(), "a.rs");
    let report = Report::parse(
        dir.path(),
        dir.path(),
        &record("a.rs", "DA:1,1\nBRDA:2,0,0,3\nBRDA:2,0,1,-\nDA:3,1\nDA:5,0"),
    )
    .unwrap();
    let info = &report.files[&file];
    assert_eq!(info.stats.lines, count(2, 3));
    assert_eq!(info.stats.branches, count(1, 2));
    assert_eq!(info.lines[&2].hits, 3);
    assert_eq!(info.missed(0, true), Some(2));
    assert_eq!(info.missed(2, true), Some(5));
    assert_eq!(info.missed(5, true), Some(2));
    assert_eq!(info.missed(2, false), Some(5));
    assert_eq!(info.missed(5, false), Some(2));
    assert_eq!(info.missed(usize::MAX, false), Some(5));
    assert_eq!(info.missed(usize::MAX, true), Some(2));
    assert_eq!(File::default().missed(0, false), None);
    assert_eq!(count(0, 0).percent(), 100.);
    assert_eq!(count(1, 4).percent(), 25.);
    assert_eq!(count(5, 4).percent(), 100.);
}

#[test]
fn single_file_is_a_root_row_and_functions_have_three_sort_orders() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let file = source(root, "src/private/lib.rs");
    let text = record(
        "src/private/lib.rs",
        "\
FN:3,middle
FN:1,zebra
FN:2,Alpha
FNDA:5,middle
FNDA:1,zebra
FNDA:0,Alpha
DA:1,1
DA:2,0
DA:3,5",
    );
    let report = Report::parse(root, root, &text).unwrap();
    let empty = HashSet::new();
    let rows = report.rows(root, Sort::Location, &empty, &empty);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, "lib.rs");
    assert_eq!(rows[0].depth, 0);
    assert!(rows[0].expandable && !rows[0].folder && rows[0].line.is_none());
    let expanded = HashSet::from([file.clone()]);
    for (sort, expected) in [
        (Sort::Location, ["zebra", "Alpha", "middle"]),
        (Sort::Name, ["Alpha", "middle", "zebra"]),
        (Sort::Coverage, ["middle", "zebra", "Alpha"]),
    ] {
        let rows = report.rows(root, sort, &empty, &expanded);
        let functions = &rows[1..];
        assert_eq!(
            functions
                .iter()
                .map(|r| r.label.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        assert!(
            functions
                .iter()
                .all(|r| r.path == file && r.depth == 1 && !r.expandable)
        );
        let alpha = functions.iter().find(|r| r.label == "Alpha").unwrap();
        assert_eq!(alpha.line, Some(2));
        assert_eq!(alpha.stats.total(), count(0, 1));
    }
}

#[test]
fn sibling_folder_totals_are_weighted_and_a_compressed_path_collapses_by_its_last_folder() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let a = source(root, "alpha/src/a.rs");
    let b = source(root, "alpha/src/b.rs");
    let z = source(root, "Zulu.rs");
    let text = record("alpha/src/a.rs", "DA:1,0")
        + &record("alpha/src/b.rs", "DA:1,1\nDA:2,1")
        + &record("Zulu.rs", "DA:1,5");
    let report = Report::parse(root, root, &text).unwrap();
    assert_eq!(report.stats.total(), count(3, 4));
    let empty = HashSet::new();
    let rows = report.rows(root, Sort::Location, &empty, &empty);
    assert_eq!(rows.len(), 4);
    assert!(rows[0].folder && rows[0].expandable);
    assert_eq!(rows[0].label, "alpha/src");
    assert_eq!(rows[0].path, a.parent().unwrap());
    assert_eq!(rows[0].stats.total(), count(2, 3));
    assert_eq!(rows[1].path, a);
    assert_eq!(rows[2].path, b);
    assert_eq!(rows[3].path, z);
    assert_eq!(rows[1].depth, 1);
    assert!(!rows[1].expandable);
    let collapsed = HashSet::from([rows[0].path.clone()]);
    let rows = report.rows(root, Sort::Coverage, &collapsed, &empty);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].path, z);
    assert_eq!(rows[1].stats.total(), count(2, 3));
}

#[test]
fn resolves_parent_paths_within_workspace_and_skips_external_missing_and_binary_sources() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    let cwd = root.join("package");
    fs::create_dir_all(&cwd).unwrap();
    let good = source(&root, "shared.rs");
    let outside = source(dir.path(), "external.rs");
    fs::write(root.join("binary.rs"), b"x\0x").unwrap();
    let mut text = record("../shared.rs", "DA:2,1\nDA:999,5");
    for path in [
        "../../external.rs",
        "../binary.rs",
        "missing.rs",
        outside.to_str().unwrap(),
    ] {
        text += &record(path, "DA:1,1");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, cwd.join("linked.rs")).unwrap();
        std::os::unix::fs::symlink(dir.path(), cwd.join("linked")).unwrap();
        text += &record("linked.rs", "DA:1,1");
        text += &record("linked/external.rs", "DA:1,1");
    }
    let report = Report::parse(&root, &cwd, &text).unwrap();
    assert_eq!(report.files.keys().collect::<Vec<_>>(), [&good]);
    assert_eq!(report.stats.lines, count(1, 1));
    assert!(Report::parse(&root, dir.path(), &text).is_err());
}

#[test]
fn rejects_truncated_invalid_and_oversize_reports_without_trusting_summary_counts() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    source(root, "src.rs");
    for malformed in [
        "DA:0,1",
        "DA:1,-1",
        "DA:2,18446744073709551616",
        "DA:1",
        "BRDA:1,0,0,invalid",
        "FN:2,1,backwards",
        "FNDA:1,no_declaration",
        "LF:12\nLH:9",
    ] {
        assert!(
            Report::parse(root, root, &record("src.rs", malformed)).is_err(),
            "{malformed}"
        );
    }
    for invalid in [
        "",
        "SF:src.rs\nDA:1,1",
        "DA:1,2\nend_of_record",
        "SF:src.rs\nSF:src.rs\nend_of_record",
    ] {
        assert!(Report::parse(root, root, invalid).is_err());
    }
    let large = " ".repeat(16 * 1024 * 1024 + 1);
    assert!(
        Report::parse(root, root, &large)
            .unwrap_err()
            .contains("too large")
    );
}
