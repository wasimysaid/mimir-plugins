//! Lexical path normalization shared by the rule layers.
//!
//! The plugin sandbox exposes only the workspace preopen, so matching works on
//! lexical forms: pi-verdict degrades to the lexical form whenever `realpath`
//! fails, and in the sandbox that is always the case (documented limitation).
//! `~` and `$HOME` spellings expand through a known home directory when the
//! host environment provides one and otherwise stay a literal `~` marker so
//! config and tool-call spellings still normalize to the same form.

/// Expand a leading `~` or `$HOME` prefix. `$HOME` only expands when followed
/// by a separator or end of string; `~` expands wherever it starts the string
/// (both mirror upstream).
pub fn expand_home(p: &str, home: Option<&str>) -> String {
    let expanded = |rest: &str| match home {
        Some(home) => format!("{home}{rest}"),
        None => format!("~{rest}"),
    };
    if let Some(rest) = p.strip_prefix('~') {
        return expanded(rest);
    }
    if let Some(rest) = p
        .strip_prefix("$HOME")
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
    {
        return expanded(rest);
    }
    p.to_string()
}

/// Lexical absolutization: home expansion, cwd join, and `.`/`..` resolution.
/// `~`-rooted markers normalize like absolute paths without resolving against
/// the cwd.
pub fn resolve(cwd: &str, p: &str, home: Option<&str>) -> String {
    let expanded = expand_home(p, home);
    let absolute = if expanded.starts_with('/') || expanded.starts_with('~') {
        expanded
    } else if p.is_empty() {
        cwd.to_string()
    } else {
        format!("{cwd}/{p}")
    };
    normalize(&absolute)
}

/// Collapse `.`/`..`/duplicate separators under a preserved `/` or `~` root.
fn normalize(path: &str) -> String {
    // The root prefix is "" for `/` (the separator folds into the join) and
    // "~" for the home marker.
    let (root, rest) = if let Some(rest) = path.strip_prefix('~') {
        ("~", rest)
    } else if let Some(rest) = path.strip_prefix('/') {
        ("", rest)
    } else {
        return path.to_string();
    };
    let mut out: Vec<&str> = Vec::new();
    for segment in rest.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    if out.is_empty() {
        return if root.is_empty() {
            "/".to_string()
        } else {
            root.to_string()
        };
    }
    let joined = out.join("/");
    format!("{root}/{joined}")
}

/// `child == base || child` starts at a segment boundary under `base`.
pub fn path_starts_with(child: &str, base: &str) -> bool {
    if child == base {
        return true;
    }
    child
        .strip_prefix(base)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Path-like tokens in a shell command string, ported from upstream's
/// `BASH_PATH_TOKENS`: `~/…`/`$HOME/…`, absolute, `./…`/`../…`, and
/// `word/word` relative forms. The extractor is an evidence producer, never
/// an adjudicator: obfuscated spellings simply produce no signal.
pub fn bash_path_tokens(command: &str) -> Vec<String> {
    static TOKENS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = TOKENS.get_or_init(|| {
        regex::Regex::new(
            r"(?:~|\$HOME)(?:/[A-Za-z0-9_.@*-]+)*|/(?:[A-Za-z0-9_.@*-]+/)*[A-Za-z0-9_.@*-]*|\.{1,2}(?:/[A-Za-z0-9_.-]+)+|[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)+",
        )
        .expect("bash path token regex must compile")
    });
    re.find_iter(command)
        .map(|m| m.as_str().to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_home_uses_the_known_home() {
        assert_eq!(expand_home("~/.ssh", Some("/h/u")), "/h/u/.ssh");
        assert_eq!(expand_home("$HOME/x", Some("/h/u")), "/h/u/x");
        assert_eq!(expand_home("$HOME", Some("/h/u")), "/h/u");
    }

    #[test]
    fn unknown_home_keeps_a_literal_marker() {
        assert_eq!(expand_home("~/.ssh", None), "~/.ssh");
        assert_eq!(expand_home("$HOME/x", None), "~/x");
        // `$HOME` without a following separator stays a plain relative name.
        assert_eq!(expand_home("$HOMEDIR/x", Some("/h/u")), "$HOMEDIR/x");
    }

    #[test]
    fn resolve_lexically_normalizes() {
        let cwd = "/proj/app";
        assert_eq!(resolve(cwd, "src/a.rs", None), "/proj/app/src/a.rs");
        assert_eq!(resolve(cwd, "./a/./b", None), "/proj/app/a/b");
        assert_eq!(resolve(cwd, "a/../b", None), "/proj/app/b");
        assert_eq!(resolve(cwd, "/abs/x", None), "/abs/x");
        assert_eq!(resolve(cwd, "", None), "/proj/app");
        assert_eq!(resolve(cwd, "~/.ssh/id", Some("/h/u")), "/h/u/.ssh/id");
        assert_eq!(resolve(cwd, "~/a/../b", None), "~/b");
        assert_eq!(resolve("/x", "/a//b//", None), "/a/b");
    }

    #[test]
    fn path_starts_with_honors_segment_boundaries() {
        assert!(path_starts_with("/p/a/b", "/p/a"));
        assert!(path_starts_with("/p/a", "/p/a"));
        assert!(!path_starts_with("/p/ab", "/p/a"));
        assert!(!path_starts_with("/p", "/p/a"));
        assert!(!path_starts_with("~/a", "/a"));
    }

    #[test]
    fn bash_path_tokens_cover_the_upstream_forms() {
        let tokens = bash_path_tokens("cat ~/.ssh/id_rsa /etc/passwd ./x $HOME/y a/b");
        assert_eq!(
            tokens,
            ["~/.ssh/id_rsa", "/etc/passwd", "./x", "$HOME/y", "a/b"]
        );
    }

    #[test]
    fn base64_blobs_produce_no_path_signal() {
        assert!(bash_path_tokens("echo aGVsbG8gd29ybGQ=").is_empty());
        assert!(bash_path_tokens("ls -la").is_empty());
    }
}
