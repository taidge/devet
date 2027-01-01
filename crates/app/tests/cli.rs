#[test]
fn unknown_workspace_fails_before_opening_a_window() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_devet"))
        .arg(&missing)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!out.stderr.is_empty());
    assert!(!missing.exists());
}
