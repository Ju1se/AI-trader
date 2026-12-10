// What waits for a person in the research workbench, worked out from what the API lists.
// Pure, so it is tested without a browser (inbox.test.ts). The server checks every rule
// again when the person acts; this only decides what to show them first.

import type { Memory, Task } from './api/types.ts';

export interface Inbox {
  /** Their own tasks that ask them a question. */
  toAnswer: Task[];
  /** Their own tasks delivered and waiting for their acceptance. */
  toSettle: Task[];
  /** Tasks that wait for this person by name: over a limit, or handed off. */
  toHandle: Task[];
  /** Lessons this person may review. */
  toReview: Memory[];
  /** Pending lessons of their own tasks, or of a type they configure: someone else reviews. */
  reviewedByOthers: Memory[];
}

/**
 * The inbox of `user`. `tasks` are the workbench's tasks; a lesson from any other task is
 * left out. `admins` maps a task type to its configuration admin.
 */
export function inboxOf(
  user: string,
  tasks: Task[],
  memories: Memory[],
  admins: Record<string, string>,
): Inbox {
  const byId = new Map(tasks.map((t) => [t.id, t]));
  const inbox: Inbox = { toAnswer: [], toSettle: [], toHandle: [], toReview: [], reviewedByOthers: [] };
  for (const task of tasks) {
    if (task.requester === user && task.state === 'AWAITING_INPUT') inbox.toAnswer.push(task);
    if (task.requester === user && task.state === 'SETTLING') inbox.toSettle.push(task);
    const waitsForUser = task.wait?.owner === user;
    if (waitsForUser && (task.state === 'LIMIT_REACHED' || task.state === 'HANDED_OFF')) {
      inbox.toHandle.push(task);
    }
  }
  for (const memory of memories) {
    const source = byId.get(memory.source_task_id);
    if (memory.status !== 'pending_review' || !source) continue;
    const own = source.requester === user || admins[source.task_type] === user;
    (own ? inbox.reviewedByOthers : inbox.toReview).push(memory);
  }
  return inbox;
}

/** How many things wait for this person to act. */
export function waiting(inbox: Inbox): number {
  return inbox.toAnswer.length + inbox.toSettle.length + inbox.toHandle.length + inbox.toReview.length;
}
