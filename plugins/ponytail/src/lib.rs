use std::cell::RefCell;

use mimir_plugin_sdk::raw::{human_commands, plugin_state, prompt_context};
use mimir_plugin_sdk::{CallContext, Commands, Plugin, exports::human_command_handler as commands};

const GUIDANCE: &str = include_str!("../guidance.md");
const MODE_KEY: &[u8] = b"mode";

struct Ponytail {
    section: RefCell<Option<prompt_context::Section>>,
    _commands: Vec<human_commands::Registration>,
}

impl Ponytail {
    fn set_guidance(&self, enabled: bool) -> Result<(), String> {
        let mut section = self.section.borrow_mut();
        match (enabled, section.is_some()) {
            (true, false) => {
                *section = Some(prompt_context::add_section(
                    "guidance",
                    GUIDANCE,
                    prompt_context::SectionStability::Stable,
                    40,
                )?)
            }
            (false, true) => *section = None,
            _ => {}
        }
        Ok(())
    }
}

fn mode_entry() -> Result<Option<plugin_state::Entry>, String> {
    plugin_state::get(plugin_state::StateScope::Memory, MODE_KEY)
        .map_err(|error| format!("Cannot read Ponytail session mode: {error:?}"))
}

impl Plugin for Ponytail {
    async fn activate(_context: &CallContext) -> Result<Self, String> {
        let entry = mode_entry()?;
        let enabled = match entry.as_ref().map(|entry| entry.value.as_slice()) {
            None | Some(b"full") => true,
            Some(b"off") => false,
            Some(_) => return Err("Invalid stored Ponytail session mode".into()),
        };
        let mut commands = Vec::new();
        for (name, description) in [
            ("full", "Enable minimal-code guidance for this session"),
            ("off", "Remove Ponytail guidance for this session"),
            ("status", "Show this session's Ponytail mode"),
        ] {
            commands.push(human_commands::add(&human_commands::Descriptor {
                name: name.into(),
                description: description.into(),
                aliases: Vec::new(),
                argument: human_commands::Argument::None,
                order: 40,
            })?);
        }
        let plugin = Self {
            section: RefCell::new(None),
            _commands: commands,
        };
        plugin.set_guidance(enabled)?;
        Ok(plugin)
    }
}

impl Commands for Ponytail {
    async fn command(
        &self,
        _context: &CallContext,
        request: commands::CommandRequest,
    ) -> Result<commands::CommandOutcome, String> {
        if !request.tail.trim().is_empty() {
            return Err("Ponytail full, off and status take no arguments".into());
        }
        match request.name.as_str() {
            "full" | "off" => {
                let entry = mode_entry()?;
                self.set_guidance(request.name == "full")?;
                plugin_state::put(
                    plugin_state::StateScope::Memory,
                    MODE_KEY,
                    entry.map(|entry| entry.revision),
                    request.name.as_bytes(),
                )
                .map_err(|error| {
                    format!(
                        "Ponytail is now {}, but saving its session mode failed: {error:?}",
                        request.name
                    )
                })?;
            }
            "status" => {}
            _ => return Err(format!("Unknown Ponytail command: {}", request.name)),
        }
        let mode = if self.section.borrow().is_some() {
            "full"
        } else {
            "off"
        };
        Ok(commands::CommandOutcome::Display(format!(
            "Ponytail: {mode} (this session)."
        )))
    }
}

mimir_plugin_sdk::export!(Ponytail, commands);
