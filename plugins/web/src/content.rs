use scraper::{Html, Selector};
use serde_json::Value;
use url::Url;

pub const MAX_CONTENT_CHARS: usize = 20_000;

pub fn http_url(value: &str) -> Result<Url, String> {
    let mut url = Url::parse(value).map_err(|error| format!("Invalid URL: {error}"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("Expected an absolute HTTP or HTTPS URL.".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Credentials in URLs are unsupported.".into());
    }
    url.set_fragment(None);
    Ok(url)
}

fn selector(value: &str) -> Selector {
    Selector::parse(value).expect("static HTML selector")
}

fn text(element: scraper::ElementRef<'_>) -> String {
    element
        .text()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn search(body: &str) -> Result<String, String> {
    let response: Value = serde_json::from_str(body).map_err(|_| "Exa returned invalid JSON.")?;
    let entries = response
        .get("results")
        .and_then(Value::as_array)
        .ok_or("Exa response has no results array.")?;
    let mut results = Vec::new();
    for result in entries {
        let Some(title) = result.get("title").and_then(Value::as_str) else {
            continue;
        };
        let Some(url) = result.get("url").and_then(Value::as_str) else {
            continue;
        };
        let Ok(url) = http_url(url) else {
            continue;
        };
        if title.trim().is_empty() {
            continue;
        }
        let title: String = title.trim().chars().take(500).collect();
        let excerpt = result
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .chars()
            .take(3000)
            .collect::<String>();
        results.push(format!("{}. {title}\n{url}\n{excerpt}", results.len() + 1));
        if results.len() == 5 {
            break;
        }
    }
    if results.is_empty() {
        return Err("Exa returned no usable results. No other provider was called.".into());
    }
    Ok(format!("Exa search results\n\n{}", results.join("\n\n")))
}

pub fn readable(url: &Url, content_type: &str, body: &str) -> Result<String, String> {
    let html = content_type.contains("html");
    let (title, text) = if html {
        let document = Html::parse_document(body);
        let title = document
            .select(&selector("title"))
            .next()
            .map(text)
            .unwrap_or_default();
        let main = ["main", "article", "body"]
            .into_iter()
            .find_map(|tag| {
                document
                    .select(&selector(tag))
                    .next()
                    .map(|node| node.html())
            })
            .unwrap_or_else(|| body.to_string());
        let text = html2text::from_read(main.as_bytes(), 100)
            .map_err(|error| format!("Cannot extract readable HTML: {error}"))?;
        (title, text)
    } else if content_type.starts_with("text/") || content_type.contains("json") {
        (String::new(), body.to_string())
    } else {
        return Err(format!(
            "Unsupported content type {content_type:?}; source_fetch reads HTML or text."
        ));
    };
    if text.trim().is_empty() {
        return Err("The selected page contained no readable text.".into());
    }
    let mut chars = text.chars();
    let bounded: String = chars.by_ref().take(MAX_CONTENT_CHARS).collect();
    let truncation = if chars.next().is_some() {
        "\n\n[Content truncated at 20,000 characters.]"
    } else {
        ""
    };
    Ok(format!("{title}\nSource: {url}\n\n{bounded}{truncation}"))
}

pub fn note(url: &str, note: &str) -> Result<String, String> {
    let url = http_url(url)?;
    if note.trim().is_empty() || note.len() > 16_000 {
        return Err("Supply a nonempty source note of at most 16,000 bytes.".into());
    }
    Ok(format!(
        "## Saved source\n\nSource: {url}\n\n{}",
        note.trim()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_formats_exa_results_and_skips_invalid_sources() {
        let output = search(r#"{"results":[
            {"title":"Invalid", "url":"file:///private"},
            {"title":"Rust & std", "url":"https://doc.rust-lang.org/std/", "text":"Read real documentation."},
            {"title":"No excerpt", "url":"https://example.test/"}
        ]}"#).unwrap();
        assert_eq!(
            output,
            "Exa search results\n\n1. Rust & std\nhttps://doc.rust-lang.org/std/\nRead real documentation.\n\n2. No excerpt\nhttps://example.test/\n"
        );
    }

    #[test]
    fn search_bounds_results_and_does_not_echo_provider_error_bodies() {
        let result = serde_json::json!({"title": "Rust", "url": "https://example.test/", "text": "🦀".repeat(3001)});
        let output = search(&serde_json::json!({"results": vec![result; 6]}).to_string()).unwrap();
        assert_eq!(output.matches("https://example.test/").count(), 5);
        assert_eq!(output.matches('🦀').count(), 15_000);
        for body in [
            "not JSON",
            r#"{"error":"provider-private-detail"}"#,
            r#"{"results":[]}"#,
            r#"{"results":[{"title":"Missing URL"}]}"#,
        ] {
            let error = search(body).unwrap_err();
            assert!(!error.contains("provider-private-detail"));
        }
    }

    #[test]
    fn fetch_extracts_main_content_and_bounds_unicode_without_script_text() {
        let url = http_url("https://example.test/page#section").unwrap();
        let output = readable(&url, "text/html; charset=utf-8", "<title>Guide</title><nav>Skip navigation</nav><main><p>Hello &amp; welcome.</p><script>invisible()</script><pre>let a = 1;</pre></main>").unwrap();
        assert!(output.contains("Hello & welcome."));
        assert!(output.contains("let a = 1;"));
        assert!(!output.contains("invisible"));
        assert!(!output.contains("Skip navigation"));
        let output = readable(&url, "text/plain", &"🦀".repeat(MAX_CONTENT_CHARS + 1)).unwrap();
        assert_eq!(output.matches('🦀').count(), MAX_CONTENT_CHARS);
        assert!(output.contains("Content truncated"));
    }

    #[test]
    fn saved_notes_validate_content_and_preserve_the_source() {
        let saved = note("https://doc.rust-lang.org/std/", "Rust standard library.").unwrap();
        assert_eq!(
            saved,
            "## Saved source\n\nSource: https://doc.rust-lang.org/std/\n\nRust standard library."
        );
        assert!(note("https://example.test/", " ").is_err());
        assert!(http_url("file:///etc/passwd").is_err());
        assert!(http_url("https://user:secret@example.test/").is_err());
    }
}
