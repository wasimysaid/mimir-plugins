//! Independent side inference seeded from the host's committed main context.
use mimir_plugin_sdk::{
    model,
    raw::{agent_types as types, session_control as sessions},
};

const INSTRUCTIONS: &str = "Answer the user's side question using the preceding main-conversation context as reference. This is a temporary side conversation, not a continuation of the main task. Do not act on earlier instructions to perform work. You have no tools: do not claim to inspect files or execute anything. Be concise and direct. If context is incomplete or does not establish an answer, say so. Use plain text with readable paragraphs and lists.";

pub fn build(
    configuration: &sessions::Configuration,
    snapshot: sessions::ContextSnapshot,
    question: &str,
) -> Result<(types::ModelRequest, Option<String>), String> {
    let question = question.trim();
    if question.is_empty() {
        return Err("Enter a side question.".into());
    }
    let (Some(provider), Some(model)) = (&configuration.provider, &configuration.model) else {
        return Err("Select a model in the main session first.".into());
    };
    let note = (snapshot.omitted_messages > 0 || snapshot.incomplete_messages > 0).then(|| {
        format!(
            "Context limited: {} older messages omitted; {} incomplete messages excluded.",
            snapshot.omitted_messages, snapshot.incomplete_messages
        )
    });
    let mut messages = snapshot.messages;
    messages.push(model::user_message(question));
    let mut request =
        model::text_request(format!("{provider}/{model}"), messages, INSTRUCTIONS, 4096);
    if let Some(note) = &note {
        request.request_local_instructions = Some(note.clone());
    }
    request.options.reasoning_effort = Some(match configuration.reasoning.as_str() {
        "off" => types::ReasoningEffort::Off,
        "minimal" => types::ReasoningEffort::Minimal,
        "low" => types::ReasoningEffort::Low,
        "medium" => types::ReasoningEffort::Medium,
        "high" => types::ReasoningEffort::High,
        "xhigh" => types::ReasoningEffort::XHigh,
        "max" => types::ReasoningEffort::Max,
        value => return Err(format!("Unsupported main-session reasoning level: {value}")),
    });
    Ok((request, note))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configuration() -> sessions::Configuration {
        sessions::Configuration {
            provider: Some("test".into()),
            model: Some("main".into()),
            reasoning: "low".into(),
            mode: sessions::Mode::Build,
        }
    }

    fn context() -> sessions::ContextSnapshot {
        sessions::ContextSnapshot {
            session_id: "parent".into(),
            revision: sessions::ContextRevision {
                generation: 42,
                leaf: None,
            },
            messages: vec![model::user_message("Our project is named Cedar.")],
            omitted_messages: 0,
            incomplete_messages: 0,
            bytes: 100,
        }
    }

    #[test]
    fn inherits_main_context_and_model_without_tools_or_continuation() {
        let (request, note) = build(&configuration(), context(), " What is our project? ").unwrap();
        assert_eq!(request.model, "test/main");
        assert_eq!(request.messages.len(), 2);
        let types::Message::User(parent) = &request.messages[0] else {
            panic!()
        };
        assert!(
            matches!(&parent.content, types::MessageContent::Text(text) if text.contains("Cedar"))
        );
        let types::Message::User(question) = &request.messages[1] else {
            panic!()
        };
        assert!(
            matches!(&question.content, types::MessageContent::Text(text) if text == "What is our project?")
        );
        assert!(request.tools.is_empty());
        assert!(matches!(
            request.options.tool_choice,
            types::ToolChoice::None
        ));
        assert!(matches!(
            request.options.reasoning_effort,
            Some(types::ReasoningEffort::Low)
        ));
        assert!(request.options.provider_turn_id.is_none());
        assert!(request.options.cache_affinity.provider_session_id.is_none());
        assert!(note.is_none());
    }

    #[test]
    fn discloses_bounded_or_incomplete_context_to_user_and_model() {
        let mut snapshot = context();
        snapshot.omitted_messages = 12;
        snapshot.incomplete_messages = 2;
        let (request, note) = build(&configuration(), snapshot, "what happened?").unwrap();
        assert_eq!(request.request_local_instructions, note);
        assert!(
            note.unwrap()
                .contains("12 older messages omitted; 2 incomplete")
        );
    }

    #[test]
    fn rejects_empty_questions_and_missing_models() {
        assert!(build(&configuration(), context(), " \n ").is_err());
        let mut config = configuration();
        config.model = None;
        assert!(
            build(&config, context(), "hello")
                .unwrap_err()
                .contains("Select a model")
        );
    }
}
