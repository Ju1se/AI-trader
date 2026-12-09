import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Approval, Memory, StateCode, Task } from './api/types.ts';
import { inboxOf, waiting } from './inbox.ts';

function task(id: string, state: StateCode, requester = 'alice', owner?: string): Task {
  return {
    id,
    task_type: 'value_committee_rebalance',
    config_version: '3.3.0',
    state,
    state_label: state,
    owner_role: 'requester',
    state_detail: null,
    state_version: 1,
    requester,
    acting_principal: 'svc',
    markets: ['US'],
    wait: owner ? { owner, deadline: '2026-12-10T00:00:00Z', on_timeout: 'HAND_OFF' } : null,
    usage: {
      turns: 0,
      spend_usd: 0,
      retries: 0,
      consecutive_denials: 0,
      reworks: 0,
      reopened: 0,
      granted_turns: 0,
      granted_spend_usd: 0,
    },
    allowed_next_states: [],
  };
}

function approval(id: string, taskId: string, requester = 'alice', status: Approval['status'] = 'PENDING'): Approval {
  return {
    id,
    task_id: taskId,
    tool: 'create_rebalance_draft',
    target: 'paper_broker',
    tier: 'R2',
    rule: 'R2',
    payload: {},
    payload_hash: 'h',
    status,
    requester,
    approver: null,
    note: null,
    expires_at: '2026-12-10T00:00:00Z',
  };
}

function memory(id: string, source: string, status: Memory['status'] = 'pending_review'): Memory {
  return {
    id,
    source_task_id: source,
    as_of_date: '2026-02-10',
    summary: 'Settled.',
    status,
    reviewed_by: null,
    reviewed_at: null,
    note: null,
  };
}

const admins = { value_committee_rebalance: 'platform_admin' };

const tasks = [
  task('T-approve', 'AWAITING_APPROVAL'),
  task('T-ask', 'AWAITING_INPUT', 'alice', 'alice'),
  task('T-settle', 'SETTLING', 'alice', 'alice'),
  task('T-limit', 'LIMIT_REACHED', 'alice', 'risk_committee_lead'),
  task('T-handed', 'HANDED_OFF', 'carol', 'operations_on_call'),
  task('T-done', 'COMPLETED'),
  task('T-bob', 'COMPLETED', 'bob'),
];
const approvals = [
  approval('A1', 'T-approve'),
  approval('A2', 'T-approve', 'alice', 'CONSUMED'),
];
const memories = [memory('M1', 'T-done'), memory('M2', 'T-bob'), memory('M3', 'T-done', 'approved')];

test('the requester answers and accepts, and may not approve or review their own', () => {
  const inbox = inboxOf('alice', tasks, approvals, memories, admins);
  assert.deepEqual(inbox.toApprove, []);
  assert.deepEqual(inbox.notTheirs.map((n) => n.approval.id), ['A1']);
  assert.deepEqual(inbox.toAnswer.map((t) => t.id), ['T-ask']);
  assert.deepEqual(inbox.toSettle.map((t) => t.id), ['T-settle']);
  assert.deepEqual(inbox.toReview.map((m) => m.id), ['M2']);
  assert.deepEqual(inbox.reviewedByOthers.map((m) => m.id), ['M1']);
  assert.equal(waiting(inbox), 3);
});

test('someone else approves the pending approvals and reviews the lessons of others', () => {
  const inbox = inboxOf('bob', tasks, approvals, memories, admins);
  assert.deepEqual(inbox.toApprove.map((a) => a.id), ['A1']);
  assert.deepEqual(inbox.toReview.map((m) => m.id), ['M1']);
  assert.deepEqual(inbox.reviewedByOthers.map((m) => m.id), ['M2']);
  assert.deepEqual(inbox.toAnswer, []);
});

test('the configuration admin may neither approve nor review under the type they configure', () => {
  const inbox = inboxOf('platform_admin', tasks, approvals, memories, admins);
  assert.deepEqual(inbox.toApprove, []);
  assert.equal(inbox.notTheirs[0]?.why, '你是这类任务的配置管理员');
  assert.deepEqual(inbox.toReview, []);
});

test('a task over a limit or handed off waits for the person named', () => {
  assert.deepEqual(inboxOf('risk_committee_lead', tasks, [], [], admins).toHandle.map((t) => t.id), ['T-limit']);
  assert.deepEqual(inboxOf('operations_on_call', tasks, [], [], admins).toHandle.map((t) => t.id), ['T-handed']);
  assert.deepEqual(inboxOf('carol', tasks, [], [], admins).toHandle, []);
});
