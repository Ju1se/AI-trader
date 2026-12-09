// The pages of the workbench and their paths. Pure, so it is tested without a browser.

export type Route =
  | { page: 'tasks'; state?: string; mine: boolean }
  | { page: 'new' }
  | { page: 'task'; id: string }
  | { page: 'inbox' }
  | { page: 'missing' };

/** The page a location shows. */
export function parse(pathname: string, search = ''): Route {
  const parts = pathname.split('/').filter(Boolean);
  const query = new URLSearchParams(search);
  if (parts.length === 0) {
    return { page: 'tasks', state: query.get('state') ?? undefined, mine: query.has('mine') };
  }
  if (parts.length === 1 && parts[0] === 'new') return { page: 'new' };
  if (parts.length === 1 && parts[0] === 'inbox') return { page: 'inbox' };
  if (parts.length === 2 && parts[0] === 'tasks' && parts[1]) {
    return { page: 'task', id: decodeURIComponent(parts[1]) };
  }
  return { page: 'missing' };
}

/** The path of a task's page. */
export function taskPath(id: string): string {
  return `/tasks/${encodeURIComponent(id)}`;
}

/** The task list, filtered. */
export function tasksPath(state?: string, mine = false): string {
  const parts: string[] = [];
  if (state) parts.push(`state=${encodeURIComponent(state)}`);
  if (mine) parts.push('mine');
  return parts.length ? `/?${parts.join('&')}` : '/';
}
