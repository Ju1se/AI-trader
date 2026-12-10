import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Memory, StateCode, Task } from './api/types.ts';
import { inboxOf, waiting } from './inbox.ts';

function task(id: string, state: StateCode, requester = 'alice', owner?: string): Task {
  return {
    id,
    task_type: 'equity_research',
    config_version: '1.2.0',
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

const admins = { equity_research: 'platform_admin' };

const tasks = [
  task('T-ask', 'AWAITING_INPUT', 'alice', 'alice'),
  task('T-settle', 'SETTLING', 'alice', 'alice'),
  task('T-limit', 'LIMIT_REACHED', 'alice', 'risk_committee_lead'),
  task('T-handed', 'HANDED_OFF', 'carol', 'operations_on_call'),
  task('T-done', 'COMPLETED'),
  task('T-bob', 'COMPLETED', 'bob'),
];
// M4 comes from a task the workbench does not show (a rebalance): it is left out.
const memories = [memory('M1', 'T-done'), memory('M2', 'T-bob'), memory('M3', 'T-done', 'approved'), memory('M4', 'T-rebalance')];

test('the requester answers and accepts, and may not review the lessons of their own tasks', () => {
  const inbox = inboxOf('alice', tasks, memories, admins);
  assert.deepEqual(inbox.toAnswer.map((t) => t.id), ['T-ask']);
  assert.deepEqual(inbox.toSettle.map((t) => t.id), ['T-settle']);
  assert.deepEqual(inbox.toReview.map((m) => m.id), ['M2']);
  assert.deepEqual(inbox.reviewedByOthers.map((m) => m.id), ['M1']);
  assert.equal(waiting(inbox), 3);
});

test('someone else reviews the lessons of others, and is asked nothing', () => {
  const inbox = inboxOf('bob', tasks, memories, admins);
  assert.deepEqual(inbox.toReview.map((m) => m.id), ['M1']);
  assert.deepEqual(inbox.reviewedByOthers.map((m) => m.id), ['M2']);
  assert.deepEqual(inbox.toAnswer, []);
});

test('the configuration admin reviews no lesson of the type they configure', () => {
  const inbox = inboxOf('platform_admin', tasks, memories, admins);
  assert.deepEqual(inbox.toReview, []);
  assert.deepEqual(inbox.reviewedByOthers.map((m) => m.id), ['M1', 'M2']);
});

test('a task over a limit or handed off waits for the person named', () => {
  assert.deepEqual(inboxOf('risk_committee_lead', tasks, [], admins).toHandle.map((t) => t.id), ['T-limit']);
  assert.deepEqual(inboxOf('operations_on_call', tasks, [], admins).toHandle.map((t) => t.id), ['T-handed']);
  assert.deepEqual(inboxOf('carol', tasks, [], admins).toHandle, []);
});
