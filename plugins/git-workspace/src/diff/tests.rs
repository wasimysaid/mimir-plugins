use super::*;
use futures::executor::block_on;
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

fn run(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    run(dir.path(), &["init", "-q"]);
    run(
        dir.path(),
        &["config", "user.email", "fixture@example.invalid"],
    );
    run(dir.path(), &["config", "user.name", "Fixture"]);
    dir
}

fn request(dir: &TempDir, body: Value) -> Value {
    block_on(dispatch(
        Git::default(),
        dir.path().to_str().unwrap(),
        serde_json::from_value(body).unwrap(),
    ))
    .unwrap()
}

#[test]
fn lists_renames_deletions_and_untracked_without_reading_contents() {
    let dir = repo();
    let file = |name: &str| dir.path().join(name);
    fs::write(file("prior name"), "original content\n").unwrap();
    fs::write(file("to delete"), "delete\n").unwrap();
    fs::write(file(".gitignore"), "ignored\n").unwrap();
    run(dir.path(), &["add", "."]);
    run(dir.path(), &["commit", "-qm", "base"]);
    run(dir.path(), &["mv", "prior name", "after name"]);
    fs::remove_file(file("to delete")).unwrap();
    fs::write(file("ignored"), "should not appear").unwrap();
    fs::write(file("only local"), "hello\n").unwrap();
    let changes = request(&dir, json!({"op":"changes","comparison":"uncommitted"}));
    assert_eq!(
        changes["files"],
        json!([
            {"path":"after name","old_path":"prior name","status":"renamed"},
            {"path":"only local","status":"untracked"},
            {"path":"to delete","status":"deleted"}
        ])
    );
    let rename = request(
        &dir,
        json!({"op":"patch","comparison":"uncommitted","path":"after name","old_path":"prior name"}),
    );
    assert!(
        rename["text"]
            .as_str()
            .unwrap()
            .contains("rename from prior name")
    );
    let patch = request(
        &dir,
        json!({"op":"patch","comparison":"uncommitted","path":"only local"}),
    );
    assert!(patch["text"].as_str().unwrap().contains("+hello"));
}

#[test]
fn anchors_keep_the_reviewed_quote_after_an_editor_changes_it() {
    let dir = repo();
    let path = "example";
    fs::write(dir.path().join(path), "original\n").unwrap();
    run(dir.path(), &["add", "."]);
    run(dir.path(), &["commit", "-qm", "base"]);
    fs::write(dir.path().join(path), "last reviewed\n").unwrap();
    let patch = request(
        &dir,
        json!({"op":"patch","comparison":"uncommitted","path":path}),
    );
    let line = patch["text"]
        .as_str()
        .unwrap()
        .lines()
        .position(|l| l == "+last reviewed")
        .unwrap()
        + 1;
    let note = json!({"op":"feedback","comparison":"uncommitted","comments":[{
        "path":path,"revision":patch["revision"],"start_line":line,"end_line":line,
        "excerpt":"+last reviewed","comment":"Please revise this line."
    }]});
    let current = request(&dir, note.clone());
    assert_eq!(current["stale_count"], 0);
    fs::write(dir.path().join(path), "external change\n").unwrap();
    let stale = request(&dir, note);
    assert_eq!(stale["stale_count"], 1);
    assert!(stale["text"].as_str().unwrap().contains("+last reviewed"));
    assert!(!stale["text"].as_str().unwrap().contains("external change"));
}

#[test]
fn binary_and_oversized_files_keep_their_rows_and_return_explicit_status() {
    let dir = repo();
    fs::write(dir.path().join("bin"), [0, 255, 0]).unwrap();
    fs::write(dir.path().join("big"), "abcd\n".repeat(20000)).unwrap();
    let list = request(&dir, json!({"op":"changes","comparison":"uncommitted"}));
    assert_eq!(list["total"], 2);
    for (path, kind) in [("bin", "binary"), ("big", "too_large")] {
        let patch = request(
            &dir,
            json!({"op":"patch","comparison":"uncommitted","path":path}),
        );
        assert_eq!(patch["kind"], kind);
        assert!(patch.get("text").is_none());
    }
}

#[test]
fn git_options_pathspec_magic_and_traversal_do_not_expand_review_scope() {
    let dir = repo();
    fs::write(dir.path().join(":(glob)*"), "literal\n").unwrap();
    fs::write(dir.path().join("other"), "other\n").unwrap();
    let patch = request(
        &dir,
        json!({"op":"patch","comparison":"uncommitted","path":":(glob)*"}),
    );
    assert!(patch["text"].as_str().unwrap().contains("+literal"));
    assert!(!patch["text"].as_str().unwrap().contains("+other"));
    assert!(validate_path("../outside").is_err());
}

#[test]
fn staged_deletion_and_untracked_replacement_can_be_reviewed_separately() {
    let dir = repo();
    let path = dir.path().join("config");
    fs::write(&path, "original\n").unwrap();
    run(dir.path(), &["add", "."]);
    run(dir.path(), &["commit", "-qm", "base"]);
    run(dir.path(), &["rm", "--cached", "config"]);
    fs::write(&path, "replacement\n").unwrap();
    let deleted = request(
        &dir,
        json!({"op":"patch","comparison":"uncommitted","path":"config"}),
    );
    assert!(deleted["text"].as_str().unwrap().contains("-original"));
    let new = request(
        &dir,
        json!({"op":"patch","comparison":"uncommitted","path":"config","untracked":true}),
    );
    assert!(new["text"].as_str().unwrap().contains("+replacement"));
}
