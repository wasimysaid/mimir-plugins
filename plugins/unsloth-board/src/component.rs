use mimir_plugin_sdk::{
    CallContext, Commands, Plugin, Services, Tui,
    exports::human_command_handler::{CommandOutcome, CommandRequest},
    json,
    raw::{human_commands, json::JsonValue, plugin_services, tool_invocation, tui_broker as ui},
};
use serde_json::{Value, json as j};
use std::cell::{Cell, RefCell};
use wasip3::clocks::monotonic_clock as clock;

struct Board {
    _command: human_commands::Registration,
    handler: ui::InputHandler,
    view: RefCell<Option<ui::SurfaceHandle>>,
    service: RefCell<Option<plugin_services::Service>>,
    visible: Cell<bool>,
    tasks: RefCell<Vec<Value>>,
    selected: RefCell<String>,
    message: RefCell<String>,
    detail: RefCell<String>,
    status: RefCell<String>,
}

impl Plugin for Board {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        Ok(Self {
            _command: human_commands::add(&human_commands::Descriptor {
                name: "unsloth".into(),
                description: "Unsloth workbench task board".into(),
                aliases: vec![],
                argument: human_commands::Argument::None,
                availability: human_commands::Availability::Any,
                order: 40,
            })?,
            handler: ui::InputHandler::new(),
            view: RefCell::new(None),
            service: RefCell::new(None),
            visible: Cell::new(false),
            tasks: RefCell::new(vec![]),
            selected: RefCell::new(String::new()),
            message: RefCell::new(String::new()),
            detail: RefCell::new(String::new()),
            status: RefCell::new(String::new()),
        })
    }
}
fn text(value: impl Into<String>, tone: ui::Tone) -> Vec<ui::Span> {
    vec![ui::Span {
        text: value.into(),
        tone,
        emphasis: ui::Emphasis::Plain,
    }]
}
impl Board {
    async fn call(&self, ctx: &CallContext, value: Value) -> Result<Value, String> {
        let tools = tool_invocation::acquire(ctx, None).await?;
        let name = tools
            .list()
            .into_iter()
            .find(|t| t.name == "unsloth_task" || t.name.ends_with("/unsloth_task"))
            .ok_or("Install/enable the Unsloth Runner plugin in this session")?
            .name;
        let result = tools.invoke(name, json::encode(value)).await?;
        if result.is_error {
            return Err(result.content);
        }
        serde_json::from_str(&result.content).map_err(|e| e.to_string())
    }
    async fn reload(&self, ctx: &CallContext) -> Result<(), String> {
        let rows = self.call(ctx, j!({"action":"list"})).await?;
        *self.tasks.borrow_mut() = serde_json::from_value(rows).map_err(|e| e.to_string())?;
        if self.selected.borrow().is_empty()
            && let Some(id) = self.tasks.borrow().first().and_then(|t| t["id"].as_str())
        {
            *self.selected.borrow_mut() = id.into();
        }
        self.refresh()
    }
    fn control(&self, id: &str) -> ui::Control<'_> {
        ui::Control {
            id: id.into(),
            handler: &self.handler,
        }
    }
    fn action(&self, id: &str, label: &str) -> ui::Block<'_> {
        ui::Block::Action(ui::Action {
            control: self.control(id),
            label: text(label, ui::Tone::Accent),
        })
    }
    fn scene(&self) -> ui::Contribution<'_> {
        let tasks = self.tasks.borrow();
        let selected = self.selected.borrow();
        let items = tasks
            .iter()
            .map(|t| ui::Item {
                id: t["id"].as_str().unwrap_or_default().into(),
                label: text(
                    format!(
                        "{} · {} · {}",
                        t["state"].as_str().unwrap_or("?"),
                        t["id"]
                            .as_str()
                            .unwrap_or("?")
                            .chars()
                            .take(12)
                            .collect::<String>(),
                        t["spec"]["objective"].as_str().unwrap_or("")
                    ),
                    ui::Tone::Normal,
                ),
            })
            .collect();
        let mut blocks = vec![ui::Block::SelectList(ui::SelectList {
            control: self.control("tasks"),
            items,
            selected: (!selected.is_empty()).then(|| selected.clone()),
            height: 8,
        })];
        if let Some(task) = tasks
            .iter()
            .find(|t| t["id"].as_str() == Some(selected.as_str()))
        {
            for (label, value) in [
                ("Activity", task["activity"].as_str()),
                ("Conversation", task["session"].as_str()),
                ("Worktree", task["workspace"].as_str()),
                ("Evidence", task["evidence_root"].as_str()),
                ("Revision", task["revision"].as_str()),
                ("Baseline", task["base_revision"].as_str()),
            ] {
                blocks.push(ui::Block::KeyValue(ui::KeyValue {
                    key: text(label, ui::Tone::Muted),
                    value: text(value.unwrap_or("—"), ui::Tone::Normal),
                }));
            }
        }
        blocks.extend([
            self.action("inspect", "Show checks, resources and PR links"),
            self.action("start", "Start selected task"),
            self.action("resume", "Resume selected task"),
            ui::Block::TextField(ui::TextField {
                control: self.control("message"),
                label: text("Guidance", ui::Tone::Muted),
                value: self.message.borrow().clone(),
                placeholder: "Steer the selected conversation…".into(),
            }),
            self.action("steer", "Send guidance"),
            self.action("cancel", "Cancel owned work"),
            self.action("cleanup", "Clean owned environments; retain evidence"),
            self.action("refresh", "Refresh"),
            ui::Block::Paragraph(text(self.status.borrow().clone(), ui::Tone::Muted)),
            ui::Block::Paragraph(text(self.detail.borrow().clone(), ui::Tone::Normal)),
        ]);
        ui::Contribution {
            stable_id: "unsloth-workbench".into(),
            author_order: 40,
            surface: ui::Surface::View(ui::View {
                title: "Unsloth workbench".into(),
                extent: ui::ViewExtent::Content,
                scenes: ui::ResponsiveScenes {
                    wide: ui::Scene {
                        bounds: ui::Bounds {
                            min_width: 30,
                            preferred_width: 100,
                            min_height: 10,
                            max_height: 64,
                        },
                        callbacks: vec![ui::Callback {
                            handler: &self.handler,
                            enabled: true,
                            focusable: true,
                        }],
                        header: vec![ui::Block::Paragraph(text(
                            "Unsloth tasks · shared across your Mimir sessions",
                            ui::Tone::Accent,
                        ))],
                        blocks,
                        footer: vec![ui::Block::Paragraph(text(
                            "Tab / arrows / Enter · Esc closes the board; tasks continue while their owner remains live",
                            ui::Tone::Muted,
                        ))],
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
}
impl Commands for Board {
    async fn command(
        &self,
        ctx: &CallContext,
        _: CommandRequest,
    ) -> Result<CommandOutcome, String> {
        self.reload(ctx).await?;
        if self.view.borrow().is_none() {
            *self.view.borrow_mut() = ui::commit(&[self.scene()])?.pop();
        }
        if let Some(view) = self.view.borrow().as_ref() {
            ui::present(view)?;
        }
        self.visible.set(true);
        if self.service.borrow().is_none() {
            *self.service.borrow_mut() = Some(plugin_services::start_service(
                "refresh",
                &json::encode(j!({})),
            )?);
        }
        Ok(CommandOutcome::Handled)
    }
}
impl Services for Board {
    async fn run_service(&self, ctx: &CallContext, _: &str, _: JsonValue) -> Result<(), String> {
        loop {
            clock::wait_until(clock::now() + 2_000_000_000).await;
            if self.visible.get()
                && let Err(e) = self.reload(ctx).await
            {
                *self.status.borrow_mut() = e;
                self.refresh()?;
            }
        }
    }
}
impl Tui for Board {
    async fn input(
        &self,
        ctx: &CallContext,
        _: &ui::InputHandler,
        _: &ui::SurfaceHandle,
        event: ui::InputEvent,
    ) -> Result<ui::Disposition, String> {
        match event {
            ui::InputEvent::Dismiss => {
                self.visible.set(false);
            }
            ui::InputEvent::Control(ui::ControlEvent::Selection(v)) if v.control == "tasks" => {
                *self.selected.borrow_mut() = v.value;
                self.detail.borrow_mut().clear();
            }
            ui::InputEvent::Control(ui::ControlEvent::Change(v)) if v.control == "message" => {
                *self.message.borrow_mut() = v.value;
            }
            ui::InputEvent::Control(ui::ControlEvent::Activate(a)) => {
                if a.control == "refresh" {
                    self.reload(ctx).await?;
                } else {
                    let id = self.selected.borrow().clone();
                    if id.is_empty() {
                        return Err("Select a task first".into());
                    }
                    let mut request = j!({"action":a.control,"id":id});
                    if a.control == "steer" {
                        request["message"] = self.message.borrow().clone().into();
                    }
                    match self.call(ctx, request).await {
                        Ok(result) => {
                            *self.detail.borrow_mut() =
                                serde_json::to_string_pretty(&result).unwrap();
                            *self.status.borrow_mut() = "Updated".into();
                        }
                        Err(e) => {
                            *self.status.borrow_mut() = e;
                        }
                    }
                    self.reload(ctx).await?;
                }
            }
            _ => return Ok(ui::Disposition::Pass),
        }
        self.refresh()?;
        Ok(ui::Disposition::Consumed)
    }
}
mimir_plugin_sdk::export!(Board, commands, services, tui);
