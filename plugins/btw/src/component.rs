use crate::policy::{Answer, Config, History, VIEW_BOUNDS};
use mimir_plugin_sdk::raw::{
    agent_types, human_commands, model_runtime, plugin_runtime, plugin_state, session_control,
    tui_broker as ui,
};
use mimir_plugin_sdk::{
    CallContext, Commands, Plugin, Tui, exports::human_command_handler as commands, model,
};
use std::cell::{Cell, RefCell};

const HISTORY: &[u8] = b"answers";
struct Btw {
    config: Config,
    history: RefCell<History>,
    busy: Cell<bool>,
    handler: ui::InputHandler,
    surface: RefCell<Option<ui::SurfaceHandle>>,
    _commands: Vec<human_commands::Registration>,
}
struct Busy<'a>(&'a Cell<bool>);
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}
fn paragraph(text: impl Into<String>) -> ui::Block<'static> {
    ui::Block::Paragraph(vec![ui::Span {
        text: text.into(),
        tone: ui::Tone::Normal,
        emphasis: ui::Emphasis::Plain,
    }])
}
impl Btw {
    fn contribution(&self) -> ui::Contribution<'_> {
        let history = self.history.borrow();
        let blocks = match history.entries.get(history.selected) {
            Some(answer) => vec![
                paragraph(format!("Question: {}", answer.question)),
                paragraph(&answer.context),
                ui::Block::Divider,
                paragraph(&answer.text),
            ],
            None => vec![paragraph("No side answers yet. Use /btw <question>.")],
        };
        let (min_width, preferred_width, min_height, max_height) = VIEW_BOUNDS;
        let scene = ui::Scene {
            bounds: ui::Bounds {
                min_width,
                preferred_width,
                min_height,
                max_height,
            },
            callbacks: vec![ui::Callback {
                handler: &self.handler,
                enabled: true,
                focusable: true,
            }],
            // A declaration alone does not create a focus target: attach the
            // handler to a visible line so the broker can forward keyboard input.
            header: vec![ui::Block::Line(ui::Line {
                spans: vec![ui::Span {
                    text: format!(
                        "Side answers — {} / {}",
                        if history.entries.is_empty() {
                            0
                        } else {
                            history.selected + 1
                        },
                        history.entries.len()
                    ),
                    tone: ui::Tone::Normal,
                    emphasis: ui::Emphasis::Plain,
                }],
                callback: Some(&self.handler),
            })],
            blocks,
            footer: vec![paragraph(
                "Left/Right: earlier/later answer · Esc: close · Main conversation unchanged",
            )],
        };
        ui::Contribution {
            stable_id: "answers".into(),
            author_order: 40,
            surface: ui::Surface::View(ui::View {
                title: "BTW".into(),
                extent: ui::ViewExtent::Terminal,
                scenes: ui::ResponsiveScenes {
                    wide: scene,
                    narrow: None,
                    tiny: None,
                },
            }),
        }
    }
    fn show(&self) -> Result<(), String> {
        if self.surface.borrow().is_none() {
            let surface = ui::commit(&[self.contribution()])?
                .into_iter()
                .next()
                .ok_or("No btw surface returned")?;
            *self.surface.borrow_mut() = Some(surface);
        }
        let surfaces = self.surface.borrow();
        let surface = surfaces.as_ref().unwrap();
        ui::refresh(&[ui::SceneRefresh {
            surface,
            contribution: self.contribution(),
        }])?;
        ui::present(surface)?;
        ui::focus(surface, &ui::FocusTarget::Handler(&self.handler))
    }
    fn save(history: &History) -> Result<(), String> {
        let previous = plugin_state::get(plugin_state::StateScope::Memory, HISTORY)
            .map_err(|e| format!("Cannot read btw history: {e:?}"))?;
        let bytes = serde_json::to_vec(history).map_err(|e| e.to_string())?;
        plugin_state::put(
            plugin_state::StateScope::Memory,
            HISTORY,
            previous.map(|entry| entry.revision),
            &bytes,
        )
        .map_err(|e| format!("Cannot retain btw history: {e:?}"))?;
        Ok(())
    }
    async fn ask(&self, context: &CallContext, question: &str) -> Result<(), String> {
        if question.len() > 8192 {
            return Err("BTW question exceeds 8192 bytes".into());
        }
        let session = session_control::current(context)?.ok_or("BTW requires a live session")?;
        let snapshot = session
            .context_snapshot(
                context,
                session_control::ContextSelection {
                    max_messages: self.config.max_messages,
                    max_bytes: self.config.max_bytes,
                },
            )
            .await?;
        if snapshot.messages.is_empty()
            && snapshot.omitted_messages > 0
            && self.config.max_messages > 0
            && self.config.max_bytes > 0
        {
            return Err("Newest context exchange does not fit btw bounds; increase max_messages/max_bytes. Previous answer retained.".into());
        }
        let selected_model = self
            .config
            .model
            .clone()
            .or_else(|| {
                model_runtime::catalog()
                    .into_iter()
                    .next()
                    .map(|model| model.id)
            })
            .ok_or("No inference model available; configure btw.model")?;
        let metadata = format!(
            "Bounded committed context: {} messages, {} bytes; {} omitted, {} incomplete; revision {} / {}. Model: {}.",
            snapshot.messages.len(),
            snapshot.bytes,
            snapshot.omitted_messages,
            snapshot.incomplete_messages,
            snapshot.revision.generation,
            snapshot.revision.leaf.as_deref().unwrap_or("none"),
            selected_model
        );
        let mut messages = snapshot.messages;
        messages.push(model::user_message(question));
        let request = model::text_request(
            selected_model,
            messages,
            "Answer the user's side question using only the supplied bounded conversation. Earlier context may be omitted. Do not claim to have inspected missing context or performed actions. No tools are available.",
            self.config.max_tokens,
        );
        let result = model::collect_text(
            model_runtime::infer(context, &request)?,
            self.config.answer_bytes,
        )
        .await?;
        let text = match result.outcome.terminal {
            model_runtime::Terminal::End(
                agent_types::StopReason::EndTurn | agent_types::StopReason::StopSequence,
            ) => result.text,
            model_runtime::Terminal::End(agent_types::StopReason::MaxTokens) => {
                return Err("BTW reached its output token limit; previous answer retained".into());
            }
            terminal => {
                return Err(format!(
                    "BTW inference did not complete ({terminal:?}); previous answer retained"
                ));
            }
        };
        if text.trim().is_empty() {
            return Err("BTW returned no text; previous answer retained".into());
        }
        let mut next = self.history.borrow().clone();
        next.push(
            Answer {
                question: question.into(),
                text,
                context: metadata,
            },
            &self.config,
        )?;
        Self::save(&next)?;
        *self.history.borrow_mut() = next;
        self.show()
    }
}
impl Plugin for Btw {
    async fn activate(context: &CallContext) -> Result<Self, String> {
        let config: Config =
            serde_json::from_str(&plugin_runtime::configuration()).map_err(|e| e.to_string())?;
        config.validate()?;
        let mut history: History =
            match plugin_state::get(plugin_state::StateScope::Memory, HISTORY)
                .map_err(|e| format!("Cannot restore btw history: {e:?}"))?
            {
                Some(entry) => serde_json::from_slice(&entry.value).map_err(|e| e.to_string())?,
                None => History::default(),
            };
        history.bound(&config);
        let mut registrations = vec![];
        if matches!(context.snapshot()?.frontend, plugin_runtime::Frontend::Tui) {
            registrations.push(human_commands::add(&human_commands::Descriptor {
                name: "btw".into(),
                description: "Ask a bounded-context side question; bare command browses answers"
                    .into(),
                aliases: vec![],
                argument: human_commands::Argument::Optional("question".into()),
                order: 40,
            })?);
        }
        Ok(Self {
            config,
            history: RefCell::new(history),
            busy: Cell::new(false),
            handler: ui::InputHandler::new(),
            surface: RefCell::new(None),
            _commands: registrations,
        })
    }
}
impl Commands for Btw {
    async fn command(
        &self,
        context: &CallContext,
        request: commands::CommandRequest,
    ) -> Result<commands::CommandOutcome, String> {
        if !matches!(context.snapshot()?.frontend, plugin_runtime::Frontend::Tui) {
            return Err("BTW requires the TUI".into());
        }
        let question = request.tail.trim();
        if question.is_empty() {
            self.history.borrow_mut().latest();
            self.show()?;
        } else {
            if self.busy.replace(true) {
                return Err("A btw question is already running".into());
            }
            let _busy = Busy(&self.busy);
            self.ask(context, question).await?;
        }
        Ok(commands::CommandOutcome::Handled)
    }
}
impl Tui for Btw {
    async fn input(
        &self,
        _context: &CallContext,
        _handler: &ui::InputHandler,
        surface: &ui::SurfaceHandle,
        event: ui::InputEvent,
    ) -> Result<ui::Disposition, String> {
        match event {
            ui::InputEvent::Key(ui::Keyboard {
                key: ui::Key::Left, ..
            }) => self.history.borrow_mut().navigate(false),
            ui::InputEvent::Key(ui::Keyboard {
                key: ui::Key::Right,
                ..
            }) => self.history.borrow_mut().navigate(true),
            ui::InputEvent::Key(ui::Keyboard {
                key: ui::Key::Escape,
                ..
            })
            | ui::InputEvent::Dismiss => {
                ui::dismiss(surface)?;
                return Ok(ui::Disposition::Consumed);
            }
            _ => return Ok(ui::Disposition::Pass),
        }
        self.show()?;
        Ok(ui::Disposition::Consumed)
    }
}
mimir_plugin_sdk::export!(Btw, commands, tui);
