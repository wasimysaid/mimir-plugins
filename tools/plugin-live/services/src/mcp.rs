use super::{CallContext, json, wire};
use mimir_plugin_sdk::raw::{json::JsonNode, mcp_runtime as service};

async fn complete(operation: service::PendingOperation) -> Result<service::Response, String> {
    // This probe does not display progress; completion remains independently awaitable.
    drop(operation.progress);
    match operation.completion.await {
        service::Terminal::Complete(response) => Ok(response),
        other => Err(format!("MCP terminal: {other:?}")),
    }
}

pub async fn run(context: &CallContext) -> Result<String, String> {
    let server = service::servers()
        .into_iter()
        .find(|server| server.name == "proof-filesystem")
        .ok_or("isolated official filesystem server missing")?;
    let service::Response::Tools(tools) =
        complete(service::list_tools(context, &server.name, None)?).await?
    else {
        return Err("list-tools returned the wrong response variant".into());
    };
    if !tools
        .nodes
        .iter()
        .any(|node| matches!(node, JsonNode::StringValue(value) if value == "read_text_file"))
    {
        return Err("official server did not advertise read_text_file".into());
    }
    let service::Response::Tool(result) = complete(service::call_tool(
        context,
        &server.name,
        "read_text_file",
        &wire(json!({"path":"PROOF.txt"})),
    )?)
    .await?
    else {
        return Err("call-tool returned the wrong response variant".into());
    };
    // Preserve actual returned text leaves, not a fabricated expected answer.
    let text: Vec<_> = result
        .nodes
        .into_iter()
        .filter_map(|node| match node {
            JsonNode::StringValue(value) => Some(value),
            _ => None,
        })
        .collect();
    if !text
        .iter()
        .any(|value| value.contains("service-proof-314159"))
    {
        return Err(format!(
            "MCP read did not return the isolated file: {text:?}"
        ));
    }
    Ok(json!({"service":"MCP Runtime","server":server.name,"tool":"read_text_file","returned_text":text}).to_string())
}
