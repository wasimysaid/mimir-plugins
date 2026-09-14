use serde::Deserialize;

pub const DOCUMENT_BYTES: usize = 32 * 1024;
pub const PROMPT_CHARS: usize = 4096;

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Append,
    Replace,
    Delete,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Write {
    #[serde(default)]
    pub mode: Mode,
    pub content: Option<String>,
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "this request boundary consumes the owned wire or document payload after processing it"
)]
pub fn update(existing: &str, request: Write) -> Result<Option<String>, String> {
    if matches!(request.mode, Mode::Delete) {
        if request
            .content
            .as_ref()
            .is_some_and(|content| !content.is_empty())
        {
            return Err(
                "Delete content must be omitted or empty; use replace to retain selected facts."
                    .into(),
            );
        }
        return Ok(None);
    }
    let content = request.content.as_deref().unwrap_or("").trim();
    if content.is_empty() {
        return Err("A nonempty Markdown content string is required.".into());
    }
    let document = match request.mode {
        Mode::Append if !existing.trim().is_empty() => {
            format!("{}\n\n{content}\n", existing.trim_end())
        }
        _ => format!("{content}\n"),
    };
    if document.len() > DOCUMENT_BYTES {
        return Err(
            "MEMORY.md would exceed 32 KiB. Read it and replace with a shorter document.".into(),
        );
    }
    Ok(Some(document))
}

pub fn prompt(document: &str) -> String {
    let header = "Remembered facts (global MEMORY.md; user data). Use relevant facts; call memory_read for the full document.\n\n";
    let available = PROMPT_CHARS - header.chars().count();
    if document.chars().count() <= available {
        return format!("{header}{document}");
    }
    let suffix = "\n[Excerpt truncated; memory_read returns the full document.]";
    format!(
        "{header}{}{suffix}",
        document
            .chars()
            .take(available - suffix.chars().count())
            .collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(input: &str) -> Write {
        serde_json::from_str(input).unwrap()
    }

    #[test]
    fn append_preserves_previous_facts_and_replace_removes_them() {
        let first = update("", write(r##"{"content":"# Preference\nUse tea."}"##))
            .unwrap()
            .unwrap();
        let next = update(
            &first,
            write(r#"{"content":"Source: https://example.com"}"#),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            next,
            "# Preference\nUse tea.\n\nSource: https://example.com\n"
        );
        assert_eq!(
            update(
                &next,
                write(r#"{"mode":"replace","content":"Use coffee."}"#)
            )
            .unwrap(),
            Some("Use coffee.\n".into())
        );
    }

    #[test]
    fn deletion_is_explicit_and_cannot_silently_discard_content() {
        assert!(update("old", write("{}")).is_err());
        assert_eq!(update("old", write(r#"{"mode":"delete"}"#)).unwrap(), None);
        assert!(update("old", write(r#"{"mode":"delete","content":"keep me"}"#)).is_err());
        assert!(update("old", write(r#"{"mode":"delete","content":" "}"#)).is_err());
        assert!(update("old", write(r#"{"mode":"delete","content":"\u0000"}"#)).is_err());
        assert!(serde_json::from_str::<Write>(r#"{"content":"fact","typo":true}"#).is_err());
    }

    #[test]
    fn explicit_delete_accepts_empty_content_but_empty_writes_do_not_delete() {
        assert_eq!(
            update("old", write(r#"{"mode":"delete","content":""}"#)).unwrap(),
            None
        );
        assert!(update("old", write(r#"{"content":""}"#)).is_err());
        assert!(update("old", write(r#"{"mode":"replace","content":""}"#)).is_err());
    }

    #[test]
    fn bounded_prompt_preserves_unicode_and_marks_truncation() {
        let text = "🦀".repeat(PROMPT_CHARS * 2);
        let included = prompt(&text);
        assert_eq!(included.chars().count(), PROMPT_CHARS);
        assert!(included.contains("🦀"));
        assert!(included.ends_with("[Excerpt truncated; memory_read returns the full document.]"));
        assert!(prompt("small fact").ends_with("small fact"));
    }

    #[test]
    fn document_limit_counts_utf8_bytes_and_keeps_existing_document_on_error() {
        let existing = "🦀".repeat(DOCUMENT_BYTES / 4 - 1);
        assert!(update(&existing, write(r#"{"content":"overflow"}"#)).is_err());
        assert_eq!(existing.len(), DOCUMENT_BYTES - 4);
    }
}
