import { useSyncExternalStore } from 'react';

// Who the workbench acts as: the X-User-Id the API reads. There is no sign-in yet, so this
// is whoever the person says they are (docs/api.md), kept in this browser.

const KEY = 'aitrader.user';
const DEFAULT_USER = 'alice';

/** People the demo data and the task type configuration name, with what each one does. */
export const PEOPLE: readonly { id: string; role: string }[] = [
  { id: 'alice', role: '发起人' },
  { id: 'bob', role: '批准人、审核人' },
  { id: 'carol', role: '另一位同事' },
  { id: 'risk_committee_lead', role: '触上限和转人工的负责人' },
  { id: 'operations_on_call', role: '备用负责人' },
  { id: 'platform_admin', role: '配置管理员' },
];

const listeners = new Set<() => void>();

function stored(): string | null {
  try {
    return globalThis.localStorage?.getItem(KEY) ?? null;
  } catch {
    return null;
  }
}

export function currentUser(): string {
  return stored()?.trim() || DEFAULT_USER;
}

export function setUser(id: string): void {
  const user = id.trim();
  if (!user || user === currentUser()) return;
  try {
    globalThis.localStorage?.setItem(KEY, user);
  } catch {
    // Storage may be off; the choice then lasts until the page is reloaded.
  }
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function useUser(): string {
  return useSyncExternalStore(subscribe, currentUser);
}
