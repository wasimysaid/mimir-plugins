use super::*;
use futures::executor::block_on;
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(
        dir.path(),
        &["config", "user.email", "fixture@example.invalid"],
    );
    git(dir.path(), &["config", "user.name", "Fixture"]);
    git(dir.path(), &["config", "commit.gpgsign", "false"]);
    fs::write(dir.path().join("tracked"), "one\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    dir
}

fn act(dir: &Path, request: Value) -> Value {
    block_on(dispatch(
        Git::default(),
        dir.to_str().unwrap(),
        serde_json::from_value(request).unwrap(),
    ))
}

#[test]
fn commit_and_amend_record_every_change_in_the_log() {
    let dir = repo();
    let path = dir.path();
    assert_eq!(
        act(path, json!({"op":"capabilities"})),
        json!({"ok":true,"commit":false,"amend":true})
    );
    assert_eq!(
        act(path, json!({"op":"commit","title":"Empty"}))["code"],
        "nothing_to_commit"
    );

    fs::write(path.join("tracked"), "two\n").unwrap();
    fs::write(path.join("added"), "new\n").unwrap();
    assert_eq!(act(path, json!({"op":"capabilities"}))["commit"], true);
    let committed = act(
        path,
        json!({"op":"commit","title":"Change both files","body":"Body line."}),
    );
    assert_eq!(committed["ok"], true);
    assert_eq!(committed["branch"], "main");
    assert_eq!(committed["head"], git(path, &["rev-parse", "HEAD"]).trim());
    assert_eq!(
        git(path, &["log", "--format=%s|%b", "-1"]).trim(),
        "Change both files|Body line."
    );
    assert_eq!(git(path, &["status", "--porcelain"]), "");

    fs::write(path.join("added"), "newer\n").unwrap();
    let amended = act(
        path,
        json!({"op":"amend","title":"Change both files again"}),
    );
    assert_eq!(amended["ok"], true);
    assert_eq!(
        git(path, &["log", "--format=%s"])
            .lines()
            .collect::<Vec<_>>(),
        ["Change both files again", "base"]
    );
    assert_eq!(git(path, &["show", "HEAD:added"]), "newer\n");
}

#[test]
fn amend_is_refused_for_a_commit_another_branch_holds() {
    let dir = repo();
    let path = dir.path();
    git(path, &["branch", "keep"]);
    assert_eq!(act(path, json!({"op":"capabilities"}))["amend"], false);
    let refused = act(path, json!({"op":"amend","title":"Rewrite"}));
    assert_eq!(refused["code"], "not_amendable");
    assert_eq!(git(path, &["log", "--format=%s"]).trim(), "base");
}

#[test]
fn commits_need_a_branch_a_title_and_no_conflicts() {
    let dir = repo();
    let path = dir.path();
    fs::write(path.join("tracked"), "two\n").unwrap();
    assert_eq!(
        act(path, json!({"op":"commit","title":" "}))["code"],
        "invalid_request"
    );
    assert_eq!(
        act(path, json!({"op":"commit","title":"a\nb"}))["code"],
        "invalid_request"
    );
    git(path, &["checkout", "-q", "--detach"]);
    assert_eq!(
        act(path, json!({"op":"capabilities"})),
        json!({"ok":true,"commit":false,"amend":false})
    );
    assert_eq!(
        act(path, json!({"op":"commit","title":"Detached"}))["code"],
        "detached_head"
    );
}
