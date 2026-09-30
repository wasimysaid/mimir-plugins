//! Session/State/process adapters. No provider loop or unmanaged background work.
use super::model::*;
use crate::plan::Config;
use mimir_plugin_sdk::{
    CallContext, json,
    raw::{
        input, plugin_services as services, plugin_state as state, process,
        session_control as sessions, tool_invocation,
    },
};
use serde_json::{Value, json as j};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};
use wasip3::clocks::monotonic_clock as clock;

mod environments;
mod store;
mod tasks;
pub use store::{change, load};
const HELPER: &str = include_str!("../../helpers/workbench.py");

pub fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub struct Workbench {
    pub owner: String,
    python: String,
    root: String,
    limit: usize,
    headroom_mib: u64,
    workload_headroom_percent: u32,
    services: RefCell<BTreeMap<String, services::Service>>,
    processes: RefCell<BTreeMap<String, Rc<process::Child>>>,
}

impl Workbench {
    pub fn new(_context: &CallContext, config: &Config) -> Result<Self, String> {
        let root = config.workbench_root.clone().unwrap_or_else(|| {
            format!(
                "{}/.mimir/workbench",
                std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())
            )
        });
        if !root.starts_with('/') {
            return Err("workbench_root must be absolute".into());
        }
        Ok(Self {
            owner: format!(
                "{:016x}{:016x}",
                wasip3::random::random::get_random_u64(),
                wasip3::random::random::get_random_u64()
            ),
            python: config.python().into(),
            root,
            limit: config.max_tasks.unwrap_or(3).clamp(1, 32) as usize,
            headroom_mib: config.gpu_headroom_mib.unwrap_or(4096),
            workload_headroom_percent: config.gpu_workload_headroom_percent.unwrap_or(10).min(100),
            services: RefCell::new(BTreeMap::new()),
            processes: RefCell::new(BTreeMap::new()),
        })
    }

    pub async fn helper(&self, context: &CallContext, request: Value) -> Result<Value, String> {
        let output = process::start(context, &self.options(&request), None)
            .map_err(|e| format!("Cannot start workbench helper: {e:?}"))?;
        let stdout = RefCell::new(Vec::new());
        let stderr = RefCell::new(Vec::new());
        let (status, a, b) = futures::join!(
            async { output.completion.await },
            drain(output.stdout.data, &stdout),
            drain(output.stderr.data, &stderr)
        );
        a?;
        b?;
        output
            .stdout
            .completion
            .await
            .map_err(|e| format!("Helper stdout: {e:?}"))?;
        output
            .stderr
            .completion
            .await
            .map_err(|e| format!("Helper stderr: {e:?}"))?;
        let status = status.map_err(|e| format!("Workbench helper: {e:?}"))?;
        let result: Value = serde_json::from_slice(&stdout.into_inner())
            .map_err(|_| "Workbench helper returned invalid JSON".to_string())?;
        if !status.success {
            return Err(result
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Workbench helper failed")
                .into());
        }
        Ok(result)
    }

    fn options(&self, request: &Value) -> process::StartOptions {
        process::StartOptions {
            program: self.python.clone(),
            arguments: vec!["-c".into(), HELPER.into(), request.to_string()],
            working_directory: None,
            environment: vec![],
        }
    }

    fn service(&self, key: String, name: &str, payload: Value) -> Result<(), String> {
        let resource = services::start_service(name, &json::encode(payload))?;
        self.services.borrow_mut().insert(key, resource);
        Ok(())
    }

    fn worker_access(&self, context: &CallContext, task: &Task) -> Result<(), String> {
        let caller = context.snapshot()?.session_id;
        if task.owner.as_deref() == Some(&self.owner)
            || (caller.is_some() && caller == task.session)
        {
            Ok(())
        } else {
            Err("Use the task's owning conversation to update its work/evidence".into())
        }
    }
}

async fn drain(
    mut stream: mimir_plugin_sdk::wit_bindgen::StreamReader<u8>,
    out: &RefCell<Vec<u8>>,
) -> Result<(), String> {
    loop {
        let (status, bytes) = stream.read(Vec::with_capacity(8192)).await;
        let mut target = out.borrow_mut();
        // Keep the tail without ceasing to drain the child pipes.
        target.extend(bytes);
        if target.len() > 256 * 1024 {
            let excess = target.len() - 256 * 1024;
            target.drain(..excess);
        }
        drop(target);
        if matches!(status, mimir_plugin_sdk::wit_bindgen::StreamResult::Dropped) {
            return Ok(());
        }
    }
}
