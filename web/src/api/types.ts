// What the /v1 API returns (docs/api.md). Money in a contract or a delivery is in cents,
// `usage.spend_usd` in dollars; weights are basis points (10000 = 100%); times are UTC
// ISO 8601 strings.

export type StateCode =
  | 'QUEUED'
  | 'RUNNING'
  | 'AWAITING_INPUT'
  | 'AWAITING_APPROVAL'
  | 'OUTCOME_UNKNOWN'
  | 'LIMIT_REACHED'
  | 'VERIFYING'
  | 'SETTLING'
  | 'COMPLETED'
  | 'FAILED'
  | 'HANDED_OFF'
  | 'DECLINED'
  | 'CANCELLED';

export interface Health {
  status: string;
  database: string;
  model: string | null;
  dev_endpoints: boolean;
  auto_advance: boolean;
}

export interface StateRow {
  state: StateCode;
  state_label: string;
  owner_role: string;
}

export interface Wait {
  owner: string;
  deadline: string;
  on_timeout: string;
}

export interface Usage {
  turns: number;
  spend_usd: number;
  retries: number;
  consecutive_denials: number;
  reworks: number;
  reopened: number;
  granted_turns: number;
  granted_spend_usd: number;
}

export interface Task {
  id: string;
  task_type: string;
  config_version: string;
  state: StateCode;
  state_label: string;
  owner_role: string;
  state_detail: string | null;
  state_version: number;
  requester: string;
  acting_principal: string;
  markets: string[];
  wait: Wait | null;
  usage: Usage;
  allowed_next_states: StateCode[];
}

export interface Contract {
  task_id: string;
  goal: string;
  as_of_date: string;
  universe_markets: string[];
  /** Cents. */
  portfolio_capital: number;
  max_positions: number;
  expected_outputs: string[];
  done_checks: string[];
  assumptions: string[];
  irreversible_steps_deferred: boolean;
}

export interface PlanStep {
  id: string;
  tool: string;
  depends_on: string[];
  skippable: boolean;
  status: 'done' | 'ready' | 'blocked' | 'skipped';
}

export interface Plan {
  version: number;
  steps: PlanStep[];
}

export type ApprovalStatus = 'PENDING' | 'APPROVED' | 'REJECTED' | 'CONSUMED' | 'EXPIRED';

export interface Approval {
  id: string;
  task_id: string;
  tool: string;
  target: string;
  tier: string | null;
  rule: string;
  /** The exact content a person approves. */
  payload: unknown;
  payload_hash: string;
  status: ApprovalStatus;
  requester: string;
  approver: string | null;
  note: string | null;
  expires_at: string;
}

export interface Conclusion {
  ticker: string;
  quant_score: number;
  consensus_score: number;
  dispersion: number;
  /** Empty: the committee would hold it. */
  veto_reasons: string[];
}

export interface ResearchReport {
  as_of_date: string;
  /** Ticker to basis points. */
  selection: Record<string, number>;
  conclusions: Conclusion[];
  citations: string[];
  data_gaps: string[];
  open_hypotheses: string[];
  /** The same day read by the keywords, when a model read the filings. */
  baseline?: ResearchReport;
}

export interface Delivery {
  task_id: string;
  completeness: 'COMPLETE' | 'PARTIAL';
  criteria_results: Record<string, boolean>;
  assumptions: string[];
  gaps: string[];
  /** Cents. */
  total_spend: number;
  next_owner: string;
  draft_id: string | null;
  weights: Record<string, number>;
  report?: ResearchReport;
}

export interface Handoff {
  task_id: string;
  requester_id: string;
  original_request: string;
  trigger_reason: string;
  completed_actions: string[];
  pending_actions: string[];
  partial_weights: Record<string, number>;
}

export interface Draft {
  draft_id: string;
  as_of_date: string;
  weights: Record<string, number>;
}

export interface TaskDetail extends Task {
  open_questions: string[];
  contract: Contract | null;
  plan: Plan | null;
  approvals: Approval[];
  draft: Draft | null;
  delivery: Delivery | null;
  handoff: Handoff | null;
}

export interface TaskEvent {
  task_id: string;
  seq: number;
  kind: string;
  from_state: string | null;
  to_state: string | null;
  version: number;
  actor: string;
  ref_id: string | null;
  detail: string;
  created_epoch_s: number;
  at: string;
}

export interface ActionRecord {
  idempotency_key: string;
  task_id: string;
  tool_name: string;
  target: string;
  args: unknown;
  payload_hash: string;
  status: string;
  backend_receipt_id: string | null;
  readback_verified: boolean;
}

export interface SpecialistOutput {
  ticker: string;
  as_of_date: string;
  agent: string;
  score: number;
  confidence: number;
  hard_veto: boolean;
  evidence: string[];
  cited_record_ids: string[];
  missingness: number;
  stale_data: boolean;
  assumptions: string[];
}

export interface Evaluation {
  ticker: string;
  as_of_date: string;
  quant_base_score: number;
  consensus_score: number;
  dispersion: number;
  hard_veto: boolean;
  veto_reasons: string[];
  escalate_review: boolean;
  worker_outputs: SpecialistOutput[];
}

export type MemoryStatus = 'pending_review' | 'approved' | 'rejected';

export interface Memory {
  id: string;
  source_task_id: string;
  as_of_date: string | null;
  summary: string;
  status: MemoryStatus;
  reviewed_by: string | null;
  reviewed_at: string | null;
  note: string | null;
}

export interface Page<T> {
  items: T[];
  total: number;
}

export interface BudgetLimits {
  max_turns: number;
  /** Cents. */
  max_spend: number;
  reserved_close_spend: number;
  max_wall_ms: number;
  max_retries: number;
  max_consecutive_denials: number;
  max_reworks: number;
}

export interface TaskType {
  task_type: string;
  version: string;
  shape_level: string;
  shape_rationale: string;
  autonomy_level: string;
  config_admin_id: string;
  allowed_tools: Record<string, string>;
  budget_limits: BudgetLimits;
  done_criteria: string[];
  reader: string;
  reader_specialists: string[];
  waits: Record<string, unknown>;
  plan: { id: string; tool: string; depends_on: string[] }[];
}

export interface Scorecard {
  tasks_by_state: Record<string, number>;
  approvals_by_status: Record<string, number>;
  unit_economics: {
    ended_tasks: number;
    completed_tasks: number;
    api_and_tool_usd: number;
    human_minutes: number;
    all_in_cost_usd: number;
    cost_per_completed_task_usd: number | null;
  };
  human_hourly_rate_usd: number;
}

/** Where `advance` stopped. */
export type Step =
  | { kind: 'needs_approval'; approval_id: string; tool: string }
  | { kind: 'denied'; reason: string }
  | { kind: 'delivered'; completeness: 'COMPLETE' | 'PARTIAL'; gaps: string[] }
  | { kind: 'handed_off'; owner: string }
  | { kind: 'waiting'; state: StateCode };

/** What the event stream announces; fetch the task again for the rest. */
export interface Change {
  type: 'task.created' | 'task.updated';
  task_id: string;
  state: StateCode;
  state_version: number;
}

export interface TaskRequest {
  task_type: string;
  goal: string;
  as_of_date?: string;
  portfolio_capital_usd?: number;
  max_positions?: number;
  markets?: string[];
  orders_optional?: boolean;
}
