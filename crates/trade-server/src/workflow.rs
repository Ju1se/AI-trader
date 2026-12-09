//! The use cases of Diagram 0, one function per step.
//!
//! Every use case reads what it needs from the store, decides, and writes back guarded by
//! the task's version. Nothing keeps a task in memory between steps, so any step can be
//! retried after a crash or a conflict. `advance` drives a task as far as it can go without
//! a person: research, the gated draft, the gated orders, then verification and delivery.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use trade_adapters::{FixtureMarket, PaperBroker, ScopedView};
use trade_core::{
    ActionIntentRecord, ActionIntentStatus, ApprovalId, ApprovalRecord, ApprovalStatus, AsOfDate,
    CommitteeDecision, Completeness, CostEntry, DeliveryManifest, GateError, HandoffPackage,
    IdempotencyKey, PitMarketSource, PitSecuritySnapshot, Plan, PortfolioActionPayload,
    PreDispatchError, ReaderKind, ResearchReport, RiskTier, SchemaError, TaskContract, TaskId,
    TaskRecord, TaskState, TaskTypeConfig, TimeoutAction, TransitionError, UsdCents, WaitMetadata,
    detect_prompt_injection, sha256_hex,
};
use trade_gate::{DispatchResult, GRANTABLE_LIMITS, GateOutcome, GateRequest, run, used_up_limit};
use trade_quant::{QuantSecurityResult, score_pit_universe};
use trade_research::{
    NO_MODEL_READING, ReadBy, TargetPortfolio, candidates, omissions, research_report, review,
};
use trade_store::{APPROVED, MemoryItem, PENDING_REVIEW, REJECTED, Store};

use crate::agent::{AgentModel, cents_up};
use crate::config::Strategy;
use crate::reader::{ReadStats, ReaderModel};
use crate::tools::{
    CreateDraft, DRAFT_TOOL, ORDER_TOOL, READ_FILINGS, READ_MARKET, ReadPit, SubmitOrders,
    action_key, done_steps, invalid_citations, limit_breaches, unofficial_citations,
};

/// The task type a request gets when it names none.
pub const REBALANCE: &str = "value_committee_rebalance";
/// Research only: a report, with no draft and no orders.
pub const RESEARCH: &str = "equity_research";

/// The done criteria the verifier knows how to check. A task type that names another is
/// refused when the harness starts.
const CITATIONS: &str = "citations_pit_valid";
const OFFICIAL: &str = "official_sources_only";
const HOLDINGS: &str = "no_vetoed_holdings";
const CONSTRAINTS: &str = "portfolio_constraints_valid";
const ACTIONS: &str = "executed_actions_readback_verified";
const CRITERIA: [&str; 5] = [CITATIONS, OFFICIAL, HOLDINGS, CONSTRAINTS, ACTIONS];
/// The most a reviewer adds to a lesson.
const NOTE_CHARS: usize = 400;
/// The tools a plan step may use: the fixed rules know how to run each.
const PLAN_TOOLS: [&str; 4] = [READ_MARKET, READ_FILINGS, DRAFT_TOOL, ORDER_TOOL];

/// `advance` stops after this many rounds; every round either changes the task or returns.
const MAX_ROUNDS: usize = 64;

/// The identity the task's tools act as, separate from whoever asked.
const ACTING_PRINCIPAL: &str = "quant_research_svc";

/// A new task as the outside asks for it: the API's request body, the command line, a
/// test. FRAME fills in the strategy's markets and position count; a missing date or
/// capital stays missing, and FRAME asks the requester for it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRequest {
    /// `equity_research` for a report alone; the rebalance when absent.
    #[serde(default)]
    pub task_type: Option<String>,
    pub goal: String,
    pub as_of_date: Option<String>,
    pub markets: Option<Vec<String>>,
    pub portfolio_capital_usd: Option<f64>,
    pub max_positions: Option<usize>,
    /// May the task finish without its orders if their approval is refused?
    #[serde(default = "yes")]
    pub orders_optional: bool,
    /// The trigger's own ID, for deduplication. Derived from the request when absent.
    pub trigger_key: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq)]
pub enum Framing {
    Ready(TaskContract),
    /// The request was ambiguous; the requester was asked these questions.
    NeedsInput(Vec<String>),
}

/// Where `advance` stopped.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    NeedsApproval {
        approval_id: ApprovalId,
        tool: String,
    },
    /// The gate refused the proposed action. The reason is data for the next proposal.
    Denied(String),
    /// Verified and delivered; SETTLING until confirmed or the settlement window closes.
    Delivered(DeliveryManifest),
    /// A person owns the task now.
    HandedOff(String),
    /// Nothing to do until someone acts; the task is in this state.
    Waiting(&'static str),
}

/// Result of checking the done criteria against stored facts only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    pub criteria: BTreeMap<String, bool>,
    pub gaps: Vec<String>,
}

impl Verification {
    pub fn passed(&self) -> bool {
        self.criteria.values().all(|ok| *ok)
    }

    /// A check of a criterion the task type does not ask for records nothing.
    fn fail(&mut self, criterion: &str, gap: impl Into<String>) {
        if let Some(ok) = self.criteria.get_mut(criterion) {
            *ok = false;
            self.gaps.push(gap.into());
        }
    }
}

pub struct Harness {
    pub store: Store,
    pub market: FixtureMarket,
    pub broker: PaperBroker,
    pub strategy: Strategy,
    /// The rebalance, in the version new tasks start with.
    pub task_type: TaskTypeConfig,
    /// Every task type by name, in the version new tasks start with.
    pub task_types: BTreeMap<String, TaskTypeConfig>,
    /// The broker credential, held here and never given to workers or models.
    broker_api_key: Option<String>,
    /// The model that proposes each action. Without one, ACT follows fixed rules.
    pub agent: Option<AgentModel>,
    /// The model that reads for the specialists of a task type that asks for one.
    pub reader: Option<ReaderModel>,
    /// One turn a task: whoever advances it holds its turn (see [`Harness::advance`]).
    turns: Mutex<BTreeMap<TaskId, Turn>>,
    /// What the reader's round took for each task researched in this process, for the
    /// record: the cost entry holds the same as words.
    rounds: Mutex<BTreeMap<TaskId, ReadStats>>,
}

type Turn = Arc<tokio::sync::Mutex<()>>;

fn not_now(task: &TaskRecord, to: &'static str) -> GateError {
    TransitionError {
        from: task.state().code(),
        to,
    }
    .into()
}

/// The paper broker's credential in demos and tests. Paper money only.
pub const PAPER_BROKER_KEY: &str = "paper-broker-demo-key";

impl Harness {
    /// Everything from the repository layout: `config/strategy.toml`,
    /// `config/task_types/*.toml`, `fixtures/market.json`, and the database at `db_url`.
    /// Then settle whatever a previous run left in flight.
    pub async fn open(root: &std::path::Path, db_url: &str) -> Result<Self, String> {
        let strategy = Strategy::load(root.join("config/strategy.toml"))?;
        let task_types = crate::config::load_task_types(root.join("config/task_types"))?;
        let market = FixtureMarket::load(root.join("fixtures/market.json"))?;
        let store = Store::connect(db_url).await.map_err(|e| e.to_string())?;
        let broker = PaperBroker::new(PAPER_BROKER_KEY);
        let key = Some(PAPER_BROKER_KEY.to_string());
        let harness = Self::new(store, market, broker, key, strategy, task_types)
            .await
            .map_err(|e| e.to_string())?;
        harness.recover().await.map_err(|e| e.to_string())?;
        Ok(harness)
    }

    /// Register the task types and seed the agents' starting calibration if the store has
    /// none yet.
    pub async fn new(
        store: Store,
        market: FixtureMarket,
        broker: PaperBroker,
        broker_api_key: Option<String>,
        strategy: Strategy,
        task_types: Vec<TaskTypeConfig>,
    ) -> Result<Self, GateError> {
        let task_types: BTreeMap<String, TaskTypeConfig> = task_types
            .into_iter()
            .map(|t| (t.task_type.clone(), t))
            .collect();
        let task_type = (task_types.get(REBALANCE).cloned())
            .ok_or_else(|| GateError::not_found("task_type", REBALANCE))?;
        // A task type names specialists, plan tools and done criteria: only ones there are,
        // so that a misspelt name stops the start, not a task halfway.
        let known = strategy.specialists.readers().map(|(name, _)| name);
        for config in task_types.values() {
            let odd = |names: Vec<&str>, known: &[&str]| {
                (names.into_iter())
                    .find(|name| !known.contains(name))
                    .map(str::to_string)
            };
            let names = [
                (
                    "reader_specialists",
                    odd(
                        config
                            .reader_specialists
                            .iter()
                            .map(String::as_str)
                            .collect(),
                        &known,
                    ),
                ),
                (
                    "a plan step's tool",
                    odd(
                        config.plan.iter().map(|s| s.tool.as_str()).collect(),
                        &PLAN_TOOLS,
                    ),
                ),
                (
                    "done_criteria",
                    odd(
                        config.done_criteria.iter().map(String::as_str).collect(),
                        &CRITERIA,
                    ),
                ),
            ];
            if let Some((field, Some(name))) = names.into_iter().find(|(_, odd)| odd.is_some()) {
                let what = format!(
                    "{}: {field} names {name:?}, which is none",
                    config.task_type
                );
                return Err(SchemaError(what).into());
            }
        }
        // Registered only once every name in them holds.
        for config in task_types.values() {
            store.put_task_type(config).await?;
        }
        if store.calibrations().await?.is_empty() {
            for (agent, confidence) in market.seed_calibrations() {
                store.set_calibration(agent, *confidence, 0.0).await?;
            }
        }
        Ok(Self {
            store,
            market,
            broker,
            strategy,
            task_type,
            task_types,
            broker_api_key,
            agent: None,
            reader: None,
            turns: Mutex::default(),
            rounds: Mutex::default(),
        })
    }

    /// What the reader's round of this task took, if a model read for it in this process.
    pub fn reading_round(&self, task_id: &TaskId) -> Option<ReadStats> {
        let rounds = self.rounds.lock().unwrap_or_else(PoisonError::into_inner);
        rounds.get(task_id).cloned()
    }

    pub fn draft_tool(&self) -> CreateDraft {
        CreateDraft {
            store: self.store.clone(),
            market: self.market.clone(),
            committee: self.strategy.committee.clone(),
        }
    }

    pub fn read_tool(&self, name: &'static str) -> ReadPit {
        ReadPit {
            name,
            store: self.store.clone(),
            market: self.market.clone(),
        }
    }

    pub fn order_tool(&self) -> SubmitOrders {
        SubmitOrders {
            store: self.store.clone(),
            market: self.market.clone(),
            committee: self.strategy.committee.clone(),
            broker: self.broker.clone(),
            api_key: self.broker_api_key.clone(),
        }
    }

    pub async fn task(&self, task_id: &TaskId) -> Result<TaskRecord, GateError> {
        self.store
            .task(task_id)
            .await?
            .ok_or_else(|| GateError::not_found("task", task_id))
    }

    /// Let `agent` propose every action from now on.
    pub fn with_agent(mut self, agent: AgentModel) -> Self {
        self.agent = Some(agent);
        self
    }

    /// Let `reader` read for the specialists of task types that read with a model.
    pub fn with_reader(mut self, reader: ReaderModel) -> Self {
        self.reader = Some(reader);
        self
    }

    pub(crate) async fn contract(&self, task_id: &TaskId) -> Result<TaskContract, GateError> {
        self.store
            .contract(task_id)
            .await?
            .ok_or_else(|| GateError::not_found("contract", task_id))
    }

    pub(crate) async fn config_of(&self, task: &TaskRecord) -> Result<TaskTypeConfig, GateError> {
        self.store
            .task_type(&task.task_type, &task.config_version)
            .await?
            .ok_or_else(|| GateError::not_found("task_type", &task.config_version))
    }

    // ---- ADMIT and FRAME -------------------------------------------------------------

    /// ADMIT, then FRAME. The same trigger always gives the same task, framed once. A task
    /// still in the queue was never framed, because an earlier try stopped part-way, so
    /// this try frames it. Returns the task as it is afterwards, and whether it is new.
    pub async fn start(
        &self,
        requester: &str,
        source: &str,
        req: &TaskRequest,
    ) -> Result<(TaskRecord, bool), GateError> {
        // No task is created for a request that could never be pinned.
        trade_core::require_non_empty(&req.goal, "goal")?;
        let name = req.task_type.as_deref().unwrap_or(REBALANCE);
        let config =
            (self.task_types.get(name)).ok_or_else(|| GateError::not_found("task_type", name))?;
        let trigger_key = match &req.trigger_key {
            Some(key) => key.clone(),
            None => {
                let basis = serde_json::to_string(&(requester, req))
                    .map_err(|e| GateError::Storage(e.to_string()))?;
                format!("{source}:{}", &sha256_hex(basis.as_bytes())[..16])
            }
        };
        let (task, created) = (self.admit_as(&trigger_key, requester, source, config)).await?;
        if matches!(task.state(), TaskState::Queued) {
            self.frame(&task.task_id, req).await?;
        }
        Ok((self.task(&task.task_id).await?, created))
    }

    /// A complete rebalance request for `as_of`, with the strategy's capital.
    pub fn rebalance_request(&self, as_of: &str) -> TaskRequest {
        TaskRequest {
            task_type: None,
            goal: format!("Point-in-time value and quality rebalance for {as_of}"),
            as_of_date: Some(as_of.into()),
            markets: None,
            portfolio_capital_usd: Some(self.strategy.research.portfolio_capital.to_dollars()),
            max_positions: None,
            orders_optional: true,
            trigger_key: None,
        }
    }

    /// The same research for `as_of`, delivered as a report: nothing is drafted or placed.
    pub fn research_request(&self, as_of: &str) -> TaskRequest {
        TaskRequest {
            task_type: Some(RESEARCH.into()),
            goal: format!("Point-in-time value and quality research for {as_of}"),
            ..self.rebalance_request(as_of)
        }
    }

    /// ADMIT a rebalance: create the task, or return the one this trigger already created.
    /// The same key always gives the same task.
    pub async fn admit(
        &self,
        trigger_key: &str,
        requester: &str,
        source: &str,
    ) -> Result<(TaskRecord, bool), GateError> {
        (self.admit_as(trigger_key, requester, source, &self.task_type)).await
    }

    async fn admit_as(
        &self,
        trigger_key: &str,
        requester: &str,
        source: &str,
        config: &TaskTypeConfig,
    ) -> Result<(TaskRecord, bool), GateError> {
        let id = format!("TASK-{}", &sha256_hex(trigger_key.as_bytes())[..10]);
        let task = TaskRecord::new_queued(
            TaskId::new(id),
            trigger_key,
            &config.task_type,
            &config.version,
            requester,
            ACTING_PRINCIPAL,
            source,
            self.strategy.markets.clone(),
        )?;
        self.store.create_task(&task, source).await
    }

    /// FRAME: pin the task contract, or ask the requester when the request is ambiguous.
    /// Also takes the answer to an earlier question.
    pub async fn frame(&self, task_id: &TaskId, req: &TaskRequest) -> Result<Framing, GateError> {
        let mut task = self.task(task_id).await?;
        if !matches!(
            task.state(),
            TaskState::Queued | TaskState::AwaitingInput(_)
        ) {
            return Err(not_now(&task, "RUNNING"));
        }
        let config = self.config_of(&task).await?;
        let now = self.store.now();
        let research = &self.strategy.research;
        let markets = (req.markets.clone()).unwrap_or_else(|| self.strategy.markets.clone());
        let max_positions = req.max_positions.unwrap_or(research.max_positions);
        let capital = req.portfolio_capital_usd.map(UsdCents::from_dollars);
        let mut questions = Vec::new();
        let as_of = match req.as_of_date.as_deref().map(str::trim) {
            None | Some("") => {
                questions.push("missing_as_of_date");
                None
            }
            Some(raw) => AsOfDate::new(raw)
                .inspect_err(|_| questions.push("invalid_as_of_date"))
                .ok(),
        };
        if capital.is_none_or(|c| c.cents() <= 0) {
            questions.push("missing_or_non_positive_capital");
        }
        if markets.is_empty() {
            questions.push("empty_universe_markets");
        } else if markets.iter().any(|m| !task.authorized_markets.contains(m)) {
            questions.push("market_outside_authorized_scope");
        }
        if max_positions == 0 {
            questions.push("max_positions_must_be_positive");
        }

        task.transition(TaskState::Running, now)?;
        let (Some(as_of_date), Some(portfolio_capital), true) =
            (as_of, capital, questions.is_empty())
        else {
            let deadline = now + config.waits.input_ttl_s;
            let wait = WaitMetadata::new(&task.requester_id, deadline, TimeoutAction::HandOff)?;
            task.transition(TaskState::AwaitingInput(wait), now)?;
            let reason = format!("needs_input:{}", questions.join(","));
            self.store.save(&mut task, &reason, "frame").await?;
            return Ok(Framing::NeedsInput(
                questions.iter().map(|q| q.to_string()).collect(),
            ));
        };
        let contract = TaskContract {
            task_id: task.task_id.clone(),
            goal: req.goal.clone(),
            as_of_date,
            universe_markets: markets,
            portfolio_capital,
            max_positions,
            expected_outputs: vec![
                "quant_ranking".into(),
                "committee_decisions".into(),
                if config.writes() {
                    "rebalance_draft"
                } else {
                    "research_report"
                }
                .into(),
                "delivery_manifest".into(),
            ],
            done_checks: config.done_criteria.clone(),
            // What the data's builder states about it; the code claims nothing itself.
            assumptions: self.market.assumptions(),
            irreversible_steps_deferred: req.orders_optional,
        };
        let plan = new_plan(&config, &contract)?;
        self.store
            .pin_contract(&contract, &plan, &mut task, "frame")
            .await?;
        Ok(Framing::Ready(contract))
    }

    // ---- The execution loop ------------------------------------------------------------

    /// Drive the task until it needs a person or is delivered. Each round reads the task
    /// again, so this is safe to call at any time, any number of times. A task is advanced
    /// by one caller at a time: a second one waits its turn and then finds what the first
    /// left. Two at once would not place an order twice, but both would run the research.
    /// The turns are this process's own; several servers on one database are not supported.
    pub async fn advance(&self, task_id: &TaskId) -> Result<Step, GateError> {
        let turn = self.turn_of(task_id);
        let step = {
            let _held = turn.lock().await;
            self.advance_in_turn(task_id).await
        };
        self.give_back(task_id, turn);
        step
    }

    /// `advance`, unless someone is advancing the task already: then `None`, at once.
    pub async fn advance_if_idle(&self, task_id: &TaskId) -> Option<Result<Step, GateError>> {
        let turn = self.turn_of(task_id);
        let step = match turn.try_lock() {
            Ok(_held) => Some(self.advance_in_turn(task_id).await),
            Err(_) => None,
        };
        self.give_back(task_id, turn);
        step
    }

    fn turn_of(&self, task_id: &TaskId) -> Turn {
        let mut turns = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
        turns.entry(task_id.clone()).or_default().clone()
    }

    /// Forget the task's turn once nobody holds it or waits for it.
    fn give_back(&self, task_id: &TaskId, turn: Turn) {
        let mut turns = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
        // This one and the table's: nobody else has it.
        if Arc::strong_count(&turn) == 2 {
            turns.remove(task_id);
        }
    }

    async fn advance_in_turn(&self, task_id: &TaskId) -> Result<Step, GateError> {
        for _ in 0..MAX_ROUNDS {
            let task = self.task(task_id).await?;
            let step = match task.state() {
                TaskState::Running => match &self.agent {
                    Some(agent) => self.act_with_model(task, agent).await?,
                    None => self.act(task).await?,
                },
                TaskState::OutcomeUnknown { .. } => {
                    if self.reconcile(task_id).await? {
                        None
                    } else {
                        Some(
                            self.hand_off(task_id, "outcome_unknown_after_reconciliation")
                                .await?,
                        )
                    }
                }
                // Anything else waits for a person, a budget decision included.
                other => Some(Step::Waiting(other.code())),
            };
            if let Some(step) = step {
                return Ok(step);
            }
        }
        Err(GateError::Conflict(format!(
            "task {task_id} did not settle"
        )))
    }

    /// One round of ACT: research once, then the draft, then the orders, then CLOSE.
    /// `None` means something changed and the loop should look again.
    async fn act(&self, mut task: TaskRecord) -> Result<Option<Step>, GateError> {
        if let Some(approval) = self.approved(&task.task_id).await? {
            let tool = approval.tool_name.clone();
            let result = self.send(&approved_request(&approval)?, &tool).await;
            return gated(result, &tool, true);
        }
        let contract = self.contract(&task.task_id).await?;
        let plan = self.plan_of(&task, &contract).await?;
        let done = self.progress(&task.task_id, &plan).await?;
        let Some(step) = plan.next_ready(&done) else {
            return self.close(task).await;
        };
        let request = match step.tool.as_str() {
            DRAFT_TOOL => {
                CreateDraft::request(&task.task_id, self.proposal(&task.task_id).await?.0)
            }
            ORDER_TOOL => {
                let draft = self.store.latest_draft(&task.task_id).await?;
                SubmitOrders::request(
                    &contract,
                    draft.ok_or_else(|| GateError::not_found("draft", &task.task_id))?,
                )
            }
            // The research step: the fixed rules read and score the universe themselves.
            READ_MARKET | READ_FILINGS => {
                self.research(&mut task, &contract).await?;
                return Ok(None);
            }
            other => return Err(SchemaError(format!("no step runs {other}")).into()),
        };
        gated(self.send(&request, &step.tool).await, &step.tool, true)
    }

    /// The plan in force. A task framed before plans existed gets its version 1 now.
    pub(crate) async fn plan_of(
        &self,
        task: &TaskRecord,
        contract: &TaskContract,
    ) -> Result<Plan, GateError> {
        if let Some(plan) = self.store.plan(&task.task_id).await? {
            return Ok(plan);
        }
        let plan = new_plan(&self.config_of(task).await?, contract)?;
        self.store.save_plan(&task.task_id, &plan, "framed").await?;
        Ok(plan)
    }

    /// The steps of `plan` already done, from stored facts.
    pub(crate) async fn progress(
        &self,
        task_id: &TaskId,
        plan: &Plan,
    ) -> Result<BTreeSet<String>, GateError> {
        let researched = !self.store.evaluations(task_id).await?.is_empty();
        Ok(done_steps(
            plan,
            researched,
            &self.store.actions(task_id).await?,
        ))
    }

    /// The approval a person gave and the gate has not used yet, if any.
    pub(crate) async fn approved(
        &self,
        task_id: &TaskId,
    ) -> Result<Option<ApprovalRecord>, GateError> {
        let approvals = self.store.task_approvals(task_id).await?;
        Ok(approvals
            .into_iter()
            .find(|a| a.status == ApprovalStatus::Approved))
    }

    /// A write through the gate. A fresh broker fill also books its cost.
    pub(crate) async fn send(
        &self,
        request: &GateRequest<PortfolioActionPayload>,
        tool: &str,
    ) -> Result<GateOutcome, GateError> {
        if tool != ORDER_TOOL {
            return run(&self.store, &self.draft_tool(), request).await;
        }
        let result = run(&self.store, &self.order_tool(), request).await;
        if let Ok(GateOutcome::Executed {
            receipt_id,
            replayed: false,
            ..
        }) = &result
        {
            let cost = CostEntry::new("ACT", "broker", UsdCents::from_cents(1), receipt_id);
            self.store.record_cost(&request.task_id, &cost).await?;
        }
        result
    }

    /// The quant screen on the contract's date: what was public then, scored. Pure and
    /// free, so it is recomputed rather than stored.
    pub(crate) fn screen(
        &self,
        contract: &TaskContract,
    ) -> Result<(Vec<PitSecuritySnapshot>, Vec<QuantSecurityResult>), GateError> {
        let snapshots = self
            .market
            .get_pit_snapshot(&contract.as_of_date, &contract.universe_markets)
            .map_err(GateError::External)?;
        let quant = score_pit_universe(&snapshots, &contract.as_of_date, &self.strategy.factors);
        Ok((snapshots, quant))
    }

    /// RETRIEVE, DELEGATE and the committee: the specialists examine the best candidates
    /// (plus the audited ones) through a read-only view, and the committee's results are
    /// stored before any write tool may run.
    pub(crate) async fn research(
        &self,
        task: &mut TaskRecord,
        contract: &TaskContract,
    ) -> Result<(), GateError> {
        let (params, strategy) = (&self.strategy.research, &self.strategy);
        let (snapshots, quant) = self.screen(contract)?;
        let examine = candidates(&quant, params.max_candidates, &params.audit_tickers);
        let view = self.specialist_view(task).await?;
        let as_of = &contract.as_of_date;
        // Diagram 2 ROUTE: a task type that reads with a model has it read first; the
        // formulas then run on what the code checked.
        let config = self.config_of(task).await?;
        let reader = match (config.reader, &self.reader) {
            (ReaderKind::Keywords, _) | (_, None) => None,
            (kind, Some(reader)) => Some((kind == ReaderKind::ModelNegatives, reader)),
        };
        let read = match reader {
            Some((negatives_only, reader)) => {
                // Diagram 4: the task's limits hold inside the round too. A round is up to
                // three replies a company, each of which may take minutes or cost money;
                // once the spend or the running time is used up, the keywords read the rest.
                let limit_reached = |stats: &ReadStats| {
                    let mut so_far = task.clone();
                    let spent = so_far.spend.cents() + cents_up(stats.usd).cents();
                    so_far.spend = UsdCents::from_cents(spent);
                    used_up_limit(&so_far, &config, self.store.now(), false).map(str::to_string)
                };
                let specialists = (&strategy.specialists, &config.reader_specialists[..]);
                let round = reader.read_all(
                    specialists,
                    &view,
                    as_of,
                    &examine,
                    negatives_only,
                    &limit_reached,
                );
                Some(round.await.map_err(GateError::External)?)
            }
            None => None,
        };
        let panel = (&strategy.specialists, &strategy.committee);
        let readings = read.as_ref().map(|(readings, _)| readings);
        let decisions = review(
            (&quant, &snapshots),
            &examine,
            &view,
            as_of,
            panel,
            readings,
        )?;
        if let Some((_, stats)) = &read {
            let mut rounds = self.rounds.lock().unwrap_or_else(PoisonError::into_inner);
            rounds.insert(task.task_id.clone(), stats.clone());
        }
        match &read {
            // The model is metered: one entry for the round, rounded up once.
            Some((_, stats)) if stats.replies > 0 => {
                let seconds: f64 = stats.seconds.iter().sum();
                let note = format!(
                    "{}: {} replies, {} kept from before, {} read by the keywords, {seconds:.0} s",
                    readings.map_or("", |r| r.model.as_str()),
                    stats.replies,
                    stats.cached,
                    stats.not_read
                );
                let cost = CostEntry::new("FRAME", "reader", cents_up(stats.usd), note);
                self.store.record_cost(&task.task_id, &cost).await?;
            }
            Some(_) => {}
            // The keyword specialists are not metered: a set cost for each one examined.
            None => {
                for &ticker in &examine {
                    let cost = CostEntry::new("FRAME", "specialists", params.worker_cost, ticker);
                    self.store.record_cost(&task.task_id, &cost).await?;
                }
            }
        }
        self.store
            .save_evaluations(&task.task_id, &decisions)
            .await?;
        // Recording costs updated the task; read it again before saving. A round of research
        // is not counted in turns: a turn is one action through the gate, and how many
        // companies a round examines is set by `max_candidates`, not by whoever drives the
        // task. Its size is paid for in spend and running time, which the limits hold.
        // (Three turns a company once made the default real-data round, 20 companies, use
        // 60 turns against limits of 50 and 30.)
        *task = self.task(&task.task_id).await?;
        self.store.save(task, "committee_scored", "research").await
    }

    /// The specialists' view: the task's markets, the current calibration, and the official
    /// sources only. Whatever reads a company's filings for a task reads through this one:
    /// the specialists, the model that reads for them, and the model's own `read_filings`.
    pub(crate) async fn specialist_view(&self, task: &TaskRecord) -> Result<ScopedView, GateError> {
        let calibrations = self.store.calibrations().await?;
        let view = self
            .market
            .view(task.authorized_markets.clone(), calibrations);
        Ok(view.official(&self.strategy.research.official_sources))
    }

    /// What the committee would hold given `decisions`, on the contract's date and capital.
    fn committee_portfolio(
        &self,
        contract: &TaskContract,
        decisions: &[CommitteeDecision],
    ) -> Result<TargetPortfolio, GateError> {
        let (_, quant) = self.screen(contract)?;
        let quant_by_ticker: BTreeMap<String, QuantSecurityResult> =
            quant.into_iter().map(|q| (q.ticker.clone(), q)).collect();
        Ok(self.strategy.committee.build_target_weights(
            decisions,
            &quant_by_ticker,
            contract.portfolio_capital,
            contract.max_positions,
        ))
    }

    /// The report a research task delivers. Read by a model, it carries the same research as
    /// the keywords read it, recomputed now as the screen is, and what the keywords found
    /// that the model did not report. Verification checks the stored, model-read one.
    async fn research_delivery(
        &self,
        task: &TaskRecord,
        contract: &TaskContract,
        config: &TaskTypeConfig,
    ) -> Result<ResearchReport, GateError> {
        let decisions = self.store.evaluations(&task.task_id).await?;
        let as_of = &contract.as_of_date;
        let portfolio = self.committee_portfolio(contract, &decisions)?;
        let mut report = research_report(&decisions, &portfolio, as_of);
        if config.reader == ReaderKind::Keywords {
            return Ok(report);
        }
        let model_read = (decisions.iter().flat_map(|d| &d.worker_outputs))
            .any(|o| matches!(ReadBy::of(o), Some(ReadBy::Model(_))));
        // No model read: the report is the keywords' own, so there is nothing to set beside it.
        if !model_read {
            report.data_gaps.push(NO_MODEL_READING.into());
            return Ok(report);
        }
        let (params, strategy) = (&self.strategy.research, &self.strategy);
        let (snapshots, quant) = self.screen(contract)?;
        let examine = candidates(&quant, params.max_candidates, &params.audit_tickers);
        let view = self.specialist_view(task).await?;
        let panel = (&strategy.specialists, &strategy.committee);
        let keywords = review((&quant, &snapshots), &examine, &view, as_of, panel, None)?;
        report
            .open_hypotheses
            .extend(omissions(&decisions, &keywords));
        let baseline = self.committee_portfolio(contract, &keywords)?;
        report.baseline = Some(Box::new(research_report(&keywords, &baseline, as_of)));
        Ok(report)
    }

    /// The committee's portfolio from the stored evaluations, and the draft payload for it.
    pub async fn proposal(
        &self,
        task_id: &TaskId,
    ) -> Result<(PortfolioActionPayload, TargetPortfolio), GateError> {
        let contract = self.contract(task_id).await?;
        let decisions = self.store.evaluations(task_id).await?;
        let portfolio = self.committee_portfolio(&contract, &decisions)?;
        let payload = PortfolioActionPayload {
            draft_id: format!("DRAFT-{task_id}"),
            as_of_date: contract.as_of_date,
            weights_bps: portfolio.weights.clone(),
            markets: contract.universe_markets,
            portfolio_capital_cents: None,
        };
        Ok((payload, portfolio))
    }

    // ---- CLOSE -------------------------------------------------------------------------

    /// VERIFY from stored facts only, then DELIVER, rework, or hand off. From
    /// LIMIT_REACHED, what was finished is verified and delivered as partial. `None` means
    /// rework: the loop goes round again.
    pub(crate) async fn close(&self, mut task: TaskRecord) -> Result<Option<Step>, GateError> {
        let from_limit = match task.state() {
            TaskState::LimitReached { reason, .. } => Some(reason.clone()),
            _ => None,
        };
        task.transition(TaskState::Verifying, self.store.now())?;
        self.store.save(&mut task, "verifying", "close").await?;
        let cost = CostEntry::new(
            "CLOSE",
            "verifier",
            UsdCents::from_cents(1),
            "independent_verification",
        );
        self.store.record_cost(&task.task_id, &cost).await?;

        let mut task = self.task(&task.task_id).await?;
        let contract = self.contract(&task.task_id).await?;
        let config = self.config_of(&task).await?;
        let mut check = self.verify(&task, &contract, &config).await?;
        let now = self.store.now();

        if !check.passed() {
            // Rework while there is budget for it; otherwise a person takes over.
            if from_limit.is_none() && task.reworks_used < config.budget_limits.max_reworks {
                task.transition(TaskState::Running, now)?;
                let reason = format!("rework:{}", check.gaps.join(","));
                self.store.save(&mut task, &reason, "close").await?;
                return Ok(None);
            }
            let reason = format!("verification_failed:{}", check.gaps.join(","));
            return self.hand_off(&task.task_id, &reason).await.map(Some);
        }

        // Every step of the plan not done is a gap; one a person refused says so.
        let plan = self.plan_of(&task, &contract).await?;
        let done = self.progress(&task.task_id, &plan).await?;
        for step in plan.steps.iter().filter(|s| !done.contains(&s.id)) {
            check.gaps.push(if step.skipped {
                format!("{}_not_placed:approval_refused", step.id)
            } else {
                format!("{}_not_placed", step.id)
            });
        }
        let all_done = done.len() == plan.steps.len();
        if let Some(limit) = &from_limit {
            check.gaps.push(format!("stopped_by_limit:{limit}"));
        }
        let completeness = if all_done && from_limit.is_none() {
            Completeness::Complete
        } else {
            Completeness::Partial
        };
        let draft = self.store.latest_draft(&task.task_id).await?;
        // A task that may change nothing delivers what its research found.
        let report = if config.writes() {
            None
        } else {
            let report = self.research_delivery(&task, &contract, &config).await?;
            Some(Box::new(report))
        };
        let wait = WaitMetadata::new(
            &task.requester_id,
            now + config.waits.settle_window_s,
            TimeoutAction::Complete,
        )?;
        task.transition(TaskState::Settling(wait), now)?;
        let manifest = DeliveryManifest {
            task_id: task.task_id.clone(),
            completeness,
            criteria_results: check.criteria,
            assumptions: contract.assumptions,
            gaps: check.gaps,
            total_spend: task.spend,
            next_owner: task.requester_id.clone(),
            draft_id: draft.as_ref().map(|d| d.draft_id.clone()),
            weights: draft.map(|d| d.weights).unwrap_or_default(),
            report,
        };
        self.store.deliver(&manifest, &mut task, "verifier").await?;
        Ok(Some(Step::Delivered(manifest)))
    }

    /// The task type's done criteria, checked against the store, the market data and the
    /// broker only; nothing comes from the workers' or the proposer's say-so. An empty
    /// result fails.
    pub async fn verify(
        &self,
        task: &TaskRecord,
        contract: &TaskContract,
        config: &TaskTypeConfig,
    ) -> Result<Verification, GateError> {
        let mut check = Verification {
            criteria: BTreeMap::new(),
            gaps: Vec::new(),
        };
        for criterion in &config.done_criteria {
            check.criteria.insert(criterion.clone(), true);
            if !CRITERIA.contains(&criterion.as_str()) {
                check.fail(criterion, format!("unknown_criterion:{criterion}"));
            }
        }
        let decisions = self.store.evaluations(&task.task_id).await?;

        // Every record a specialist cites existed and was public on the as-of date.
        if !decisions.iter().any(|d| d.reviewed()) {
            check.fail(CITATIONS, "no_specialist_evidence");
        }
        for bad in invalid_citations(&self.market, &decisions, &contract.as_of_date) {
            check.fail(CITATIONS, bad);
        }

        // Every filing a specialist cites came from an official source; with none named,
        // nothing counts as official.
        let official = &self.strategy.research.official_sources;
        if official.is_empty() {
            check.fail(OFFICIAL, "no_official_sources_named");
        } else {
            for bad in unofficial_citations(&self.market, &decisions, official) {
                check.fail(OFFICIAL, bad);
            }
        }

        // The draft holds only evaluated, unvetoed securities, within the portfolio limits.
        match self.store.latest_draft(&task.task_id).await? {
            None => {
                check.fail(HOLDINGS, "missing_rebalance_draft");
                check.fail(CONSTRAINTS, "missing_rebalance_draft");
            }
            Some(draft) => {
                for ticker in draft.weights.keys() {
                    match decisions.iter().find(|d| &d.ticker == ticker) {
                        Some(d) if d.hard_veto => {
                            check.fail(HOLDINGS, format!("vetoed_ticker_in_draft:{ticker}"))
                        }
                        Some(d) if d.reviewed() => {}
                        _ => check.fail(HOLDINGS, format!("unevaluated_ticker_in_draft:{ticker}")),
                    }
                }
                let (universe, _) = self.screen(contract)?;
                let committee = &self.strategy.committee;
                for breach in limit_breaches(&draft.weights, &universe, committee, contract) {
                    check.fail(CONSTRAINTS, breach);
                }
            }
        }

        // Every action was verified, and the broker still shows exactly those orders.
        let actions = self.store.actions(&task.task_id).await?;
        if actions.is_empty() {
            check.fail(ACTIONS, "no_actions_recorded");
        }
        for action in &actions {
            let key = &action.idempotency_key;
            if action.status != ActionIntentStatus::Verified || !action.readback_verified {
                check.fail(
                    ACTIONS,
                    format!("unverified_action:{key}:{}", action.status.as_str()),
                );
            } else if action.tool_name == ORDER_TOOL {
                let seen = self.order_tool().reconcile(action).await?;
                let expected = action.backend_receipt_id.clone().unwrap_or_default();
                if seen
                    != (DispatchResult::Verified {
                        receipt_id: expected,
                    })
                {
                    check.fail(ACTIONS, format!("broker_readback_mismatch:{key}"));
                }
            }
        }
        Ok(check)
    }

    // ---- People: approvals, settlement, hand-offs ----------------------------------------

    /// APPROVE (Diagram 3b). Approval sends the task back to work, where the gate checks
    /// and uses it. A rejection does the same if the step may be skipped (an irreversible
    /// step the contract lets a person do instead); otherwise the task ends as DECLINED.
    pub async fn decide_approval(
        &self,
        approval_id: &ApprovalId,
        approver_id: &str,
        approve: bool,
        note: Option<&str>,
    ) -> Result<TaskRecord, GateError> {
        let approval = self
            .store
            .approval(approval_id)
            .await?
            .ok_or_else(|| PreDispatchError::ApprovalNotFound(approval_id.to_string()))?;
        let mut task = self.task(&approval.task_id).await?;
        let config = self.config_of(&task).await?;
        if approver_id == approval.requester_id || approver_id == config.config_admin_id {
            return Err(PreDispatchError::SeparationOfDutiesViolation(approver_id.into()).into());
        }
        if approval.status != ApprovalStatus::Pending {
            return Err(
                PreDispatchError::ApprovalNotApproved(approval.status.as_str().into()).into(),
            );
        }
        let expired = self.store.now() >= approval.expires_at_epoch_s;
        let status = match (approve, expired) {
            (_, true) => ApprovalStatus::Expired,
            (true, false) => ApprovalStatus::Approved,
            (false, false) => ApprovalStatus::Rejected,
        };
        self.settle_approval(&mut task, &approval, status, Some(approver_id), note)
            .await?;
        if expired {
            return Err(PreDispatchError::ApprovalExpired(approval_id.to_string()).into());
        }
        Ok(task)
    }

    async fn settle_approval(
        &self,
        task: &mut TaskRecord,
        approval: &ApprovalRecord,
        status: ApprovalStatus,
        approver_id: Option<&str>,
        note: Option<&str>,
    ) -> Result<(), GateError> {
        // REPLAN (Diagram 2): a refused step the plan may skip is dropped in a new version,
        // and the task goes on without it; any other refusal ends the task as DECLINED.
        let plan = self
            .plan_of(task, &self.contract(&task.task_id).await?)
            .await?;
        let step = plan.for_tool(&approval.tool_name).filter(|s| s.skippable);
        let replan = match step {
            Some(s) if status != ApprovalStatus::Approved => Some(plan.skip(&s.id)?),
            _ => None,
        };
        let next = if status == ApprovalStatus::Approved || step.is_some() {
            TaskState::Running
        } else {
            TaskState::Declined {
                reason: format!(
                    "approval_{}:{}",
                    status.as_str().to_lowercase(),
                    approval.approval_id
                ),
            }
        };
        task.transition(next, self.store.now())?;
        let decision = ApprovalRecord {
            status,
            approver_id: approver_id.map(str::to_string),
            decision_note: note.map(str::to_string),
            ..approval.clone()
        };
        let actor = approver_id.unwrap_or("sweeper");
        self.store
            .decide_approval(&decision, task, actor, replan.as_ref())
            .await
    }

    /// Diagram 4a: the owner of a task out of budget grants more turns and spend, and the
    /// task runs again. The run of refusals starts over; working time does by itself.
    pub async fn grant_budget(
        &self,
        task_id: &TaskId,
        owner: &str,
        extra_turns: u32,
        extra_spend: UsdCents,
        reason: &str,
    ) -> Result<TaskRecord, GateError> {
        let mut task = self.task(task_id).await?;
        let TaskState::LimitReached { reason: limit, .. } = task.state() else {
            return Err(not_now(&task, "RUNNING"));
        };
        if !GRANTABLE_LIMITS.contains(&limit.as_str()) {
            return Err(not_now(&task, "RUNNING"));
        }
        // Separation of duties, as for approvals: nobody raises the budget of their own task.
        if owner == task.requester_id {
            return Err(PreDispatchError::SeparationOfDutiesViolation(owner.into()).into());
        }
        task.granted_turns += extra_turns;
        task.granted_spend = UsdCents::from_cents(task.granted_spend.cents() + extra_spend.cents());
        task.consecutive_denials = 0;
        task.transition(TaskState::Running, self.store.now())?;
        let note = format!(
            "budget_granted:+{extra_turns}_turns,+{}_cents:{reason}",
            extra_spend.cents()
        );
        self.store.save(&mut task, &note, owner).await?;
        Ok(task)
    }

    /// Diagram 4a: the owner of a task out of budget has what is done verified and
    /// delivered, as the deadline would.
    pub async fn deliver_what_is_done(&self, task_id: &TaskId) -> Result<Step, GateError> {
        let task = self.task(task_id).await?;
        if !matches!(task.state(), TaskState::LimitReached { .. }) {
            return Err(not_now(&task, "VERIFYING"));
        }
        // From a limit, CLOSE delivers or hands over; it never sends the task back to work.
        Ok(self.close(task).await?.unwrap_or(Step::Waiting("RUNNING")))
    }

    /// SETTLE: the requester accepts the delivery.
    pub async fn confirm_settlement(
        &self,
        task_id: &TaskId,
        confirmer_id: &str,
        review_minutes: f64,
    ) -> Result<TaskRecord, GateError> {
        // Only the person the delivery waits for accepts it, whoever calls this.
        let task = self.task(task_id).await?;
        if let TaskState::Settling(wait) = task.state()
            && wait.owner_id != confirmer_id
        {
            let why = format!("{confirmer_id} is not the person this delivery waits for");
            return Err(PreDispatchError::SeparationOfDutiesViolation(why).into());
        }
        self.complete(task_id, confirmer_id, review_minutes).await
    }

    /// Complete a settling task: by its requester's acceptance, or by the sweeper when the
    /// settlement window passes without a dispute.
    async fn complete(
        &self,
        task_id: &TaskId,
        confirmer_id: &str,
        review_minutes: f64,
    ) -> Result<TaskRecord, GateError> {
        let mut task = self.task(task_id).await?;
        task.transition(TaskState::Completed, self.store.now())?;
        self.store
            .save(
                &mut task,
                &format!("settled_by:{confirmer_id}"),
                confirmer_id,
            )
            .await?;
        if review_minutes > 0.0 {
            let cost = CostEntry {
                human_minutes: review_minutes,
                ..CostEntry::new("CLOSE", "human_review", UsdCents::ZERO, confirmer_id)
            };
            self.store.record_cost(task_id, &cost).await?;
        }
        // ORGANIZE: a lesson for a person to review before it is reused, made of what the
        // task's own records say (see `lesson`).
        let log = self.store.events(task_id).await?;
        let delivery = self.store.delivery(task_id).await?;
        let contract = self.store.contract(task_id).await?;
        let lesson = MemoryItem {
            memory_id: format!("MEM-{task_id}-{}", task.reopened_count),
            source_task_id: task_id.to_string(),
            summary: crate::lesson::summary(&task, &log, delivery.as_ref()),
            status: PENDING_REVIEW.into(),
            reviewed_by: None,
            reviewed_epoch_s: None,
            review_note: None,
            as_of_date: contract.map(|c| c.as_of_date.as_str().to_string()),
        };
        self.store.add_memory(&lesson).await?;
        self.task(task_id).await
    }

    /// Diagram 6 ORGANIZE: a person reviews a lesson before any later task is shown it. The
    /// reviewer is neither the requester of the task the lesson comes from nor the task
    /// type's administrator, as with an approval, and a lesson is reviewed once. What the
    /// reviewer adds is shown to a model later, as background: text that reads as an order
    /// to a model is refused. The review is written to the source task's log, and the
    /// minutes it took are booked to that task.
    pub async fn review_memory(
        &self,
        memory_id: &str,
        reviewer_id: &str,
        approve: bool,
        note: Option<&str>,
        review_minutes: f64,
    ) -> Result<MemoryItem, GateError> {
        let missing = || GateError::not_found("memory", memory_id);
        let lesson = self.store.memory(memory_id).await?.ok_or_else(missing)?;
        let task_id = TaskId::new(lesson.source_task_id.as_str());
        let task = self.task(&task_id).await?;
        let config = self.config_of(&task).await?;
        if reviewer_id == task.requester_id || reviewer_id == config.config_admin_id {
            return Err(PreDispatchError::SeparationOfDutiesViolation(reviewer_id.into()).into());
        }
        let note = note.map(str::trim).filter(|note| !note.is_empty());
        if note.is_some_and(detect_prompt_injection) {
            let why = "note_reads_as_instructions_to_a_model";
            return Err(PreDispatchError::InvalidArguments(why.into()).into());
        }
        // A note is shown to a model with every later task: a line or two, not a document.
        if note.is_some_and(|note| note.chars().count() > NOTE_CHARS) {
            let why = format!("note_longer_than_{NOTE_CHARS}_characters");
            return Err(PreDispatchError::InvalidArguments(why).into());
        }
        let status = if approve { APPROVED } else { REJECTED };
        let reviewed = (self.store)
            .review_memory(memory_id, status, reviewer_id, note)
            .await?;
        if !reviewed {
            return Err(GateError::Conflict(format!(
                "{memory_id} is {}, not {PENDING_REVIEW}",
                lesson.status
            )));
        }
        let said = format!(
            "{status}:{memory_id}{}",
            note.map_or(String::new(), |n| format!(":{n}"))
        );
        (self.store)
            .note(&task_id, "memory.reviewed", reviewer_id, &said, false)
            .await?;
        if review_minutes > 0.0 {
            let cost = CostEntry {
                human_minutes: review_minutes,
                ..CostEntry::new("LEARN", "memory_review", UsdCents::ZERO, reviewer_id)
            };
            self.store.record_cost(&task_id, &cost).await?;
        }
        self.store.memory(memory_id).await?.ok_or_else(missing)
    }

    /// The requester disputes the delivery during the settlement window: rework.
    pub async fn dispute(
        &self,
        task_id: &TaskId,
        reason: &str,
        by: &str,
    ) -> Result<TaskRecord, GateError> {
        self.move_to(
            task_id,
            TaskState::Running,
            &format!("disputed:{reason}"),
            by,
            |s| matches!(s, TaskState::Settling(_)),
        )
        .await
    }

    /// A later check finds a completed task's outcome wrong. Reopening is a rework, so a
    /// task that has used its reworks stays completed and the caller is told why.
    pub async fn reopen(
        &self,
        task_id: &TaskId,
        reason: &str,
        by: &str,
    ) -> Result<TaskRecord, GateError> {
        let task = self.task(task_id).await?;
        let limits = self.config_of(&task).await?.budget_limits;
        if matches!(task.state(), TaskState::Completed) && task.reworks_used >= limits.max_reworks {
            return Err(PreDispatchError::LimitReached("max_reworks".into()).into());
        }
        self.move_to(
            task_id,
            TaskState::Running,
            &format!("reopened:{reason}"),
            by,
            |s| matches!(s, TaskState::Completed),
        )
        .await
    }

    /// A person answered and hands the task back to the agent.
    pub async fn hand_back(&self, task_id: &TaskId, by: &str) -> Result<TaskRecord, GateError> {
        self.move_to(task_id, TaskState::Running, "handed_back", by, |s| {
            matches!(s, TaskState::HandedOff(_))
        })
        .await
    }

    pub async fn cancel(
        &self,
        task_id: &TaskId,
        reason: &str,
        by: &str,
    ) -> Result<TaskRecord, GateError> {
        let state = TaskState::Cancelled {
            reason: reason.into(),
        };
        self.move_to(task_id, state, "cancelled", by, |_| true)
            .await
    }

    async fn move_to(
        &self,
        task_id: &TaskId,
        next: TaskState,
        reason: &str,
        by: &str,
        allowed_from: impl Fn(&TaskState) -> bool,
    ) -> Result<TaskRecord, GateError> {
        let mut task = self.task(task_id).await?;
        if !allowed_from(task.state()) {
            return Err(not_now(&task, next.code()));
        }
        task.transition(next, self.store.now())?;
        self.store.save(&mut task, reason, by).await?;
        Ok(task)
    }

    /// ESCALATE: give the task to a person, with what was done and what is open.
    pub async fn hand_off(&self, task_id: &TaskId, reason: &str) -> Result<Step, GateError> {
        let mut task = self.task(task_id).await?;
        let config = self.config_of(&task).await?;
        let owner = config.waits.escalation_owner_id.clone();
        let actions = self.store.actions(task_id).await?;
        let (done, open): (Vec<_>, Vec<_>) = actions
            .iter()
            .partition(|a| a.status == ActionIntentStatus::Verified);
        let describe = |a: &&ActionIntentRecord| {
            format!(
                "{}:{}:{}",
                a.tool_name,
                a.idempotency_key,
                a.status.as_str()
            )
        };
        let package = HandoffPackage {
            task_id: task.task_id.clone(),
            requester_id: task.requester_id.clone(),
            original_request: self
                .store
                .contract(task_id)
                .await?
                .map(|c| c.goal)
                .unwrap_or_default(),
            trigger_reason: reason.into(),
            completed_actions: done.iter().map(describe).collect(),
            pending_actions: open.iter().map(describe).collect(),
            partial_weights: self
                .store
                .latest_draft(task_id)
                .await?
                .map(|d| d.weights)
                .unwrap_or_default(),
        };
        let now = self.store.now();
        let wait = WaitMetadata::new(
            &owner,
            now + config.waits.handoff_ack_ttl_s,
            TimeoutAction::Escalate,
        )?;
        task.transition(TaskState::HandedOff(wait), now)?;
        self.store.hand_off(&package, &mut task, "workflow").await?;
        Ok(Step::HandedOff(owner))
    }

    // ---- Deadlines and recovery ----------------------------------------------------------

    /// Act on every wait whose deadline has passed. A timeout is never a silent approval:
    /// an unanswered question goes to a person, an unanswered approval counts as refused,
    /// an undisputed delivery completes, and an unclaimed hand-off goes to the next owner.
    /// Returns the tasks it handled.
    pub async fn sweep(&self) -> Result<Vec<TaskId>, GateError> {
        let due = self.store.due_waits(self.store.now()).await?;
        for task in &due {
            match self.expire(task.clone()).await {
                // Someone acted between the query and now; their action stands.
                Ok(()) | Err(GateError::Conflict(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(due.into_iter().map(|t| t.task_id).collect())
    }

    async fn expire(&self, mut task: TaskRecord) -> Result<(), GateError> {
        let config = self.config_of(&task).await?;
        let now = self.store.now();
        match task.state().clone() {
            TaskState::AwaitingInput(_) => {
                self.hand_off(&task.task_id, "no_answer_before_deadline")
                    .await?;
            }
            TaskState::AwaitingApproval(_) => {
                let pending = self
                    .store
                    .task_approvals(&task.task_id)
                    .await?
                    .into_iter()
                    .find(|a| a.status == ApprovalStatus::Pending);
                match pending {
                    Some(approval) => {
                        let note = Some("deadline_passed");
                        self.settle_approval(
                            &mut task,
                            &approval,
                            ApprovalStatus::Expired,
                            None,
                            note,
                        )
                        .await?;
                    }
                    None => {
                        self.hand_off(&task.task_id, "awaiting_unknown_approval")
                            .await?;
                    }
                }
            }
            TaskState::Settling(_) => {
                self.complete(&task.task_id, "settlement_window", 0.0)
                    .await?;
            }
            // Nobody gave more budget: verify and deliver what is done.
            TaskState::LimitReached { .. } => {
                self.close(task).await?;
            }
            TaskState::HandedOff(wait) => {
                let waits = &config.waits;
                // Unclaimed: first the backup owner, then keep reminding them.
                task.reassign_wait(&waits.backup_owner_id, now + waits.handoff_ack_ttl_s)?;
                let reason = format!("handoff_unclaimed_by:{}", wait.owner_id);
                self.store.save(&mut task, &reason, "sweeper").await?;
            }
            other => return Err(not_now(&task, other.code())),
        }
        Ok(())
    }

    /// Diagram 4b: settle the task's unsettled actions by reading the target systems.
    /// Returns `false` if one could not be settled, which needs a person.
    pub async fn reconcile(&self, task_id: &TaskId) -> Result<bool, GateError> {
        let unsettled: Vec<_> = self
            .store
            .unsettled_actions()
            .await?
            .into_iter()
            .filter(|a| &a.task_id == task_id)
            .collect();
        for action in &unsettled {
            let result = match action.tool_name.as_str() {
                DRAFT_TOOL => self.draft_tool().reconcile(action).await?,
                ORDER_TOOL => self.order_tool().reconcile(action).await?,
                // A read changed nothing outside; it only has to be marked as read.
                READ_MARKET | READ_FILINGS => DispatchResult::Verified {
                    receipt_id: action.idempotency_key.to_string(),
                },
                other => DispatchResult::Unknown {
                    receipt_id: None,
                    detail: format!("no_reconciler_for:{other}"),
                },
            };
            if matches!(result, DispatchResult::Unknown { .. }) {
                return Ok(false);
            }
            let mut task = self.task(task_id).await?;
            if matches!(task.state(), TaskState::OutcomeUnknown { .. }) {
                task.transition(TaskState::Running, self.store.now())?;
            }
            self.store
                .reconcile(&action.idempotency_key, &result, &mut task, "reconciler")
                .await?;
        }
        Ok(true)
    }

    /// At start-up: whatever was in flight when the process stopped is settled now, or
    /// handed to a person. Assumes this is the only process running tasks.
    pub async fn recover(&self) -> Result<Vec<TaskId>, GateError> {
        let tasks: BTreeSet<TaskId> = self
            .store
            .unsettled_actions()
            .await?
            .into_iter()
            .map(|a| a.task_id)
            .collect();
        for task_id in &tasks {
            if self.reconcile(task_id).await? {
                continue;
            }
            // A task already with a person from an earlier run stays with them.
            let with_a_person =
                matches!(self.task(task_id).await?.state(), TaskState::HandedOff(_));
            if !with_a_person {
                self.hand_off(task_id, "outcome_unknown_at_restart").await?;
            }
        }
        Ok(tasks.into_iter().collect())
    }

    /// Diagram 4b's last branch: the person who took over records what they found about an
    /// action the system could not settle. With the target system's receipt it went
    /// through; without one it was never sent, and its approval can be used again. Then
    /// the task can be handed back or cancelled. Verification still reads the target
    /// system itself, so a wrong entry here does not pass.
    pub async fn resolve_action(
        &self,
        task_id: &TaskId,
        key: &IdempotencyKey,
        by: &str,
        receipt_id: Option<&str>,
    ) -> Result<TaskRecord, GateError> {
        let mut task = self.task(task_id).await?;
        if !matches!(task.state(), TaskState::HandedOff(_)) {
            return Err(not_now(&task, "RUNNING"));
        }
        let unsettled = self.store.unsettled_actions().await?;
        if !unsettled
            .iter()
            .any(|a| &a.task_id == task_id && &a.idempotency_key == key)
        {
            return Err(GateError::not_found("action", key));
        }
        let result = match receipt_id {
            Some(receipt_id) => DispatchResult::Verified {
                receipt_id: receipt_id.into(),
            },
            None => DispatchResult::NotSent {
                detail: format!("resolved_by:{by}"),
            },
        };
        self.store.reconcile(key, &result, &mut task, by).await?;
        Ok(task)
    }
}

/// What a gate result means for the loop: carry on, stop for a person, or, for the fixed
/// rules, report a denial (the model is told it and proposes again instead).
pub(crate) fn gated(
    result: Result<GateOutcome, GateError>,
    tool: &str,
    report_denials: bool,
) -> Result<Option<Step>, GateError> {
    match result {
        Ok(GateOutcome::Executed { .. }) => Ok(None),
        Ok(GateOutcome::NeedsApproval { approval_id, .. }) => Ok(Some(Step::NeedsApproval {
            approval_id,
            tool: tool.into(),
        })),
        // The gate moved the task to LIMIT_REACHED; the next round handles it.
        Err(GateError::PreDispatch(PreDispatchError::LimitReached(_))) => Ok(None),
        Err(GateError::PreDispatch(reason)) if report_denials => {
            Ok(Some(Step::Denied(reason.code())))
        }
        // Not sent: the next round retries, within the retry limit. Unknown outcome: the
        // next round reconciles. Conflict: the next round reads again.
        Err(
            GateError::PreDispatch(_)
            | GateError::NotSent(_)
            | GateError::PostDispatchUnknown { .. }
            | GateError::Conflict(_),
        ) => Ok(None),
        Err(other) => Err(other),
    }
}

/// Version 1 of a task's plan from its type's template. An R3 step may be skipped when the
/// contract lets a person do it instead.
fn new_plan(config: &TaskTypeConfig, contract: &TaskContract) -> Result<Plan, GateError> {
    let steps = config
        .plan
        .iter()
        .cloned()
        .map(|mut s| {
            s.skippable = config.lookup_tool_risk(&s.tool) == Some(RiskTier::R3)
                && contract.irreversible_steps_deferred;
            s.skipped = false;
            s
        })
        .collect();
    Ok(Plan::new(steps)?)
}

/// What a person approved, ready to send exactly as approved, under the key the proposal
/// had.
pub(crate) fn approved_request(
    approval: &ApprovalRecord,
) -> Result<GateRequest<PortfolioActionPayload>, GateError> {
    let args: PortfolioActionPayload = serde_json::from_str(&approval.args_json)
        .map_err(|e| GateError::Storage(format!("corrupt_approval_args:{e}")))?;
    Ok(GateRequest {
        task_id: approval.task_id.clone(),
        target: approval.target.clone(),
        idempotency_key: action_key(&approval.tool_name, &args),
        args,
        approval_id: Some(approval.approval_id.clone()),
    })
}
