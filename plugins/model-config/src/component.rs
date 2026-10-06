use crate::draft::{Draft, EFFORTS, Field};
use mimir_plugin_sdk::{
    CallContext, Commands, Plugin, Tui,
    exports::human_command_handler::{CommandOutcome, CommandRequest},
    json,
    raw::{human_commands, model_configuration as models, tui_broker as ui},
    ui::{focusable, line, paragraph, text},
};
use std::{
    cell::RefCell,
    future::{Future, ready},
};

struct ModelConfig {
    _command: human_commands::Registration,
    handler: ui::InputHandler,
    actions: ui::InputHandler,
    state: RefCell<State>,
    surface: RefCell<Option<ui::SurfaceHandle>>,
}

struct ModelRow {
    settings: models::NativeModelSettings,
    handler: ui::InputHandler,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Settings,
    Reasoning,
}

enum Screen {
    Selection {
        query: String,
    },
    Editor {
        index: usize,
        tab: Tab,
        draft: Draft,
        saving: bool,
    },
}

#[derive(Clone, Copy, Default)]
enum Action {
    #[default]
    Save,
    Cancel,
    Reset,
}

impl Action {
    fn id(self) -> &'static str {
        match self {
            Self::Save => "save",
            Self::Cancel => "cancel",
            Self::Reset => "reset",
        }
    }
}

struct State {
    rows: Vec<ModelRow>,
    screen: Screen,
    action: Action,
    notice: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            screen: Screen::Selection {
                query: String::new(),
            },
            action: Action::Save,
            notice: None,
        }
    }
}

impl Plugin for ModelConfig {
    fn activate(_: &CallContext) -> impl Future<Output = Result<Self, String>> {
        ready(
            human_commands::add(&human_commands::Descriptor {
                name: "model-config".into(),
                description: "Edit native model capabilities, limits and reasoning mappings".into(),
                aliases: Vec::new(),
                argument: human_commands::Argument::None,
                availability: human_commands::Availability::Any,
                order: 0,
            })
            .map(|registration| Self {
                _command: registration,
                handler: ui::InputHandler::new(),
                actions: ui::InputHandler::new(),
                state: RefCell::new(State::default()),
                surface: RefCell::new(None),
            }),
        )
    }
}

impl ModelConfig {
    fn control(&self, id: impl Into<String>) -> ui::Control<'_> {
        ui::Control {
            id: id.into(),
            handler: &self.handler,
        }
    }

    fn field(&self, draft: &Draft, field: Field, label: &str) -> ui::Block<'_> {
        ui::Block::TextField(ui::TextField {
            control: self.control(field.id()),
            label: text(label, ui::Tone::Normal),
            value: draft.value(field),
            placeholder: if matches!(field, Field::Effort(_))
                && draft.overrides.get("thinkingLevelMap").is_some()
            {
                "blank removes entry".into()
            } else {
                format!("inherit ({})", draft.effective_label(field))
            },
        })
    }

    fn boolean(&self, draft: &Draft, field: Field, label: &str, tiny: bool) -> ui::Block<'_> {
        let value = draft.value(field);
        ui::Block::Tabs(ui::Tabs {
            control: self.control(field.id()),
            style: ui::TabStyle::Plain,
            items: vec![
                ui::Tab {
                    id: "inherit".into(),
                    label: text(
                        if tiny {
                            format!("{label}: Inherit")
                        } else {
                            format!("{label}: Inherit ({})", draft.effective_label(field))
                        },
                        ui::Tone::Normal,
                    ),
                },
                ui::Tab {
                    id: "yes".into(),
                    label: text("Yes", ui::Tone::Normal),
                },
                ui::Tab {
                    id: "no".into(),
                    label: text("No", ui::Tone::Normal),
                },
            ],
            selected: if value.is_empty() {
                "inherit".into()
            } else {
                value
            },
        })
    }

    fn action_footer(&self, state: &State, tiny: bool) -> Vec<ui::Block<'_>> {
        let (items, selected, hint) = match &state.screen {
            Screen::Selection { .. } => (
                vec![ui::Tab {
                    id: "cancel".into(),
                    label: text("Cancel", ui::Tone::Normal),
                }],
                "cancel",
                "Tab to model rows · Enter to edit · Esc to close",
            ),
            Screen::Editor { draft, saving, .. } => (
                vec![
                    ui::Tab {
                        id: "save".into(),
                        label: text(
                            if *saving {
                                "Saving..."
                            } else if tiny {
                                "^S save"
                            } else if draft.dirty() {
                                "Save changes"
                            } else {
                                "Save"
                            },
                            ui::Tone::Normal,
                        ),
                    },
                    ui::Tab {
                        id: "cancel".into(),
                        label: text("Cancel", ui::Tone::Normal),
                    },
                    ui::Tab {
                        id: "reset".into(),
                        label: text(if tiny { "^R reset" } else { "Reset" }, ui::Tone::Normal),
                    },
                ],
                state.action.id(),
                "Ctrl+S save · Esc cancel · Ctrl+R reset · Ctrl+B models",
            ),
        };
        let mut footer = vec![ui::Block::Tabs(ui::Tabs {
            control: ui::Control {
                id: "actions".into(),
                handler: &self.actions,
            },
            style: ui::TabStyle::Plain,
            items,
            selected: selected.into(),
        })];
        if !tiny {
            footer.push(line(text(hint, ui::Tone::Muted)));
        }
        footer
    }

    fn contribution<'a>(&'a self, state: &'a State) -> ui::Contribution<'a> {
        let scenes = [
            ui::LayoutClass::Wide,
            ui::LayoutClass::Narrow,
            ui::LayoutClass::Tiny,
        ]
        .into_iter()
        .map(|layout| ui::SizedScene {
            layout,
            scene: self.scene(state, layout),
        })
        .collect();
        ui::Contribution {
            stable_id: "model-config".into(),
            author_order: 0,
            surface: ui::Surface::Overlay(ui::Overlay { modal: true }),
            scenes,
        }
    }

    fn scene<'a>(&'a self, state: &'a State, layout: ui::LayoutClass) -> ui::Scene<'a> {
        let tiny = layout == ui::LayoutClass::Tiny;
        let mut scene = ui::Scene {
            bounds: ui::Bounds {
                min_width: 1,
                preferred_width: 76,
                min_height: 1,
                max_height: 26,
            },
            callbacks: vec![focusable(&self.handler), focusable(&self.actions)],
            header: if tiny {
                Vec::new()
            } else {
                vec![line(text("Model configuration", ui::Tone::Accent))]
            },
            blocks: Vec::new(),
            footer: self.action_footer(state, tiny),
        };
        match &state.screen {
            Screen::Selection { query } => {
                self.selection_scene(&mut scene, &state.rows, query, tiny);
            }
            Screen::Editor {
                index, tab, draft, ..
            } => {
                self.editor_scene(
                    &mut scene,
                    &state.rows[*index].settings,
                    *tab,
                    draft,
                    layout,
                );
            }
        }
        if let Some(notice) = &state.notice {
            scene.blocks.insert(0, paragraph(notice, ui::Tone::Warning));
        }
        scene
    }

    fn selection_scene<'a>(
        &'a self,
        scene: &mut ui::Scene<'a>,
        models: &'a [ModelRow],
        query: &str,
        tiny: bool,
    ) {
        scene.header.push(ui::Block::TextField(ui::TextField {
            control: self.control("search"),
            label: text("Search", ui::Tone::Normal),
            value: query.into(),
            placeholder: "provider or model".into(),
        }));
        if !tiny {
            scene.header.push(ui::Block::Spacer(1));
        }
        let query = query.to_lowercase();
        let rows: Vec<_> = models
            .iter()
            .filter(|row| {
                format!(
                    "{} {} {}",
                    row.settings.provider_id,
                    row.settings.model_id,
                    row.settings.name.as_deref().unwrap_or_default()
                )
                .to_lowercase()
                .contains(&query)
            })
            .map(|row| {
                scene.callbacks.push(focusable(&row.handler));
                ui::TableRow {
                    cells: if tiny {
                        vec![text(
                            format!("{}/{}", row.settings.provider_id, row.settings.model_id),
                            ui::Tone::Normal,
                        )]
                    } else {
                        vec![
                            text(&row.settings.provider_id, ui::Tone::Muted),
                            text(&row.settings.model_id, ui::Tone::Normal),
                        ]
                    },
                    callback: Some(&row.handler),
                }
            })
            .collect();
        if rows.is_empty() {
            scene.blocks.push(paragraph(
                if models.is_empty() {
                    "No native models configured."
                } else {
                    "No matching models."
                },
                ui::Tone::Muted,
            ));
        } else {
            scene.blocks.push(ui::Block::Table(ui::Table {
                columns: if tiny {
                    vec![ui::Column {
                        width: ui::ColumnWidth::Fill,
                        align: ui::Align::Start,
                    }]
                } else {
                    vec![
                        ui::Column {
                            width: ui::ColumnWidth::Fit,
                            align: ui::Align::Start,
                        },
                        ui::Column {
                            width: ui::ColumnWidth::Fill,
                            align: ui::Align::Start,
                        },
                    ]
                },
                rows,
            }));
        }
    }

    fn editor_scene<'a>(
        &'a self,
        scene: &mut ui::Scene<'a>,
        selected: &models::NativeModelSettings,
        tab: Tab,
        draft: &Draft,
        layout: ui::LayoutClass,
    ) {
        let tiny = layout == ui::LayoutClass::Tiny;
        let compact = layout != ui::LayoutClass::Wide;
        if !tiny {
            scene.header.push(line(text(
                format!("{} / {}", selected.provider_id, selected.model_id),
                ui::Tone::Muted,
            )));
        }
        scene.header.push(ui::Block::Tabs(ui::Tabs {
            control: self.control("section"),
            style: ui::TabStyle::Filled,
            items: vec![
                ui::Tab {
                    id: "settings".into(),
                    label: text("Settings", ui::Tone::Normal),
                },
                ui::Tab {
                    id: "reasoning".into(),
                    label: text("Reasoning", ui::Tone::Normal),
                },
            ],
            selected: if tab == Tab::Settings {
                "settings"
            } else {
                "reasoning"
            }
            .into(),
        }));
        if !compact {
            scene.header.push(ui::Block::Spacer(1));
        }
        scene.blocks = match tab {
            Tab::Settings => self.settings_blocks(selected, draft, compact, tiny),
            Tab::Reasoning => self.reasoning_blocks(draft, compact, tiny),
        };
    }

    fn settings_blocks(
        &self,
        selected: &models::NativeModelSettings,
        draft: &Draft,
        compact: bool,
        tiny: bool,
    ) -> Vec<ui::Block<'_>> {
        let mut blocks = Vec::new();
        if !compact {
            let upstream = draft
                .effective
                .get("apiModel")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(&selected.model_id);
            blocks.push(line(text(
                format!("Upstream ID: {upstream} (read-only)"),
                ui::Tone::Muted,
            )));
            blocks.push(ui::Block::Spacer(1));
        }
        blocks.push(self.field(
            draft,
            Field::Catalog,
            if tiny { "Catalog" } else { "Catalog model" },
        ));
        blocks.push(self.field(
            draft,
            Field::Context,
            if tiny { "Context" } else { "Context tokens" },
        ));
        blocks.push(self.field(
            draft,
            Field::Output,
            if tiny { "Output" } else { "Output tokens" },
        ));
        if !compact {
            blocks.push(ui::Block::Spacer(1));
        }
        blocks.push(self.boolean(draft, Field::Image, "Image", tiny));
        blocks.push(self.boolean(draft, Field::Reasoning, "Reasoning", tiny));
        blocks.push(self.boolean(draft, Field::Tools, "Tools", tiny));
        if !tiny {
            blocks.push(paragraph(
                "Blank fields inherit. Only changed fields are saved.",
                ui::Tone::Muted,
            ));
        }
        blocks
    }

    fn reasoning_blocks(&self, draft: &Draft, compact: bool, tiny: bool) -> Vec<ui::Block<'_>> {
        let mut blocks = vec![self.boolean(draft, Field::Toggle, "Toggle", tiny)];
        if !compact {
            blocks.push(ui::Block::Spacer(1));
        }
        for (index, effort) in EFFORTS.iter().enumerate() {
            blocks.push(self.field(draft, Field::Effort(index), effort));
        }
        if !compact {
            blocks.push(ui::Block::Spacer(1));
        }
        blocks.push(self.field(
            draft,
            Field::Options,
            if tiny { "Options" } else { "Options JSON" },
        ));
        blocks.push(paragraph(if tiny {
            "blank removes entry · disabled · label · number:N · budget:N"
        } else {
            "Efforts: blank removes a local entry, disabled removes support, or enter a provider label, number:2 or budget:8192. Reasoning alone never implies supported efforts."
        }, ui::Tone::Muted));
        blocks
    }

    fn publish(&self) -> Result<(), String> {
        let state = self.state.borrow();
        let contribution = self.contribution(&state);
        let mut surface = self.surface.borrow_mut();
        if let Some(surface) = surface.as_ref() {
            ui::refresh(&[ui::SceneRefresh {
                surface,
                contribution,
            }])?;
        } else {
            *surface = ui::commit(&[contribution])?.pop();
        }
        Ok(())
    }

    fn focus(&self, id: &str) -> Result<(), String> {
        if let Some(surface) = self.surface.borrow().as_ref() {
            ui::focus(surface, &ui::FocusTarget::Control(id.into()))?;
        }
        Ok(())
    }

    fn close(&self) {
        self.surface.borrow_mut().take();
        *self.state.borrow_mut() = State::default();
    }

    fn select(&self, index: usize) -> Result<(), String> {
        {
            let mut state = self.state.borrow_mut();
            let row = &state.rows[index].settings;
            let draft = Draft::new(
                json::decode(row.effective.clone())?,
                json::decode(row.overrides.clone())?,
            );
            state.screen = Screen::Editor {
                index,
                tab: Tab::Settings,
                draft,
                saving: false,
            };
            state.action = Action::Save;
            state.notice = None;
        }
        self.publish()?;
        self.focus("section")
    }

    fn reset(&self) -> Result<(), String> {
        let mut state = self.state.borrow_mut();
        if let Screen::Editor { draft, .. } = &mut state.screen {
            draft.reset();
            state.notice = Some("Reset staged. Save to restore inherited settings, or Cancel to keep your configuration.".into());
        }
        drop(state);
        self.publish()
    }

    async fn save(&self, context: &CallContext) -> Result<(), String> {
        let request = {
            let mut state = self.state.borrow_mut();
            let Screen::Editor {
                index,
                draft,
                saving,
                ..
            } = &mut state.screen
            else {
                return Ok(());
            };
            match draft.plan() {
                Ok(plan) => {
                    if plan.is_empty() {
                        drop(state);
                        self.close();
                        return Ok(());
                    }
                    *saving = true;
                    let index = *index;
                    let row = &state.rows[index].settings;
                    let provider = row.provider_id.clone();
                    let model = row.model_id.clone();
                    state.notice = Some("Saving model settings...".into());
                    Some((provider, model, plan))
                }
                Err(error) => {
                    state.notice = Some(error);
                    None
                }
            }
        };
        self.publish()?;
        let Some((provider, model, plan)) = request else {
            return Ok(());
        };
        match models::save_native(
            context,
            provider,
            model,
            json::encode(plan.patch),
            plan.remove,
        )
        .await
        {
            Ok(_) => self.close(),
            Err(error) => {
                let mut state = self.state.borrow_mut();
                if let Screen::Editor { saving, .. } = &mut state.screen {
                    *saving = false;
                }
                state.notice = Some(format!("Save failed. {error}"));
                drop(state);
                self.publish()?;
            }
        }
        Ok(())
    }
}

impl ModelConfig {
    async fn execute_action(&self, context: &CallContext, action: Action) -> Result<(), String> {
        match action {
            Action::Save => self.save(context).await,
            Action::Cancel => {
                self.close();
                Ok(())
            }
            Action::Reset => self.reset(),
        }
    }

    async fn activate_handler(
        &self,
        context: &CallContext,
        handler: &ui::InputHandler,
    ) -> Result<bool, String> {
        if handler.id() == self.actions.id() {
            let action = {
                let state = self.state.borrow();
                match state.screen {
                    Screen::Selection { .. } => Action::Cancel,
                    Screen::Editor { .. } => state.action,
                }
            };
            self.execute_action(context, action).await?;
            return Ok(true);
        }
        let selected = self
            .state
            .borrow()
            .rows
            .iter()
            .position(|row| row.handler.id() == handler.id());
        if let Some(index) = selected {
            self.select(index)?;
            return Ok(true);
        }
        Ok(false)
    }

    fn control_change(&self, value: ui::ControlValue) -> Result<(), String> {
        let mut state = self.state.borrow_mut();
        if value.control == "actions" {
            state.action = match value.value.as_str() {
                "save" => Action::Save,
                "cancel" => Action::Cancel,
                "reset" => Action::Reset,
                _ => state.action,
            };
        } else {
            match &mut state.screen {
                Screen::Selection { query } if value.control == "search" => {
                    *query = value.value;
                }
                Screen::Editor { tab, .. } if value.control == "section" => {
                    *tab = if value.value == "reasoning" {
                        Tab::Reasoning
                    } else {
                        Tab::Settings
                    };
                }
                Screen::Editor { draft, .. } => {
                    if let Some(field) = Field::from_id(&value.control) {
                        draft.edit(
                            field,
                            if matches!(
                                field,
                                Field::Image | Field::Reasoning | Field::Tools | Field::Toggle
                            ) && value.value == "inherit"
                            {
                                String::new()
                            } else {
                                value.value
                            },
                        );
                    }
                }
                Screen::Selection { .. } => {}
            }
        }
        state.notice = None;
        drop(state);
        self.publish()
    }

    fn search_submit(&self, query: &str) -> Result<(), String> {
        let state = self.state.borrow();
        let query = query.to_lowercase();
        let selected = state.rows.iter().position(|row| {
            format!(
                "{} {} {}",
                row.settings.provider_id,
                row.settings.model_id,
                row.settings.name.as_deref().unwrap_or_default()
            )
            .to_lowercase()
            .contains(&query)
        });
        drop(state);
        if let Some(index) = selected {
            self.select(index)?;
        }
        Ok(())
    }
}

impl Commands for ModelConfig {
    fn command(
        &self,
        _: &CallContext,
        _: CommandRequest,
    ) -> impl Future<Output = Result<CommandOutcome, String>> {
        let result = if self.surface.borrow().is_some() {
            Ok(CommandOutcome::Handled)
        } else {
            models::list_native().and_then(|models| {
                let rows = models
                    .into_iter()
                    .map(|settings| ModelRow {
                        settings,
                        handler: ui::InputHandler::new(),
                    })
                    .collect();
                *self.state.borrow_mut() = State {
                    rows,
                    ..State::default()
                };
                self.publish()?;
                self.focus("search")?;
                Ok(CommandOutcome::Handled)
            })
        };
        ready(result)
    }
}

impl Tui for ModelConfig {
    async fn input(
        &self,
        context: &CallContext,
        handler: &ui::InputHandler,
        _: &ui::SurfaceHandle,
        event: ui::InputEvent,
    ) -> Result<ui::Disposition, String> {
        if matches!(
            self.state.borrow().screen,
            Screen::Editor { saving: true, .. }
        ) {
            return Ok(ui::Disposition::Consumed);
        }
        let activated = matches!(
            &event,
            ui::InputEvent::Key(ui::Keyboard {
                key: ui::Key::Enter,
                ..
            })
        ) || matches!(
            &event,
            ui::InputEvent::Pointer(ui::Pointer {
                action: ui::PointerAction::Down,
                ..
            })
        );
        if activated && self.activate_handler(context, handler).await? {
            return Ok(ui::Disposition::Consumed);
        }
        match event {
            ui::InputEvent::Dismiss
            | ui::InputEvent::Key(ui::Keyboard {
                key: ui::Key::Escape,
                ..
            }) => self.close(),
            ui::InputEvent::Key(keyboard)
                if keyboard.modifiers.contains(ui::Modifiers::CONTROL) =>
            {
                match keyboard.key {
                    ui::Key::Character('s' | 'S') => {
                        self.execute_action(context, Action::Save).await?;
                    }
                    ui::Key::Character('r' | 'R') => {
                        self.execute_action(context, Action::Reset).await?;
                    }
                    ui::Key::Character('b' | 'B') => {
                        let mut state = self.state.borrow_mut();
                        state.screen = Screen::Selection {
                            query: String::new(),
                        };
                        state.notice = None;
                        drop(state);
                        self.publish()?;
                        self.focus("search")?;
                    }
                    _ => return Ok(ui::Disposition::Pass),
                }
            }
            ui::InputEvent::Control(
                ui::ControlEvent::Change(value) | ui::ControlEvent::Selection(value),
            ) => self.control_change(value)?,
            ui::InputEvent::Control(ui::ControlEvent::Submit(value))
                if value.control == "search" =>
            {
                self.search_submit(&value.value)?;
            }
            _ => return Ok(ui::Disposition::Pass),
        }
        Ok(ui::Disposition::Consumed)
    }
}

mimir_plugin_sdk::export!(ModelConfig, commands, tui);
