use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const SKILL: &str = include_str!("../../skills/unsloth-workbench/SKILL.md");

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StopAt {
    Investigation,
    LocalChange,
    PullRequest,
    ReviewConvergence,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskSpec {
    pub objective: String,
    /// Absolute path to an existing Unsloth checkout.
    pub repository: String,
    #[serde(default = "default_repo")]
    pub github_repo: String,
    #[serde(default)]
    pub references: Vec<String>,
    pub stop_at: StopAt,
    /// Explicitly authorized destinations/actions, copied from the user's request.
    #[serde(default)]
    pub publication: Vec<String>,
    pub checks: Vec<CheckSpec>,
    #[serde(default)]
    pub skills: Vec<String>,
    /// Host provider ID. An override requires an explicit model from that provider.
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning: Option<String>,
    #[serde(default = "default_rounds")]
    #[schemars(range(min = 1, max = 20))]
    pub max_review_rounds: u32,
}
fn default_repo() -> String {
    "unslothai/unsloth".into()
}
fn default_rounds() -> u32 {
    3
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    Static,
    Mocked,
    CodeTest,
    LiveApi,
    LiveBrowser,
    Gpu,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckSpec {
    pub id: String,
    pub assertion: String,
    pub kind: EvidenceKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pending,
    Running,
    Passed,
    DefectReproduced,
    Blocked,
    NotRun,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub check: String,
    pub status: CheckStatus,
    pub kind: EvidenceKind,
    pub revision: String,
    pub base_revision: String,
    pub environment: String,
    pub command_or_run: String,
    pub observation: String,
    /// Absolute paths to nonempty files inside this task's evidence_root.
    pub artifacts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Created,
    Queued,
    Running,
    Waiting,
    Interrupted,
    Cancelled,
    NeedsAttention,
    Completed,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub key: String,
    pub action: String,
    pub target: String,
    pub revision: String,
    /// Empty until the remote result has been reconciled.
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub spec: TaskSpec,
    pub state: Status,
    pub owner: Option<String>,
    #[serde(default)]
    pub owner_identity: Option<serde_json::Value>,
    pub heartbeat: u64,
    pub attempt: u32,
    pub session: Option<String>,
    pub request: Option<String>,
    pub workspace: Option<String>,
    pub evidence_root: String,
    pub revision: String,
    pub base_revision: String,
    pub comparison: String,
    pub activity: String,
    #[serde(default)]
    pub checkpoint: Option<Checkpoint>,
    pub evidence: BTreeMap<String, Evidence>,
    #[serde(default)]
    pub evidence_history: Vec<Evidence>,
    pub receipts: BTreeMap<String, Receipt>,
    pub controls: Vec<Control>,
    pub jobs: Vec<String>,
    pub review_rounds: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub summary: String,
    pub next_action: String,
    pub revision: String,
    pub base_revision: String,
    pub attempt: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Control {
    Steer { message: String },
    Cancel,
    Cleanup,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TaskRequest {
    Create {
        spec: TaskSpec,
    },
    List,
    Inspect {
        id: String,
    },
    Archive {
        id: String,
    },
    Start {
        id: String,
    },
    Resume {
        id: String,
        /// Next-phase instructions delivered with the resumed turn, before inference.
        #[serde(default)]
        message: Option<String>,
    },
    Steer {
        id: String,
        message: String,
    },
    Cancel {
        id: String,
    },
    Cleanup {
        id: String,
    },
    Pin {
        id: String,
        revision: String,
        base_revision: String,
        comparison: String,
    },
    Evidence {
        id: String,
        evidence: Evidence,
    },
    Publication {
        id: String,
        receipt: Receipt,
    },
    ReviewRound {
        id: String,
    },
    Finish {
        id: String,
        summary: String,
    },
    Checkpoint {
        id: String,
        summary: String,
        next_action: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum EnvironmentRequest {
    Prepare {
        id: String,
        reference: String,
    },
    Reserve {
        id: String,
        name: String,
        /// Explicit port to reserve. Omitted means no port reservation, not auto-allocation.
        port: Option<u16>,
        gpu: Option<String>,
        peak_mib: Option<u64>,
        #[serde(default)]
        exclusive: bool,
    },
    Launch {
        id: String,
        name: String,
        argv: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    Stop {
        id: String,
        name: String,
    },
    Inspect {
        id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lease {
    pub task: String,
    pub name: String,
    pub port: Option<u16>,
    pub gpu: Option<String>,
    pub budget_mib: u64,
    pub exclusive: bool,
    pub running: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Ledger {
    pub tasks: BTreeMap<String, Task>,
    pub leases: Vec<Lease>,
}

#[derive(Debug, Deserialize, Serialize, Default)]
pub struct Gpu {
    pub uuid: String,
    pub total_mib: u64,
    pub free_mib: u64,
    #[serde(default)]
    pub active_processes: u32,
    #[serde(default)]
    pub task_usage_mib: BTreeMap<String, u64>,
}

impl TaskSpec {
    pub fn validate(&self) -> Result<(), String> {
        if self.objective.trim().is_empty() || self.objective.len() > 16_000 {
            return Err("Provide a bounded, nonempty objective".into());
        }
        if !self.repository.starts_with('/') {
            return Err("repository must be an absolute checkout path".into());
        }
        if !matches!(
            self.github_repo.as_str(),
            "unslothai/unsloth" | "unslothai/unsloth-zoo" | "unslothai/unsloth_zoo"
        ) {
            return Err("Workbench supports Unsloth repositories only".into());
        }
        if self.checks.is_empty() || self.checks.len() > 32 {
            return Err("Declare 1–32 requested checks".into());
        }
        let mut names = BTreeSet::new();
        for check in &self.checks {
            identifier(&check.id)?;
            if !names.insert(&check.id) || check.assertion.trim().is_empty() {
                return Err("Check IDs must be unique and assertions nonempty".into());
            }
        }
        if self.max_review_rounds == 0 || self.max_review_rounds > 20 {
            return Err("max_review_rounds must be 1–20".into());
        }
        for value in [&self.provider, &self.model, &self.reasoning]
            .into_iter()
            .flatten()
        {
            if value.trim().is_empty() {
                return Err("Provider, model and reasoning overrides must be nonempty".into());
            }
        }
        if self.provider.is_some() && self.model.is_none() {
            return Err("A provider override requires an explicit model for that provider".into());
        }
        if matches!(
            self.stop_at,
            StopAt::PullRequest | StopAt::ReviewConvergence
        ) && self.publication.is_empty()
        {
            return Err(
                "Record the user's publication authorization before selecting this stopping point"
                    .into(),
            );
        }
        Ok(())
    }
}

pub fn identifier(value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > 96
        || !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err("Use 1–96 letters, digits, hyphens or underscores for IDs".into());
    }
    Ok(())
}

pub fn revision(value: &str) -> Result<(), String> {
    if !matches!(value.len(), 40 | 64) || !value.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("Pin a full commit SHA".into());
    }
    Ok(())
}

impl Ledger {
    pub fn task(&self, id: &str) -> Result<&Task, String> {
        self.tasks.get(id).ok_or_else(|| "Unknown task".into())
    }
    pub fn task_mut(&mut self, id: &str) -> Result<&mut Task, String> {
        self.tasks.get_mut(id).ok_or_else(|| "Unknown task".into())
    }
    pub fn create(&mut self, id: &str, spec: TaskSpec, root: String) -> Result<(), String> {
        spec.validate()?;
        identifier(id)?;
        if self.tasks.len() >= 128 {
            return Err("Task ledger is full (128 tasks); export/archive finished tasks before creating more".into());
        }
        if self.tasks.contains_key(id) {
            return Err("Task already exists".into());
        }
        self.tasks.insert(
            id.into(),
            Task {
                id: id.into(),
                spec,
                state: Status::Created,
                owner: None,
                owner_identity: None,
                heartbeat: 0,
                attempt: 0,
                session: None,
                request: None,
                workspace: None,
                evidence_root: root,
                revision: String::new(),
                base_revision: String::new(),
                comparison: String::new(),
                activity: "Created".into(),
                checkpoint: None,
                evidence: BTreeMap::new(),
                evidence_history: vec![],
                receipts: BTreeMap::new(),
                controls: vec![],
                jobs: vec![],
                review_rounds: 0,
            },
        );
        Ok(())
    }
    pub fn claim(&mut self, id: &str, owner: &str, now: u64, _limit: usize) -> Result<(), String> {
        let task = self.task(id)?;
        if task.owner.is_some() {
            return Err("Task has an owner; reconcile it before resuming".into());
        }
        let repo = &task.spec.repository;
        let refs = &task.spec.references;
        if self.tasks.values().any(|t| {
            t.owner.is_some()
                && &t.spec.repository == repo
                && t.spec.references.iter().any(|r| refs.contains(r))
        }) {
            return Err("A referenced issue/PR already has an active task owner".into());
        }
        let task = self.task_mut(id)?;
        task.owner = Some(owner.into());
        task.heartbeat = now;
        task.attempt += 1;
        task.state = Status::Queued;
        task.activity = "Starting task conversation".into();
        task.controls.clear();
        Ok(())
    }
    pub fn reserve(
        &mut self,
        lease: Lease,
        gpu: Option<&Gpu>,
        headroom_mib: u64,
    ) -> Result<(), String> {
        self.task(&lease.task)?;
        identifier(&lease.name)?;
        if self
            .leases
            .iter()
            .any(|l| l.task == lease.task && l.name == lease.name)
        {
            return Err(
                "Environment already reserved; inspect or stop it before reserving again".into(),
            );
        }
        if lease.port == Some(0) {
            return Err("port must be nonzero".into());
        }
        if lease.port.is_some() && self.leases.iter().any(|l| l.port == lease.port) {
            return Err("Port is reserved by another environment".into());
        }
        if let Some(uuid) = &lease.gpu {
            let gpu = gpu
                .filter(|g| &g.uuid == uuid)
                .ok_or("GPU inventory did not contain requested UUID")?;
            let others: Vec<_> = self
                .leases
                .iter()
                .filter(|l| l.gpu.as_ref() == Some(uuid))
                .collect();
            if !others.is_empty() && (lease.exclusive || others.iter().any(|l| l.exclusive)) {
                return Err(
                    "GPU has an exclusive measurement or outstanding reservations; queue this work"
                        .into(),
                );
            }
            let reserved = others
                .iter()
                .fold(0_u64, |n, l| n.saturating_add(l.budget_mib));
            let mut by_task = BTreeMap::<&str, u64>::new();
            for l in others {
                let budget = by_task.entry(&l.task).or_default();
                *budget = budget.saturating_add(l.budget_mib);
            }
            let pending: u64 = by_task
                .iter()
                .map(|(id, budget)| {
                    budget.saturating_sub(*gpu.task_usage_mib.get(*id).unwrap_or(&0))
                })
                .fold(0_u64, u64::saturating_add);
            if lease.budget_mib == 0
                || reserved
                    .saturating_add(lease.budget_mib)
                    .saturating_add(headroom_mib)
                    > gpu.total_mib
                || pending
                    .saturating_add(lease.budget_mib)
                    .saturating_add(headroom_mib)
                    > gpu.free_mib
            {
                return Err("Insufficient GPU capacity; queue work rather than overcommit".into());
            }
            if lease.exclusive
                && (gpu.active_processes > 0
                    || gpu.free_mib.saturating_add(headroom_mib) < gpu.total_mib)
            {
                return Err("GPU has external work; exclusive measurement must wait".into());
            }
        }
        self.leases.push(lease);
        Ok(())
    }
}

impl Task {
    pub fn record_evidence(&mut self, evidence: Evidence) -> Result<(), String> {
        let check = self
            .spec
            .checks
            .iter()
            .find(|c| c.id == evidence.check)
            .ok_or("Unknown check ID")?;
        if evidence.kind != check.kind {
            return Err("Evidence kind does not satisfy the requested check".into());
        }
        if matches!(
            evidence.status,
            CheckStatus::Passed | CheckStatus::DefectReproduced
        ) {
            revision(&evidence.revision)?;
            revision(&evidence.base_revision)?;
            if evidence.revision != self.revision || evidence.base_revision != self.base_revision {
                return Err("Evidence is for a different revision or baseline".into());
            }
            if evidence.command_or_run.trim().is_empty()
                || evidence.environment.trim().is_empty()
                || evidence.observation.trim().is_empty()
                || evidence.artifacts.is_empty()
            {
                return Err("Verified evidence requires command/run, environment, observation and artifacts".into());
            }
        }
        if let Some(old) = self.evidence.get(&evidence.check)
            && (old.revision != evidence.revision || old.base_revision != evidence.base_revision)
        {
            if self.evidence_history.len() >= 256 {
                return Err("Evidence history is full; start a follow-up task instead of losing historical evidence".into());
            }
            self.evidence_history.push(old.clone());
        }
        self.evidence.insert(evidence.check.clone(), evidence);
        Ok(())
    }
    pub fn gaps(&self) -> Vec<String> {
        self.spec
            .checks
            .iter()
            .filter(|c| {
                !self.evidence.get(&c.id).is_some_and(|e| {
                    e.revision == self.revision
                        && e.base_revision == self.base_revision
                        && (e.status == CheckStatus::Passed
                            || (self.spec.stop_at == StopAt::Investigation
                                && e.status == CheckStatus::DefectReproduced))
                })
            })
            .map(|c| c.id.clone())
            .collect()
    }
    pub fn finish(&mut self, summary: String) -> Result<(), String> {
        if summary.trim().is_empty() {
            return Err("A result summary is required".into());
        }
        let published = self
            .receipts
            .values()
            .any(|r| r.action == "open_pr" && r.url.is_some() && r.revision == self.revision);
        let reviewed = self
            .receipts
            .values()
            .any(|r| r.action == "converged" && r.url.is_some() && r.revision == self.revision);
        let delivery_done = match self.spec.stop_at {
            StopAt::PullRequest => published,
            StopAt::ReviewConvergence => reviewed,
            _ => true,
        };
        self.state = if self.gaps().is_empty() && delivery_done {
            Status::Completed
        } else {
            Status::NeedsAttention
        };
        self.activity = summary;
        Ok(())
    }
    pub fn checkpoint(&mut self, summary: String, next_action: String) -> Result<(), String> {
        if self.state != Status::Running {
            return Err("Only a running task can request a checkpoint".into());
        }
        if summary.trim().is_empty()
            || summary.len() > 16000
            || next_action.trim().is_empty()
            || next_action.len() > 8000
        {
            return Err("Checkpoint requires a nonempty bounded summary and next_action".into());
        }
        self.checkpoint = Some(Checkpoint {
            summary,
            next_action,
            revision: self.revision.clone(),
            base_revision: self.base_revision.clone(),
            attempt: self.attempt,
        });
        // Waiting is committed only after the conversation and cleanup settle.
        Ok(())
    }

    pub fn settle_checkpoint(&mut self) -> bool {
        if self.state != Status::Running {
            return false;
        }
        let Some(checkpoint) = self.checkpoint.as_ref().filter(|c| {
            c.attempt == self.attempt
                && c.revision == self.revision
                && c.base_revision == self.base_revision
        }) else {
            return false;
        };
        self.state = Status::Waiting;
        self.activity = format!(
            "Waiting for coordinator: {}. Next: {}",
            checkpoint.summary, checkpoint.next_action
        );
        true
    }
    pub fn publication(&mut self, receipt: Receipt) -> Result<(), String> {
        if self.spec.publication.is_empty() {
            return Err("Task has no publication authorization".into());
        }
        revision(&receipt.revision)?;
        if receipt.revision != self.revision {
            return Err("Publication must refer to the current pinned revision".into());
        }
        if let Some(old) = self.receipts.get(&receipt.key)
            && (old.action != receipt.action
                || old.target != receipt.target
                || old.revision != receipt.revision
                || (old.url.is_some() && old.url != receipt.url))
        {
            return Err(
                "Publication key already identifies another operation; reconcile remote state"
                    .into(),
            );
        }
        self.receipts.insert(receipt.key.clone(), receipt);
        Ok(())
    }
    pub fn turn_brief(&self, message: Option<&str>) -> String {
        let mut brief = self.brief();
        if let Some(message) = message {
            brief.push_str("\n\nCoordinator instructions for this resumed phase (apply now; supersede earlier phase stopping instructions):\n");
            brief.push_str(message);
        }
        brief
    }

    pub fn brief(&self) -> String {
        format!(
            "WORKBENCH TASK {}\n{}\n\nUse unsloth_task and unsloth_environment with id {}. This is a task worker: do not create another workbench task for this objective. Your conversation may use ordinary subagents. Inspect the task before acting. Preserve publication authority exactly as recorded. Evidence root: {}. Stop at {:?}. For a phase barrier, record unsloth_task checkpoint with summary and next_action, then end the turn. Only call finish for final delivery; missing evidence means needs_attention, not success. Inspect the recorded checkpoint on resume.\nTask specification:\n{}",
            self.id,
            self.spec.objective,
            self.id,
            self.evidence_root,
            self.spec.stop_at,
            serde_json::to_string_pretty(&self.spec).unwrap()
        )
    }
}

/// Canonical examples are shared with native contract-validation tests.
pub fn tool_examples(environment: bool) -> Vec<String> {
    use serde_json::json;
    let examples = if environment {
        vec![
            json!({"action":"reserve","id":"TASK_ID","name":"studio","port":8111}),
            json!({"action":"launch","id":"TASK_ID","name":"studio","argv":["python3","-m","http.server","8111","--bind","127.0.0.1"]}),
            json!({"action":"stop","id":"TASK_ID","name":"studio"}),
            json!({"action":"inspect","id":"TASK_ID"}),
        ]
    } else {
        vec![
            json!({"action":"start","id":"TASK_ID"}),
            json!({"action":"pin","id":"TASK_ID","revision":"HEAD_SHA","base_revision":"BASE_SHA","comparison":"new_fix"}),
            json!({"action":"evidence","id":"TASK_ID","evidence":{"check":"regression","status":"passed","kind":"code_test","revision":"HEAD_SHA","base_revision":"BASE_SHA","environment":"task worktree; python3","command_or_run":"python3 -m unittest","observation":"Baseline fails; replacement passes","artifacts":["/absolute/task/evidence_root/artifacts/tests.log"]}}),
            json!({"action":"checkpoint","id":"TASK_ID","summary":"Fork review converged","next_action":"Coordinator releases acceptance phase"}),
            json!({"action":"resume","id":"TASK_ID","message":"Acceptance phase authorized. Run live checks, record evidence, then finish."}),
            json!({"action":"finish","id":"TASK_ID","summary":"All requested checks passed; limitations: synthetic fixture only."}),
        ]
    };
    examples
        .into_iter()
        .map(|value| value.to_string())
        .collect()
}
