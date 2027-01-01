use super::super::{
    Request, apply as execute, git,
    tests::{fixture, plan},
};
use super::*;
use tempfile::TempDir;

fn repository() -> (TempDir, PathBuf) {
    let (temp, a, _) = fixture();
    (temp, dunce::canonicalize(a).unwrap())
}

fn get(root: &Path, name: &str) -> RemoteInfo {
    list(root)
        .unwrap()
        .into_iter()
        .find(|r| r.name == name)
        .unwrap()
}

fn add(name: &str, url: &str) -> Request {
    Request::ManageRemote(RemoteEdit::Add {
        name: name.into(),
        url: url.into(),
    })
}

fn remove(source: RemoteInfo) -> Request {
    Request::ManageRemote(RemoteEdit::Remove(source))
}

fn rename(source: RemoteInfo, name: &str) -> Request {
    Request::ManageRemote(RemoteEdit::Rename {
        source,
        name: name.into(),
    })
}

#[test]
fn validation_is_pure_and_does_not_echo_invalid_inputs() {
    for name in ["origin", "team/eu-central", "mirror.local", "公司_1"] {
        assert!(validate_remote_name(name).is_ok(), "{name}");
    }
    for name in [
        "",
        "--fetch",
        "head",
        "@",
        "..",
        "a..b",
        "a/.hidden",
        "a.lock",
        "a.lock/b",
        "a/",
        "a//b",
        "a:b",
        "refs/heads/main",
        "a\nb",
        "x y",
        r"a\b",
        "a*",
        "a?",
        "a@b",
    ] {
        assert!(validate_remote_name(name).is_err(), "{name}");
    }
    for url in [
        r"D:\测试 仓库\mirror.git",
        "D:/Art Work/repo",
        "/srv/project.git",
        "file:///srv/local.git",
        "http://localhost:8080/repo",
        "https://example.invalid/owner/project.git",
        "git://example.invalid/project",
        "ssh://git@example.invalid:2222/repo",
        "git@example.invalid:owner/repo",
        "server:project",
        "ssh://git@[::1]:22/repo",
    ] {
        assert!(validate_remote_url(url).is_ok(), "{url}");
    }
    for url in [
        "",
        " relative",
        "../relative.git",
        "C:relative.git",
        "-f",
        "--mirror=push",
        "ext::command",
        "ftp://example.invalid/repo",
        "http:///repo",
        "https://host:bad/path",
        "https://guest:secret@host/repo",
        "https://secret@host/repo",
        "ssh://git:secret@host/repo",
        "user:secret@host:project",
        "git@-option:project",
        "https://host/path?token=secret",
        "https://host/repo#secret",
        "file://guest:secret@host/repo",
        "/tmp/a\nb",
        "ssh://-host/repo",
        "ssh://host:0/repo",
    ] {
        let error = validate_remote_url(url).unwrap_err();
        assert!(!error.contains("secret"));
    }
}

#[test]
fn add_is_reviewed_without_fetching_and_refuses_occupied_destinations() {
    let (temp, root) = repository();
    let endpoint = temp.path().join("not created yet.git");
    let url = endpoint.to_str().unwrap();
    let p = plan(&root, add("backup", url)).unwrap();
    assert!(!p.writing());
    assert!(p.describe(&root).contains("backup"));
    assert!(!list(&root).unwrap().iter().any(|r| r.name == "backup"));
    let new = execute(&root, &p).unwrap();
    assert_eq!(new.upstream, "origin/main");
    assert!(!endpoint.exists());
    let info = get(&root, "backup");
    assert!(info.problem.is_empty(), "{}", info.problem);
    assert_eq!(info.url, url);
    assert_eq!(info.tracking, 0);
    assert!(info.upstreams.is_empty());
    assert!(execute(&root, &p).is_err());
    for name in [
        "origin",
        "ORIGIN",
        "backup",
        "origin/nested",
        "backup/nested",
    ] {
        assert!(plan(&root, add(name, url)).is_err());
    }
    git(&root, &["update-ref", "refs/remotes/ghost/main", "HEAD"]).unwrap();
    assert!(plan(&root, add("ghost", url)).is_err());
    assert!(plan(&root, rename(get(&root, "backup"), "ghost")).is_err());
}

#[test]
fn rename_and_remove_only_change_reviewed_tracking_refs_and_branch_settings() {
    let (_temp, root) = repository();
    git(&root, &["branch", "--no-track", "side", "main"]).unwrap();
    git(&root, &["config", "branch.side.remote", "origin"]).unwrap();
    git(&root, &["config", "branch.side.merge", "refs/heads/main"]).unwrap();
    git(&root, &["branch", "--no-track", "origin/main", "main"]).unwrap();
    git(
        &root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    )
    .unwrap();
    let source = get(&root, "origin");
    assert_eq!(source.upstreams, ["main", "side"]);
    assert_eq!(source.tracking, 1);
    let p = plan(&root, rename(source, "upstream")).unwrap();
    let description = p.describe(&root);
    assert!(
        description.contains("origin")
            && description.contains("upstream")
            && description.contains("side")
    );
    let after = execute(&root, &p).unwrap();
    assert_eq!(after.upstream, "upstream/main");
    let moved = get(&root, "upstream");
    assert_eq!(moved.upstreams, ["main", "side"]);
    assert_eq!(moved.tracking, 1);
    assert_eq!(
        git(&root, &["symbolic-ref", "refs/remotes/upstream/HEAD"])
            .unwrap()
            .trim(),
        "refs/remotes/upstream/main"
    );
    let p = plan(&root, remove(moved)).unwrap();
    assert!(p.describe(&root).contains("Tracking branches: 1"));
    assert!(execute(&root, &p).unwrap().upstream.is_empty());
    assert!(list(&root).unwrap().is_empty());
    for name in ["main", "side", "origin/main"] {
        assert_eq!(
            git(
                &root,
                &["rev-parse", "--verify", &format!("refs/heads/{name}")]
            )
            .unwrap()
            .trim(),
            after.head
        );
    }
    assert!(
        git(&root, &["for-each-ref", "refs/remotes/"])
            .unwrap()
            .trim()
            .is_empty()
    );
}

#[test]
fn redacted_addresses_still_detect_an_invisible_change_before_and_after_review() {
    let (_temp, root) = repository();
    let set = |token: &str| {
        git(
            &root,
            &[
                "config",
                "remote.origin.url",
                &format!("https://me:{token}@example.invalid/org/repo?token=secret#fragment"),
            ],
        )
        .unwrap();
    };
    set("secret-one");
    git(
        &root,
        &[
            "config",
            "remote.origin.pushurl",
            "ssh://bob:secret@example.invalid/other.git",
        ],
    )
    .unwrap();
    let info = get(&root, "origin");
    assert_eq!(info.url, "https://example.invalid/org/repo");
    assert_eq!(info.push_url, "ssh://example.invalid/other.git");
    let request = remove(info.clone());
    let p = plan(&root, request.clone()).unwrap();
    for text in [
        format!("{info:?}"),
        format!("{request:?}"),
        p.describe(&root),
    ] {
        assert!(!text.contains("secret") && !text.contains("fragment") && !text.contains("bob"));
    }
    set("secret-two");
    assert_eq!(get(&root, "origin").url, info.url);
    assert!(plan(&root, request).is_err());
    assert!(!execute(&root, &p).unwrap_err().contains("secret"));
    assert_eq!(list(&root).unwrap().len(), 1);
}

#[test]
fn stale_repository_oid_or_branch_mapping_invalidates_the_confirmation() {
    let (_temp, a, b) = fixture();
    let root = dunce::canonicalize(a).unwrap();
    let other = dunce::canonicalize(b).unwrap();
    let p = plan(&root, remove(get(&root, "origin"))).unwrap();
    assert!(execute(&other, &p).is_err());
    git(&root, &["update-ref", "refs/remotes/origin/topic", "HEAD"]).unwrap();
    assert!(execute(&root, &p).is_err());
    let p = plan(&root, rename(get(&root, "origin"), "new")).unwrap();
    git(&root, &["config", "branch.main.merge", "refs/heads/other"]).unwrap();
    assert!(execute(&root, &p).is_err());
    assert_eq!(get(&root, "origin").tracking, 2);
}

#[test]
fn push_defaults_nonlocal_settings_and_foreign_fetch_mappings_block_edits() {
    let (_temp, root) = repository();
    for key in ["remote.pushDefault", "branch.main.pushRemote"] {
        git(&root, &["config", "--local", key, "origin"]).unwrap();
        let info = get(&root, "origin");
        assert!(info.problem.contains("pushRemote"), "{}", info.problem);
        assert!(plan(&root, remove(info)).is_err());
        git(&root, &["config", "--local", "--unset", key]).unwrap();
    }
    let include = root.join(".git").join("extra");
    std::fs::write(&include, "[remote \"origin\"]\n\tprune = true\n").unwrap();
    git(&root, &["config", "--local", "include.path", "extra"]).unwrap();
    assert_eq!(get(&root, "origin").problem, INDIRECT);
    git(&root, &["config", "--local", "--unset", "include.path"]).unwrap();
    git(
        &root,
        &[
            "config",
            "remote.other.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    )
    .unwrap();
    assert_eq!(get(&root, "origin").problem, MAPPING);
    git(
        &root,
        &["config", "--local", "--remove-section", "remote.other"],
    )
    .unwrap();
    git(
        &root,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/heads/*",
        ],
    )
    .unwrap();
    assert!(plan(&root, remove(get(&root, "origin"))).is_err());
    assert!(git(&root, &["rev-parse", "--verify", "refs/heads/main"]).is_ok());
}
