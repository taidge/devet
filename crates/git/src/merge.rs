//! A read-only, byte-exact snapshot of a conflicted worktree file.
//! The editor owns edits, saves and staging. No Git command here changes
//! the worktree, index, refs or object database.
use super::{checked_path, command, communicate_limited, output};
use std::{
    fs::{self, File},
    io::Read,
    ops::Range,
    path::{Path, PathBuf},
    process::Command,
};

const MAX: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Choice {
    Current,
    Incoming,
    Both,
    IncomingFirst,
    Smart,
    SmartIncomingFirst,
    Base,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// One-based line of the opening marker.
    pub line: usize,
    /// UTF-8 bytes of both markers and their contents, including the closing
    /// marker's line ending when present. A leading document BOM is excluded.
    pub range: Range<usize>,
    pub current: String,
    pub incoming: String,
    pub base: Option<String>,
    pub current_label: String,
    pub incoming_label: String,
}

impl Conflict {
    pub fn replacement(&self, choice: Choice) -> Result<String, String> {
        match choice {
            Choice::Current => Ok(self.current.clone()),
            Choice::Incoming => Ok(self.incoming.clone()),
            Choice::Base => self
                .base
                .clone()
                .ok_or_else(|| "No matching base for this conflict".into()),
            Choice::Both => Ok(format!("{}{}", self.current, self.incoming)),
            Choice::IncomingFirst => Ok(format!("{}{}", self.incoming, self.current)),
            Choice::Smart | Choice::SmartIncomingFirst => {
                crate::merge_smart::combine(self, choice == Choice::SmartIncomingFirst).ok_or_else(
                    || "Cannot combine these edits safely. Review the conflict manually.".into(),
                )
            }
        }
    }
}

#[derive(Debug)]
pub struct Merge {
    pub path: PathBuf,
    pub original: String,
    pub conflicts: Vec<Conflict>,
    /// Raw stage 1, 2 and 3 contents, captured from the same index entries.
    pub base_text: Option<String>,
    pub current_text: String,
    pub incoming_text: String,
    pub sources: crate::merge_sources::Sources,
    root: PathBuf,
    relative: PathBuf,
    index: Vec<u8>,
}

// Cached projections may be incomplete if a bounded diff ran out of time.
// A draft is valid whenever the actual merge inputs are unchanged.
impl PartialEq for Merge {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
            && self.root == other.root
            && self.relative == other.relative
            && self.index == other.index
            && self.original == other.original
            && self.conflicts == other.conflicts
            && self.base_text == other.base_text
            && self.current_text == other.current_text
            && self.incoming_text == other.incoming_text
    }
}
impl Eq for Merge {}

pub fn load(root: &Path, path: &Path) -> Result<Merge, String> {
    if !root.is_absolute() {
        return Err("Expected an absolute repository root".into());
    }
    let relative = checked_path(path.to_str().ok_or("Non-UTF-8 conflict path")?)?;
    let full_path = root.join(&relative);
    let index = unmerged(root, &relative)?;
    let ids = stages(&index, &relative)?;
    let original = disk(root, &relative)?;
    let current = blob(root, ids[1].ok_or("Missing current file in index")?)?;
    let incoming = blob(root, ids[2].ok_or("Missing incoming file in index")?)?;
    let base_text = ids[0].map(|id| blob(root, id)).transpose()?;
    assemble(
        root, relative, full_path, index, original, base_text, current, incoming,
    )
}

pub(crate) fn assemble(
    root: &Path,
    relative: PathBuf,
    path: PathBuf,
    index: Vec<u8>,
    original: String,
    base_text: Option<String>,
    current: String,
    incoming: String,
) -> Result<Merge, String> {
    let mut conflicts = parse(&original)?;
    if let Some(base) = &base_text {
        if conflicts.iter().any(|c| c.base.is_none()) {
            recover_base(&original, &mut conflicts, base, &current, &incoming);
        }
    } else {
        // Add/add with diff3 can show an empty ancestor marker even though
        // there is no stage 1. Don't interpret the entire files as inserts.
        for block in &mut conflicts {
            block.base = None;
        }
    }
    let sources = crate::merge_sources::Sources::new(
        &original,
        &mut conflicts,
        &current,
        base_text.as_deref(),
        &incoming,
    );
    Ok(Merge {
        root: root.to_owned(),
        relative,
        index,
        path,
        original,
        conflicts,
        base_text,
        current_text: current,
        incoming_text: incoming,
        sources,
    })
}

impl Merge {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn relative_path(&self) -> &Path {
        &self.relative
    }

    pub(crate) fn verify_against(
        &self,
        current_text: &str,
        current_index: &[u8],
    ) -> Result<(), String> {
        if current_text != self.original {
            return Err("Conflict changed on disk. Reopen the merge editor.".into());
        }
        if current_index != self.index {
            return Err("Conflict stages changed. Reopen the merge editor.".into());
        }
        Ok(())
    }

    /// Compare only this path's unmerged stages (modes, blob IDs and stage
    /// numbers). Staging another file does not invalidate a pending review.
    pub fn verify(&self) -> Result<(), String> {
        if self.path != self.root.join(&self.relative) {
            return Err("Conflict changed on disk. Reopen the merge editor.".into());
        }
        let current_text = disk(&self.root, &self.relative)?;
        let current_index = unmerged(&self.root, &self.relative)?;
        self.verify_against(&current_text, &current_index)
    }

    pub fn render(&self, choices: &[Option<Choice>]) -> Result<String, String> {
        if choices.len() != self.conflicts.len() {
            return Err("Expected one choice per conflict".into());
        }
        let mut out = String::with_capacity(self.original.len());
        let mut offset = 0;
        for (conflict, choice) in self.conflicts.iter().zip(choices) {
            let range = &conflict.range;
            out.push_str(
                self.original
                    .get(offset..range.start)
                    .ok_or("Invalid conflict offset")?,
            );
            let raw = self
                .original
                .get(range.clone())
                .ok_or("Invalid conflict range")?;
            match choice {
                None => out.push_str(raw),
                Some(choice) => out.push_str(&conflict.replacement(*choice)?),
            }
            offset = range.end;
        }
        out.push_str(&self.original[offset..]);
        Ok(out)
    }
}

fn git(root: &Path) -> Command {
    let mut cmd = command(root);
    cmd.env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    cmd
}

fn unmerged(root: &Path, path: &Path) -> Result<Vec<u8>, String> {
    let data = output(
        git(root)
            .args(["ls-files", "--unmerged", "--full-name", "-z", "--"])
            .arg(path),
        false,
    )?;
    if data.is_empty() {
        return Err("This file is no longer conflicted in the index".into());
    }
    Ok(data)
}

pub(crate) fn stages_for<'a>(data: &'a [u8], path: &Path) -> Result<[Option<&'a str>; 3], String> {
    stages(data, path)
}

fn stages<'a>(data: &'a [u8], path: &Path) -> Result<[Option<&'a str>; 3], String> {
    let mut ids = [None; 3];
    for row in std::str::from_utf8(data)
        .map_err(|_| "Invalid conflict path")?
        .split_terminator('\0')
    {
        let (meta, name) = row.split_once('\t').ok_or("Missing conflict path")?;
        let mut fields = meta.split_ascii_whitespace();
        let (Some("100644" | "100755"), Some(id), Some(stage), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err("Expected regular files in the conflict index".into());
        };
        if path != Path::new(name)
            || !matches!(id.len(), 40 | 64)
            || !id.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("Invalid conflict index entry".into());
        }
        let slot = match stage {
            "1" => 0,
            "2" => 1,
            "3" => 2,
            _ => return Err("Invalid conflict stage".into()),
        };
        if ids[slot].replace(id).is_some() {
            return Err("Duplicate conflict stage".into());
        }
    }
    Ok(ids)
}

fn utf8(data: Vec<u8>) -> Result<String, String> {
    if data.contains(&0) {
        return Err("Cannot merge binary files".into());
    }
    String::from_utf8(data).map_err(|_| "Merge requires UTF-8 text".into())
}

fn blob(root: &Path, oid: &str) -> Result<String, String> {
    utf8(communicate_limited(
        git(root).args(["cat-file", "blob", oid]),
        false,
        None,
        2,
    )?)
}

fn disk(root: &Path, relative: &Path) -> Result<String, String> {
    let mut path = root.to_owned();
    let full = root.join(relative);
    for part in relative.iter() {
        path.push(part);
        let meta =
            fs::symlink_metadata(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err("Cannot merge through symlinks".into());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err("Cannot merge through Windows reparse points".into());
            }
        }
        if path == full && !meta.is_file() {
            return Err("Expected a regular conflict file".into());
        }
    }
    let mut bytes = Vec::new();
    File::open(&path)
        .and_then(|file| file.take(MAX + 1).read_to_end(&mut bytes))
        .map_err(|err| format!("{}: {err}", path.display()))?;
    if bytes.len() as u64 > MAX {
        return Err("Conflict exceeds 2 MiB".into());
    }
    utf8(bytes)
}

struct Block {
    start: usize,
    line: usize,
    width: usize,
    label: String,
    content: usize,
    base: Option<Range<usize>>,
    middle: Option<Range<usize>>,
}

/// Return whether `text` still contains well-formed unresolved Git conflict blocks.
pub fn has_conflict_markers(text: &str) -> bool {
    parse(text).is_ok()
}

pub(super) fn has_unresolved_blocks(root: &Path, path: &Path) -> bool {
    disk(root, path).is_ok_and(|s| has_conflict_markers(&s))
}

/// Parse a marker after the caller has removed the line ending.
pub fn marker(line: &str) -> Option<(u8, usize, &str)> {
    let first = *line.as_bytes().first()?;
    if !matches!(first, b'<' | b'|' | b'=' | b'>') {
        return None;
    }
    let width = line.bytes().take_while(|&b| b == first).count();
    let rest = &line[width..];
    if width < 3
        || (!rest.is_empty() && !rest.starts_with([' ', '\t']))
        || (first == b'=' && !rest.trim().is_empty())
    {
        return None;
    }
    Some((first, width, rest.trim()))
}

fn parse(text: &str) -> Result<Vec<Conflict>, String> {
    let mut conflicts = vec![];
    let mut block: Option<Block> = None;
    let mut end = if text.starts_with('\u{feff}') { 3 } else { 0 };
    for (number, raw) in text[end..].split_inclusive('\n').enumerate() {
        let start = end;
        end += raw.len();
        let line = number + 1;
        let invalid = || format!("Incomplete or nested conflict at line {line}");
        let Some((kind, width, label)) = marker(raw.trim_end_matches(['\r', '\n'])) else {
            continue;
        };
        let Some(b) = block.as_mut() else {
            if kind == b'<' {
                block = Some(Block {
                    start,
                    line,
                    width,
                    label: label.into(),
                    content: end,
                    base: None,
                    middle: None,
                });
            } else if width >= 7 && kind != b'=' {
                return Err(invalid());
            }
            // A bare equals line outside a conflict can underline a Markdown heading.
            continue;
        };
        // A larger conflict-marker-size lets a file contain smaller literal
        // marker lines. Only a matching delimiter may finish this block.
        if width < b.width {
            continue;
        }
        if width != b.width {
            return Err(invalid());
        }
        match kind {
            b'|' if b.base.is_none() && b.middle.is_none() => b.base = Some(start..end),
            b'=' if b.middle.is_none() => b.middle = Some(start..end),
            b'>' => {
                let middle = b.middle.as_ref().ok_or_else(invalid)?;
                let ours_end = b.base.as_ref().map_or(middle.start, |m| m.start);
                conflicts.push(Conflict {
                    line: b.line,
                    range: b.start..end,
                    current: text[b.content..ours_end].to_owned(),
                    incoming: text[middle.end..start].to_owned(),
                    base: b
                        .base
                        .as_ref()
                        .map(|base| text[base.end..middle.start].to_owned()),
                    current_label: std::mem::take(&mut b.label),
                    incoming_label: label.into(),
                });
                block = None;
            }
            _ => return Err(invalid()),
        }
    }
    if let Some(b) = block {
        return Err(format!("Incomplete conflict at line {}", b.line));
    }
    if conflicts.is_empty() {
        return Err("No complete conflict markers in this file".into());
    }
    Ok(conflicts)
}

// Two-way marker files omit the ancestor. Only infer it if selecting each
// side reconstructs its corresponding index blob and the intervening context
// has an unambiguous placement in stage one. A partially edited merge must
// never offer an unrelated slice of the ancestor as a resolution.
fn recover_base(
    original: &str,
    conflicts: &mut [Conflict],
    base: &str,
    current: &str,
    incoming: &str,
) {
    let normalized = |s: &str| s.replace("\r\n", "\n");
    let mut parts = Vec::with_capacity(conflicts.len() + 1);
    let mut ours = String::new();
    let mut theirs = String::new();
    let mut pos = 0;
    for c in conflicts.iter() {
        let context = &original[pos..c.range.start];
        parts.push(normalized(context));
        ours.push_str(context);
        ours.push_str(&c.current);
        theirs.push_str(context);
        theirs.push_str(&c.incoming);
        pos = c.range.end;
    }
    parts.push(normalized(&original[pos..]));
    ours.push_str(&original[pos..]);
    theirs.push_str(&original[pos..]);
    let agrees = |projected: &str, index: &str| {
        let projected = normalized(projected);
        let index = normalized(index);
        projected == index
            || (pos == original.len() && projected.strip_suffix('\n') == Some(index.as_str()))
    };
    if !agrees(&ours, current) || !agrees(&theirs, incoming) {
        return;
    }

    let base = normalized(base);
    let Some(inner) = base
        .strip_prefix(parts[0].as_str())
        .and_then(|s| s.strip_suffix(parts.last().unwrap().as_str()))
    else {
        return;
    };
    // A suffix matching only the tail of a base line is not a line anchor.
    if !inner.is_empty() && !parts.last().unwrap().is_empty() && !inner.ends_with('\n') {
        return;
    }
    // Leftmost and rightmost matches must agree. Scanning monotonically
    // keeps repeated conflict blocks linear in the size of the file.
    let mut ranges = vec![];
    let mut start = 0;
    for gap in &parts[1..conflicts.len()] {
        if gap.is_empty() {
            return;
        }
        let Some(offset) = inner[start..].find(gap.as_str()) else {
            return;
        };
        let end = start + offset;
        if end > 0 && inner.as_bytes()[end - 1] != b'\n' {
            return;
        }
        ranges.push(start..end);
        start = end + gap.len();
    }
    ranges.push(start..inner.len());
    let mut end = inner.len();
    for i in (1..conflicts.len()).rev() {
        let Some(found) = inner[..end].rfind(parts[i].as_str()) else {
            return;
        };
        if found != ranges[i - 1].end {
            return;
        }
        end = found;
    }
    for (c, range) in conflicts.iter_mut().zip(ranges) {
        if c.base.is_some() {
            continue;
        }
        let ancestor = &inner[range];
        let crlf = original[c.range.clone()]
            .split_once('\n')
            .is_some_and(|(marker, _)| marker.ends_with('\r'));
        c.base = Some(if crlf {
            ancestor.replace('\n', "\r\n")
        } else {
            ancestor.to_owned()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{communicate, tests::fixture};

    const NAME: &str = "src/-合并 [a].txt";

    fn repository(style: &str) -> tempfile::TempDir {
        let tmp = fixture();
        let root = tmp.path();
        let run = |args: &[&str]| {
            output(command(root).args(args), false).unwrap();
        };
        run(&["config", "--local", "merge.conflictStyle", style]);
        run(&["config", "--local", "rerere.enabled", "false"]);
        fs::create_dir(root.join("src")).unwrap();
        let commit = |label: &str| {
            fs::write(root.join(NAME), format!("start\n{label}\nend\n")).unwrap();
            run(&["add", "--", NAME]);
            run(&["commit", "-m", label]);
        };
        commit("ancestor");
        run(&["checkout", "-b", "topic"]);
        commit("incoming");
        run(&["checkout", "main"]);
        commit("current");
        output(command(root).args(["merge", "--no-edit", "topic"]), true).unwrap();
        tmp
    }

    #[test]
    fn real_two_way_merge_recovers_base_and_detects_index_replacement() {
        let tmp = repository("merge");
        let root = tmp.path();
        let relative = Path::new(NAME);
        let before = unmerged(root, relative).unwrap();
        let merge = load(root, relative).unwrap();
        let status = crate::status(root).unwrap();
        assert!(crate::FolderPlan::new(&status, crate::Group::Changes, "src".into()).is_err());
        let unmerged_change = status.changes.into_iter().find(|c| c.kind == 'U').unwrap();
        assert!(
            super::super::update(root, &super::super::Job::Toggle(unmerged_change))
                .unwrap_err()
                .contains("conflict markers")
        );
        assert_eq!(merge.path, root.join(NAME));
        assert_eq!(merge.base_text.as_deref(), Some("start\nancestor\nend\n"));
        assert_eq!(merge.current_text, "start\ncurrent\nend\n");
        assert_eq!(merge.incoming_text, "start\nincoming\nend\n");
        assert_eq!(merge.conflicts.len(), 1);
        let c = &merge.conflicts[0];
        assert_eq!(c.line, 2);
        assert_eq!(c.current_label, "HEAD");
        assert_eq!(c.incoming_label, "topic");
        assert_eq!(c.base.as_deref(), Some("ancestor\n"));
        assert_eq!(merge.render(&[None]).unwrap(), merge.original);
        assert_eq!(
            merge.render(&[Some(Choice::Base)]).unwrap(),
            "start\nancestor\nend\n"
        );
        assert_eq!(
            merge.render(&[Some(Choice::Both)]).unwrap(),
            "start\ncurrent\nincoming\nend\n"
        );
        assert!(merge.render(&[]).is_err());
        merge.verify().unwrap();
        assert_eq!(unmerged(root, relative).unwrap(), before);
        assert_eq!(fs::read_to_string(&merge.path).unwrap(), merge.original);

        // Exchange stage 2 and 3 in the temporary index only. The worktree
        // and the unmerged classification remain unchanged.
        let ids = stages(&before, relative).unwrap().map(Option::unwrap);
        let record = format!("0 {}\t{NAME}\0", "0".repeat(ids[0].len()));
        let mut payload = record.into_bytes();
        for (stage, id) in [(1, ids[0]), (2, ids[2]), (3, ids[1])] {
            payload.extend_from_slice(format!("100644 {id} {stage}\t{NAME}\0").as_bytes());
        }
        communicate(
            command(root).args(["update-index", "-z", "--index-info"]),
            false,
            Some(payload),
        )
        .unwrap();
        assert!(merge.verify().unwrap_err().contains("stages changed"));
        assert_eq!(fs::read_to_string(&merge.path).unwrap(), merge.original);
        output(command(root).args(["add", "--", NAME]), false).unwrap();
        assert!(merge.verify().is_err());
        assert!(load(root, relative).is_err());
    }

    #[test]
    fn diff3_verifies_bytes_and_rejects_invalid_disk_files() {
        let tmp = repository("diff3");
        let root = tmp.path();
        let relative = Path::new(NAME);
        let merge = load(root, relative).unwrap();
        assert!(merge.original.contains("|||||||"));
        assert_eq!(merge.conflicts[0].base.as_deref(), Some("ancestor\n"));
        assert_eq!(
            merge.render(&[Some(Choice::Incoming)]).unwrap(),
            "start\nincoming\nend\n"
        );
        assert!(load(root, &root.join(NAME)).is_err());
        assert!(load(root, Path::new("../outside")).is_err());
        assert!(load(root, Path::new("src/../src/file")).is_err());
        for bytes in [
            b"no markers".as_slice(),
            b"\xff",
            b"a\0b",
            b"<<<<<<< ours\ntext\n=======\nnew\n",
        ] {
            fs::write(&merge.path, bytes).unwrap();
            assert!(merge.verify().is_err());
            assert!(load(root, relative).is_err());
        }
        fs::write(&merge.path, &merge.original).unwrap();
        merge.verify().unwrap();
    }

    #[test]
    fn byte_ranges_keep_bom_empty_sides_repeated_text_and_mixed_endings() {
        let first =
            "<<<<<<<<< A\r\n||||||||| ancestor\r\nold\r\n=========\r\n猫\r\n>>>>>>>>> B\r\n";
        let second = "<<<<< C\n猫\n=====\n>>>>> D";
        let original = format!("\u{feff}{first}🦀\n{second}");
        let conflicts = parse(&original).unwrap();
        assert_eq!(conflicts.len(), 2);
        assert_eq!(conflicts[0].range.start, 3);
        assert_eq!(&original[conflicts[0].range.clone()], first);
        assert_eq!(&original[conflicts[1].range.clone()], second);
        assert_eq!(conflicts[0].line, 1);
        assert_eq!(conflicts[1].line, 8);
        assert_eq!(conflicts[0].current, "");
        assert_eq!(conflicts[0].incoming, "猫\r\n");
        assert_eq!(conflicts[0].base.as_deref(), Some("old\r\n"));
        assert!(conflicts[1].replacement(Choice::Base).is_err());
        assert_eq!(conflicts[1].incoming, "");
        let merge = Merge {
            path: PathBuf::new(),
            original,
            conflicts,
            base_text: None,
            current_text: String::new(),
            incoming_text: String::new(),
            sources: Default::default(),
            root: PathBuf::new(),
            relative: PathBuf::new(),
            index: vec![],
        };
        let initial = crate::merge_ranges::Ranges::new(&merge);
        assert_eq!(initial.0.len(), 2);
        for (item, block) in initial.0.iter().zip(&merge.conflicts) {
            assert_eq!(item.range, block.range);
            assert!(!item.manual && !item.resolved && item.choice.is_none());
        }
        assert_eq!(merge.render(&[None, None]).unwrap(), merge.original);
        assert_eq!(
            merge.render(&[None, Some(Choice::Current)]).unwrap(),
            format!("\u{feff}{first}🦀\n猫\n")
        );
        assert_eq!(
            merge
                .render(&[Some(Choice::IncomingFirst), Some(Choice::Incoming)])
                .unwrap(),
            "\u{feff}猫\r\n🦀\n"
        );
    }

    #[test]
    fn repeated_sides_are_resolved_by_position_and_ambiguous_ancestors_are_hidden() {
        let part = "<<<<<<< local\r\nours\r\n=======\r\ntheirs\r\n>>>>>>> remote\r\n";
        let source = format!("{part}gap\r\n{part}");
        let ours = "ours\ngap\nours\n";
        let theirs = "theirs\ngap\ntheirs\n";
        let mut conflicts = parse(&source).unwrap();
        recover_base(&source, &mut conflicts, "one\ngap\ntwo\n", ours, theirs);
        assert_eq!(conflicts[0].base.as_deref(), Some("one\r\n"));
        assert_eq!(conflicts[1].base.as_deref(), Some("two\r\n"));
        assert_eq!(
            conflicts[0].replacement(Choice::Both).unwrap(),
            "ours\r\ntheirs\r\n"
        );
        assert_eq!(
            conflicts[0].replacement(Choice::IncomingFirst).unwrap(),
            "theirs\r\nours\r\n"
        );
        let mut ambiguous = parse(&source).unwrap();
        recover_base(&source, &mut ambiguous, "a\ngap\nb\ngap\nc\n", ours, theirs);
        assert!(ambiguous.iter().all(|c| c.base.is_none()));
        recover_base(&source, &mut ambiguous, "a\ngap\nb\n", "edited\n", theirs);
        assert!(ambiguous.iter().all(|c| c.base.is_none()));
    }

    #[test]
    fn reject_malformed_delimiters_and_empty_input() {
        for source in [
            "",
            "<<<<<<< local\ntext\n>>>>>>> remote\n",
            "<<<<<<< local\n=======\ntext\n>>>>>> remote\n",
            "<<<<<<< local\n=======\n=======\n>>>>>>> remote\n",
            "<<<<<<< local\n<<<<<<< nested\n=======\n>>>>>>> remote\n",
            "<<<<<<< local\n=======\n||||||| base\n>>>>>>> remote\n",
            "=======\ntext\n>>>>>>> remote\n",
        ] {
            assert!(parse(source).is_err(), "{source:?}");
        }
    }

    #[test]
    fn markdown_headings_outside_conflicts_are_not_stray_separators() {
        let block = "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> other\n";
        let text = format!("Introduction\n============\n{block}More text\n=========\n");
        let conflicts = parse(&text).unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(&text[conflicts[0].range.clone()], block);
    }

    #[test]
    fn ordinary_git_merge_maps_real_input_lines_and_automatic_add_delete() {
        let tmp = fixture();
        let root = tmp.path();
        let file = Path::new("view.txt");
        let git = |args: &[&str]| output(command(root).args(args), false).unwrap();
        git(&["config", "--local", "merge.conflictStyle", "merge"]);
        git(&["config", "--local", "rerere.enabled", "false"]);
        let commit = |text: &str, label: &str| {
            fs::write(root.join(file), text).unwrap();
            git(&["add", "view.txt"]);
            git(&["commit", "-m", label]);
        };
        commit("remove\none\ntwo\nthree\nfour\nbase\nfive\nsix\n", "base");
        git(&["checkout", "-b", "topic"]);
        commit(
            "remove\none\ntwo\nthree\nfour\ntheirs\nfive\nsix\nextra\n",
            "theirs",
        );
        git(&["checkout", "main"]);
        commit("one\ntwo\nthree\nfour\nours\nfive\nsix\n", "ours");
        output(command(root).args(["merge", "--no-edit", "topic"]), true).unwrap();
        let file = load(root, file).unwrap();
        assert_eq!(file.conflicts.len(), 1);
        assert!(!file.original.contains("|||||||"));
        let current = file.sources.view(&file, 0, 0);
        let base = file.sources.view(&file, 0, 1);
        let incoming = file.sources.view(&file, 0, 2);
        assert_eq!((current.line, current.body), (Some(5), "ours\n"));
        assert_eq!((base.line, base.body), (Some(6), "base\n"));
        assert_eq!((incoming.line, incoming.body), (Some(6), "theirs\n"));
        assert_eq!(current.after, "five\nsix\n");
        assert_eq!(incoming.before, "remove\none\ntwo\nthree\nfour\n");
        assert_eq!(
            crate::merge_compare::compare(&file, 0, true, 0)
                .unwrap()
                .line,
            6
        );
        let automatic = &file.sources.automatic;
        assert_eq!(automatic.len(), 2);
        assert_eq!(automatic[0].side, 0);
        assert_eq!(automatic[0].range, 1..1);
        assert_eq!(automatic[0].other, 1..2);
        assert_eq!(automatic[0].base, 1..2);
        assert_eq!(automatic[0].original, Some(1..1));
        assert_eq!(automatic[1].side, 2);
        assert_eq!(automatic[1].range, 9..10);
        assert_eq!(automatic[1].other, 8..8);
        assert_eq!(automatic[1].base, 9..9);
        assert_eq!(automatic[1].original, Some(12..13));
    }

    fn projected(original: &str, current: &str, base: Option<&str>, incoming: &str) -> Merge {
        let mut conflicts = parse(original).unwrap();
        let sources =
            crate::merge_sources::Sources::new(original, &mut conflicts, current, base, incoming);
        Merge {
            path: PathBuf::new(),
            original: original.into(),
            conflicts,
            current_text: current.into(),
            incoming_text: incoming.into(),
            base_text: base.map(str::to_owned),
            sources,
            root: PathBuf::new(),
            relative: PathBuf::new(),
            index: vec![],
        }
    }

    #[test]
    fn marker_body_and_raw_context_survive_repetitions_and_different_endings() {
        let block =
            "<<<<<<< ours\r\n猫\r\n||||||| old\r\nbase\r\n=======\r\nx\r\ny\r\n>>>>>>> theirs\r\n";
        let original = format!("\u{feff}auto\nheader\r\n{block}gap\n{block}tail");
        let file = projected(
            &original,
            "\u{feff}header\n猫\ngap\r\n猫\ntail",
            Some("header\nbase\ngap\nbase\ntail"),
            "auto\nheader\nx\ny\ngap\nx\ny\ntail",
        );
        let current = file.sources.view(&file, 1, 0);
        assert_eq!(current.line, Some(4));
        assert_eq!(current.before, "header\n猫\ngap\r\n");
        assert_eq!(current.body, "猫\r\n");
        assert_eq!(current.after, "tail");
        assert_eq!(file.sources.view(&file, 1, 1).line, Some(4));
        assert_eq!(file.sources.view(&file, 1, 2).line, Some(6));
        assert_eq!(file.sources.automatic.len(), 1);
        let added = &file.sources.automatic[0];
        assert_eq!(
            (added.side, added.range.clone(), added.base.clone()),
            (2, 1..2, 1..1)
        );
        assert_eq!(added.original, Some(1..2));
        assert_eq!(added.other, 1..1);
    }

    #[test]
    fn missing_ancestor_empty_side_and_no_final_terminator_have_distinct_anchors() {
        let original = "first\n<<<<<<< left\n=======\nlast\n>>>>>>> right\n";
        let file = projected(original, "first\n", None, "first\nlast");
        let empty = file.sources.view(&file, 0, 0);
        assert_eq!(
            (empty.line, empty.before, empty.body, empty.after),
            (Some(2), "first\n", "", "")
        );
        assert_eq!(file.sources.view(&file, 0, 1).line, None);
        let last = file.sources.view(&file, 0, 2);
        assert_eq!((last.line, last.body, last.after), (Some(2), "last\n", ""));
        assert!(file.sources.automatic.is_empty());
        let blank = projected("<<<<<<< a\n\n=======\n>>>>>>> b\n", "\n", None, "");
        assert_eq!(blank.sources.view(&blank, 0, 0).body, "\n");
        assert_eq!(blank.sources.view(&blank, 0, 2).line, Some(1));
        assert_eq!(blank.sources.view(&blank, 1, 0).line, None);
    }

    #[test]
    fn edited_or_ambiguous_markers_do_not_claim_a_stage_coordinate() {
        let original = "head\n<<<<<<< a\nmarker\n=======\nother\n>>>>>>> b\ntail\n";
        for current in ["head\nactual\ntail\n", "head\nmarker\nmarker\ntail\n"] {
            let file = projected(original, current, None, "head\nother\ntail\n");
            let view = file.sources.view(&file, 0, 0);
            assert_eq!(
                (view.line, view.before, view.body, view.after),
                (None, "", "marker\n", "")
            );
            assert_eq!(file.sources.view(&file, 0, 2).line, Some(2));
        }
        let original = "auto\ngap\n<<<<<<< a\nours\n=======\ntheirs\n>>>>>>> b\ngap\n";
        let file = projected(
            original,
            "gap\nours\ngap\n",
            Some("gap\nold\ngap\n"),
            "auto\ngap\ntheirs\ngap\n",
        );
        assert!(file.conflicts[0].base.is_none());
        assert_eq!(file.sources.view(&file, 0, 1).line, None);
    }
}
