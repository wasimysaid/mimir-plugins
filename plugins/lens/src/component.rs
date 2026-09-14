use mimir_plugin_sdk::raw::{
    agent_handlers, agent_interception, agent_types as ai, process, tool_catalog,
};
use mimir_plugin_sdk::{CallContext, Plugin, ToolPostExecution, Tools};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use wasip3::{
    clocks::monotonic_clock as clock,
    filesystem::{preopens, types as fs},
};

use crate::language::Language;
use crate::protocol;

struct Lens {
    servers: futures::lock::Mutex<BTreeMap<Language, Server>>,

    _tools: tool_catalog::Registration,
}

fn cwd() -> Result<PathBuf, String> {
    wasip3::cli::environment::get_initial_cwd()
        .map(PathBuf::from)
        .ok_or("Host did not provide a working directory.".into())
}

fn absolute(path: &str) -> Result<PathBuf, String> {
    Language::for_path(Path::new(path))?;
    Ok(cwd()?.join(path))
}

async fn read_file(path: &Path) -> Result<String, String> {
    let (directory, relative) = preopens::get_directories()
        .into_iter()
        .find_map(|(directory, root)| {
            path.strip_prefix(&root)
                .ok()
                .map(|relative| (directory, relative.to_string_lossy().into_owned()))
        })
        .ok_or("File is outside the host filesystem preopens.")?;
    let file = directory
        .open_at(
            fs::PathFlags::SYMLINK_FOLLOW,
            relative,
            fs::OpenFlags::empty(),
            fs::DescriptorFlags::READ,
        )
        .await
        .map_err(|e| format!("Cannot open {}: {e:?}", path.display()))?;
    let (mut stream, completion) = file.read_via_stream(0);
    let mut bytes = Vec::new();
    loop {
        let (status, chunk) = stream.read(Vec::with_capacity(64 * 1024)).await;
        bytes.extend(chunk);
        if bytes.len() > 1024 * 1024 {
            return Err("Lens supports files up to 1 MiB.".into());
        }
        if matches!(status, mimir_plugin_sdk::wit_bindgen::StreamResult::Dropped) {
            break;
        }
    }
    completion
        .await
        .map_err(|e| format!("Cannot read {}: {e:?}", path.display()))?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

fn file_uri(path: &Path) -> String {
    let mut url = url::Url::parse("file:///").expect("literal file URI");
    url.set_path(&path.to_string_lossy());
    url.into()
}

fn start(
    context: &CallContext,
    program: &str,
    arguments: &[&str],
    input: Option<mimir_plugin_sdk::wit_bindgen::StreamReader<u8>>,
) -> Result<process::Running, String> {
    process::start(
        context,
        &process::StartOptions {
            program: program.into(),
            arguments: arguments.iter().map(|s| (*s).into()).collect(),
            working_directory: None,
            environment: vec![],
        },
        input,
    )
    .map_err(|e| format!("Cannot start {program}: {e:?}"))
}

struct Server {
    language: Language,
    child: process::Running,
    writer: mimir_plugin_sdk::wit_bindgen::StreamWriter<u8>,
    errors: String,
    input: Vec<u8>,
    next_id: u64,
    versions: BTreeMap<String, i32>,
}

impl Server {
    async fn open(context: &CallContext, language: Language) -> Result<Self, String> {
        let (writer, input) = mimir_plugin_sdk::wit_stream::new();
        let mut server = Self {
            writer,
            errors: String::new(),
            language,
            child: start(
                context,
                language.server(),
                if language == Language::Rust {
                    &[]
                } else {
                    &["--stdio"]
                },
                Some(input),
            )?,
            input: vec![],
            next_id: 0,
            versions: BTreeMap::new(),
        };
        let result = server.request("initialize", json!({
            "processId": null, "rootUri": file_uri(&cwd()?),
            "capabilities": {"textDocument":{"diagnostic":{"dynamicRegistration":false}}, "experimental":{"serverStatusNotification":true}},
            "initializationOptions":{"checkOnSave":false}
        })).await?;
        if language == Language::Rust && result["capabilities"]["diagnosticProvider"].is_null() {
            return Err(format!(
                "{} does not support pull diagnostics; update the server.",
                language.server()
            ));
        }
        server
            .send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}))
            .await?;
        if language != Language::Rust {
            return Ok(server);
        }
        loop {
            let message = server.message().await?;
            if message["method"] == "experimental/serverStatus"
                && message["params"]["quiescent"] == true
            {
                if message["params"]["health"] == "error" {
                    return Err(format!(
                        "rust-analyzer workspace loading failed: {}",
                        message["params"]["message"]
                    ));
                }
                break;
            }
            server.answer_server_request(&message).await?;
        }
        Ok(server)
    }

    async fn send(&mut self, message: Value) -> Result<(), String> {
        let remaining = self.writer.write_all(protocol::frame(&message)).await;
        if remaining.is_empty() {
            Ok(())
        } else {
            Err(format!("{} input closed", self.language.server()))
        }
    }

    async fn message(&mut self) -> Result<Value, String> {
        let Self {
            child,
            input,
            errors,
            language,
            ..
        } = self;
        let read = async {
            loop {
                if let Some(message) = protocol::decode(input)? {
                    return Ok(message);
                }
                let (status, bytes) = child.stdout.data.read(Vec::with_capacity(64 * 1024)).await;
                input.extend(bytes);
                if matches!(status, mimir_plugin_sdk::wit_bindgen::StreamResult::Dropped) {
                    return Err(format!("{} closed its output", language.server()));
                }
            }
        };
        // Drain diagnostics while waiting so stderr cannot block the language server.
        let drain = async {
            loop {
                let (status, bytes) = child.stderr.data.read(Vec::with_capacity(4096)).await;
                if !bytes.is_empty() {
                    *errors = String::from_utf8_lossy(&bytes).into_owned();
                }
                if matches!(status, mimir_plugin_sdk::wit_bindgen::StreamResult::Dropped) {
                    std::future::pending::<()>().await;
                }
            }
        };
        let result = match futures::future::select(Box::pin(read), Box::pin(drain)).await {
            futures::future::Either::Left((result, _)) => result,
            futures::future::Either::Right(_) => unreachable!("diagnostic drain remains pending"),
        };
        result.map_err(|message| {
            if errors.is_empty() {
                message
            } else {
                format!("{message}: {errors}")
            }
        })
    }

    async fn answer_server_request(&mut self, message: &Value) -> Result<(), String> {
        if message.get("id").is_some() && message.get("method").is_some() {
            let response = match message["method"].as_str() {
                Some("window/workDoneProgress/create" | "workspace/diagnostic/refresh") => {
                    json!({"jsonrpc":"2.0","id":message["id"],"result":null})
                }
                _ => {
                    json!({"jsonrpc":"2.0","id":message["id"],"error":{"code":-32601,"message":"Client does not implement this method"}})
                }
            };
            self.send(response).await?;
        }
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let outcome = async {
            self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
                .await?;
            loop {
                let message = self.message().await?;
                if message.get("method").is_none() && message["id"] == id {
                    if let Some(error) = message.get("error") {
                        return Err(format!("{} {method}: {error}", self.language.server()));
                    }
                    return message
                        .get("result")
                        .cloned()
                        .ok_or("Language-server response omitted result.".into());
                }
                self.answer_server_request(&message).await?;
            }
        }
        .await;
        if outcome.is_err() {
            // Do not leave cancelled or failed protocol work running. A new
            // session owns any future connection; never replay this request.
            let _ = self.child.child.cancel().await;
        }
        outcome
    }

    async fn sync(&mut self, path: &Path) -> Result<String, String> {
        let text = read_file(path).await?;
        let uri = file_uri(path);
        let version = self.versions.get(&uri).copied().unwrap_or(0) + 1;
        let message = if version == 1 {
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":self.language.document_id(path),"version":version,"text":text}}})
        } else {
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]}})
        };
        self.send(message).await?;
        self.versions.insert(uri.clone(), version);
        Ok(uri)
    }
}

impl Lens {
    async fn analyze(
        &self,
        context: &CallContext,
        path: &str,
        position: Option<(u32, u32)>,
    ) -> Result<String, String> {
        let path = absolute(path)?;
        let deadline = clock::now() + 45_000_000_000;
        let language = Language::for_path(&path)?;
        let work = async {
            let mut servers = self.servers.lock().await;
            let mut server = match servers.remove(&language) {
                Some(server) => server,
                None => Server::open(context, language).await?,
            };
            let result =
                async {
                    let uri = server.sync(&path).await?;
                    if let Some((line, column)) = position {
                        let result = server.request(
                "textDocument/definition",
                json!({"textDocument":{"uri":uri},"position":{"line":line,"character":column}}),
            ).await?;
                        protocol::definition(result)
                    } else if language == Language::TypeScript {
                        // The server exposes tsserver's synchronous diagnostic requests over
                        // LSP. Unlike unversioned publishDiagnostics, these responses belong
                        // to this synchronized document, not an earlier queued notification.
                        let mut items = Vec::new();
                        for command in ["syntacticDiagnosticsSync", "semanticDiagnosticsSync"] {
                            let result = server.request(
                    "workspace/executeCommand",
                    json!({
                        "command":"typescript.tsserverRequest",
                        "arguments":[command,{"file":uri,"includeLinePosition":true}]
                    }),
                    ).await?;
                            items.extend(protocol::typescript_diagnostics(result)?);
                        }
                        protocol::diagnostics(
                            &path.to_string_lossy(),
                            language.server(),
                            json!({"kind":"full","items":items}),
                        )
                    } else {
                        let result = server
                            .request(
                                "textDocument/diagnostic",
                                json!({"textDocument":{"uri":uri}}),
                            )
                            .await?;
                        protocol::diagnostics(&path.to_string_lossy(), language.server(), result)
                    }
                }
                .await;
            if result.is_ok() {
                servers.insert(language, server);
            }
            result
        };
        match futures::future::select(Box::pin(work), Box::pin(clock::wait_until(deadline))).await {
            futures::future::Either::Left((result, _)) => result,
            futures::future::Either::Right(_) => {
                Err("Language-server operation exceeded 45 seconds.".into())
            }
        }
    }
}

async fn compiler_output(mut stream: mimir_plugin_sdk::wit_bindgen::StreamReader<u8>) -> Vec<u8> {
    // Keep enough source output for structured compiler diagnostics; continue
    // draining after the limit so the child can finish.
    const RETAINED_BYTES: usize = 1024 * 1024;
    let mut output = Vec::new();
    loop {
        let (status, bytes) = stream.read(Vec::with_capacity(8192)).await;
        output.extend(&bytes[..bytes.len().min(RETAINED_BYTES - output.len())]);
        if matches!(status, mimir_plugin_sdk::wit_bindgen::StreamResult::Dropped) {
            return output;
        }
    }
}

async fn command(
    context: &CallContext,
    program: &str,
    arguments: &[&str],
) -> Result<String, String> {
    let child = start(context, program, arguments, None)?;
    // Read both streams while the process is running, before awaiting its exit.
    let (stdout, stderr, status) = futures::join!(
        compiler_output(child.stdout.data),
        compiler_output(child.stderr.data),
        async { child.completion.await }
    );
    child
        .stdout
        .completion
        .await
        .map_err(|e| format!("{program} stdout: {e:?}"))?;
    child
        .stderr
        .completion
        .await
        .map_err(|e| format!("{program} stderr: {e:?}"))?;
    let status = status.map_err(|e| format!("{program}: {e:?}"))?;
    let mut lines = vec![format!(
        "{program} {}: {} (exit {})",
        arguments.join(" "),
        if status.success { "passed" } else { "failed" },
        status.code.unwrap_or(-1)
    )];
    for line in String::from_utf8_lossy(&stdout).lines() {
        match serde_json::from_str::<Value>(line) {
            Ok(value) if value["reason"] == "compiler-message" => {
                if let Some(rendered) = value["message"]["rendered"].as_str() {
                    lines.push(rendered.into());
                }
            }
            Ok(_) => {}
            Err(_) => lines.push(line.into()),
        }
    }
    lines.push(String::from_utf8_lossy(&stderr).into_owned());
    let text = lines.join("\n");
    let text = if text.chars().count() > 12_000 {
        format!(
            "{}\n[Additional compiler output omitted.]",
            text.chars().take(12_000).collect::<String>()
        )
    } else {
        text
    };
    if status.success { Ok(text) } else { Err(text) }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    operation: String,
    path: Option<String>,
    line: Option<u32>,
    column: Option<u32>,
}

impl Lens {
    async fn execute(&self, context: &CallContext, input: Value) -> Result<String, String> {
        let request: Request = serde_json::from_value(input).map_err(|e| e.to_string())?;
        match request.operation.as_str() {
            "diagnostics" => {
                self.analyze(
                    context,
                    request.path.as_deref().ok_or("diagnostics requires path")?,
                    None,
                )
                .await
            }
            "definition" => {
                let line = request
                    .line
                    .and_then(|v| v.checked_sub(1))
                    .ok_or("definition requires a 1-based line")?;
                let column = request
                    .column
                    .and_then(|v| v.checked_sub(1))
                    .ok_or("definition requires a 1-based UTF-16 column")?;
                self.analyze(
                    context,
                    request.path.as_deref().ok_or("definition requires path")?,
                    Some((line, column)),
                )
                .await
            }
            "format" | "check" => {
                let language = request
                    .path
                    .as_deref()
                    .map(|p| Language::for_path(Path::new(p)))
                    .transpose()?
                    .unwrap_or(Language::Rust);
                let format = request.operation == "format";
                match (language, format) {
                    (Language::Rust, true) => command(context, "cargo", &["fmt", "--all"]).await,
                    (Language::Rust, false) => {
                        command(
                            context,
                            "cargo",
                            &[
                                "clippy",
                                "--all-targets",
                                "--message-format=json",
                                "--color=never",
                            ],
                        )
                        .await
                    }
                    (Language::TypeScript, true) => {
                        command(
                            context,
                            "prettier",
                            &["--write", request.path.as_deref().unwrap()],
                        )
                        .await
                    }
                    (Language::TypeScript, false) => {
                        command(context, "tsc", &["--noEmit", "--pretty", "false"]).await
                    }
                    (Language::Python, true) => {
                        command(
                            context,
                            "ruff",
                            &["format", request.path.as_deref().unwrap()],
                        )
                        .await
                    }
                    (Language::Python, false) => {
                        command(context, "pyright", &[request.path.as_deref().unwrap()]).await
                    }
                }
            }
            _ => Err("operation must be diagnostics, definition, format, or check.".into()),
        }
    }
}

use mimir_plugin_sdk::json::{decode as from_wire, encode as to_wire};

impl Plugin for Lens {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        let tools = tool_catalog::publish(vec![tool_catalog::Contribution {
            callback: agent_handlers::AgentInterceptor::new("lens"),
            descriptor: tool_catalog::Descriptor {
            name: "lens".into(),
            summary: "Real Rust, TypeScript/JavaScript, and Python language-server diagnostics and definitions, with explicit formatting and checks.".into(),
            usage: "diagnostics requires path; definition requires path and 1-based line/UTF-16 column. File extension selects rust-analyzer, typescript-language-server, or pyright-langserver. format/check require a path for non-Rust: Prettier/tsc for TS, Ruff/Pyright for Python; omitted path selects Cargo fmt/Clippy. tsc checks the current tsconfig project. Tools run in the session working directory.".into(),
            input_schema: to_wire(json!({"type":"object","properties":{
                "operation":{"type":"string","enum":["diagnostics","definition","format","check"]},
                "path":{"type":"string","description":"Rust, TypeScript/JavaScript, or Python file, relative to session working directory or absolute."},
                "line":{"type":"integer","minimum":1},"column":{"type":"integer","minimum":1,"description":"1-based UTF-16 column."}
            },"required":["operation"],"additionalProperties":false})),
            examples: vec![r#"{"operation":"diagnostics","path":"src/main.rs"}"#.into()],
            recovery: "Resolve the reported toolchain or source error. A failed language-server request is not retried automatically.".into(),
            permission_level: tool_catalog::PermissionLevel::Execute, use_scope: tool_catalog::UseScope::AllModes,
            presentation: ai::ToolPresentation {
                title: "Inspect code with Lens".into(), display_kind: mimir_plugin_sdk::raw::presentation::ToolDisplayKind::Generic,
                summary: None, locations: vec![], result_state: mimir_plugin_sdk::raw::presentation::ToolResultState::Normal,
                preview: mimir_plugin_sdk::raw::presentation::ToolPreviewPolicy::Compact, subagent: None,
            },
            },
            expected_generation: None,
            pin_predecessor: false,
        }]).expect("register lens");
        agent_interception::register(
            agent_handlers::AgentInterceptor::new("post-edit"),
            agent_interception::Point::ToolPostExecution,
            agent_interception::Placement::Normal,
        )
        .map_err(|error| format!("register post-edit feedback: {error}"))?;
        Ok(Self {
            servers: futures::lock::Mutex::new(BTreeMap::new()),

            _tools: tools,
        })
    }
}

impl Tools for Lens {
    async fn intercept_tool_execution(
        &self,
        context: &CallContext,
        _: &str,
        input: ai::ToolExecution,
    ) -> Result<ai::ToolResult, String> {
        let request = from_wire(input.input)?;
        let title = match request["operation"].as_str() {
            Some("diagnostics") => "Diagnosed",
            Some("definition") => "Located",
            Some("format") => "Formatted",
            Some("check") => "Checked",
            _ => "Lens",
        };
        let summary = request["path"]
            .as_str()
            .unwrap_or("current Cargo workspace")
            .to_owned();
        let kind = if request["operation"].as_str() == Some("format") {
            mimir_plugin_sdk::raw::presentation::ToolDisplayKind::FileChange
        } else {
            mimir_plugin_sdk::raw::presentation::ToolDisplayKind::FileRead
        };
        let locations = request["path"]
            .as_str()
            .map(|path| mimir_plugin_sdk::raw::presentation::ToolLocation {
                path: path.into(),
                line: request["line"]
                    .as_u64()
                    .and_then(|line| u32::try_from(line).ok()),
            })
            .into_iter()
            .collect();
        let result = self.execute(context, request).await;
        let is_error = result.is_err();
        Ok(ai::ToolResult {
            content: result.unwrap_or_else(|e| e),
            model_content: None,
            is_error,
            metadata: None,
            output_profile: to_wire(json!({"profile": "generic"})),
            presentation: Some(ai::ToolPresentationOverride {
                title: Some(if is_error { "Lens failed" } else { title }.into()),
                display_kind: Some(kind),
                summary: Some(summary),
                locations: Some(locations),
                result_state: None,
                preview: None,
                subagent: None,
            }),
            display_content: vec![],
            retry_policy: ai::ToolRetryPolicy::Retryable,
            model_guidance: None,
        })
    }
}

impl ToolPostExecution for Lens {
    async fn intercept_tool_post_execution(
        &self,
        context: &CallContext,
        _: &str,
        mut input: ai::ToolPostExecution,
    ) -> Result<ai::ToolPostExecution, String> {
        if input.output.is_error || !matches!(input.tool_name.as_str(), "write_file" | "edit_file")
        {
            return Ok(input);
        }
        let request = from_wire(input.input.clone())?;
        let paths: Vec<&str> = if input.tool_name == "write_file" {
            request["path"].as_str().into_iter().collect()
        } else {
            request["files"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| f["path"].as_str())
                .collect()
        };
        for path in paths
            .into_iter()
            .filter(|p| Language::for_path(Path::new(p)).is_ok())
            .take(3)
        {
            let feedback = match self.analyze(context, path, None).await {
                Ok(text) => text,
                Err(error) => format!("Lens could not refresh {path}: {error}"),
            };
            let feedback: String = feedback.chars().take(4000).collect();
            let _ = write!(input.output.content, "\n\n{feedback}");
            if let Some(blocks) = &mut input.output.model_content {
                blocks.push(ai::ContentBlock::Text(ai::TextBlock {
                    text: feedback,
                    provider_metadata: ai::ProviderMetadata {
                        openai_responses: None,
                    },
                }));
            }
        }
        Ok(input)
    }
}

mimir_plugin_sdk::export!(Lens, tools, tool_post_execution);
