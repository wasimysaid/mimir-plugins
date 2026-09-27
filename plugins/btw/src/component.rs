use crate::thread::Thread;
use mimir_plugin_sdk::{
    CallContext, Commands, Plugin, Services, Tui,
    exports::human_command_handler::{CommandOutcome, CommandRequest},
    json, model,
    raw::{
        agent_types::{JsonValue, StopReason},
        human_commands, model_runtime, plugin_services, session_control as sessions,
        tui_broker as ui,
    },
};
use std::cell::RefCell;

const MAX_ANSWER_BYTES: usize = 128 * 1024;
const CONTEXT_SELECTION: sessions::ContextSelection = sessions::ContextSelection {
    max_messages: 4096,
    max_bytes: 4 * 1024 * 1024,
};

struct Btw {
    _command: human_commands::Registration,
    handler: ui::InputHandler,
    state: RefCell<State>,
    view: RefCell<Option<ui::SurfaceHandle>>,
    service: RefCell<Option<plugin_services::Service>>,
}

#[derive(Default)]
struct State {
    generation: u64,
    question: String,
    draft: String,
    notice: Option<String>,
    thread: Option<Thread>,
    answer: String,
    phase: Phase,
    session: Option<sessions::Session>,
}

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Editing,
    Answering,
    Compacting,
    Answered,
    Failed,
}

impl Plugin for Btw {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        Ok(Self {
            _command: human_commands::add(&human_commands::Descriptor {
                name: "btw".into(),
                description: "Ask a side question using the main conversation".into(),
                aliases: Vec::new(),
                argument: human_commands::Argument::Optional("question".into()),
                availability: human_commands::Availability::Any,
                order: 0,
            })?,
            handler: ui::InputHandler::new(),
            state: RefCell::new(State::default()),
            view: RefCell::new(None),
            service: RefCell::new(None),
        })
    }
}

impl Btw {
    fn scene(&self) -> ui::Contribution<'_> {
        let state = self.state.borrow();
        let mut blocks = if state.phase == Phase::Editing {
            vec![ui::Block::TextField(ui::TextField {
                control: ui::Control {
                    id: "question".into(),
                    handler: &self.handler,
                },
                label: text("/btw", ui::Tone::Accent),
                value: state.draft.clone(),
                placeholder: "[question]".into(),
            })]
        } else {
            let mut question = text("/btw ", ui::Tone::Accent);
            question.extend(text(&state.question, ui::Tone::Muted));
            let answer = match state.phase {
                Phase::Answering | Phase::Compacting => ui::Block::Progress(ui::Progress {
                    label: text(
                        if state.phase == Phase::Compacting {
                            "Summarizing earlier context…"
                        } else {
                            "Answering…"
                        },
                        ui::Tone::Accent,
                    ),
                    current: 0,
                    total: None,
                }),
                Phase::Failed => ui::Block::Paragraph(text(&state.answer, ui::Tone::Error)),
                _ => ui::Block::Paragraph(text(&state.answer, ui::Tone::Normal)),
            };
            vec![ui::Block::Paragraph(question), ui::Block::Spacer(1), answer]
        };
        if let Some(notice) = &state.notice {
            blocks.push(ui::Block::Paragraph(text(notice, ui::Tone::Muted)));
        }
        // Pin only the compact follow-up field and help, never the question.
        let mut footer = Vec::new();
        if matches!(state.phase, Phase::Answered | Phase::Failed) {
            footer.push(ui::Block::TextField(ui::TextField {
                control: ui::Control {
                    id: "question".into(),
                    handler: &self.handler,
                },
                label: text("›", ui::Tone::Accent),
                value: state.draft.clone(),
                placeholder: "[follow-up]".into(),
            }));
        }
        footer.push(ui::Block::Line(ui::Line {
            spans: text(
                match state.phase {
                    Phase::Editing => "Enter to ask · Esc to close",
                    Phase::Answering | Phase::Compacting => "Esc to cancel and close",
                    _ => "Enter to follow up · PgUp/PgDn scroll · Esc to close",
                },
                ui::Tone::Muted,
            ),
            callback: None,
        }));
        ui::Contribution {
            stable_id: "side-question".into(),
            author_order: 0,
            surface: ui::Surface::View(ui::View {
                title: "Side question".into(),
                extent: ui::ViewExtent::Composer,
                scenes: ui::ResponsiveScenes {
                    wide: ui::Scene {
                        bounds: ui::Bounds {
                            min_width: 1,
                            preferred_width: 80,
                            min_height: 3,
                            max_height: 256,
                        },
                        callbacks: vec![ui::Callback {
                            handler: &self.handler,
                            enabled: true,
                            focusable: true,
                        }],
                        header: Vec::new(),
                        blocks,
                        footer,
                    },
                    narrow: None,
                    tiny: None,
                },
            }),
        }
    }

    fn refresh(&self) -> Result<(), String> {
        if let Some(surface) = self.view.borrow().as_ref() {
            ui::refresh(&[ui::SceneRefresh {
                surface,
                contribution: self.scene(),
            }])?;
        }
        Ok(())
    }

    async fn close(&self) -> Result<(), String> {
        self.view.borrow_mut().take();
        {
            let mut state = self.state.borrow_mut();
            state.generation += 1;
            state.session.take();
            if matches!(state.phase, Phase::Answering | Phase::Compacting) {
                state.phase = Phase::Failed;
                state.answer = "Cancelled. Previous successful exchanges are retained.".into();
                state.draft = state.question.clone();
            }
        }
        let service = self.service.borrow_mut().take();
        if let Some(service) = service {
            // Await service recovery, including its inference lease, before reusing state.
            service.stop().await?;
        }
        Ok(())
    }

    fn start(&self, question: String) -> Result<(), String> {
        let question = question.trim();
        if question.is_empty()
            || matches!(
                self.state.borrow().phase,
                Phase::Answering | Phase::Compacting
            )
        {
            return Ok(());
        }
        let generation = {
            let mut state = self.state.borrow_mut();
            state.question = question.into();
            state.draft.clear();
            state.answer.clear();
            state.generation += 1;
            state.phase = Phase::Answering;
            state.generation
        };
        self.refresh()?;
        match plugin_services::start_service("answer", &json::to_wire(&generation)?) {
            Ok(service) => *self.service.borrow_mut() = Some(service),
            Err(error) => {
                {
                    let mut state = self.state.borrow_mut();
                    state.answer = error;
                    state.phase = Phase::Failed;
                }
                self.refresh()?;
            }
        }
        // Refresh removes the field; the selected view's host-owned fallback
        // takes focus automatically. A callback declaration alone is not a
        // focusable line/control target.
        Ok(())
    }

    async fn answer(&self, context: &CallContext, generation: u64) -> Result<String, String> {
        let (session, question, initialize) = {
            let mut state = self.state.borrow_mut();
            if state.generation != generation {
                return Err("Side question closed.".into());
            }
            (
                state.session.take(),
                state.question.clone(),
                state.thread.is_none(),
            )
        };
        if initialize {
            let session = session.ok_or("Main session is unavailable.")?;
            let configuration = session.status(context).await?.configuration;
            let (Some(provider), Some(model)) = (configuration.provider, configuration.model)
            else {
                return Err("Select a model in the main session first.".into());
            };
            let model = format!("{provider}/{model}");
            let window = model_runtime::catalog()
                .into_iter()
                .find(|entry| entry.id == model)
                .and_then(|entry| entry.context_window);
            let snapshot = session.context_snapshot(context, CONTEXT_SELECTION).await?;
            let id = format!("btw:{}", context.snapshot()?.operation_id);
            let thread = Thread::new(
                id,
                model,
                &configuration.reasoning,
                window,
                &snapshot.messages,
            )?;
            let mut state = self.state.borrow_mut();
            if state.generation != generation {
                return Err("Side question closed.".into());
            }
            if snapshot.omitted_messages > 0 || snapshot.incomplete_messages > 0 {
                state.notice = Some(
                    "Main context is a bounded snapshot; some messages were unavailable.".into(),
                );
            }
            state.thread = Some(thread);
        }
        let summary = self
            .state
            .borrow()
            .thread
            .as_ref()
            .ok_or("Side thread is unavailable.")?
            .summary_request(&question)?;
        if let Some(draft) = summary {
            self.state.borrow_mut().phase = Phase::Compacting;
            self.refresh()?;
            let summary = model::collect_text(
                model_runtime::infer(context, &draft.request)?,
                MAX_ANSWER_BYTES,
            )
            .await?;
            if matches!(
                summary.outcome.terminal,
                model_runtime::Terminal::End(StopReason::MaxTokens)
            ) {
                return Err(
                    "Summary reached its output limit; previous context was retained.".into(),
                );
            }
            let mut state = self.state.borrow_mut();
            if state.generation != generation {
                return Err("Side question closed.".into());
            }
            state
                .thread
                .as_mut()
                .ok_or("Side thread is unavailable.")?
                .apply_summary(draft, &summary.text)?;
            state.notice =
                Some("Earlier side context summarized; recent exchanges retained.".into());
            state.phase = Phase::Answering;
            drop(state);
            self.refresh()?;
        }
        let request = self
            .state
            .borrow()
            .thread
            .as_ref()
            .ok_or("Side thread is unavailable.")?
            .request(&question)?;
        let result =
            model::collect_text(model_runtime::infer(context, &request)?, MAX_ANSWER_BYTES).await?;
        if result.text.trim().is_empty() {
            return Err("The model returned no text answer.".into());
        }
        let mut state = self.state.borrow_mut();
        if state.generation != generation {
            return Err("Side question closed.".into());
        }
        if matches!(
            result.outcome.terminal,
            model_runtime::Terminal::End(StopReason::MaxTokens)
        ) {
            return Ok(format!(
                "{}\n\n[Output limit reached; this incomplete exchange was not retained.]",
                result.text
            ));
        }
        state
            .thread
            .as_mut()
            .ok_or("Side thread is unavailable.")?
            .commit(&question, &result.text)?;
        Ok(result.text)
    }
}

impl Commands for Btw {
    async fn command(
        &self,
        context: &CallContext,
        request: CommandRequest,
    ) -> Result<CommandOutcome, String> {
        self.close().await?;
        let session = sessions::current(context)?.ok_or("No main session is attached.")?;
        {
            let mut state = self.state.borrow_mut();
            if !request.tail.trim().is_empty() {
                let generation = state.generation;
                *state = State {
                    generation,
                    ..State::default()
                };
            }
            state.session = Some(session);
        }
        let surface = ui::commit(&[self.scene()])?
            .pop()
            .ok_or("Composer view was not created.")?;
        ui::present(&surface)?;
        ui::focus(&surface, &ui::FocusTarget::Control("question".into()))?;
        *self.view.borrow_mut() = Some(surface);
        self.start(request.tail)?;
        Ok(CommandOutcome::Handled)
    }
}

impl Tui for Btw {
    async fn input(
        &self,
        _: &CallContext,
        _: &ui::InputHandler,
        _: &ui::SurfaceHandle,
        event: ui::InputEvent,
    ) -> Result<ui::Disposition, String> {
        match event {
            ui::InputEvent::Dismiss => self.close().await?,
            ui::InputEvent::Control(ui::ControlEvent::Change(value))
                if value.control == "question" =>
            {
                self.state.borrow_mut().draft = value.value;
            }
            ui::InputEvent::Control(ui::ControlEvent::Submit(value))
                if value.control == "question" =>
            {
                self.start(value.value)?;
            }
            _ => return Ok(ui::Disposition::Pass),
        }
        Ok(ui::Disposition::Consumed)
    }
}

impl Services for Btw {
    async fn run_service(
        &self,
        context: &CallContext,
        _: &str,
        input: JsonValue,
    ) -> Result<(), String> {
        let generation: u64 = json::from_wire(input)?;
        let result = self.answer(context, generation).await;
        {
            let mut state = self.state.borrow_mut();
            if state.generation != generation {
                return Ok(());
            }
            match result {
                Ok(answer) => {
                    state.answer = answer;
                    state.phase = Phase::Answered;
                }
                Err(error) => {
                    state.answer = error;
                    state.phase = Phase::Failed;
                    state.draft = state.question.clone();
                }
            }
        }
        self.refresh()
    }
}

fn text(value: impl Into<String>, tone: ui::Tone) -> Vec<ui::Span> {
    vec![ui::Span {
        text: value.into(),
        tone,
        emphasis: ui::Emphasis::Plain,
    }]
}

mimir_plugin_sdk::export!(Btw, commands, tui, services);
