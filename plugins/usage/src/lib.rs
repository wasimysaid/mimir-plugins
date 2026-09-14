use std::cell::RefCell;

use chrono::{Duration, SecondsFormat, Utc};
use mimir_plugin_sdk::{
    CallContext, Commands, Plugin, Tui,
    exports::human_command_handler::{CommandOutcome, CommandRequest},
    raw::{aggregate_usage as usage, human_commands, tui_broker as ui},
};

#[derive(Clone, Copy, Eq, PartialEq)]
enum ScopeTab {
    Session,
    Global,
}

struct Dashboard {
    tab: ScopeTab,
    snapshot: usage::Snapshot,
    surface: Option<ui::SurfaceHandle>,
    notice: Option<String>,
}

struct UsagePlugin {
    _command: human_commands::Registration,
    handler: ui::InputHandler,
    dashboard: RefCell<Option<Dashboard>>,
}

fn span(text: impl Into<String>, tone: ui::Tone, emphasis: ui::Emphasis) -> ui::Span {
    ui::Span {
        text: text.into(),
        tone,
        emphasis,
    }
}

fn line(text: impl Into<String>, tone: ui::Tone) -> ui::Block<'static> {
    ui::Block::Line(ui::Line {
        spans: vec![span(text, tone, ui::Emphasis::Plain)],
        callback: None,
    })
}

fn totals_text(snapshot: &usage::Snapshot) -> String {
    let total = snapshot
        .totals
        .input_tokens
        .saturating_add(snapshot.totals.output_tokens)
        .saturating_add(snapshot.totals.reasoning_tokens);
    format!("{total} tokens · {} requests", snapshot.totals.requests)
}

async fn query(tab: ScopeTab) -> Result<usage::Snapshot, String> {
    let now = Utc::now();
    let end = now.date_naive();
    usage::query(usage::QueryRequest {
        scope: match tab {
            ScopeTab::Session => usage::Scope::CurrentRoot,
            ScopeTab::Global => usage::Scope::Global,
        },
        start_date: Some((end - Duration::days(27)).format("%Y-%m-%d").to_string()),
        end_date: end.format("%Y-%m-%d").to_string(),
        as_of: now.to_rfc3339_opts(SecondsFormat::Secs, true),
        timezone_offset_minutes: 0,
    })
    .await
}

fn scene<'a>(handler: &'a ui::InputHandler, dashboard: &Dashboard, compact: bool) -> ui::Scene<'a> {
    let selected = match dashboard.tab {
        ScopeTab::Session => "session",
        ScopeTab::Global => "global",
    };
    let mut blocks = vec![
        ui::Block::Tabs(ui::Tabs {
            control: ui::Control {
                id: "scope".into(),
                handler,
            },
            items: vec![
                ui::Item {
                    id: "session".into(),
                    label: vec![span("Session", ui::Tone::Normal, ui::Emphasis::Plain)],
                },
                ui::Item {
                    id: "global".into(),
                    label: vec![span("Global", ui::Tone::Normal, ui::Emphasis::Plain)],
                },
            ],
            selected: selected.into(),
        }),
        ui::Block::Paragraph(vec![span(
            totals_text(&dashboard.snapshot),
            ui::Tone::Accent,
            ui::Emphasis::Bold,
        )]),
    ];
    if !compact {
        blocks.push(ui::Block::ActivityCalendar(ui::ActivityCalendar {
            days: dashboard
                .snapshot
                .daily
                .iter()
                .map(|day| ui::ActivityDay {
                    date: day.date.clone(),
                    value: day.tokens,
                })
                .collect(),
        }));
        for model in dashboard.snapshot.models.iter().take(3) {
            blocks.push(ui::Block::KeyValue(ui::KeyValue {
                key: vec![span(
                    format!("{}/{}", model.provider, model.model),
                    ui::Tone::Muted,
                    ui::Emphasis::Plain,
                )],
                value: vec![span(
                    model.totals.requests.to_string(),
                    ui::Tone::Normal,
                    ui::Emphasis::Plain,
                )],
            }));
        }
    }
    if let Some(notice) = &dashboard.notice {
        blocks.push(line(notice.clone(), ui::Tone::Success));
    }
    blocks.extend([
        ui::Block::Action(ui::Action {
            control: ui::Control {
                id: "refresh".into(),
                handler,
            },
            label: vec![span("Refresh", ui::Tone::Accent, ui::Emphasis::Plain)],
        }),
        ui::Block::Action(ui::Action {
            control: ui::Control {
                id: "save".into(),
                handler,
            },
            label: vec![span("Save snapshot", ui::Tone::Accent, ui::Emphasis::Plain)],
        }),
        ui::Block::Action(ui::Action {
            control: ui::Control {
                id: "dismiss".into(),
                handler,
            },
            label: vec![span("Dismiss", ui::Tone::Muted, ui::Emphasis::Plain)],
        }),
    ]);
    ui::Scene {
        bounds: ui::Bounds {
            min_width: 1,
            preferred_width: if compact { 36 } else { 72 },
            min_height: 4,
            max_height: if compact { 8 } else { 14 },
        },
        callbacks: vec![ui::Callback {
            handler,
            enabled: true,
            focusable: true,
        }],
        header: vec![],
        blocks,
        footer: vec![],
    }
}

fn contribution<'a>(handler: &'a ui::InputHandler, dashboard: &Dashboard) -> ui::Contribution<'a> {
    let scope = if dashboard.tab == ScopeTab::Session {
        "Session"
    } else {
        "Global"
    };
    ui::Contribution {
        stable_id: "usage-dashboard".into(),
        author_order: 0,
        surface: ui::Surface::Inline(ui::Inline {
            title: "Usage".into(),
            fallback: format!("{scope} usage: {}", totals_text(&dashboard.snapshot)),
            saveable: true,
            scenes: ui::ResponsiveScenes {
                wide: scene(handler, dashboard, false),
                narrow: Some(scene(handler, dashboard, true)),
                tiny: Some(scene(handler, dashboard, true)),
            },
        }),
    }
}

impl UsagePlugin {
    fn publish(&self) -> Result<(), String> {
        let mut dashboard = self.dashboard.borrow_mut();
        let dashboard = dashboard.as_mut().ok_or("usage dashboard is not open")?;
        let contribution = contribution(&self.handler, dashboard);
        if let Some(surface) = &dashboard.surface {
            ui::refresh(&[ui::SceneRefresh {
                surface,
                contribution,
            }])
        } else {
            dashboard.surface = ui::commit(&[contribution])?.pop();
            Ok(())
        }
    }

    async fn open(&self, tab: ScopeTab) -> Result<(), String> {
        let snapshot = query(tab).await?;
        let surface = self
            .dashboard
            .borrow_mut()
            .take()
            .and_then(|dashboard| dashboard.surface);
        *self.dashboard.borrow_mut() = Some(Dashboard {
            tab,
            snapshot,
            surface,
            notice: None,
        });
        self.publish()
    }
}

impl Plugin for UsagePlugin {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        Ok(Self {
            _command: human_commands::add(&human_commands::Descriptor {
                name: "usage".into(),
                description: "Open an interactive aggregate usage dashboard".into(),
                aliases: vec![],
                argument: human_commands::Argument::Optional("session | global".into()),
                order: 30,
            })?,
            handler: ui::InputHandler::new(),
            dashboard: RefCell::new(None),
        })
    }
}

impl Commands for UsagePlugin {
    async fn command(
        &self,
        _: &CallContext,
        request: CommandRequest,
    ) -> Result<CommandOutcome, String> {
        let tab = match request.tail.trim() {
            "" | "session" => ScopeTab::Session,
            "global" => ScopeTab::Global,
            _ => return Err("usage accepts only `session` or `global`".into()),
        };
        self.open(tab).await?;
        Ok(CommandOutcome::Display(
            "Opened interactive usage dashboard.".into(),
        ))
    }
}

impl Tui for UsagePlugin {
    async fn input(
        &self,
        _: &CallContext,
        _: &ui::InputHandler,
        surface: &ui::SurfaceHandle,
        event: ui::InputEvent,
    ) -> Result<ui::Disposition, String> {
        enum Action {
            Query(ScopeTab),
            Save,
            Dismiss,
            Pass,
        }
        let action = match event {
            ui::InputEvent::Control(ui::ControlEvent::Selection(value))
                if value.control == "scope" =>
            {
                Action::Query(if value.value == "global" {
                    ScopeTab::Global
                } else {
                    ScopeTab::Session
                })
            }
            ui::InputEvent::Control(ui::ControlEvent::Activate(value)) => {
                match value.control.as_str() {
                    "refresh" => Action::Query(
                        self.dashboard
                            .borrow()
                            .as_ref()
                            .map_or(ScopeTab::Session, |dashboard| dashboard.tab),
                    ),
                    "save" => Action::Save,
                    "dismiss" => Action::Dismiss,
                    _ => Action::Pass,
                }
            }
            ui::InputEvent::Dismiss => Action::Dismiss,
            _ => Action::Pass,
        };
        match action {
            Action::Query(tab) => self.open(tab).await?,
            Action::Save => {
                let saved = ui::save(surface).await?;
                if let Some(dashboard) = self.dashboard.borrow_mut().as_mut() {
                    dashboard.notice = Some(if saved {
                        "Frozen snapshot saved".into()
                    } else {
                        "This revision is already saved".into()
                    });
                }
                self.publish()?;
            }
            Action::Dismiss => ui::dismiss(surface)?,
            Action::Pass => return Ok(ui::Disposition::Pass),
        }
        Ok(ui::Disposition::Consumed)
    }
}

mimir_plugin_sdk::export!(UsagePlugin, commands, tui);
