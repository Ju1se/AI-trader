//! Each test gets its own database: SQLite in memory by default, or a fresh PostgreSQL
//! database when `TRADE_TEST_PG_URL` points at a server (for example
//! `postgres://postgres:secret@localhost:5432/postgres`).

use std::collections::BTreeMap;

use sqlx::Connection;
use trade_core::{
    ActionIntentStatus, ApprovalId, ApprovalRecord, ApprovalStatus, AsOfDate, AutonomyLevel,
    BudgetLimits, Completeness, CostEntry, DeliveryManifest, ExecError, GateError, HandoffPackage,
    IdempotencyKey, PreDispatchError, RiskTier, ShapeLevel, TaskId, TaskRecord, TaskState,
    TaskTypeConfig, TimeoutAction, UsdCents, WaitMetadata,
};
use trade_gate::{
    DispatchResult, GateLedger, GateOutcome, GateRequest, Tool, VerifiedGateTicket, run,
};

use super::*;

async fn store() -> Store {
    let Ok(base) = std::env::var("TRADE_TEST_PG_URL") else {
        return Store::connect(":memory:").await.unwrap();
    };
    sqlx::any::install_default_drivers();
    let name = new_id("t").to_lowercase().replace('-', "_");
    let mut admin = sqlx::AnyConnection::connect(&base).await.unwrap();
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&mut admin)
        .await
        .unwrap();
    let (server, _) = base.rsplit_once('/').unwrap();
    Store::connect(&format!("{server}/{name}")).await.unwrap()
}

fn config() -> TaskTypeConfig {
    TaskTypeConfig {
        task_type: "rebalance".into(),
        version: "1".into(),
        shape_level: ShapeLevel::MultiAgent,
        shape_rationale: "test".into(),
        autonomy_level: AutonomyLevel::BoundedAuto,
        config_admin_id: "admin".into(),
        allowed_tools: BTreeMap::from([("order".to_string(), RiskTier::R3)]),
        budget_limits: BudgetLimits::default(),
        done_criteria: vec!["weights_delivered".into()],
        waits: Default::default(),
        plan: Vec::new(),
        reader: Default::default(),
        reader_specialists: vec![],
    }
}

fn queued(id: &str) -> TaskRecord {
    TaskRecord::new_queued(
        TaskId::new(id),
        format!("trigger-{id}"),
        "rebalance",
        "1",
        "alice",
        "svc",
        "cron",
        vec!["US".into()],
    )
    .unwrap()
}

/// A registered task, already RUNNING.
async fn running(store: &Store, id: &str) -> TaskRecord {
    store.put_task_type(&config()).await.unwrap();
    let (mut task, created) = store.create_task(&queued(id), "test").await.unwrap();
    assert!(created);
    task.transition(TaskState::Running, store.now()).unwrap();
    store.save(&mut task, "start", "test").await.unwrap();
    task
}

/// The stored approval with bob's decision on it.
async fn decided(
    store: &Store,
    id: &ApprovalId,
    status: ApprovalStatus,
    note: Option<&str>,
) -> ApprovalRecord {
    ApprovalRecord {
        status,
        approver_id: Some("bob".into()),
        decision_note: note.map(str::to_string),
        ..store.approval(id).await.unwrap().unwrap()
    }
}

async fn reload(store: &Store, task: &TaskRecord) -> TaskRecord {
    store.task(&task.task_id).await.unwrap().unwrap()
}

/// An R3 tool whose executions follow a script, then succeed.
struct Order {
    script: std::cell::RefCell<Vec<Result<(), ExecError>>>,
}

impl Order {
    fn new(script: Vec<Result<(), ExecError>>) -> Self {
        Self {
            script: std::cell::RefCell::new(script.into_iter().rev().collect()),
        }
    }
}

impl Tool for Order {
    type Args = String;
    type Facts = ();

    fn name(&self) -> &str {
        "order"
    }
    fn min_tier(&self) -> RiskTier {
        RiskTier::R3
    }
    fn canonical_args(&self, args: &String) -> Result<String, PreDispatchError> {
        Ok(format!("\"{args}\""))
    }
    async fn load_facts(&self, _: &TaskRecord, _: &String) -> Result<(), GateError> {
        Ok(())
    }
    fn check(&self, _: &String, _: &TaskRecord, _: &()) -> Result<(), PreDispatchError> {
        Ok(())
    }
    async fn execute(
        &self,
        _: &VerifiedGateTicket,
        _: &TaskId,
        key: &IdempotencyKey,
        _: &String,
    ) -> Result<String, ExecError> {
        self.script.borrow_mut().pop().unwrap_or(Ok(()))?;
        Ok(format!("RCPT-{key}"))
    }
    async fn readback(&self, _: &String, _: &str) -> Result<(), String> {
        Ok(())
    }
}

fn order_request(task: &TaskRecord, key: &str) -> GateRequest<String> {
    GateRequest {
        task_id: task.task_id.clone(),
        target: "paper-account".into(),
        args: "buy AAPL 10%".into(),
        idempotency_key: IdempotencyKey::new(key),
        approval_id: None,
    }
}

/// Run the order through the gate until it waits for approval, then approve it as `bob`.
async fn approved_order(store: &Store, task: &TaskRecord, tool: &Order) -> GateRequest<String> {
    let mut req = order_request(task, "K1");
    let outcome = run(store, tool, &req).await.unwrap();
    let GateOutcome::NeedsApproval { approval_id, .. } = outcome else {
        panic!("expected an approval request, got {outcome:?}");
    };
    let mut task = reload(store, task).await;
    task.transition(TaskState::Running, store.now()).unwrap();
    let decision = decided(store, &approval_id, ApprovalStatus::Approved, None).await;
    store
        .decide_approval(&decision, &mut task, "bob", None)
        .await
        .unwrap();
    req.approval_id = Some(approval_id);
    req
}

#[tokio::test]
async fn foreign_keys_are_enforced() {
    let store = store().await;
    // The task type was never registered.
    assert!(store.create_task(&queued("T1"), "test").await.is_err());
}

/// An in-memory database lives in its one connection. A pool that retired that connection
/// (idle for ten minutes, or thirty minutes old, by default) would open a new, empty
/// database: a research task that read for 26 minutes then failed with "no such table".
#[tokio::test]
async fn the_connection_of_an_in_memory_database_is_never_retired() {
    let store = Store::connect(":memory:").await.unwrap();
    let options = store.pool.options();
    assert_eq!(options.get_max_connections(), 1);
    assert_eq!(options.get_idle_timeout(), None);
    assert_eq!(options.get_max_lifetime(), None);
}

#[tokio::test]
async fn intake_is_deduplicated_by_trigger_key() {
    let store = store().await;
    let first = running(&store, "T1").await;
    let mut again = queued("T2");
    again.idempotency_trigger_key = first.idempotency_trigger_key.clone();
    let (stored, created) = store.create_task(&again, "test").await.unwrap();
    assert!(!created);
    assert_eq!(stored.task_id, first.task_id);
}

#[tokio::test]
async fn task_type_versions_never_change() {
    let store = store().await;
    store.put_task_type(&config()).await.unwrap();
    store.put_task_type(&config()).await.unwrap();
    let mut edited = config();
    edited.budget_limits.max_turns = 99;
    assert!(store.put_task_type(&edited).await.is_err());
    edited.version = "2".into();
    store.put_task_type(&edited).await.unwrap();
    assert_eq!(
        store
            .task_type("rebalance", "2")
            .await
            .unwrap()
            .unwrap()
            .budget_limits
            .max_turns,
        99
    );
}

#[tokio::test]
async fn stale_copy_cannot_overwrite_a_newer_write() {
    let store = store().await;
    let task = running(&store, "T1").await;
    let mut first = task.clone();
    let mut stale = task.clone();
    first.turns_used = 5;
    store.save(&mut first, "first", "a").await.unwrap();
    stale.turns_used = 1;
    let err = store.save(&mut stale, "stale", "b").await.unwrap_err();
    assert!(matches!(err, GateError::Conflict(_)), "{err:?}");
    let stored = reload(&store, &task).await;
    assert_eq!((stored.turns_used, stored.version()), (5, first.version()));
}

#[tokio::test]
async fn approval_is_used_once_for_exactly_its_payload() {
    let store = store().await;
    let task = running(&store, "T1").await;
    let tool = Order::new(vec![]);
    let req = approved_order(&store, &task, &tool).await;
    let approval_id = req.approval_id.clone().unwrap();

    let outcome = run(&store, &tool, &req).await.unwrap();
    assert!(matches!(
        outcome,
        GateOutcome::Executed {
            replayed: false,
            ..
        }
    ));
    let approval = store.approval(&approval_id).await.unwrap().unwrap();
    assert_eq!(approval.status, ApprovalStatus::Consumed);
    let actions = store.actions(&task.task_id).await.unwrap();
    assert_eq!(actions[0].status, ActionIntentStatus::Verified);

    // The same request is a replay; a new action with the spent approval is refused.
    let again = run(&store, &tool, &req).await.unwrap();
    assert!(matches!(
        again,
        GateOutcome::Executed { replayed: true, .. }
    ));
    let mut other = req.clone();
    other.idempotency_key = IdempotencyKey::new("K2");
    assert_eq!(
        run(&store, &tool, &other).await.unwrap_err(),
        PreDispatchError::ApprovalAlreadyUsed(approval_id.to_string()).into()
    );

    let kinds: Vec<String> = store
        .events(&task.task_id)
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            "created",
            "update",
            "approval_requested",
            "approval_decided",
            "dispatched",
            "action_finished",
            "denied"
        ]
    );
}

#[tokio::test]
async fn a_rejection_after_the_gate_read_wins() {
    let store = store().await;
    let task = running(&store, "T1").await;
    let tool = Order::new(vec![]);
    let req = approved_order(&store, &task, &tool).await;
    let approval_id = req.approval_id.clone().unwrap();

    // The gate has read its context and decided...
    let ctx = store
        .load_context(&task.task_id, &req.idempotency_key, Some(&approval_id))
        .await
        .unwrap();
    // ...then the approver changes their mind. Here the step could be bypassed, so the
    // task keeps running.
    let mut fresh = reload(&store, &task).await;
    let decision = decided(
        &store,
        &approval_id,
        ApprovalStatus::Rejected,
        Some("changed my mind"),
    )
    .await;
    store
        .decide_approval(&decision, &mut fresh, "bob", None)
        .await
        .unwrap();
    let intent = trade_core::ActionIntentRecord {
        idempotency_key: req.idempotency_key.clone(),
        task_id: task.task_id.clone(),
        tool_name: "order".into(),
        target: req.target.clone(),
        args_json: "\"buy AAPL 10%\"".into(),
        payload_hash: ctx.approval.clone().unwrap().payload_hash,
        status: ActionIntentStatus::Dispatched,
        backend_receipt_id: None,
        readback_verified: false,
    };
    let err = store
        .begin_dispatch(&ctx.task, Some(&approval_id), &intent)
        .await
        .unwrap_err();
    assert!(matches!(err, GateError::Conflict(_)), "{err:?}");
    assert!(store.actions(&task.task_id).await.unwrap().is_empty());
    assert_eq!(
        store.approval(&approval_id).await.unwrap().unwrap().status,
        ApprovalStatus::Rejected
    );
    // Through the gate, the re-read sees the rejection and nothing is sent.
    assert_eq!(
        run(&store, &tool, &req).await.unwrap_err(),
        PreDispatchError::ApprovalRejected(approval_id.to_string()).into()
    );
}

#[tokio::test]
async fn unsent_action_returns_its_approval_and_unknown_one_freezes_the_task() {
    let store = store().await;
    let task = running(&store, "T1").await;
    let tool = Order::new(vec![
        Err(ExecError::NotSent("connection refused".into())),
        Err(ExecError::Unknown("timeout after send".into())),
    ]);
    let req = approved_order(&store, &task, &tool).await;
    let approval_id = req.approval_id.clone().unwrap();

    assert!(matches!(
        run(&store, &tool, &req).await,
        Err(GateError::NotSent(_))
    ));
    assert_eq!(
        store.approval(&approval_id).await.unwrap().unwrap().status,
        ApprovalStatus::Approved
    );

    // The retry uses the returned approval; this time the outcome is unknown.
    assert!(matches!(
        run(&store, &tool, &req).await,
        Err(GateError::PostDispatchUnknown { .. })
    ));
    let mut frozen = reload(&store, &task).await;
    assert_eq!(frozen.state().code(), "OUTCOME_UNKNOWN");
    assert_eq!(frozen.retries_used, 1);
    assert_eq!(store.unsettled_actions().await.unwrap().len(), 1);

    // Reconciliation finds the order went through.
    frozen.transition(TaskState::Running, store.now()).unwrap();
    let verified = DispatchResult::Verified {
        receipt_id: "RCPT-K1".into(),
    };
    store
        .reconcile(&req.idempotency_key, &verified, &mut frozen, "recovery")
        .await
        .unwrap();
    assert!(store.unsettled_actions().await.unwrap().is_empty());
    assert_eq!(reload(&store, &task).await.state(), &TaskState::Running);
}

/// An action belongs to the task that registered it. Another task can neither get it
/// replayed as its own result nor settle it, so it cannot hand back the first task's
/// approval either.
#[tokio::test]
async fn an_action_belongs_to_the_task_that_registered_it() {
    let store = store().await;
    let (mine, theirs) = (running(&store, "T1").await, running(&store, "T2").await);
    let tool = Order::new(vec![Err(ExecError::Unknown("timeout after send".into()))]);
    let req = approved_order(&store, &mine, &tool).await;
    let approval_id = req.approval_id.clone().unwrap();
    assert!(matches!(
        run(&store, &tool, &req).await,
        Err(GateError::PostDispatchUnknown { .. })
    ));

    // The same key from the other task is refused before anything else happens.
    let reused = run(&store, &tool, &order_request(&theirs, "K1")).await;
    assert!(
        matches!(
            reused,
            Err(GateError::PreDispatch(
                PreDispatchError::IdempotencyKeyReused(_)
            ))
        ),
        "{reused:?}"
    );
    // Nor can the other task settle it as never sent.
    let mut other = reload(&store, &theirs).await;
    let not_sent = DispatchResult::NotSent {
        detail: "claimed by another task".into(),
    };
    let err = store
        .reconcile(&req.idempotency_key, &not_sent, &mut other, "recovery")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not awaiting a result"), "{err}");
    assert_eq!(
        store.approval(&approval_id).await.unwrap().unwrap().status,
        ApprovalStatus::Consumed
    );
    assert_eq!(store.unsettled_actions().await.unwrap().len(), 1);
}

#[tokio::test]
async fn task_with_an_action_in_flight_cannot_be_cancelled() {
    let store = store().await;
    let task = running(&store, "T1").await;
    let tool = Order::new(vec![Err(ExecError::Unknown("timeout".into()))]);
    let req = approved_order(&store, &task, &tool).await;
    let _ = run(&store, &tool, &req).await;
    let mut frozen = reload(&store, &task).await;
    // Diagram 4a has no edge from OUTCOME_UNKNOWN to CANCELLED, and the store refuses a
    // cancel that sneaks past while the action is unsettled.
    frozen.transition(TaskState::Running, store.now()).unwrap();
    frozen
        .transition(
            TaskState::Cancelled {
                reason: "user".into(),
            },
            store.now(),
        )
        .unwrap();
    assert_eq!(
        store
            .save(&mut frozen, "cancel", "alice")
            .await
            .unwrap_err(),
        PreDispatchError::UnreconciledIntentExists("K1".into()).into()
    );
}

#[tokio::test]
async fn spend_limit_sees_every_cost_and_unit_economics_counts_ended_tasks_once() {
    let store = store().await;
    let cost = |cents, minutes| CostEntry {
        stage: "ACT".into(),
        category: "model".into(),
        amount: UsdCents::from_cents(cents),
        human_minutes: minutes,
        note: String::new(),
    };
    let now = store.now();
    let wait = || WaitMetadata::new("alice", now + 60, TimeoutAction::Complete).unwrap();

    // Completed, reopened, and completed again: one completed task.
    let mut done = running(&store, "T-DONE").await;
    store
        .record_cost(&done.task_id, &cost(300, 30.0))
        .await
        .unwrap();
    done = reload(&store, &done).await;
    assert_eq!(done.spend, UsdCents::from_cents(300));
    for state in [
        TaskState::Verifying,
        TaskState::Settling(wait()),
        TaskState::Completed,
        TaskState::Running,
        TaskState::Verifying,
        TaskState::Settling(wait()),
        TaskState::Completed,
    ] {
        done.transition(state, now).unwrap();
    }
    store.save(&mut done, "settled", "test").await.unwrap();

    let mut failed = running(&store, "T-FAIL").await;
    store
        .record_cost(&failed.task_id, &cost(100, 0.0))
        .await
        .unwrap();
    failed = reload(&store, &failed).await;
    failed
        .transition(TaskState::Failed { reason: "x".into() }, now)
        .unwrap();
    store.save(&mut failed, "failed", "test").await.unwrap();

    // Still running: counts in neither part.
    let open = running(&store, "T-OPEN").await;
    store
        .record_cost(&open.task_id, &cost(10_000, 600.0))
        .await
        .unwrap();

    let economics = store.unit_economics(6_000, None).await.unwrap();
    assert_eq!((economics.ended_tasks, economics.completed_tasks), (2, 1));
    assert_eq!(economics.api_and_tool_usd, 4.0);
    // $4 of spend plus 30 minutes at $60 an hour.
    assert_eq!(economics.cost_per_completed_task_usd, Some(34.0));
    // Of one task type: these are all rebalances, and there is no other type's to count.
    let rebalances = store
        .unit_economics(6_000, Some("rebalance"))
        .await
        .unwrap();
    assert_eq!(rebalances.all_in_cost_usd, economics.all_in_cost_usd);
    let research = store.unit_economics(6_000, Some("research")).await.unwrap();
    assert_eq!((research.ended_tasks, research.all_in_cost_usd), (0, 0.0));
}

#[tokio::test]
async fn expired_waits_are_found_by_deadline() {
    let store = store().await;
    let mut task = running(&store, "T1").await;
    let deadline = store.now() + 3_600;
    let wait = WaitMetadata::new("alice", deadline, TimeoutAction::HandOff).unwrap();
    task.transition(TaskState::AwaitingInput(wait), store.now())
        .unwrap();
    store.save(&mut task, "asked", "test").await.unwrap();

    assert!(store.due_waits(store.now()).await.unwrap().is_empty());
    store.advance_clock(3_601);
    let due = store.due_waits(store.now()).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(
        due[0].state().wait_meta().unwrap().deadline_epoch_s,
        deadline
    );
}

#[tokio::test]
async fn results_deliveries_and_handoffs_round_trip() {
    let store = store().await;
    let mut task = running(&store, "T1").await;
    let as_of = AsOfDate::new("2026-02-10").unwrap();
    let decision = trade_core::CommitteeDecision {
        ticker: "AAPL".into(),
        as_of_date: as_of.clone(),
        quant_base_score: 0.25,
        consensus_score: 0.3,
        dispersion: 0.1,
        hard_veto: false,
        veto_reasons: vec![],
        escalate_review: false,
        worker_outputs: vec![],
    };
    store
        .save_evaluations(&task.task_id, &[decision])
        .await
        .unwrap();
    assert_eq!(
        store.evaluations(&task.task_id).await.unwrap()[0].consensus_score,
        0.3
    );

    let manifest = DeliveryManifest {
        task_id: task.task_id.clone(),
        completeness: Completeness::Partial,
        criteria_results: BTreeMap::from([("weights_delivered".to_string(), true)]),
        assumptions: vec![],
        gaps: vec!["orders_not_placed".into()],
        total_spend: UsdCents::ZERO,
        next_owner: "alice".into(),
        draft_id: None,
        weights: BTreeMap::new(),
        report: None,
    };
    let now = store.now();
    task.transition(TaskState::Verifying, now).unwrap();
    task.transition(
        TaskState::Settling(WaitMetadata::new("alice", now + 60, TimeoutAction::Complete).unwrap()),
        now,
    )
    .unwrap();
    store.deliver(&manifest, &mut task, "test").await.unwrap();
    let stored = store.delivery(&task.task_id).await.unwrap().unwrap();
    assert_eq!(stored.gaps, manifest.gaps);

    let package = HandoffPackage {
        task_id: task.task_id.clone(),
        requester_id: "alice".into(),
        original_request: "rebalance".into(),
        trigger_reason: "settlement_disputed".into(),
        completed_actions: vec![],
        pending_actions: vec![],
        partial_weights: BTreeMap::new(),
    };
    task.transition(
        TaskState::HandedOff(
            WaitMetadata::new("carol", now + 60, TimeoutAction::Escalate).unwrap(),
        ),
        now,
    )
    .unwrap();
    store.hand_off(&package, &mut task, "test").await.unwrap();
    assert_eq!(
        store
            .handoff(&task.task_id)
            .await
            .unwrap()
            .unwrap()
            .trigger_reason,
        "settlement_disputed"
    );
    assert_eq!(reload(&store, &task).await.state().code(), "HANDED_OFF");
}

/// Diagram 6 ORGANIZE: a lesson is reviewed once. A task is shown the approved lessons of
/// its own type that were reviewed before it began and come from a task of a date no later
/// than its own, the latest review first; a rejected lesson is kept and shown to no task.
#[tokio::test]
async fn a_lesson_is_reviewed_once_and_shown_only_where_it_may_be() {
    let store = store().await;
    running(&store, "T1").await;
    let research = TaskTypeConfig {
        task_type: "research".into(),
        ..config()
    };
    store.put_task_type(&research).await.unwrap();
    let queued_research = TaskRecord::new_queued(
        TaskId::new("R1"),
        "trigger-R1",
        "research",
        "1",
        "alice",
        "svc",
        "cron",
        vec!["US".into()],
    )
    .unwrap();
    store.create_task(&queued_research, "test").await.unwrap();
    let lesson = |id: &str, task: &str, as_of: Option<&str>| MemoryItem {
        memory_id: id.into(),
        source_task_id: task.into(),
        summary: format!("lesson {id}"),
        status: PENDING_REVIEW.into(),
        reviewed_by: None,
        reviewed_epoch_s: None,
        review_note: None,
        as_of_date: as_of.map(String::from),
    };
    for (id, task, as_of) in [
        ("MEM-T1-0", "T1", Some("2026-02-10")),
        ("MEM-T1-1", "T1", Some("2026-02-10")),
        ("MEM-R1-0", "R1", Some("2026-02-10")),
        // Written before lessons kept their date: shown to a task of any date.
        ("MEM-R1-1", "R1", None),
    ] {
        store.add_memory(&lesson(id, task, as_of)).await.unwrap();
    }
    let ids = |shown: Vec<MemoryItem>| -> Vec<String> {
        shown.into_iter().map(|m| m.memory_id).collect()
    };
    let start = store.now();
    assert!(
        ids(store
            .lessons("rebalance", start, "2026-12-31")
            .await
            .unwrap())
        .is_empty()
    );

    let reviewed = store.review_memory("MEM-T1-0", APPROVED, "bob", Some("a note"));
    assert!(reviewed.await.unwrap());
    let again = store.review_memory("MEM-T1-0", REJECTED, "carol", None);
    assert!(!again.await.unwrap(), "a lesson is reviewed once");
    assert!(
        !store
            .review_memory("MEM-none", APPROVED, "bob", None)
            .await
            .unwrap()
    );
    let kept = store.memory("MEM-T1-0").await.unwrap().unwrap();
    assert_eq!(
        (
            kept.status.as_str(),
            kept.reviewed_by.as_deref(),
            kept.review_note.as_deref()
        ),
        (APPROVED, Some("bob"), Some("a note"))
    );
    assert_eq!(kept.reviewed_epoch_s, Some(start));
    assert_eq!(kept.as_of_date.as_deref(), Some("2026-02-10"));
    assert!(
        store
            .review_memory("MEM-T1-1", REJECTED, "bob", None)
            .await
            .unwrap()
    );
    assert!(
        store
            .review_memory("MEM-R1-0", APPROVED, "bob", None)
            .await
            .unwrap()
    );
    store.advance_clock(10);
    assert!(
        store
            .review_memory("MEM-R1-1", APPROVED, "bob", None)
            .await
            .unwrap()
    );
    let later = store.now();

    // Of its own type, approved, reviewed before the task began, of no later a date.
    let shown = |task_type: &'static str, by: i64, as_of: &'static str| {
        let store = store.clone();
        async move { ids(store.lessons(task_type, by, as_of).await.unwrap()) }
    };
    assert_eq!(shown("rebalance", later, "2026-02-10").await, ["MEM-T1-0"]);
    assert!(shown("rebalance", start - 1, "2026-02-10").await.is_empty());
    assert!(shown("rebalance", later, "2026-02-09").await.is_empty());
    assert_eq!(
        shown("research", later, "2026-03-01").await,
        ["MEM-R1-1", "MEM-R1-0"]
    );
    assert_eq!(shown("research", start, "2026-03-01").await, ["MEM-R1-0"]);
    assert_eq!(shown("research", later, "2026-02-09").await, ["MEM-R1-1"]);
    assert_eq!(store.memories(Some(REJECTED)).await.unwrap().len(), 1);
    assert_eq!(store.memories(None).await.unwrap().len(), 4);

    // The workbench lists and counts one task type at a time.
    let (listed, total) = store
        .task_page(None, None, Some("research"), 50, 0)
        .await
        .unwrap();
    assert_eq!((total, listed[0].task_id.as_str()), (1, "R1"));
    let (_, all) = store.task_page(None, None, None, 50, 0).await.unwrap();
    assert_eq!(all, 2);
    let (by_state, _) = store.status_counts(Some("research")).await.unwrap();
    assert_eq!(by_state, BTreeMap::from([("QUEUED".to_string(), 1)]));
    let (by_state, _) = store.status_counts(None).await.unwrap();
    assert_eq!(by_state.values().sum::<i64>(), 2);
}

/// FRAME writes the task, its contract and its plan together or not at all: a copy of the
/// task that went stale writes nothing, and a task's contract is pinned once.
#[tokio::test]
async fn a_contract_is_pinned_with_its_plan_in_one_step() {
    let store = store().await;
    store.put_task_type(&config()).await.unwrap();
    let (task, _) = store.create_task(&queued("T1"), "test").await.unwrap();
    let contract = trade_core::TaskContract {
        task_id: task.task_id.clone(),
        goal: "rebalance".into(),
        as_of_date: AsOfDate::new("2026-02-10").unwrap(),
        universe_markets: vec!["US".into()],
        portfolio_capital: UsdCents::from_cents(100_000_000),
        max_positions: 3,
        expected_outputs: vec!["rebalance_draft".into()],
        done_checks: vec!["citations_pit_valid".into()],
        assumptions: vec![],
        irreversible_steps_deferred: true,
    };
    let step = trade_core::PlanStep {
        id: "draft".into(),
        tool: "create_rebalance_draft".into(),
        depends_on: vec![],
        skippable: false,
        skipped: false,
    };
    let plan = trade_core::Plan::new(vec![step]).unwrap();

    // Someone else moved the task on after this copy was read.
    let mut stale = task.clone();
    let mut newer = task.clone();
    newer.turns_used = 1;
    store.save(&mut newer, "moved on", "other").await.unwrap();
    stale.transition(TaskState::Running, store.now()).unwrap();
    let err = store
        .pin_contract(&contract, &plan, &mut stale, "frame")
        .await;
    assert!(matches!(err, Err(GateError::Conflict(_))), "{err:?}");
    assert!(store.contract(&task.task_id).await.unwrap().is_none());
    assert!(store.plan(&task.task_id).await.unwrap().is_none());

    newer.transition(TaskState::Running, store.now()).unwrap();
    store
        .pin_contract(&contract, &plan, &mut newer, "frame")
        .await
        .unwrap();
    assert_eq!(
        store.contract(&task.task_id).await.unwrap(),
        Some(contract.clone())
    );
    assert_eq!(store.plan(&task.task_id).await.unwrap(), Some(plan.clone()));
    let stored = reload(&store, &newer).await;
    assert_eq!(stored.state().code(), "RUNNING");

    // A second contract for the same task is refused whole: the version does not move.
    let again = store
        .pin_contract(&contract, &plan, &mut newer, "frame")
        .await;
    assert!(again.is_err());
    assert_eq!(reload(&store, &newer).await.version(), stored.version());
}
