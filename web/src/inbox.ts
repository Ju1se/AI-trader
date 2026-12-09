// What waits for a person, worked out from what the API lists. Pure, so it is tested
// without a browser (inbox.test.ts). The server checks every rule again when the person
// acts; this only decides what to show them first.

import type { Approval, Memory, Task } from './api/types.ts';

export interface Inbox {
  /** Approvals this person may decide. */
  toApprove: Approval[];
  /** Pending approvals this person may not decide: their own tasks, or a type they configure. */
  notTheirs: { approval: Approval; why: string }[];
  /** Their own tasks that ask them a question. */
  toAnswer: Task[];
  /** Their own tasks delivered and waiting for their acceptance. */
  toSettle: Task[];
  /** Tasks that wait for this person by name: over a limit, or handed off. */
  toHandle: Task[];
  /** Lessons this person may review. */
  toReview: Memory[];
  /** Pending lessons of their own tasks, which someone else reviews. */
  reviewedByOthers: Memory[];
}

/**
 * The inbox of `user`. `tasks` should hold every task the approvals and lessons come from;
 * `admins` maps a task type to its configuration admin.
 */
export function inboxOf(
  user: string,
  tasks: Task[],
  approvals: Approval[],
  memories: Memory[],
  admins: Record<string, string>,
): Inbox {
  const byId = new Map(tasks.map((t) => [t.id, t]));
  const adminOf = (taskId: string) => {
    const type = byId.get(taskId)?.task_type;
    return type ? admins[type] : undefined;
  };
  const inbox: Inbox = {
    toApprove: [],
    notTheirs: [],
    toAnswer: [],
    toSettle: [],
    toHandle: [],
    toReview: [],
    reviewedByOthers: [],
  };
  for (const approval of approvals) {
    if (approval.status !== 'PENDING') continue;
    if (approval.requester === user) {
      inbox.notTheirs.push({ approval, why: '你是这个任务的发起人' });
    } else if (adminOf(approval.task_id) === user) {
      inbox.notTheirs.push({ approval, why: '你是这类任务的配置管理员' });
    } else {
      inbox.toApprove.push(approval);
    }
  }
  for (const task of tasks) {
    if (task.requester === user && task.state === 'AWAITING_INPUT') inbox.toAnswer.push(task);
    if (task.requester === user && task.state === 'SETTLING') inbox.toSettle.push(task);
    const waitsForUser = task.wait?.owner === user;
    if (waitsForUser && (task.state === 'LIMIT_REACHED' || task.state === 'HANDED_OFF')) {
      inbox.toHandle.push(task);
    }
  }
  for (const memory of memories) {
    if (memory.status !== 'pending_review') continue;
    const source = byId.get(memory.source_task_id);
    const own = source?.requester === user || adminOf(memory.source_task_id) === user;
    (own ? inbox.reviewedByOthers : inbox.toReview).push(memory);
  }
  return inbox;
}

/** How many things wait for this person to act. */
export function waiting(inbox: Inbox): number {
  return (
    inbox.toApprove.length +
    inbox.toAnswer.length +
    inbox.toSettle.length +
    inbox.toHandle.length +
    inbox.toReview.length
  );
}
