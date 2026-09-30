//! A localhost UI built as an ordinary SDK plugin using WASI P3 sockets.
mod http;

use futures::{FutureExt as _, StreamExt as _, stream::FuturesUnordered};
use mimir_plugin_sdk::{
    CallContext, Commands, Plugin, Services,
    exports::human_command_handler::{CommandOutcome, CommandRequest},
    raw::{human_commands, plugin_runtime, plugin_services, session_control as api},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{cell::RefCell, collections::HashMap, rc::Rc};
use wasip3::sockets::types::{IpAddressFamily, IpSocketAddress, Ipv4SocketAddress, TcpSocket};

struct Remote {
    _command: human_commands::Registration,
    listener: RefCell<Option<TcpSocket>>,
    service: RefCell<Option<plugin_services::Service>>,
    sessions: RefCell<HashMap<String, Rc<api::Session>>>,
    address: RefCell<String>,
}

impl Plugin for Remote {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        let command = human_commands::add(&human_commands::Descriptor {
            name: "remote".into(),
            description: "Open the local session UI".into(),
            aliases: Vec::new(),
            argument: human_commands::Argument::Optional("stop".into()),
            order: 0,
            availability: human_commands::Availability::IdleOnly,
        })?;
        Ok(Self {
            _command: command,
            listener: RefCell::new(None),
            service: RefCell::new(None),
            sessions: RefCell::new(HashMap::new()),
            address: RefCell::new(String::new()),
        })
    }
}

impl Commands for Remote {
    async fn command(
        &self,
        _: &CallContext,
        request: CommandRequest,
    ) -> Result<CommandOutcome, String> {
        if request.tail.trim() == "stop" {
            let service = self.service.borrow_mut().take();
            if let Some(service) = service {
                service.stop().await?;
            }
            self.listener.borrow_mut().take();
            return Ok(CommandOutcome::Display("Remote UI stopped.".into()));
        }
        if self.service.borrow().is_none() {
            let listener = TcpSocket::create(IpAddressFamily::Ipv4).map_err(http::error)?;
            listener
                .bind(IpSocketAddress::Ipv4(Ipv4SocketAddress {
                    address: (127, 0, 0, 1),
                    port: 0,
                }))
                .map_err(http::error)?;
            let IpSocketAddress::Ipv4(address) =
                listener.get_local_address().map_err(http::error)?
            else {
                return Err("expected IPv4 listener".into());
            };
            *self.address.borrow_mut() = format!("http://127.0.0.1:{}", address.port);
            *self.listener.borrow_mut() = Some(listener);
            *self.service.borrow_mut() = Some(plugin_services::start_service(
                "http",
                &mimir_plugin_sdk::json::to_wire(&())?,
            )?);
        }
        Ok(CommandOutcome::Display(format!(
            "Remote UI: {}",
            self.address.borrow()
        )))
    }
}

impl Services for Remote {
    async fn run_service(
        &self,
        context: &CallContext,
        _: &str,
        _: mimir_plugin_sdk::raw::agent_types::JsonValue,
    ) -> Result<(), String> {
        let listener = self
            .listener
            .borrow_mut()
            .take()
            .ok_or("listener is unavailable")?;
        let mut incoming = listener.listen().map_err(http::error)?;
        let _sessions = SessionCleanup(&self.sessions);
        let mut connections = FuturesUnordered::new();
        loop {
            futures::select! {
                socket = incoming.next().fuse() => {
                    let Some(socket) = socket else { return Ok(()); };
                    connections.push(http::serve(self, context, socket).boxed_local());
                }
                result = connections.select_next_some() => {
                    if let Err(error) = result {
                        let _ = context.emit_diagnostic(plugin_runtime::Severity::Info, "remote-connection", &error);
                    }
                }
            }
        }
    }
}

struct SessionCleanup<'a>(&'a RefCell<HashMap<String, Rc<api::Session>>>);
impl Drop for SessionCleanup<'_> {
    fn drop(&mut self) {
        self.0.borrow_mut().clear();
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    Catalog,
    List {
        cwd: Option<String>,
        cursor: Option<String>,
    },
    Create {
        cwd: String,
        configuration: api::ConfigurationChange,
    },
    Open {
        id: String,
    },
    Snapshot {
        id: String,
    },
    Configure {
        id: String,
        configuration: api::ConfigurationChange,
    },
    DecidePlan {
        id: String,
        plan_id: String,
        decision: api::PlanDecision,
    },
    Prompt {
        id: String,
        input: api::Input,
        delivery: api::Delivery,
    },
    Steer {
        id: String,
        text: String,
    },
    Answer {
        id: String,
        request_id: String,
        answers: Vec<api::Answer>,
    },
    Cancel {
        id: String,
    },
    Release {
        id: String,
    },
}

impl Remote {
    fn session(&self, id: &str) -> Result<Rc<api::Session>, String> {
        self.sessions
            .borrow()
            .get(id)
            .cloned()
            .ok_or_else(|| "open this session first".into())
    }

    async fn attach(&self, context: &CallContext, session: api::Session) -> Result<Value, String> {
        let snapshot = session.snapshot(context).await?;
        self.sessions
            .borrow_mut()
            .insert(snapshot.info.id.clone(), Rc::new(session));
        Ok(json!(snapshot))
    }

    async fn request(&self, context: &CallContext, body: &[u8]) -> Result<Value, String> {
        let action = serde_json::from_slice(body).map_err(http::error)?;
        Ok(match action {
            Action::Catalog => json!(api::catalog()),
            Action::List { cwd, cursor } => json!(api::list(context, cwd, cursor).await?),
            Action::Create { cwd, configuration } => {
                self.attach(context, api::create(context, cwd, configuration).await?)
                    .await?
            }
            Action::Open { id } => self.attach(context, api::open(context, id).await?).await?,
            Action::Snapshot { id } => json!(self.session(&id)?.snapshot(context).await?),
            Action::Configure { id, configuration } => {
                json!(self.session(&id)?.configure(context, configuration).await?)
            }
            Action::DecidePlan {
                id,
                plan_id,
                decision,
            } => {
                json!({"accepted": self.session(&id)?.decide_plan(context, plan_id, decision).await?})
            }
            Action::Prompt {
                id,
                input,
                delivery,
            } => json!({"accepted":self.session(&id)?.prompt(context, input, delivery).await?}),
            Action::Steer { id, text } => {
                self.session(&id)?.steer(&text)?;
                json!({"steered":true})
            }
            Action::Answer {
                id,
                request_id,
                answers,
            } => {
                self.session(&id)?.answer(&request_id, &answers)?;
                json!({"answered":true})
            }
            Action::Cancel { id } => {
                self.session(&id)?.cancel_all();
                json!({"cancelled":true})
            }
            Action::Release { id } => {
                self.sessions.borrow_mut().remove(&id);
                json!({"released":id})
            }
        })
    }
}

mimir_plugin_sdk::export!(Remote, commands, services);
