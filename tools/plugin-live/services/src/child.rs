use super::{CallContext, json};
use mimir_plugin_sdk::raw::agent_runtime as service;

pub async fn run(context: &CallContext) -> Result<String, String> {
    let run = service::start(context, &service::StartRequest {
        profile: "explore".into(),
        brief: service::Brief {
            objective: "Read PROOF.txt in the current project using read_file and report its exact contents. Do not call service_probe, agent, or other delegation tools.".into(),
            scope: Some("PROOF.txt only; no edits".into()), known_findings: vec![],
            constraints: vec!["Use read_file once and provide the evidence in the final response.".into()],
            acceptance_criteria: vec!["The exact file contents appear in your final answer.".into()],
            verification: vec!["A completed read_file result is the source of the answer.".into()],
        },
        description: "Read isolated child proof file".into(), background: true,
        model: Some("chatgpt/gpt-5.6-luna".into()), reasoning_level: Some("high".into()),
    })?;
    let outcome = run.wait().await?;
    let observation = run.observe()?;
    if outcome.status != service::RunStatus::Completed || observation.tool_uses == 0 {
        return Err(format!(
            "child failed or did no tool work: {outcome:?}; {observation:?}"
        ));
    }
    Ok(json!({"service":"Agent Runtime","run_id":outcome.run_id,"status":"completed",
                "output":outcome.output,"tool_uses":observation.tool_uses,"turns":observation.turns,
                "input_tokens":outcome.usage.input_tokens,"output_tokens":outcome.usage.output_tokens,
                "reasoning_tokens":outcome.usage.reasoning_tokens}).to_string())
}
