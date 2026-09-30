use super::*;

impl Workbench {
    pub async fn environment(
        &self,
        context: &CallContext,
        request: EnvironmentRequest,
    ) -> Result<Value, String> {
        match request {
            EnvironmentRequest::Prepare { id, reference } => {
                let task = load()?.task(&id)?.clone();
                self.worker_access(context, &task)?;
                self.prepare(context, &task, &reference).await
            }
            EnvironmentRequest::Inspect { id } => {
                let l = load()?;
                let t = l.task(&id)?;
                let processes = self
                    .helper(context, j!({"action":"inspect", "root":t.evidence_root}))
                    .await?;
                Ok(
                    j!({"leases":l.leases.iter().filter(|r| r.task == id).collect::<Vec<_>>(),"processes":processes}),
                )
            }
            EnvironmentRequest::Reserve {
                id,
                name,
                port,
                gpu,
                peak_mib,
                exclusive,
            } => {
                self.worker_access(context, load()?.task(&id)?)?;
                identifier(&name)?;
                if let Some(port) = port
                    && self
                        .helper(context, j!({"action":"port","port":port}))
                        .await?["free"]
                        != true
                {
                    return Err("Port is occupied; choose another".into());
                }
                let inventory: Vec<Gpu> = if gpu.is_some() {
                    serde_json::from_value(self.helper(context, j!({"action":"inventory"})).await?)
                        .map_err(|e| e.to_string())?
                } else {
                    vec![]
                };
                // Numeric device selectors are resolved once to stable GPU UUIDs.
                let selected = gpu.as_ref().and_then(|g| {
                    inventory
                        .iter()
                        .find(|i| &i.uuid == g)
                        .or_else(|| g.parse::<usize>().ok().and_then(|i| inventory.get(i)))
                });
                if gpu.is_some() && selected.is_none() {
                    return Err("Unknown GPU; use an available UUID or device index".into());
                }
                let budget = peak_mib
                    .unwrap_or(0)
                    .saturating_mul(100 + u64::from(self.workload_headroom_percent))
                    .div_ceil(100);
                let lease = Lease {
                    task: id.clone(),
                    name: name.clone(),
                    port,
                    gpu: selected.map(|g| g.uuid.clone()),
                    budget_mib: budget,
                    exclusive,
                    running: false,
                };
                change(|l| l.reserve(lease.clone(), selected, self.headroom_mib))?;
                Ok(
                    j!({"reserved":lease, "workload_headroom_percent":self.workload_headroom_percent,"device_headroom_mib":self.headroom_mib}),
                )
            }
            EnvironmentRequest::Launch {
                id,
                name,
                argv,
                env,
            } => {
                let task = load()?.task(&id)?.clone();
                self.worker_access(context, &task)?;
                if argv.is_empty() || argv[0].is_empty() {
                    return Err("argv must contain an executable".into());
                }
                if task.workspace.is_none() {
                    return Err("Prepare the task workspace first".into());
                }
                let reserved = load()?
                    .leases
                    .iter()
                    .find(|r| r.task == id && r.name == name)
                    .cloned()
                    .ok_or("Reserve environment first")?;
                let inventory: Vec<Gpu> = if reserved.gpu.is_some() {
                    serde_json::from_value(self.helper(context, j!({"action":"inventory"})).await?)
                        .map_err(|e| e.to_string())?
                } else {
                    vec![]
                };
                let selected = inventory
                    .iter()
                    .find(|g| Some(&g.uuid) == reserved.gpu.as_ref());
                let lease = change(|l| {
                    let index = l
                        .leases
                        .iter()
                        .position(|r| r.task == id && r.name == name)
                        .ok_or("Reservation disappeared")?;
                    if l.leases[index].running {
                        return Err("Environment already running".into());
                    }
                    let mut lease = l.leases.remove(index);
                    lease.running = true;
                    l.reserve(lease.clone(), selected, self.headroom_mib)?;
                    Ok(lease)
                })?;
                let payload = j!({"action":"launch","id":id,"name":name,"root":task.evidence_root,"workspace":task.workspace,"argv":argv,"env":env,"gpu":lease.gpu,"port":lease.port});
                let key = format!("env:{id}:{name}");
                if let Err(e) = self.service(key, "workbench-environment", payload) {
                    change(|l| {
                        if let Some(r) =
                            l.leases.iter_mut().find(|r| r.task == id && r.name == name)
                        {
                            r.running = false;
                        }
                        Ok(())
                    })?;
                    return Err(e);
                }
                Ok(
                    j!({"queued":name,"task":id,"url":lease.port.map(|p|format!("http://127.0.0.1:{p}")),"logs":format!("{}/environments/{name}", task.evidence_root),"note":"Queued is not readiness; inspect health and process receipts"}),
                )
            }
            EnvironmentRequest::Stop { id, name } => {
                self.worker_access(context, load()?.task(&id)?)?;
                self.stop_environment(context, &id, &name).await?;
                Ok(j!({"stopped":name}))
            }
        }
    }

    pub(super) async fn prepare(
        &self,
        context: &CallContext,
        task: &Task,
        reference: &str,
    ) -> Result<Value, String> {
        let result = self.helper(context, j!({"action":"prepare","id":task.id,"root":task.evidence_root,"repository":task.spec.repository,"reference":reference})).await?;
        let workspace = result["workspace"]
            .as_str()
            .ok_or("Missing worktree")?
            .to_string();
        let sha = result["revision"]
            .as_str()
            .ok_or("Missing revision")?
            .to_string();
        change(|l| {
            let t = l.task_mut(&task.id)?;
            t.workspace = Some(workspace.clone());
            if t.revision.is_empty() {
                t.revision = sha.clone();
                t.base_revision = sha.clone();
                t.comparison = "new_fix".into();
            }
            Ok(())
        })?;
        Ok(result)
    }

    pub async fn stop_environment(
        &self,
        context: &CallContext,
        id: &str,
        name: &str,
    ) -> Result<(), String> {
        let key = format!("env:{id}:{name}");
        // Cancel/await the retained service before inspecting its process group.
        let service = self.services.borrow_mut().remove(&key);
        let stopped_service = service.is_some();
        if let Some(service) = service {
            service.stop().await?;
        }
        let child = self.processes.borrow_mut().remove(&key);
        if let Some(child) = child {
            child
                .cancel()
                .await
                .map_err(|e| format!("Environment cancellation: {e:?}"))?;
        }
        let ledger = load()?;
        let task = ledger.task(id)?;
        let lease = ledger
            .leases
            .iter()
            .find(|l| l.task == id && l.name == name)
            .ok_or("Unknown environment")?;
        self.helper(context, j!({"action":"cleanup", "id":id,"name":name,"root":task.evidence_root,"port":lease.port,"allow_no_receipt":stopped_service || !lease.running})).await?;
        change(|l| {
            l.leases.retain(|r| !(r.task == id && r.name == name));
            Ok(())
        })
    }

    pub async fn cleanup(&self, context: &CallContext, id: &str) -> Result<(), String> {
        let names: Vec<_> = load()?
            .leases
            .iter()
            .filter(|r| r.task == id)
            .map(|r| r.name.clone())
            .collect();
        let mut errors = vec![];
        for name in names {
            if let Err(e) = self.stop_environment(context, id, &name).await {
                errors.push(format!("{name}: {e}"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }

    pub async fn run_environment(
        &self,
        context: &CallContext,
        payload: Value,
    ) -> Result<(), String> {
        let id = payload["id"].as_str().ok_or("Missing task ID")?;
        let name = payload["name"].as_str().ok_or("Missing environment name")?;
        let key = format!("env:{id}:{name}");
        // A cancelled queued launch must not recreate a released reservation.
        if !load()?
            .leases
            .iter()
            .any(|l| l.task == id && l.name == name && l.running)
        {
            return Ok(());
        }
        let running = process::start(context, &self.options(&payload), None)
            .map_err(|e| format!("Cannot launch environment: {e:?}"))?;
        let child = Rc::new(running.child);
        self.processes.borrow_mut().insert(key.clone(), child);
        let out = RefCell::new(Vec::new());
        let err = RefCell::new(Vec::new());
        let (status, a, b) = futures::join!(
            async { running.completion.await },
            drain(running.stdout.data, &out),
            drain(running.stderr.data, &err)
        );
        a?;
        b?;
        running
            .stdout
            .completion
            .await
            .map_err(|e| format!("stdout: {e:?}"))?;
        running
            .stderr
            .completion
            .await
            .map_err(|e| format!("stderr: {e:?}"))?;
        self.processes.borrow_mut().remove(&key);
        let message = match status {
            Ok(s) => format!(
                "Environment {name} helper exited {:?}; inspect logs and stop to release",
                s.code
            ),
            Err(e) => format!("Environment {name}: {e:?}; cleanup required"),
        };
        change(|l| {
            l.task_mut(id)?.activity = message.clone();
            Ok(())
        })?;
        Ok(())
    }
}
