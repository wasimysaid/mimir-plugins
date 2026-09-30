use mimir_unsloth_runner::workbench::model::*;
use std::collections::BTreeMap;
fn spec() -> TaskSpec {
    serde_json::from_value(serde_json::json!({"objective":"Reproduce a Studio defect", "repository":"/tmp/unsloth", "stop_at":"investigation", "checks":[{"id":"live","assertion":"Control fails; change passes", "kind":"live_browser"}]})).unwrap()
}
fn ledger() -> Ledger {
    let mut l = Ledger::default();
    l.create("one", spec(), "/tmp/one".into()).unwrap();
    l.create("two", spec(), "/tmp/two".into()).unwrap();
    l
}
#[test]
fn checkpoint_waits_only_for_the_current_attempt_and_does_not_complete() {
    let mut l = ledger();
    l.claim("one", "owner", 1, 3).unwrap();
    let t = l.task_mut("one").unwrap();
    t.state = Status::Running;
    assert!(t.checkpoint("".into(), "next phase".into()).is_err());
    t.checkpoint("Fork converged".into(), "Live validation".into())
        .unwrap();
    assert_eq!(t.state, Status::Running);
    assert!(t.settle_checkpoint());
    assert_eq!(t.state, Status::Waiting);
    assert!(!t.gaps().is_empty());
    t.owner = None;
    l.claim("one", "next-owner", 2, 3).unwrap();
    let t = l.task_mut("one").unwrap();
    t.state = Status::Running;
    assert!(
        !t.settle_checkpoint(),
        "old checkpoint must not mask an incomplete resumed turn"
    );
    t.checkpoint("Second phase done".into(), "Publish".into())
        .unwrap();
    t.revision = "f".repeat(40);
    assert!(
        !t.settle_checkpoint(),
        "changed revisions invalidate a checkpoint"
    );
    t.revision.clear();
    t.state = Status::NeedsAttention;
    assert!(
        !t.settle_checkpoint(),
        "failure must win over checkpoint intent"
    );
}
#[test]
fn provider_override_requires_explicit_model_and_old_specs_remain_valid() {
    let mut task = spec();
    assert!(task.provider.is_none());
    task.validate().unwrap();
    task.provider = Some("worker-provider".into());
    assert!(task.validate().unwrap_err().contains("explicit model"));
    task.model = Some("worker-model".into());
    task.validate().unwrap();
    task.provider = Some(" ".into());
    assert!(task.validate().is_err());
}
fn lease(task: &str, budget: u64) -> Lease {
    Lease {
        task: task.into(),
        name: "studio".into(),
        port: None,
        gpu: Some("B200".into()),
        budget_mib: budget,
        exclusive: false,
        running: false,
    }
}
fn gpu() -> Gpu {
    Gpu {
        uuid: "B200".into(),
        total_mib: 180_000,
        free_mib: 180_000,
        active_processes: 0,
        task_usage_mib: BTreeMap::new(),
    }
}
fn proof() -> Evidence {
    Evidence {
        check: "live".into(),
        status: CheckStatus::Passed,
        kind: EvidenceKind::LiveBrowser,
        revision: "a".repeat(40),
        base_revision: "b".repeat(40),
        environment: "studio/b200".into(),
        command_or_run: "scenario.py".into(),
        observation: "Control fails at expected assertion; change passes".into(),
        artifacts: vec!["/tmp/one/report.json".into()],
    }
}
#[test]
fn b200_shares_capacity_and_accounts_for_pending_reservations() {
    let mut l = ledger();
    let g = gpu();
    l.reserve(lease("one", 60_000), Some(&g), 4096).unwrap();
    l.reserve(lease("two", 60_000), Some(&g), 4096).unwrap();
    let mut extra = lease("two", 60_000);
    extra.name = "extra".into();
    assert!(l.reserve(extra, Some(&g), 4096).is_err());
}
#[test]
fn measured_usage_is_not_double_counted_but_unused_peak_is_reserved() {
    let mut l = ledger();
    l.reserve(lease("one", 100_000), Some(&gpu()), 4096)
        .unwrap();
    let mut g = gpu();
    g.free_mib = 90_000;
    g.task_usage_mib.insert("one".into(), 90_000);
    l.reserve(lease("two", 70_000), Some(&g), 4096).unwrap();
}
#[test]
fn exclusive_measurements_exclude_shared_work_in_both_directions() {
    let mut l = ledger();
    let mut exclusive = lease("one", 60_000);
    exclusive.exclusive = true;
    l.reserve(exclusive.clone(), Some(&gpu()), 4096).unwrap();
    assert!(l.reserve(lease("two", 10_000), Some(&gpu()), 4096).is_err());
    let mut l = ledger();
    l.reserve(lease("two", 10_000), Some(&gpu()), 4096).unwrap();
    assert!(l.reserve(exclusive, Some(&gpu()), 4096).is_err());
}
#[test]
fn same_port_and_duplicate_environment_are_rejected() {
    let mut l = ledger();
    let mut a = lease("one", 10_000);
    a.port = Some(8111);
    l.reserve(a.clone(), Some(&gpu()), 4096).unwrap();
    assert!(l.reserve(a, Some(&gpu()), 4096).is_err());
    let mut b = lease("two", 10_000);
    b.port = Some(8111);
    assert!(l.reserve(b, Some(&gpu()), 4096).is_err());
}
#[test]
fn stale_heartbeat_does_not_transfer_ownership() {
    let mut l = ledger();
    l.claim("one", "a", 1, 3).unwrap();
    assert!(l.claim("one", "b", 1000000, 3).is_err());
    assert_eq!(l.task("one").unwrap().owner.as_deref(), Some("a"));
}
#[test]
fn duplicate_pr_scope_is_not_launched_twice() {
    let mut l = ledger();
    l.task_mut("one").unwrap().spec.references =
        vec!["https://github.com/unslothai/unsloth/pull/1".into()];
    l.task_mut("two").unwrap().spec.references = l.task("one").unwrap().spec.references.clone();
    l.claim("one", "a", 1, 3).unwrap();
    assert!(l.claim("two", "b", 1, 3).is_err());
}
#[test]
fn stale_or_mock_evidence_cannot_certify_live_revision() {
    let mut l = ledger();
    let t = l.task_mut("one").unwrap();
    t.revision = "a".repeat(40);
    t.base_revision = "b".repeat(40);
    let mut e = proof();
    e.kind = EvidenceKind::Mocked;
    assert!(t.record_evidence(e).is_err());
    let mut e = proof();
    e.revision = "c".repeat(40);
    assert!(t.record_evidence(e).is_err());
    t.record_evidence(proof()).unwrap();
    t.finish("Verified".into()).unwrap();
    assert_eq!(t.state, Status::Completed);
    t.revision = "d".repeat(40);
    t.finish("Old proof".into()).unwrap();
    assert_eq!(t.state, Status::NeedsAttention);
}
#[test]
fn missing_artifacts_and_helper_success_do_not_certify() {
    let mut l = ledger();
    let t = l.task_mut("one").unwrap();
    t.revision = "a".repeat(40);
    t.base_revision = "b".repeat(40);
    let mut e = proof();
    e.artifacts.clear();
    assert!(t.record_evidence(e).is_err());
    t.finish("Helper exited zero".into()).unwrap();
    assert_eq!(t.state, Status::NeedsAttention);
}
#[test]
fn publication_intents_are_reconciled_not_replaced() {
    let mut l = ledger();
    let t = l.task_mut("one").unwrap();
    t.revision = "a".repeat(40);
    let mut r = Receipt {
        key: "open".into(),
        action: "open_pr".into(),
        target: "wasimysaid/topic -> unslothai/unsloth/main".into(),
        revision: t.revision.clone(),
        url: None,
    };
    assert!(t.publication(r.clone()).is_err());
    t.spec.publication = vec!["User requested open a PR".into()];
    t.publication(r.clone()).unwrap();
    r.url = Some("https://github.com/unslothai/unsloth/pull/1".into());
    t.publication(r.clone()).unwrap();
    t.publication(r.clone()).unwrap();
    r.target = "different branch".into();
    assert!(t.publication(r).is_err());
    assert_eq!(t.receipts.len(), 1);
}
#[test]
fn pr_delivery_requires_revision_matched_receipt() {
    let mut l = ledger();
    let t = l.task_mut("one").unwrap();
    t.spec.stop_at = StopAt::PullRequest;
    t.spec.publication = vec!["Open a PR".into()];
    t.revision = "a".repeat(40);
    t.base_revision = "b".repeat(40);
    t.record_evidence(proof()).unwrap();
    t.finish("Tests passed".into()).unwrap();
    assert_eq!(t.state, Status::NeedsAttention);
    t.publication(Receipt {
        key: "open".into(),
        action: "open_pr".into(),
        target: "upstream".into(),
        revision: t.revision.clone(),
        url: Some("https://github.com/unslothai/unsloth/pull/1".into()),
    })
    .unwrap();
    t.finish("PR delivered".into()).unwrap();
    assert_eq!(t.state, Status::Completed);
}

#[test]
fn canonical_examples_follow_the_strict_tool_contract() {
    for example in tool_examples(false) {
        serde_json::from_str::<TaskRequest>(&example).unwrap();
    }
    for example in tool_examples(true) {
        serde_json::from_str::<EnvironmentRequest>(&example).unwrap();
    }
    assert!(
        serde_json::from_value::<TaskRequest>(serde_json::json!({
            "action":"finish", "id":"one", "summary":"done", "limitations":"none"
        }))
        .is_err()
    );
}

#[test]
fn resume_instructions_are_in_the_same_turn_after_the_existing_brief() {
    let l = ledger();
    let task = l.task("one").unwrap();
    let original = task.brief();
    assert_eq!(task.turn_brief(None), original);
    let resumed = task.turn_brief(Some("Acceptance authorized; finish after live checks"));
    assert!(resumed.starts_with(&original));
    assert!(resumed.ends_with("Acceptance authorized; finish after live checks"));
    let request: TaskRequest = serde_json::from_value(serde_json::json!({
        "action":"resume", "id":"one", "message":"Acceptance authorized"
    }))
    .unwrap();
    assert!(matches!(
        request,
        TaskRequest::Resume {
            message: Some(_),
            ..
        }
    ));
}
