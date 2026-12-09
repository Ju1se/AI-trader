import { currentUser } from '../state/identity.ts';
import type {
  ActionRecord,
  Approval,
  ApprovalStatus,
  Evaluation,
  Health,
  Memory,
  MemoryStatus,
  Page,
  Scorecard,
  StateCode,
  StateRow,
  Step,
  Task,
  TaskDetail,
  TaskEvent,
  TaskRequest,
  TaskType,
} from './types.ts';

/** An answer of the API that is not a success, with its stable `code` (docs/api.md). */
export class ApiError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
  }
}

type Query = Record<string, string | number | undefined>;

function withQuery(path: string, query: Query = {}): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(query)) {
    if (value !== undefined && value !== '') params.set(key, String(value));
  }
  const text = params.toString();
  return text ? `${path}?${text}` : path;
}

async function request<T>(
  method: 'GET' | 'POST',
  path: string,
  body?: unknown,
  signal?: AbortSignal,
): Promise<T> {
  const headers: Record<string, string> = { 'X-User-Id': currentUser() };
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  let response: Response;
  try {
    response = await fetch(path, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      signal,
    });
  } catch (error) {
    if (signal?.aborted) throw error;
    throw new ApiError(0, 'network', String(error));
  }
  const text = await response.text();
  let data: unknown = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      throw new ApiError(response.status, 'not_json', text.slice(0, 200));
    }
  }
  if (!response.ok) {
    const error = (data as { error?: { code?: string; message?: string } } | null)?.error;
    throw new ApiError(
      response.status,
      error?.code ?? `http_${response.status}`,
      error?.message ?? response.statusText,
    );
  }
  return data as T;
}

const task = (id: string) => `/v1/tasks/${encodeURIComponent(id)}`;

export const api = {
  health: (signal?: AbortSignal) => request<Health>('GET', '/health', undefined, signal),
  states: (signal?: AbortSignal) => request<StateRow[]>('GET', '/v1/meta/states', undefined, signal),
  taskTypes: (signal?: AbortSignal) =>
    request<TaskType[]>('GET', '/v1/task-types', undefined, signal),
  scorecard: (signal?: AbortSignal) =>
    request<Scorecard>('GET', '/v1/metrics/scorecard', undefined, signal),

  tasks: (
    query: { state?: StateCode; requester?: string; limit?: number; offset?: number },
    signal?: AbortSignal,
  ) => request<Page<Task>>('GET', withQuery('/v1/tasks', query), undefined, signal),
  task: (id: string, signal?: AbortSignal) =>
    request<TaskDetail>('GET', task(id), undefined, signal),
  events: (id: string, signal?: AbortSignal) =>
    request<TaskEvent[]>('GET', `${task(id)}/events`, undefined, signal),
  actions: (id: string, signal?: AbortSignal) =>
    request<ActionRecord[]>('GET', `${task(id)}/actions`, undefined, signal),
  evaluations: (id: string, signal?: AbortSignal) =>
    request<Evaluation[]>('GET', `${task(id)}/evaluations`, undefined, signal),

  create: (body: TaskRequest) =>
    request<{ created: boolean; task: TaskDetail }>('POST', '/v1/tasks', body),
  /** Runs the agent until it needs a person; with a model this can take minutes. */
  advance: (id: string) => request<{ step: Step; task: TaskDetail }>('POST', `${task(id)}/advance`),
  answer: (id: string, body: Partial<TaskRequest>) =>
    request<{ open_questions: string[]; task: TaskDetail }>('POST', `${task(id)}/answer`, body),
  settle: (
    id: string,
    body: { decision: 'accept'; review_minutes: number } | { decision: 'return'; comment: string },
  ) => request<TaskDetail>('POST', `${task(id)}/settle`, body),
  cancel: (id: string, reason: string) =>
    request<TaskDetail>('POST', `${task(id)}/cancel`, { reason }),
  reopen: (id: string, reason: string) =>
    request<TaskDetail>('POST', `${task(id)}/reopen`, { reason }),
  handBack: (id: string) => request<TaskDetail>('POST', `${task(id)}/hand-back`),
  limit: (
    id: string,
    body:
      | { decision: 'grant'; extra_turns: number; extra_spend_usd: number; reason: string }
      | { decision: 'deliver' },
  ) => request<TaskDetail>('POST', `${task(id)}/limit`, body),
  resolve: (
    id: string,
    body: { idempotency_key: string; outcome: 'sent' | 'not_sent'; receipt_id?: string },
  ) => request<TaskDetail>('POST', `${task(id)}/resolve`, body),

  approvals: (status: ApprovalStatus | undefined, signal?: AbortSignal) =>
    request<Page<Approval>>(
      'GET',
      withQuery('/v1/approvals', { status, limit: 200 }),
      undefined,
      signal,
    ),
  decide: (id: string, decision: 'approve' | 'reject', reason: string) =>
    request<Approval>('POST', `/v1/approvals/${encodeURIComponent(id)}/decision`, {
      decision,
      reason: reason || undefined,
    }),

  memories: (status: MemoryStatus | undefined, signal?: AbortSignal) =>
    request<Page<Memory>>(
      'GET',
      withQuery('/v1/memories', { status, limit: 200 }),
      undefined,
      signal,
    ),
  review: (
    id: string,
    body: { decision: 'approve' | 'reject'; note?: string; review_minutes: number },
  ) => request<Memory>('POST', `/v1/memories/${encodeURIComponent(id)}/review`, body),

  /** Only with `trade serve --dev`. */
  seed: () => request<unknown>('POST', '/v1/dev/seed'),
};
