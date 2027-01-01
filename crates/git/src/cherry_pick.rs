//! Cherry-pick one reviewed commit, never a range or a mutable revision.
use crate::{integration::git, output};
use std::path::Path;

fn validate(oid: &str) -> Result<(), String> {
    if matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err("Select one local commit to cherry-pick.".into())
    }
}

pub(super) fn check(root: &Path, oid: &str) -> Result<String, String> {
    validate(oid)?;
    // Read the actual parent list. Revision walking hides parents at
    // shallow boundaries, where treating a commit as a root would replay
    // the entire tree.
    let raw = output(git(root).args(["cat-file", "commit", oid]), false)?;
    let text = String::from_utf8_lossy(&raw);
    let (header, body) = text.split_once("\n\n").ok_or("Invalid commit object.")?;
    let mut parents = header
        .lines()
        .filter_map(|line| line.strip_prefix("parent "));
    let parent = parents.next();
    if parents.next().is_some() {
        return Err("This is a merge commit. Select a single-parent commit or specify the mainline in the terminal.".into());
    }
    if let Some(id) = parent {
        validate(id)?;
        output(
            git(root).args(["cat-file", "-e", &format!("{id}^{{commit}}")]),
            false,
        )
        .map_err(
            |_| "The parent is unavailable. Fetch the missing history before cherry-picking.",
        )?;
        let shallow = output(
            git(root).args(["rev-list", "--parents", "--max-count=1", oid, "--"]),
            false,
        )?;
        if std::str::from_utf8(&shallow)
            .ok()
            .and_then(|s| s.split_whitespace().nth(1))
            != Some(id)
        {
            return Err("Cannot cherry-pick across a shallow history boundary. Fetch the missing history first.".into());
        }
    }
    let subject: String = body
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("(no subject)")
        .chars()
        .filter(|c| !c.is_control())
        .take(240)
        .collect();
    Ok(format!(
        "Replay one commit and keep the original author.\nSubject: {subject}\nThe current branch will receive a new commit. Conflicts pause the operation."
    ))
}

pub(super) fn start(root: &Path, oid: &str) -> Result<(), String> {
    validate(oid)?;
    output(
        git(root).args([
            "cherry-pick",
            "--no-edit",
            "--allow-empty",
            "--allow-empty-message",
            oid,
        ]),
        false,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        RefSource,
        integration::{self, Kind, Request},
        status,
    };
    use std::fs;

    fn run(root: &Path, args: &[&str]) -> String {
        String::from_utf8(output(git(root).args(args), false).unwrap())
            .unwrap()
            .trim()
            .to_owned()
    }

    #[test]
    fn picker_verifies_the_original_object_and_preserves_author_and_message() {
        let temp = crate::tests::fixture();
        let root = &dunce::canonicalize(temp.path()).unwrap();
        run(root, &["commit", "--allow-empty", "-qm", "base"]);
        run(root, &["switch", "-qc", "source"]);
        fs::write(root.join("sample"), "from source\n").unwrap();
        run(root, &["add", "sample"]);
        run(
            root,
            &[
                "commit",
                "-qm",
                "pick subject",
                "-m",
                "pick body",
                "--author=Test Author <source@example.invalid>",
            ],
        );
        let source = run(root, &["rev-parse", "HEAD"]);
        run(root, &["switch", "-q", "main"]);
        run(root, &["commit", "--allow-empty", "-qm", "destination"]);
        let now = status(root).unwrap();
        let request = Request::Start(Kind::CherryPick, RefSource::Commit(source[..10].to_owned()));
        let plan = integration::prepare(root, &request, &now.branch, &now.head).unwrap();
        assert!(plan.describe().contains("pick subject"));
        let (after, warning) = integration::execute(root, &plan).unwrap();
        assert_eq!(warning, None);
        assert_eq!(after.operation, None);
        assert_eq!(run(root, &["rev-parse", "HEAD^"]), now.head);
        assert_eq!(
            run(root, &["show", "-s", "--format=%ae", "HEAD"]),
            "source@example.invalid"
        );
        assert_eq!(
            run(root, &["show", "-s", "--format=%B", "HEAD"]),
            "pick subject\n\npick body"
        );
        assert_eq!(
            fs::read_to_string(root.join("sample")).unwrap(),
            "from source\n"
        );
        assert!(integration::execute(root, &plan).is_err());
    }

    #[test]
    fn merge_commits_and_revision_expressions_cannot_select_an_implicit_mainline() {
        let temp = crate::tests::fixture();
        let root = &dunce::canonicalize(temp.path()).unwrap();
        run(root, &["commit", "--allow-empty", "-qm", "base"]);
        let base = run(root, &["rev-parse", "HEAD"]);
        assert!(check(root, &base).is_ok());
        run(root, &["switch", "-qc", "side"]);
        run(root, &["commit", "--allow-empty", "-qm", "side"]);
        run(root, &["switch", "-q", "main"]);
        run(root, &["merge", "--no-ff", "--no-edit", "side"]);
        let head = run(root, &["rev-parse", "HEAD"]);
        assert!(check(root, &head).unwrap_err().contains("mainline"));
        for expr in ["-n", "HEAD", "origin/main", "a..b", "HEAD~1"] {
            assert!(start(root, expr).is_err());
        }
        assert_eq!(run(root, &["rev-parse", "HEAD"]), head);
    }
}
