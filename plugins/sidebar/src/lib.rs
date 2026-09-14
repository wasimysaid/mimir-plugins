use mimir_plugin_sdk::raw::{plugin_runtime, session_observation as observation, tui_broker as ui};
use mimir_plugin_sdk::{CallContext, Observations, Plugin};
use std::cell::RefCell;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

struct Sidebar(RefCell<Session>);

const CONTENT_WIDTH: usize = 34;

#[derive(Default)]
struct Session {
    title: String,
    model: Option<String>,
    context: Option<(u64, u64, bool)>,
    state: &'static str,
    completed: u64,
    failed: u64,
    active: Vec<(String, String)>,
    latest: Option<String>,
    surface: Option<ui::SurfaceHandle>,
}

fn span(text: impl Into<String>, tone: ui::Tone, emphasis: ui::Emphasis) -> ui::Span {
    ui::Span {
        text: text.into(),
        tone,
        emphasis,
    }
}

fn line(text: impl Into<String>, tone: ui::Tone, emphasis: ui::Emphasis) -> ui::Block<'static> {
    ui::Block::Line(ui::Line {
        spans: vec![span(text, tone, emphasis)],
        callback: None,
    })
}

fn heading(text: &str) -> ui::Block<'static> {
    line(text, ui::Tone::Accent, ui::Emphasis::Bold)
}

fn detail(key: &str, value: impl Into<String>) -> ui::Block<'static> {
    ui::Block::KeyValue(ui::KeyValue {
        key: vec![span(key, ui::Tone::Muted, ui::Emphasis::Plain)],
        value: vec![span(value, ui::Tone::Normal, ui::Emphasis::Plain)],
    })
}

fn compact_text(text: &str, length: usize) -> String {
    let flattened = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flattened.width() <= length {
        return flattened;
    }
    let mut remaining = length.saturating_sub(1);
    let mut result = String::new();
    for ch in flattened.chars() {
        let width = ch.width().unwrap_or(0);
        if width > remaining {
            break;
        }
        remaining -= width;
        result.push(ch);
    }
    if length > 0 {
        result.push('…');
    }
    result
}

impl Session {
    fn update(&mut self, event: observation::Event) -> bool {
        use observation::Event;
        match event {
            Event::InputAccepted(input) => {
                if self.title.is_empty() {
                    self.title = compact_text(&input.text, 72);
                }
                self.state = "Working";
            }
            Event::ExecutionStarted(_) => self.state = "Working",
            Event::ModelResponseStarted(response) => self.model = Some(response.model),
            Event::ContextSnapshot(context) => {
                self.context = Some((
                    context.used_prompt_tokens,
                    context.context_window,
                    context.provider_confirmed,
                ));
            }
            Event::ContextProjection(context) => {
                self.context = Some((
                    context.prompt_usage.used_prompt_tokens,
                    context.context_window,
                    context.prompt_usage.provider_confirmed,
                ));
            }
            Event::ToolStarted(tool) => {
                self.latest = Some(tool.name.clone());
                self.active.push((tool.id, tool.name));
            }
            Event::ToolFinished(tool) => {
                self.active.retain(|(id, _)| id != &tool.id);
                self.completed += 1;
                self.failed += u64::from(tool.is_error);
                self.latest = Some(tool.name);
            }
            Event::ExecutionFinished(summary) => {
                self.state = match summary.terminal_cause {
                    observation::ExecutionTerminalCause::Completed => "Ready",
                    observation::ExecutionTerminalCause::UserCancelled
                    | observation::ExecutionTerminalCause::ParentCancelled => "Cancelled",
                    observation::ExecutionTerminalCause::Deadline => "Deadline reached",
                    observation::ExecutionTerminalCause::ProviderFailure
                    | observation::ExecutionTerminalCause::Error => "Failed",
                };
                self.active.clear();
            }
            Event::RunError(_) => self.state = "Failed",
            _ => return false,
        }
        true
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the operation keeps its ordered protocol or scene construction steps together"
    )]
    #[expect(
        clippy::cast_precision_loss,
        reason = "the status percentage intentionally rounds large token counts to one decimal place"
    )]
    fn contribution(&self) -> ui::Contribution<'static> {
        let mut blocks = vec![
            heading("SESSION"),
            ui::Block::Paragraph(vec![span(
                if self.title.is_empty() {
                    "Your next conversation".into()
                } else {
                    compact_text(&self.title, CONTENT_WIDTH)
                },
                ui::Tone::Normal,
                ui::Emphasis::Bold,
            )]),
            line(
                self.state,
                if self.state == "Ready" {
                    ui::Tone::Success
                } else {
                    ui::Tone::Muted
                },
                ui::Emphasis::Plain,
            ),
            ui::Block::Spacer(1),
            heading("CONTEXT"),
        ];
        if let Some((used, window, confirmed)) = self.context {
            blocks.push(detail(
                if confirmed { "Tokens" } else { "Tokens ≈" },
                used.to_string(),
            ));
            if window > 0 && used <= window {
                blocks.push(ui::Block::Progress(ui::Progress {
                    label: vec![span(
                        format!("{:.1}%", used as f64 / window as f64 * 100.0),
                        ui::Tone::Muted,
                        ui::Emphasis::Plain,
                    )],
                    current: used,
                    total: window,
                }));
            } else if window > 0 {
                blocks.push(line(
                    format!("Over {window} token window"),
                    ui::Tone::Warning,
                    ui::Emphasis::Plain,
                ));
            }
        } else {
            blocks.push(line(
                "Waiting for first request",
                ui::Tone::Muted,
                ui::Emphasis::Plain,
            ));
        }
        blocks.extend([
            ui::Block::Spacer(1),
            heading("MODEL"),
            ui::Block::Paragraph(vec![span(
                compact_text(
                    self.model.as_deref().unwrap_or("Not observed yet"),
                    CONTENT_WIDTH,
                ),
                ui::Tone::Normal,
                ui::Emphasis::Plain,
            )]),
            ui::Block::Spacer(1),
            heading("TOOL ACTIVITY"),
            detail("Completed", self.completed.to_string()),
        ]);
        if self.failed > 0 {
            blocks.push(detail("Failed", self.failed.to_string()));
        }
        if !self.active.is_empty() {
            blocks.push(detail("Running", self.active.len().to_string()));
            for (_, name) in self.active.iter().take(3) {
                blocks.push(line(
                    format!("› {name}"),
                    ui::Tone::Accent,
                    ui::Emphasis::Plain,
                ));
            }
        } else if let Some(latest) = &self.latest {
            blocks.push(detail("Last", latest));
        } else {
            blocks.push(line(
                "No tools run yet",
                ui::Tone::Muted,
                ui::Emphasis::Plain,
            ));
        }
        blocks.extend([
            ui::Block::Spacer(1),
            ui::Block::Divider,
            line(
                "Mimir · session sidebar",
                ui::Tone::Muted,
                ui::Emphasis::Dim,
            ),
        ]);
        ui::Contribution {
            stable_id: "session-sidebar".into(),
            author_order: 20,
            surface: ui::Surface::Panel(ui::Panel {
                role: ui::PanelRole::Inspection,
                fill_height: true,
                scenes: ui::ResponsiveScenes {
                    wide: ui::Scene {
                        header: Vec::new(),
                        footer: Vec::new(),
                        bounds: ui::Bounds {
                            min_width: 26,
                            preferred_width: 34,
                            min_height: 12,
                            max_height: 32,
                        },
                        callbacks: vec![],
                        blocks,
                    },
                    narrow: Some(ui::Scene {
                        header: Vec::new(),
                        footer: Vec::new(),
                        bounds: ui::Bounds {
                            min_width: 1,
                            preferred_width: 60,
                            min_height: 1,
                            max_height: 2,
                        },
                        callbacks: vec![],
                        blocks: vec![line(
                            compact_text(
                                &format!(
                                    "{} · {} · {} tools",
                                    self.state,
                                    self.model.as_deref().unwrap_or("awaiting model"),
                                    self.completed
                                ),
                                60,
                            ),
                            ui::Tone::Muted,
                            ui::Emphasis::Plain,
                        )],
                    }),
                    tiny: None,
                },
            }),
        }
    }

    fn publish(&mut self) -> Result<(), String> {
        let contribution = self.contribution();
        if let Some(surface) = &self.surface {
            ui::refresh(&[ui::SceneRefresh {
                surface,
                contribution,
            }])?;
        } else {
            self.surface = ui::commit(&[contribution])?.pop();
        }
        Ok(())
    }
}

impl Plugin for Sidebar {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        let mut session = Session {
            state: "Ready",
            ..Session::default()
        };
        session.publish()?;
        Ok(Self(RefCell::new(session)))
    }
}

impl Observations for Sidebar {
    async fn observe(&self, context: &CallContext, observed: observation::Observation) {
        // Child-agent usage is not the root conversation's context window.
        if observed.source.parent_agent_id.is_some() {
            return;
        }
        let mut session = self.0.borrow_mut();
        if session.update(observed.event)
            && let Err(error) = session.publish()
        {
            let _ = context.emit_diagnostic(
                plugin_runtime::Severity::Warning,
                "sidebar.refresh",
                &error,
            );
        }
    }
}

mimir_plugin_sdk::export!(Sidebar, observations);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_is_unicode_safe_and_single_line() {
        assert_eq!(compact_text("  海辺\n  hello ", 3), "海…");
        assert_eq!(compact_text("hello\n world", 30), "hello world");
        assert_eq!(compact_text("long", 0), "");
        assert_eq!(compact_text("a model identifier", 8), "a model…");
    }

    #[test]
    fn only_meaningful_observations_refresh_the_scene() {
        let mut session = Session::default();
        assert!(
            !session.update(observation::Event::TextDelta(observation::IndexedValue {
                index: 0,
                value: "stream".into()
            }))
        );
        assert!(session.update(observation::Event::ModelResponseStarted(
            observation::ModelResponseStarted {
                turn: 1,
                model: "actual-model".into()
            }
        )));
        assert_eq!(session.model.as_deref(), Some("actual-model"));
        assert!(session.context.is_none());
    }

    #[test]
    fn first_prompt_titles_session_without_overwriting_on_followup() {
        let mut session = Session::default();
        for text in ["Fix parser", "Now test it"] {
            session.update(observation::Event::InputAccepted(
                observation::InputAccepted { text: text.into() },
            ));
        }
        assert_eq!(session.title, "Fix parser");
        assert_eq!(session.state, "Working");
    }
}
