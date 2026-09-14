use mimir_plugin_sdk::raw::tool_invocation;
use mimir_plugin_sdk::raw::{agent_handlers, agent_types as types, tool_catalog};
use mimir_plugin_sdk::{CallContext, Plugin, Tools};
use serde_json::{Value, json};
use url::{Position, Url};
use wasip3::http::{client, types as http};

use crate::content;

struct Web {
    _tools: tool_catalog::Registration,
}
const SEARCH_URL: &str = "https://api.exa.ai/search";
const MAX_RESPONSE_BYTES: usize = 2_000_000;

fn check_cancelled(context: &CallContext) -> Result<(), String> {
    if context.is_cancelled() {
        Err("Web operation cancelled.".into())
    } else {
        Ok(())
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "the operation keeps its ordered protocol or scene construction steps together"
)]
async fn request(
    context: &CallContext,
    mut url: Url,
    post: Option<(&str, &[u8])>,
) -> Result<(Url, String, String), String> {
    for redirects in 0..=5 {
        check_cancelled(context)?;
        let mut fields = vec![
            (
                "accept".into(),
                b"text/html, text/plain, application/json".to_vec(),
            ),
            (
                "user-agent".into(),
                b"Mozilla/5.0 (compatible; Mimir-Web/0.1)".to_vec(),
            ),
        ];
        if let Some((api_key, _)) = post {
            fields.push(("x-api-key".into(), api_key.as_bytes().to_vec()));
            fields.push(("content-type".into(), b"application/json".to_vec()));
        }
        let headers = http::Fields::from_list(&fields).map_err(|_| "Invalid HTTP headers")?;
        let options = http::RequestOptions::new();
        let timeout = context
            .snapshot()?
            .deadline_remaining_ms
            .unwrap_or(30_000)
            .min(30_000)
            * 1_000_000;
        options
            .set_connect_timeout(Some(timeout))
            .map_err(|error| format!("Invalid HTTP timeout: {error:?}"))?;
        options
            .set_first_byte_timeout(Some(timeout))
            .map_err(|error| format!("Invalid HTTP timeout: {error:?}"))?;
        options
            .set_between_bytes_timeout(Some(timeout))
            .map_err(|error| format!("Invalid HTTP timeout: {error:?}"))?;
        let body = post.map(|(_, bytes)| {
            let (mut writer, reader) = wasip3::wit_stream::new();
            let bytes = bytes.to_vec();
            mimir_plugin_sdk::wit_bindgen::spawn_local(async move {
                let _ = writer.write_all(bytes).await;
            });
            reader
        });
        let (trailers, trailer_result) = wasip3::wit_future::new(|| Ok(None));
        drop(trailers);
        let (request, sent) = http::Request::new(headers, body, trailer_result, Some(options));
        if post.is_some() {
            request
                .set_method(&http::Method::Post)
                .map_err(|()| "Invalid HTTP method")?;
        }
        request
            .set_scheme(Some(&if url.scheme() == "https" {
                http::Scheme::Https
            } else {
                http::Scheme::Http
            }))
            .map_err(|()| "Invalid HTTP scheme")?;
        request
            .set_authority(Some(&url[Position::BeforeHost..Position::AfterPort]))
            .map_err(|()| "Invalid HTTP authority")?;
        request
            .set_path_with_query(Some(&url[Position::BeforePath..Position::AfterQuery]))
            .map_err(|()| "Invalid HTTP path")?;
        let response = client::send(request)
            .await
            .map_err(|error| format!("HTTP request failed: {error:?}"))?;
        check_cancelled(context)?;
        let headers = response.get_headers();
        if matches!(response.get_status_code(), 301 | 302 | 303 | 307 | 308) {
            if post.is_some() {
                return Err(
                    "Exa returned a redirect; authenticated searches never follow redirects."
                        .into(),
                );
            }
            if redirects == 5 {
                return Err("HTTP redirect limit exceeded.".into());
            }
            let locations = headers.get("location");
            let location = locations.first().ok_or("HTTP redirect has no Location")?;
            let location =
                std::str::from_utf8(location).map_err(|_| "Invalid redirect Location")?;
            url = content::http_url(
                url.join(location)
                    .map_err(|error| error.to_string())?
                    .as_str(),
            )?;
            continue;
        }
        if !(200..300).contains(&response.get_status_code()) {
            return Err(format!(
                "HTTP {} from {}. No alternate provider was called.",
                response.get_status_code(),
                url.host_str().unwrap_or("server")
            ));
        }
        let content_types = headers.get("content-type");
        let content_type = content_types
            .first()
            .map(|value| String::from_utf8_lossy(value).to_ascii_lowercase())
            .unwrap_or_default();
        let (received, result) = wasip3::wit_future::new(|| Ok(()));
        drop(received);
        let (mut stream, completion) = http::Response::consume_body(response, result);
        let mut bytes = Vec::new();
        loop {
            check_cancelled(context)?;
            let (status, chunk) = stream.read(Vec::with_capacity(64 * 1024)).await;
            if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err("HTTP response exceeds 2 MB.".into());
            }
            bytes.extend(chunk);
            match status {
                mimir_plugin_sdk::wit_bindgen::StreamResult::Complete(_) => {}
                mimir_plugin_sdk::wit_bindgen::StreamResult::Dropped => break,
                mimir_plugin_sdk::wit_bindgen::StreamResult::Cancelled => {
                    return Err("HTTP body read cancelled.".into());
                }
            }
        }
        completion
            .await
            .map_err(|error| format!("HTTP body failed: {error:?}"))?;
        // Transmission can finish only after the response body has drained.
        drop(stream);
        sent.await
            .map_err(|error| format!("HTTP request body failed: {error:?}"))?;
        let text = String::from_utf8(bytes).map_err(|_| "Page is not UTF-8 text")?;
        return Ok((url, content_type, text));
    }
    unreachable!("bounded redirect loop returns")
}

use mimir_plugin_sdk::json::encode as json_value;
use mimir_plugin_sdk::raw::{json::JsonNode, presentation};

fn field<'a>(input: &'a types::JsonValue, name: &str) -> Result<&'a str, String> {
    let Some(JsonNode::Object(fields)) = input.nodes.get(input.root as usize) else {
        return Err("Expected an object.".into());
    };
    let value = fields
        .iter()
        .find(|field| field.key == name)
        .and_then(|field| input.nodes.get(field.value as usize));
    match value {
        Some(JsonNode::StringValue(value)) if !value.trim().is_empty() => Ok(value.trim()),
        _ => Err(format!("{name} must be a nonempty string.")),
    }
}

async fn run(
    context: &CallContext,
    name: &str,
    input: &types::JsonValue,
) -> Result<String, String> {
    match name {
        "source_search" => {
            let query = field(input, "query")?;
            let api_key = wasip3::cli::environment::get_environment()
                .into_iter()
                .find(|(name, value)| name == "EXA_API_KEY" && !value.trim().is_empty())
                .map(|(_, value)| value)
                .ok_or("Exa search requires EXA_API_KEY in Mimir's launch environment. No other provider was called.")?;
            let payload = json!({"query": query, "numResults": 5, "contents": {"text": {"maxCharacters": 3000}}}).to_string();
            let (_, _, body) = request(
                context,
                content::http_url(SEARCH_URL)?,
                Some((&api_key, payload.as_bytes())),
            )
            .await?;
            content::search(&body)
        }
        "source_fetch" => {
            let (url, content_type, body) =
                request(context, content::http_url(field(input, "url")?)?, None).await?;
            content::readable(&url, &content_type, &body)
        }
        "source_save" => {
            let note = content::note(field(input, "url")?, field(input, "note")?)?;
            check_cancelled(context)?;
            // The operation owns this snapshot and its exact provider generations.
            // No live lookup, retry, alternate writer or private memory state access.
            let snapshot = tool_invocation::acquire(context, None).await?;
            let result = snapshot
                .invoke("memory_write".into(), json_value(json!({"content": note})))
                .await?;
            if result.is_error {
                return Err(format!(
                    "memory_write rejected the source note: {}",
                    result.content
                ));
            }
            Ok(format!(
                "Source note saved through memory_write.\n{}",
                result.content
            ))
        }
        _ => Err(format!("Unknown web tool: {name}")),
    }
}

fn contribution(
    name: &str,
    summary: &str,
    fields: &[(&str, &str)],
    permission: tool_catalog::PermissionLevel,
) -> tool_catalog::Contribution {
    let properties: serde_json::Map<String, Value> = fields
        .iter()
        .map(|(name, description)| {
            (
                (*name).into(),
                json!({"type": "string", "description": description}),
            )
        })
        .collect();
    tool_catalog::Contribution {
        callback: agent_handlers::AgentInterceptor::new(name),
        descriptor: tool_catalog::Descriptor {
            name: name.into(), summary: summary.into(), usage: summary.into(),
            input_schema: json_value(json!({"type": "object", "properties": properties, "required": fields.iter().map(|(name, _)| *name).collect::<Vec<_>>(), "additionalProperties": false})),
            examples: vec![], recovery: "Report provider errors honestly. Correct invalid input; do not repeat a completed source save.".into(),
            permission_level: permission, use_scope: tool_catalog::UseScope::AllModes,
            presentation: types::ToolPresentation {
                title: match name { "source_search" => "Search sources", "source_fetch" => "Fetch source", _ => "Save source" }.into(),
                display_kind: presentation::ToolDisplayKind::Web, summary: None, locations: vec![],
                result_state: presentation::ToolResultState::Normal, preview: presentation::ToolPreviewPolicy::Compact, subagent: None,
            },
        },
        expected_generation: None,
        pin_predecessor: false,
    }
}

impl Plugin for Web {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        let tools = tool_catalog::publish(vec![
            contribution(
                "source_search",
                "Search the web with Exa. Requires EXA_API_KEY and returns up to five titles, URLs and excerpts; use source_fetch on a selected URL for readable content.",
                &[("query", "Search terms")],
                tool_catalog::PermissionLevel::ReadOnly,
            ),
            contribution(
                "source_fetch",
                "Fetch an HTTP(S) page as readable text, bounded to 20,000 characters. HTML and textual content only.",
                &[("url", "Selected result URL")],
                tool_catalog::PermissionLevel::ReadOnly,
            ),
            contribution(
                "source_save",
                "Explicitly save a selected source URL and note through the memory plugin's memory_write tool. Requires memory only for this operation; appends to durable global MEMORY.md.",
                &[
                    ("url", "Source URL"),
                    ("note", "Fact or note to remember, at most 16,000 bytes"),
                ],
                tool_catalog::PermissionLevel::Write,
            ),
        ])?;
        Ok(Self { _tools: tools })
    }
}

impl Tools for Web {
    async fn intercept_tool_execution(
        &self,
        context: &CallContext,
        handler: &str,
        input: types::ToolExecution,
    ) -> Result<types::ToolResult, String> {
        let result = run(context, handler, &input.input).await;
        let is_error = result.is_err();
        Ok(types::ToolResult {
            content: result.unwrap_or_else(|error| error),
            model_content: None,
            is_error,
            metadata: None,
            output_profile: json_value(json!({"profile": "generic"})),
            presentation: None,
            display_content: vec![],
            retry_policy: types::ToolRetryPolicy::Retryable,
            model_guidance: None,
        })
    }
}

mimir_plugin_sdk::export!(Web, tools);
