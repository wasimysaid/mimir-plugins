use super::*;

impl Workbench {
    pub async fn task(&self, context: &CallContext, request: TaskRequest) -> Result<Value, String> {
        if matches!(
            &request,
            TaskRequest::Create { .. } | TaskRequest::Start { .. } | TaskRequest::Resume { .. }
        ) {
            let caller = context.snapshot()?.session_id;
            if caller.is_some() && load()?.tasks.values().any(|task| task.session == caller) {
                return Err("Workbench workers cannot create, start or resume workbench tasks; ask the coordinator. Ordinary Mimir subagents remain available.".into());
            }
        }
        match request {
            TaskRequest::Create { spec } => {
                let id = format!("t-{}-{}", self.owner, context.snapshot()?.operation_id);
                identifier(&id)?;
                let root = format!("{}/{}", self.root, id);
                change(|l| l.create(&id, spec.clone(), root.clone()))?;
                Ok(serde_json::to_value(load()?.task(&id)?).unwrap())
            }
            TaskRequest::List => {
                Ok(serde_json::to_value(load()?.tasks.values().collect::<Vec<_>>()).unwrap())
            }
            TaskRequest::Archive { id } => {
                let ledger = load()?;
                let task = ledger.task(&id)?.clone();
                if task.owner.is_some() || ledger.leases.iter().any(|r| r.task == id) {
                    return Err("Stop the task and clean its resources before archiving".into());
                }
                let result = self
                    .helper(
                        context,
                        j!({"action":"archive","root":task.evidence_root,"task":task}),
                    )
                    .await?;
                change(|l| {
                    let current = l.task(&id)?;
                    if current.owner.is_some()
                        || current.attempt != task.attempt
                        || l.leases.iter().any(|r| r.task == id)
                    {
                        return Err("Task changed during archive; retry after it stops".into());
                    }
                    l.tasks.remove(&id);
                    Ok(())
                })?;
                Ok(result)
            }
            TaskRequest::Inspect { id } => {
                let ledger = load()?;
                let task = ledger.task(&id)?;
                Ok(
                    j!({"task": task, "missing_checks": task.gaps(), "resources": ledger.leases.iter().filter(|r| r.task == id).collect::<Vec<_>>()}),
                )
            }
            TaskRequest::Start { id } => self.start(context, &id, false, None).await,
            TaskRequest::Resume { id, message } => self.start(context, &id, true, message).await,
            TaskRequest::Steer { id, message } => {
                if message.trim().is_empty() || message.len() > 16000 {
                    return Err("Provide a bounded nonempty steering message".into());
                }
                self.control(&id, Control::Steer { message })
            }
            TaskRequest::Cancel { id } => self.control(&id, Control::Cancel),
            TaskRequest::Cleanup { id } => {
                if load()?.task(&id)?.owner.is_some() {
                    self.control(&id, Control::Cleanup)
                } else {
                    self.cleanup(context, &id).await?;
                    Ok(j!({"cleaned": id, "retained": "worktree and evidence"}))
                }
            }
            TaskRequest::Pin {
                id,
                revision: sha,
                base_revision,
                comparison,
            } => {
                revision(&sha)?;
                revision(&base_revision)?;
                if !matches!(
                    comparison.as_str(),
                    "current_main" | "original_pr" | "new_fix"
                ) {
                    return Err("comparison must be current_main, original_pr or new_fix".into());
                }
                let task = load()?.task(&id)?.clone();
                self.worker_access(context, &task)?;
                let checked = self.helper(context, j!({"action":"revisions", "workspace":task.workspace, "revision":sha, "base_revision":base_revision})).await?;
                if checked["head"] != sha {
                    return Err("Pinned revision must match the task worktree HEAD".into());
                }
                change(|l| {
                    let task = l.task_mut(&id)?;
                    task.revision = sha.clone();
                    task.base_revision = base_revision.clone();
                    task.comparison = comparison.clone();
                    Ok(())
                })?;
                Ok(
                    j!({"pinned":sha,"base":base_revision,"prior_evidence":"retained; only matching revisions count"}),
                )
            }
            TaskRequest::Evidence { id, evidence } => {
                let task = load()?.task(&id)?.clone();
                self.worker_access(context, &task)?;
                for path in &evidence.artifacts {
                    // Remote conclusions need locally preserved reports too; do not treat arbitrary URLs as files.
                    self.helper(
                        context,
                        j!({"action":"artifact", "root":task.evidence_root, "path":path}),
                    )
                    .await?;
                }
                change(|l| l.task_mut(&id)?.record_evidence(evidence.clone()))?;
                Ok(j!({"recorded":evidence.check}))
            }
            TaskRequest::Publication { id, receipt } => {
                let task = load()?.task(&id)?.clone();
                self.worker_access(context, &task)?;
                let actual=self.helper(context,j!({"action":"revisions","workspace":task.workspace,"revision":task.revision,"base_revision":task.base_revision})).await?;
                if actual["head"] != task.revision {
                    return Err("Worktree changed; pin and revalidate before publication".into());
                }
                change(|l| l.task_mut(&id)?.publication(receipt.clone()))?;
                Ok(
                    j!({"recorded":receipt,"instruction":"An unresolved intent must be reconciled against remote state before retrying"}),
                )
            }
            TaskRequest::ReviewRound { id } => {
                self.worker_access(context, load()?.task(&id)?)?;
                let round = change(|l| {
                    let t = l.task_mut(&id)?;
                    if t.review_rounds >= t.spec.max_review_rounds {
                        return Err("Review round bound reached; report remaining work".into());
                    }
                    t.review_rounds += 1;
                    Ok(t.review_rounds)
                })?;
                Ok(j!({"round":round}))
            }
            TaskRequest::Checkpoint {
                id,
                summary,
                next_action,
            } => {
                let task = load()?.task(&id)?.clone();
                self.worker_access(context, &task)?;
                let checked = self.helper(context, j!({"action":"revisions", "workspace":task.workspace, "revision":task.revision, "base_revision":task.base_revision})).await?;
                if checked["head"] != task.revision {
                    return Err(
                        "Worktree HEAD changed; pin the current revision before checkpointing"
                            .into(),
                    );
                }
                change(|l| {
                    l.task_mut(&id)?
                        .checkpoint(summary.clone(), next_action.clone())
                })?;
                Ok(
                    j!({"checkpoint_recorded":true,"note":"Return your handoff and end this turn. The task becomes waiting only after the turn and owned-resource cleanup finish. The coordinator must explicitly resume it."}),
                )
            }
            TaskRequest::Finish { id, summary } => {
                let task = load()?.task(&id)?.clone();
                self.worker_access(context, &task)?;
                let checked = self.helper(context, j!({"action":"revisions", "workspace":task.workspace, "revision":task.revision, "base_revision":task.base_revision})).await?;
                if checked["head"] != task.revision {
                    return Err("Worktree HEAD changed; pin the new revision and refresh evidence before finishing".into());
                }
                change(|l| l.task_mut(&id)?.finish(summary.clone()))?;
                Ok(
                    j!({"task":load()?.task(&id)?, "note":"Owned resources are drained when the conversation turn completes"}),
                )
            }
        }
    }

    fn control(&self, id: &str, command: Control) -> Result<Value, String> {
        change(|l| {
            let t = l.task_mut(id)?;
            if t.owner.is_none() {
                if matches!(command, Control::Cancel) {
                    return Ok(());
                }
                return Err("Task has no running owner; resume it before steering".into());
            }
            if t.controls.len() >= 32 {
                return Err("Control queue is full; wait for owner acknowledgement".into());
            }
            t.controls.push(command.clone());
            Ok(())
        })?;
        Ok(
            j!({"queued":id,"note":"Accepted control is not proof of cancellation or cleanup; inspect task status"}),
        )
    }

    async fn reconcile_owner(&self, context: &CallContext, id: &str) -> Result<(), String> {
        let task = load()?.task(id)?.clone();
        if task.owner.is_none() {
            return Ok(());
        }
        let identity = task
            .owner_identity
            .as_ref()
            .ok_or("Task ownership has no process identity; cannot safely take over")?;
        let alive = self
            .helper(context, j!({"action":"owner_alive", "identity":identity}))
            .await?;
        if alive["alive"] == true {
            return Err(
                "Task owner process is alive; cancel through its task board before resuming".into(),
            );
        }
        self.cleanup(context, id).await?;
        change(|l| {
            let t = l.task_mut(id)?;
            if t.owner != task.owner || t.attempt != task.attempt {
                return Err("Owner changed during recovery".into());
            }
            t.owner = None;
            t.owner_identity = None;
            t.state = Status::Interrupted;
            Ok(())
        })
    }

    async fn start(
        &self,
        context: &CallContext,
        id: &str,
        resume: bool,
        message: Option<String>,
    ) -> Result<Value, String> {
        if let Some(message) = &message {
            if message.trim().is_empty() || message.len() > 16000 {
                return Err("Resume message must be nonempty and at most 16000 bytes".into());
            }
        }
        if resume {
            self.reconcile_owner(context, id).await?;
            self.cleanup(context, id).await?;
        }
        let task = load()?.task(id)?.clone();
        if !resume && task.state != Status::Created {
            return Err("Use resume for an existing task".into());
        }
        let parent = sessions::current(context)?
            .ok_or("Start a task from a connected Mimir conversation")?;
        let snapshot = parent.snapshot(context).await?;
        if snapshot.configuration.model.is_none() && task.spec.model.is_none() {
            return Err("Connect a model before starting tasks".into());
        }
        let config = sessions::ConfigurationChange {
            provider: task
                .spec
                .provider
                .clone()
                .or(snapshot.configuration.provider),
            model: task.spec.model.clone().or(snapshot.configuration.model),
            reasoning: task
                .spec
                .reasoning
                .clone()
                .or(Some(snapshot.configuration.reasoning)),
            mode: Some(sessions::Mode::Build),
        };
        // Saved conversations retain their connected model on resume; do not
        // switch providers just because the coordinator changed its own model.
        if task.session.is_none() {
            let catalog = sessions::catalog();
            let provider = catalog
                .iter()
                .find(|p| Some(&p.id) == config.provider.as_ref())
                .ok_or("Task provider is unavailable in the host model catalog")?;
            let model = provider
                .models
                .iter()
                .find(|m| Some(&m.id) == config.model.as_ref())
                .ok_or("Task model is unavailable for the selected provider")?;
            if let Some(reasoning) = &config.reasoning
                && !model.reasoning_levels.contains(reasoning)
            {
                return Err(format!(
                    "Reasoning {reasoning} is unsupported for task model {}; choose one of {:?}",
                    model.id, model.reasoning_levels
                ));
            }
        }
        let identity = self.helper(context, j!({"action":"identity"})).await?;
        change(|l| {
            l.claim(id, &self.owner, timestamp(), self.limit)?;
            l.task_mut(id)?.owner_identity = Some(identity.clone());
            Ok(())
        })?;
        let result = self.service(
            format!("task:{id}"),
            "workbench-task",
            j!({"id":id,"configuration":config,"message":message}),
        );
        if let Err(error) = result {
            change(|l| {
                let t = l.task_mut(id)?;
                t.owner = None;
                t.state = Status::Interrupted;
                t.activity = error.clone();
                Ok(())
            })?;
            return Err(error);
        }
        Ok(j!({"started":id,"state":"queued"}))
    }

    pub async fn run_task(&self, context: &CallContext, payload: Value) -> Result<(), String> {
        let id = payload["id"].as_str().ok_or("Missing task ID")?.to_string();
        let _guard = TaskGuard {
            id: id.clone(),
            owner: self.owner.clone(),
        };
        let result = self.drive_task(context, &id, payload).await;
        if let Err(error) = &result {
            let cleanup = self.cleanup(context, &id).await;
            change(|l| {
                let t = l.task_mut(&id)?;
                t.state = Status::NeedsAttention;
                t.activity = format!(
                    "{error}{}",
                    cleanup
                        .as_ref()
                        .err()
                        .map(|e| format!("; cleanup: {e}"))
                        .unwrap_or_default()
                );
                Ok(())
            })?;
        }
        result
    }

    async fn drive_task(
        &self,
        context: &CallContext,
        id: &str,
        payload: Value,
    ) -> Result<(), String> {
        loop {
            let admitted = change(|l| {
                let active = l
                    .tasks
                    .values()
                    .filter(|t| t.owner.is_some() && t.state != Status::Queued)
                    .count();
                let t = l.task_mut(id)?;
                if t.controls
                    .iter()
                    .any(|c| matches!(c, Control::Cancel | Control::Cleanup))
                {
                    t.state = Status::Cancelled;
                    t.activity = "Cancelled before conversation start".into();
                    t.controls.clear();
                    return Ok(2);
                }
                t.heartbeat = timestamp();
                if active >= self.limit {
                    t.activity = "Queued for task conversation capacity".into();
                    return Ok(0);
                }
                t.state = Status::Running;
                Ok(1)
            })?;
            if admitted == 2 {
                return Ok(());
            }
            if admitted == 1 {
                break;
            }
            clock::wait_until(clock::now() + 1_000_000_000).await;
        }
        let mut task = load()?.task(id)?.clone();
        if task.workspace.is_none() {
            self.prepare(context, &task, "HEAD").await?;
            task = load()?.task(id)?.clone();
        }
        let configuration: sessions::ConfigurationChange =
            serde_json::from_value(payload["configuration"].clone()).map_err(|e| e.to_string())?;
        let session = match &task.session {
            Some(id) => sessions::open(context, id.clone()).await?,
            None => {
                sessions::create(context, task.workspace.clone().unwrap(), configuration).await?
            }
        };
        let snapshot = session.snapshot(context).await?;
        if snapshot.active_request.is_some() {
            return Err("Task conversation already has work; reconcile before resume".into());
        }
        let tools = tool_invocation::acquire(context, Some(&session)).await?;
        let names: Vec<_> = tools.list().into_iter().map(|t| t.name).collect();
        for required in [
            "shell",
            "read_file",
            "write_file",
            "unsloth_task",
            "unsloth_environment",
        ] {
            if !names.iter().any(|n| n == required) {
                return Err(format!("Task conversation lacks required tool {required}"));
            }
        }
        drop(tools);
        let mut skill_names = task.spec.skills.clone();
        skill_names.push("unsloth-workbench".into());
        let mut skills = vec![];
        for name in skill_names {
            let skill = snapshot
                .skills
                .iter()
                .find(|s| {
                    s.name == name
                        || s.name.ends_with(&format!("/{name}"))
                        || s.name.ends_with(&format!(":{name}"))
                })
                .ok_or_else(|| {
                    format!("Required skill {name} is not installed in task conversation")
                })?;
            skills.push(input::SkillSelection {
                name: skill.name.clone(),
                path: skill.path.clone(),
                visible_text: format!("@{}", skill.name),
                text_range: None,
            });
        }
        let session_id = snapshot.info.id;
        change(|l| {
            let t = l.task_mut(id)?;
            t.session = Some(session_id.clone());
            t.state = Status::Running;
            t.activity = "Working in isolated conversation".into();
            Ok(())
        })?;
        let mut events = session.subscribe()?;
        let request = session
            .prompt(
                context,
                input::Input {
                    text: task.turn_brief(payload["message"].as_str()),
                    images: vec![],
                    skills,
                },
                input::Delivery::Start,
            )
            .await?;
        change(|l| {
            l.task_mut(id)?.request = Some(request.clone());
            Ok(())
        })?;
        let mut cancelled = false;
        loop {
            let controls = change(|l| {
                let t = l.task_mut(id)?;
                if t.owner.as_deref() != Some(&self.owner) {
                    return Err("Task ownership changed".into());
                }
                t.heartbeat = timestamp();
                Ok(std::mem::take(&mut t.controls))
            })?;
            for command in controls {
                match command {
                    Control::Steer { message } => session.steer(&message)?,
                    Control::Cancel | Control::Cleanup => {
                        session.cancel_request(context, request.clone()).await?;
                        cancelled = true;
                    }
                }
            }
            if cancelled {
                break;
            }
            let read = events.read(Vec::with_capacity(16));
            let tick = clock::wait_until(clock::now() + 1_000_000_000);
            futures::pin_mut!(read, tick);
            match futures::future::select(read, tick).await {
                futures::future::Either::Left(((status, batch), _)) => {
                    let mut done = false;
                    let mut resync = false;
                    for event in batch {
                        if matches!(event, sessions::Event::Resync) {
                            resync = true;
                        }
                        if let sessions::Event::Completed(c) = event
                            && c.request_id == request
                        {
                            if let Some(error) = c.error {
                                return Err(error);
                            }
                            done = true;
                        }
                    }
                    if resync {
                        let snapshot = session.snapshot(context).await?;
                        if let Some(r) = snapshot.requests.iter().find(|r| r.id == request) {
                            match r.status {
                                sessions::RequestStatus::Completed => done = true,
                                sessions::RequestStatus::Cancelled
                                | sessions::RequestStatus::Failed
                                | sessions::RequestStatus::Interrupted => {
                                    return Err(
                                        "Task request stopped during event resynchronization"
                                            .into(),
                                    );
                                }
                                _ => {}
                            }
                        }
                    }
                    if done {
                        break;
                    }
                    if matches!(status, mimir_plugin_sdk::wit_bindgen::StreamResult::Dropped) {
                        return Err("Task event stream ended before completion".into());
                    }
                }
                futures::future::Either::Right(_) => {}
            }
        }
        // Session cancellation completion includes child drain; then close local environments.
        self.cleanup(context, id).await?;
        change(|l| {
            let t = l.task_mut(id)?;
            if cancelled {
                t.state = Status::Cancelled;
                t.activity = "Cancelled; owned local resources cleaned".into();
            } else if t.state == Status::Running && !t.settle_checkpoint() {
                t.state = Status::NeedsAttention;
                t.activity =
                    "Conversation stopped without a completed evidence handoff; inspect/resume"
                        .into();
            }
            Ok(())
        })?;
        Ok(())
    }
}

struct TaskGuard {
    id: String,
    owner: String,
}
impl Drop for TaskGuard {
    fn drop(&mut self) {
        let _ = change(|l| {
            let t = l.task_mut(&self.id)?;
            if t.owner.as_deref() == Some(&self.owner) {
                t.owner = None;
                t.owner_identity = None;
                if matches!(t.state, Status::Running | Status::Queued) {
                    t.state = Status::Interrupted;
                    t.activity = "Task owner stopped; reconcile resources before resume".into();
                }
            }
            Ok(())
        });
    }
}
