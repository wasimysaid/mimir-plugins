use super::*;
const META: &[u8] = b"workbench/resources-v1";
const PREFIX: &[u8] = b"workbench/task/";

struct Snapshot {
    revision: Option<u64>,
    entries: BTreeMap<String, state::Entry>,
    ledger: Ledger,
}

fn snapshot() -> Result<Snapshot, String> {
    'retry: for _ in 0..16 {
        let meta = state::get(state::StateScope::Global, META)
            .map_err(|e| format!("Task state: {e:?}"))?;
        let revision = meta.as_ref().map(|e| e.revision);
        let mut ledger = Ledger::default();
        if let Some(meta) = meta {
            ledger.leases =
                serde_json::from_slice(&meta.value).map_err(|e| format!("Resource state: {e}"))?;
        }
        let cursor = state::scan(state::StateScope::Global, PREFIX)
            .map_err(|e| format!("Task catalog: {e:?}"))?;
        let mut entries = BTreeMap::new();
        loop {
            let page = match cursor.next(64) {
                Ok(page) => page,
                Err(state::StateError::StaleCursor(_)) => continue 'retry,
                Err(error) => return Err(format!("Task catalog: {error:?}")),
            };
            if page.is_empty() {
                break;
            }
            for entry in page {
                let task: Task = serde_json::from_slice(&entry.value).map_err(|e| e.to_string())?;
                entries.insert(task.id.clone(), entry);
                ledger.tasks.insert(task.id.clone(), task);
            }
        }
        let after = state::get(state::StateScope::Global, META)
            .map_err(|e| format!("Task state: {e:?}"))?
            .map(|e| e.revision);
        if after == revision {
            return Ok(Snapshot {
                revision,
                entries,
                ledger,
            });
        }
    }
    Err("Task state is busy; retry".into())
}

pub fn load() -> Result<Ledger, String> {
    Ok(snapshot()?.ledger)
}

pub fn change<R>(mut update: impl FnMut(&mut Ledger) -> Result<R, String>) -> Result<R, String> {
    for _ in 0..16 {
        let mut snapshot = snapshot()?;
        let result = update(&mut snapshot.ledger)?;
        // The resources entry is the transaction revision for the whole ledger.
        // Every writer advances it, including task-only updates.
        let mut mutations = vec![state::Mutation::Put(state::PutMutation {
            key: META.to_vec(),
            expected_revision: snapshot.revision,
            value: serde_json::to_vec(&snapshot.ledger.leases).map_err(|e| e.to_string())?,
        })];
        for (id, task) in &snapshot.ledger.tasks {
            let value = serde_json::to_vec(task).map_err(|e| e.to_string())?;
            if snapshot
                .entries
                .get(id)
                .is_some_and(|entry| entry.value == value)
            {
                continue;
            }
            mutations.push(state::Mutation::Put(state::PutMutation {
                key: [PREFIX, id.as_bytes()].concat(),
                expected_revision: snapshot.entries.get(id).map(|e| e.revision),
                value,
            }));
        }
        for (id, entry) in snapshot.entries {
            if !snapshot.ledger.tasks.contains_key(&id) {
                mutations.push(state::Mutation::Delete(state::DeleteMutation {
                    key: entry.key,
                    expected_revision: entry.revision,
                }));
            }
        }
        match state::batch(state::StateScope::Global, &mutations) {
            Ok(_) => return Ok(result),
            Err(state::StateError::RevisionConflict(_)) => continue,
            Err(error) => {
                return Err(format!(
                    "Cannot persist task state: {error:?}; archive completed tasks if storage is full"
                ));
            }
        }
    }
    Err("Task state is busy; retry".into())
}
