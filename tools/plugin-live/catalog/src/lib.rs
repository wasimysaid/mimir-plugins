//! Interactive TUI controls and retained downloads using only the public SDK.
mod download;

use mimir_plugin_sdk::{
    CallContext, Commands, Plugin, Services, Tui,
    exports::human_command_handler::{CommandOutcome, CommandRequest},
    json,
    raw::{agent_types::JsonValue, human_commands, plugin_services, tui_broker as ui},
};
use std::cell::RefCell;

struct Catalog {
    _command: human_commands::Registration,
    handler: ui::InputHandler,
    state: RefCell<State>,
    view: RefCell<Option<ui::SurfaceHandle>>,
    regions: RefCell<[Option<ui::SurfaceHandle>; 5]>,
    download: RefCell<Option<plugin_services::Service>>,
}

const ENTRIES: [(&str, &str, &str); 3] = [
    (
        "llama",
        "llama.cpp — project guide",
        "https://raw.githubusercontent.com/ggml-org/llama.cpp/master/README.md",
    ),
    (
        "server",
        "llama.cpp — server guide",
        "https://raw.githubusercontent.com/ggml-org/llama.cpp/master/tools/server/README.md",
    ),
    (
        "serde",
        "Serde — project guide",
        "https://raw.githubusercontent.com/serde-rs/serde/master/README.md",
    ),
];
const REGIONS: [(ui::HostRegion, &str, &str); 5] = [
    (ui::HostRegion::Header, "header", "Header"),
    (
        ui::HostRegion::ComposerStatus,
        "composer",
        "Composer status",
    ),
    (ui::HostRegion::Footer, "footer", "Footer"),
    (ui::HostRegion::WorkStatus, "work", "Work status"),
    (ui::HostRegion::Subagents, "subagents", "Subagents"),
];
const REGION_MODES: [&str; 3] = ["Native", "Replaced", "Hidden"];

struct State {
    tab: String,
    query: String,
    selected: String,
    url: String,
    path: String,
    status: String,
    bytes: u64,
    total: u64,
    running: bool,
    extent: ui::ViewExtent,
    regions: [usize; 5],
}

impl Plugin for Catalog {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        let command = human_commands::add(&human_commands::Descriptor {
            name: "catalog".into(),
            description: "Browse the interactive TUI SDK example".into(),
            aliases: Vec::new(),
            argument: human_commands::Argument::Optional("content | terminal | close".into()),
            order: 0,
        })?;
        Ok(Self {
            _command: command,
            handler: ui::InputHandler::new(),
            state: RefCell::new(State {
                tab: "catalog".into(),
                query: String::new(),
                selected: ENTRIES[0].0.into(),
                url: ENTRIES[0].2.into(),
                path: "catalog-download.txt".into(),
                status: "Choose a document to download.".into(),
                bytes: 0,
                total: 0,
                running: false,
                extent: ui::ViewExtent::Content,
                regions: [0; 5],
            }),
            view: RefCell::new(None),
            regions: RefCell::new(std::array::from_fn(|_| None)),
            download: RefCell::new(None),
        })
    }
}

impl Catalog {
    fn control(&self, id: &str) -> ui::Control<'_> {
        ui::Control {
            id: id.into(),
            handler: &self.handler,
        }
    }

    fn action(&self, id: &str, label: impl Into<String>) -> ui::Block<'_> {
        ui::Block::Action(ui::Action {
            control: self.control(id),
            label: text(label, ui::Tone::Accent),
        })
    }

    fn field(&self, id: &str, label: &str, value: &str, placeholder: &str) -> ui::Block<'_> {
        ui::Block::TextField(ui::TextField {
            control: self.control(id),
            label: text(label, ui::Tone::Muted),
            value: value.into(),
            placeholder: placeholder.into(),
        })
    }

    fn body(&self, state: &State) -> Vec<ui::Block<'_>> {
        if state.tab == "settings" {
            let mut blocks = vec![
                self.field("url", "Download URL", &state.url, "https://…"),
                self.field("path", "Output file", &state.path, "catalog-download.txt"),
                ui::Block::Spacer(1),
                ui::Block::Paragraph(text(
                    "Each region cycles through native, replaced, and hidden.",
                    ui::Tone::Muted,
                )),
            ];
            blocks.extend(REGIONS.iter().enumerate().map(|(index, (_, id, label))| {
                self.action(
                    id,
                    format!("{label}: {}", REGION_MODES[state.regions[index]]),
                )
            }));
            blocks.push(self.action("restore", "Restore all native regions"));
            blocks
        } else {
            let query = state.query.to_lowercase();
            let items = ENTRIES
                .iter()
                .filter(|(_, label, _)| label.to_lowercase().contains(&query))
                .map(|(id, label, _)| item(id, label))
                .collect::<Vec<_>>();
            vec![
                self.field("search", "Search", &state.query, "Filter documents…"),
                ui::Block::SelectList(ui::SelectList {
                    control: self.control("documents"),
                    items,
                    selected: (!state.selected.is_empty()).then(|| state.selected.clone()),
                    height: 6,
                }),
                ui::Block::Paragraph(text(&state.url, ui::Tone::Muted)),
                self.action(
                    if state.running { "cancel" } else { "download" },
                    if state.running {
                        "Cancel download"
                    } else {
                        "Download selected document"
                    },
                ),
                if state.total > 0 && state.bytes <= state.total {
                    ui::Block::Progress(ui::Progress {
                        label: text(
                            &state.status,
                            if state.running {
                                ui::Tone::Accent
                            } else {
                                ui::Tone::Normal
                            },
                        ),
                        current: state.bytes,
                        total: state.total,
                    })
                } else {
                    ui::Block::Paragraph(text(&state.status, ui::Tone::Normal))
                },
            ]
        }
    }

    fn view(&self) -> ui::Contribution<'_> {
        let state = self.state.borrow();
        let blocks = self.body(&state);
        let scene = ui::Scene {
            bounds: bounds(512),
            callbacks: vec![ui::Callback {
                handler: &self.handler,
                enabled: true,
                focusable: true,
            }],
            header: vec![
                ui::Block::AlignedRow(ui::AlignedRow {
                    left: text("DOCUMENT CATALOG", ui::Tone::Accent),
                    right: text(
                        if state.running {
                            "Downloading"
                        } else {
                            "SDK example"
                        },
                        ui::Tone::Muted,
                    ),
                }),
                ui::Block::Tabs(ui::Tabs {
                    control: self.control("tabs"),
                    items: vec![item("catalog", "Catalog"), item("settings", "Settings")],
                    selected: state.tab.clone(),
                }),
                ui::Block::Divider,
            ],
            blocks,
            footer: vec![
                ui::Block::Divider,
                ui::Block::AlignedRow(ui::AlignedRow {
                    left: text(
                        "Tab: focus · Arrows: select · Enter: activate",
                        ui::Tone::Muted,
                    ),
                    right: text("Esc: close", ui::Tone::Muted),
                }),
            ],
        };
        ui::Contribution {
            stable_id: "catalog".into(),
            author_order: 0,
            surface: ui::Surface::View(ui::View {
                title: "Document catalog".into(),
                extent: state.extent,
                scenes: scenes(scene),
            }),
        }
    }

    fn refresh(&self) -> Result<(), String> {
        let current = self.view.borrow();
        if let Some(surface) = current.as_ref() {
            ui::refresh(&[ui::SceneRefresh {
                surface,
                contribution: self.view(),
            }])?;
        }
        // Refresh preserves the host's selected view; progress never reopens it.
        Ok(())
    }

    fn set_region(&self, index: usize) -> Result<(), String> {
        let mode = self.state.borrow().regions[index];
        let mut handles = self.regions.borrow_mut();
        if mode == 0 {
            handles[index] = None;
            return Ok(());
        }
        let (region, id, label) = REGIONS[index];
        let surface = if mode == 2 {
            ui::Surface::Hidden(region)
        } else {
            ui::Surface::Replacement(ui::Replacement {
                region,
                scenes: scenes(ui::Scene {
                    bounds: bounds(1),
                    callbacks: Vec::new(),
                    header: Vec::new(),
                    footer: Vec::new(),
                    blocks: vec![ui::Block::AlignedRow(ui::AlignedRow {
                        left: text(format!("Catalog · {label}"), ui::Tone::Accent),
                        right: text("Plugin region", ui::Tone::Muted),
                    })],
                }),
            })
        };
        let contribution = ui::Contribution {
            stable_id: format!("region-{id}"),
            author_order: 0,
            surface,
        };
        if let Some(handle) = handles[index].as_ref() {
            ui::refresh(&[ui::SceneRefresh {
                surface: handle,
                contribution,
            }])?;
        } else {
            handles[index] = ui::commit(&[contribution])?.pop();
        }
        Ok(())
    }

    fn restore_regions(&self) {
        self.state.borrow_mut().regions = [0; 5];
        *self.regions.borrow_mut() = std::array::from_fn(|_| None);
    }

    fn start_download(&self) -> Result<(), String> {
        let input = {
            let state = self.state.borrow();
            if state.running {
                return Ok(());
            }
            if state.selected.is_empty() {
                return Err("Choose a document first.".into());
            }
            json::to_wire(&(state.url.clone(), state.path.clone()))?
        };
        let service = plugin_services::start_service("download", &input)?;
        {
            let mut state = self.state.borrow_mut();
            state.running = true;
            state.bytes = 0;
            state.total = 0;
            state.status = "Connecting…".into();
        }
        *self.download.borrow_mut() = Some(service);
        Ok(())
    }

    async fn cancel_download(&self) -> Result<(), String> {
        let service = self.download.borrow_mut().take();
        if let Some(service) = service {
            service.stop().await?;
        }
        {
            let mut state = self.state.borrow_mut();
            state.running = false;
            state.status = "Download cancelled.".into();
        }
        Ok(())
    }
}

impl Commands for Catalog {
    async fn command(
        &self,
        _: &CallContext,
        request: CommandRequest,
    ) -> Result<CommandOutcome, String> {
        let extent = match request.tail.trim() {
            "close" => {
                self.view.borrow_mut().take();
                self.restore_regions();
                return Ok(CommandOutcome::Display(if self.state.borrow().running {
                    "Catalog closed. The download continues.".into()
                } else {
                    "Catalog closed.".into()
                }));
            }
            "" | "content" => ui::ViewExtent::Content,
            "terminal" => ui::ViewExtent::Terminal,
            _ => return Err("Use /catalog [content | terminal | close].".into()),
        };
        self.state.borrow_mut().extent = extent;
        self.refresh()?;
        let mut view = self.view.borrow_mut();
        if view.is_none() {
            *view = ui::commit(&[self.view()])?.pop();
        }
        if let Some(surface) = view.as_ref() {
            ui::present(surface)?;
            let control = if self.state.borrow().tab == "catalog" {
                "search"
            } else {
                "url"
            };
            ui::focus(surface, &ui::FocusTarget::Control(control.into()))?;
        }
        Ok(CommandOutcome::Display("Catalog opened.".into()))
    }
}

impl Tui for Catalog {
    async fn input(
        &self,
        _: &CallContext,
        _: &ui::InputHandler,
        _: &ui::SurfaceHandle,
        event: ui::InputEvent,
    ) -> Result<ui::Disposition, String> {
        match event {
            ui::InputEvent::Dismiss => {
                self.view.borrow_mut().take();
            }
            ui::InputEvent::Control(
                ui::ControlEvent::Change(value) | ui::ControlEvent::Selection(value),
            ) => {
                let mut state = self.state.borrow_mut();
                match value.control.as_str() {
                    "tabs" => state.tab = value.value,
                    "search" => {
                        state.query = value.value;
                        let query = state.query.to_lowercase();
                        if let Some((id, _, url)) = ENTRIES
                            .iter()
                            .find(|(_, label, _)| label.to_lowercase().contains(&query))
                        {
                            state.selected = (*id).into();
                            state.url = (*url).into();
                        } else {
                            state.selected.clear();
                        }
                    }
                    "url" => state.url = value.value,
                    "path" => state.path = value.value,
                    "documents" => {
                        if let Some((id, _, url)) =
                            ENTRIES.iter().find(|(id, _, _)| *id == value.value)
                        {
                            state.selected = (*id).into();
                            state.url = (*url).into();
                        }
                    }
                    _ => {}
                }
            }
            ui::InputEvent::Control(ui::ControlEvent::Submit(_)) => {}
            ui::InputEvent::Control(ui::ControlEvent::Activate(action)) => {
                match action.control.as_str() {
                    "download" | "documents" => self.start_download()?,
                    "cancel" => self.cancel_download().await?,
                    "restore" => self.restore_regions(),
                    id => {
                        if let Some(index) = REGIONS.iter().position(|(_, key, _)| *key == id) {
                            {
                                let mut state = self.state.borrow_mut();
                                state.regions[index] = (state.regions[index] + 1) % 3;
                            }
                            self.set_region(index)?;
                        }
                    }
                }
            }
            _ => return Ok(ui::Disposition::Pass),
        }
        self.refresh()?;
        Ok(ui::Disposition::Consumed)
    }
}

impl Services for Catalog {
    async fn run_service(
        &self,
        context: &CallContext,
        _: &str,
        input: JsonValue,
    ) -> Result<(), String> {
        let (url, path): (String, String) = json::from_wire(input)?;
        let result = download::download(context, &url, &path, |bytes, total| {
            {
                let mut state = self.state.borrow_mut();
                state.bytes = bytes;
                state.total = total;
                state.status = format!("Downloaded {bytes} bytes");
            }
            self.refresh()
        })
        .await;
        {
            let mut state = self.state.borrow_mut();
            state.running = false;
            state.status = match &result {
                Ok(bytes) => format!("Saved {bytes} bytes to {path}"),
                Err(error) => format!("Download failed: {error}"),
            };
        }
        self.refresh()?;
        result.map(|_| ())
    }
}

fn text(value: impl Into<String>, tone: ui::Tone) -> Vec<ui::Span> {
    vec![ui::Span {
        text: value.into(),
        tone,
        emphasis: ui::Emphasis::Plain,
    }]
}
fn item(id: &str, label: &str) -> ui::Item {
    ui::Item {
        id: id.into(),
        label: text(label, ui::Tone::Normal),
    }
}
fn bounds(height: u16) -> ui::Bounds {
    ui::Bounds {
        min_width: 1,
        preferred_width: 80,
        min_height: 1,
        max_height: height,
    }
}
fn scenes(scene: ui::Scene<'_>) -> ui::ResponsiveScenes<'_> {
    ui::ResponsiveScenes {
        wide: scene,
        narrow: None,
        tiny: None,
    }
}

mimir_plugin_sdk::export!(Catalog, commands, tui, services);
