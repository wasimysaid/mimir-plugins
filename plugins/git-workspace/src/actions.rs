use crate::{Git, GitOutput, workspace};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Capabilities {},
    Commit {
        title: String,
        #[serde(default)]
        body: String,
    },
    Amend {
        title: String,
        #[serde(default)]
        body: String,
    },
    Push {},
}

pub struct Failure {
    code: &'static str,
    message: String,
}

impl Failure {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn git(code: &'static str, action: &str, out: &GitOutput) -> Self {
        Self::new(
            code,
            format!("{action}: {}", String::from_utf8_lossy(&out.stderr).trim()),
        )
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::new("failed", message)
    }
}

pub async fn dispatch(git: Git<'_>, cwd: &str, request: Request) -> Value {
    let outcome = match request {
        Request::Capabilities {} => capabilities(git, cwd).await,
        Request::Commit { title, body } => commit(git, cwd, &title, &body, false).await,
        Request::Amend { title, body } => commit(git, cwd, &title, &body, true).await,
        Request::Push {} => push(git, cwd).await,
    };
    match outcome {
        Ok(mut value) => {
            value["ok"] = json!(true);
            value
        }
        Err(failure) => json!({"ok": false, "code": failure.code, "message": failure.message}),
    }
}

#[derive(Default)]
struct Status {
    branch: Option<String>,
    upstream: bool,
    has_commit: bool,
    changed: bool,
    conflicted: bool,
}

async fn status(git: Git<'_>, cwd: &str) -> Result<Status, Failure> {
    let out = git
        .run(
            cwd,
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--untracked-files=all",
            ],
            512 * 1024,
        )
        .await?;
    if out.code != 0 || out.truncated {
        return Err(Failure::git(
            "failed",
            "Git could not read the checkout",
            &out,
        ));
    }
    let mut status = Status::default();
    let mut fields = out.stdout.split(|b| *b == 0);
    while let Some(field) = fields.next() {
        if let Some(oid) = field.strip_prefix(b"# branch.oid ") {
            status.has_commit = oid != b"(initial)";
        } else if let Some(head) = field.strip_prefix(b"# branch.head ") {
            status.branch =
                (head != b"(detached)").then(|| String::from_utf8_lossy(head).into_owned());
        } else if field.starts_with(b"# branch.upstream ") {
            status.upstream = true;
        } else {
            match field.first() {
                Some(b'u') => status.conflicted = true,
                Some(b'1' | b'?') => {}
                // A rename or copy record is followed by its source path.
                Some(b'2') => _ = fields.next(),
                _ => continue,
            }
            status.changed = true;
        }
    }
    Ok(status)
}

/// Amending rewrites the last commit, so only a commit that no other branch,
/// tag, remote branch or workspace base contains can be amended without a force-push.
async fn amendable(git: Git<'_>, cwd: &str, branch: &str) -> Result<bool, Failure> {
    let out = git
        .run(
            cwd,
            &[
                "for-each-ref",
                "--contains",
                "HEAD",
                "--format=%(refname)",
                "refs/heads",
                "refs/tags",
                "refs/remotes",
                "refs/mimir",
            ],
            64 * 1024,
        )
        .await?;
    if out.code != 0 || out.truncated {
        return Ok(false);
    }
    let own = format!("refs/heads/{branch}");
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .all(|reference| reference == own))
}

async fn config(git: Git<'_>, cwd: &str, key: &str) -> Result<Option<String>, Failure> {
    let out = git.run(cwd, &["config", "--get", key], 4096).await?;
    Ok((out.code == 0).then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned()))
}

/// Git's own push remote precedence, then `origin`, then a sole remote.
async fn push_remote(git: Git<'_>, cwd: &str, branch: &str) -> Result<Option<String>, Failure> {
    for key in [
        format!("branch.{branch}.pushRemote"),
        "remote.pushDefault".into(),
        format!("branch.{branch}.remote"),
    ] {
        if let Some(remote) = config(git, cwd, &key).await?.filter(|r| r != ".") {
            return Ok(Some(remote));
        }
    }
    let out = git.run(cwd, &["remote"], 64 * 1024).await?;
    let text = String::from_utf8_lossy(&out.stdout);
    let remotes: Vec<_> = text.lines().collect();
    Ok(match remotes.as_slice() {
        _ if remotes.contains(&"origin") => Some("origin".into()),
        [only] => Some((*only).into()),
        _ => None,
    })
}

async fn capabilities(git: Git<'_>, cwd: &str) -> Result<Value, Failure> {
    let status = status(git, cwd).await?;
    let branch = status.branch.as_deref().filter(|_| !status.conflicted);
    let amend = match branch {
        Some(branch) if status.has_commit => amendable(git, cwd, branch).await?,
        _ => false,
    };
    let push = match branch {
        Some(branch) if status.has_commit => push_remote(git, cwd, branch).await?.is_some(),
        _ => false,
    };
    Ok(json!({
        "commit": branch.is_some() && status.changed,
        "amend": amend,
        "push": push,
    }))
}

async fn commit(
    git: Git<'_>,
    cwd: &str,
    title: &str,
    body: &str,
    amend: bool,
) -> Result<Value, Failure> {
    if title.trim().is_empty() || title.contains('\n') {
        return Err(Failure::new(
            "invalid_request",
            "Write a one-line commit title.",
        ));
    }
    let status = status(git, cwd).await?;
    let branch = status
        .branch
        .ok_or_else(|| Failure::new("detached_head", "Switch to a branch before committing."))?;
    if status.conflicted {
        return Err(Failure::new(
            "conflicts",
            "Resolve the conflicted files before committing.",
        ));
    }
    if amend && !(status.has_commit && amendable(git, cwd, &branch).await?) {
        return Err(Failure::new(
            "not_amendable",
            "The last commit is shared with another branch, tag or remote. Amending it would need a force-push.",
        ));
    }
    if !amend && !status.changed {
        return Err(Failure::new(
            "nothing_to_commit",
            "There are no changes to commit.",
        ));
    }
    let add = git.run(cwd, &["add", "--all"], 8192).await?;
    if add.code != 0 {
        return Err(Failure::git(
            "commit_failed",
            "Git could not stage the changes",
            &add,
        ));
    }
    let mut args = vec!["commit", "--quiet", "-m", title];
    if !body.trim().is_empty() {
        args.extend(["-m", body]);
    }
    if amend {
        args.push("--amend");
    }
    let out = git.run(cwd, &args, 16 * 1024).await?;
    if out.code != 0 {
        return Err(Failure::git("commit_failed", "Git could not commit", &out));
    }
    let head = workspace::rev(git, cwd, "HEAD").await?;
    Ok(json!({"branch": branch, "head": head}))
}

/// Pushes the branch to the same name on its remote, never forcing.
async fn push(git: Git<'_>, cwd: &str) -> Result<Value, Failure> {
    let status = status(git, cwd).await?;
    let branch = status.branch.filter(|_| status.has_commit).ok_or_else(|| {
        Failure::new(
            "detached_head",
            "Switch to a branch with a commit before pushing.",
        )
    })?;
    let remote = push_remote(git, cwd, &branch)
        .await?
        .ok_or_else(|| Failure::new("no_remote", "This repository has no remote to push to."))?;
    let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
    let mut args = vec!["push", "--porcelain"];
    if !status.upstream {
        args.push("--set-upstream");
    }
    args.extend(["--", &remote, &refspec]);
    let out = git.run(cwd, &args, 64 * 1024).await?;
    if out.code != 0 {
        return Err(
            if out
                .stdout
                .split(|b| *b == b'\n')
                .any(|l| l.starts_with(b"!\t"))
            {
                Failure::new(
                    "push_rejected",
                    "The remote branch has commits this checkout does not have. Pull them before pushing.",
                )
            } else {
                Failure::git("push_failed", "Git could not push", &out)
            },
        );
    }
    Ok(json!({"branch": branch, "remote": remote}))
}

#[cfg(test)]
mod tests;
