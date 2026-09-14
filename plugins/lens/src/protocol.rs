use lsp_types::{Diagnostic, DiagnosticSeverity, GotoDefinitionResponse, Range};
use serde_json::Value;

pub fn frame(message: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(message).expect("JSON value serializes");
    let mut frame = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    frame.extend(body);
    frame
}

pub fn decode(buffer: &mut Vec<u8>) -> Result<Option<Value>, String> {
    let Some(header_end) = buffer.windows(4).position(|bytes| bytes == b"\r\n\r\n") else {
        return Ok(None);
    };
    let header = std::str::from_utf8(&buffer[..header_end]).map_err(|e| e.to_string())?;
    let length = header
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("Content-Length")
                .then(|| value.trim().parse::<usize>())
        })
        .ok_or("Language server omitted Content-Length")?
        .map_err(|e| e.to_string())?;
    if length > 4 * 1024 * 1024 {
        return Err("Language-server response exceeds 4 MiB.".into());
    }
    let end = header_end + 4 + length;
    if buffer.len() < end {
        return Ok(None);
    }
    let message =
        serde_json::from_slice(&buffer[header_end + 4..end]).map_err(|e| e.to_string())?;
    buffer.drain(..end);
    Ok(Some(message))
}

pub fn range(range: Range) -> String {
    format!(
        "{}:{}-{}:{}",
        range.start.line + 1,
        range.start.character + 1,
        range.end.line + 1,
        range.end.character + 1
    )
}

pub fn diagnostics(path: &str, server: &str, mut result: Value) -> Result<String, String> {
    if result["kind"] != "full" {
        return Err(format!(
            "{server} did not return a complete current diagnostic report."
        ));
    }
    let diagnostics: Vec<Diagnostic> =
        serde_json::from_value(result["items"].take()).map_err(|e| e.to_string())?;
    if diagnostics.is_empty() {
        return Ok(format!(
            "{path}: {server} reports no diagnostics for the current document."
        ));
    }
    let count = diagnostics.len();
    let mut lines = vec![format!("{path}: {count} current {server} diagnostic(s)")];
    for diagnostic in diagnostics.into_iter().take(20) {
        let severity = match diagnostic.severity {
            Some(DiagnosticSeverity::ERROR) => "error",
            Some(DiagnosticSeverity::WARNING) => "warning",
            _ => "note",
        };
        lines.push(format!(
            "{path}:{} {severity}: {}",
            range(diagnostic.range),
            diagnostic.message
        ));
    }
    if count > 20 {
        lines.push(format!("{} additional diagnostics omitted.", count - 20));
    }
    Ok(lines.join("\n"))
}

pub fn definition(result: Value) -> Result<String, String> {
    if result.is_null() {
        return Ok("Language server found no definition at this position.".into());
    }
    let locations = match serde_json::from_value::<GotoDefinitionResponse>(result)
        .map_err(|e| e.to_string())?
    {
        GotoDefinitionResponse::Scalar(location) => {
            vec![(location.uri.to_string(), location.range)]
        }
        GotoDefinitionResponse::Array(locations) => locations
            .into_iter()
            .map(|l| (l.uri.to_string(), l.range))
            .collect(),
        GotoDefinitionResponse::Link(locations) => locations
            .into_iter()
            .map(|l| (l.target_uri.to_string(), l.target_selection_range))
            .collect(),
    };
    if locations.is_empty() {
        return Ok("Language server found no definition at this position.".into());
    }
    Ok(locations
        .into_iter()
        .map(|(uri, position)| format!("{uri}:{}", range(position)))
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Adapt the TypeScript server's documented synchronous diagnostics to the
/// same lsp-types representation used for Rust/Python pull diagnostics.
pub fn typescript_diagnostics(mut result: Value) -> Result<Vec<Diagnostic>, String> {
    #[derive(serde::Deserialize)]
    struct Position {
        line: u32,
        offset: u32,
    }
    #[derive(serde::Deserialize)]
    struct TsDiagnostic {
        #[serde(rename = "startLocation")]
        start: Position,
        #[serde(rename = "endLocation")]
        end: Position,
        #[serde(rename = "message")]
        text: String,
        category: String,
    }
    if result["success"] != true {
        return Err(format!("TypeScript diagnostic request failed: {result}"));
    }
    let values: Vec<TsDiagnostic> = serde_json::from_value(result["body"].take())
        .map_err(|e| format!("TypeScript diagnostic response: {e}"))?;
    values
        .into_iter()
        .map(|d| {
            let position = |p: Position| -> Result<lsp_types::Position, String> {
                Ok(lsp_types::Position::new(
                    p.line
                        .checked_sub(1)
                        .ok_or("TypeScript line must be 1-based")?,
                    p.offset
                        .checked_sub(1)
                        .ok_or("TypeScript offset must be 1-based")?,
                ))
            };
            Ok(Diagnostic {
                range: Range::new(position(d.start)?, position(d.end)?),
                severity: Some(match d.category.as_str() {
                    "error" => DiagnosticSeverity::ERROR,
                    "warning" => DiagnosticSeverity::WARNING,
                    _ => DiagnosticSeverity::INFORMATION,
                }),
                message: d.text,
                ..Diagnostic::default()
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fragmented_unicode_frames_do_not_consume_the_next_message() {
        let first = json!({"id":1,"result":"🦀"});
        let second = json!({"id":2,"result":[]});
        let bytes = frame(&first);
        let mut input = bytes[..bytes.len() - 1].to_vec();
        assert_eq!(decode(&mut input).unwrap(), None);
        input.extend(&bytes[bytes.len() - 1..]);
        input.extend(frame(&second));
        assert_eq!(decode(&mut input).unwrap(), Some(first));
        assert_eq!(decode(&mut input).unwrap(), Some(second));
        assert!(input.is_empty());
    }

    #[test]
    fn incomplete_report_is_never_claimed_clean() {
        assert!(diagnostics("main.rs", "test-server", json!({"kind":"unchanged"})).is_err());
        let error = diagnostics(
            "main.rs",
            "test-server",
            json!({"kind":"full","items":[{
                "range":{"start":{"line":1,"character":2},"end":{"line":1,"character":4}},
                "severity":1,"message":"expected u32, found &str"
            }]}),
        )
        .unwrap();
        assert!(error.contains("main.rs:2:3-2:5 error: expected u32, found &str"));
        assert!(
            diagnostics("main.rs", "test-server", json!({"kind":"full","items":[]}))
                .unwrap()
                .contains("no diagnostics")
        );
    }

    #[test]
    fn typescript_sync_reports_require_complete_positions_and_body() {
        let items = typescript_diagnostics(json!({"success":true,"body":[{
            "startLocation":{"line":2,"offset":3}, "endLocation":{"line":2,"offset":8},
            "message":"Type string is not assignable to number", "category":"error"
        }]}))
        .unwrap();
        assert_eq!(items[0].range.start, lsp_types::Position::new(1, 2));
        assert_eq!(items[0].severity, Some(DiagnosticSeverity::ERROR));
        assert!(typescript_diagnostics(json!({"success":false})).is_err());
        assert!(
            typescript_diagnostics(json!({"success":true,"body":[]}))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn navigation_renders_location_links_and_empty_results() {
        let output = definition(json!([{
            "targetUri":"file:///project/main.rs",
            "targetRange":{"start":{"line":1,"character":0},"end":{"line":4,"character":1}},
            "targetSelectionRange":{"start":{"line":1,"character":3},"end":{"line":1,"character":11}}
        }])).unwrap();
        assert_eq!(output, "file:///project/main.rs:2:4-2:12");
        assert!(definition(Value::Null).unwrap().contains("no definition"));
    }
}
