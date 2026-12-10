// The pages of the research workbench and their paths. Pure, so it is tested without a
// browser (routes.test.ts).

export type Route =
  | { page: 'tasks'; state?: string; mine: boolean }
  | { page: 'new' }
  | { page: 'task'; id: string }
  | { page: 'company'; id: string; ticker: string }
  | { page: 'inbox' }
  | { page: 'missing' };

/** The page a location shows. */
export function parse(pathname: string, search = ''): Route {
  const parts = pathname.split('/').filter(Boolean).map(decodeURIComponent);
  const query = new URLSearchParams(search);
  const [first, second, third, fourth] = parts;
  if (parts.length === 0) {
    return { page: 'tasks', state: query.get('state') ?? undefined, mine: query.has('mine') };
  }
  if (parts.length === 1 && first === 'new') return { page: 'new' };
  if (parts.length === 1 && first === 'inbox') return { page: 'inbox' };
  if (parts.length === 2 && first === 'tasks' && second) return { page: 'task', id: second };
  if (parts.length === 4 && first === 'tasks' && second && third === 'companies' && fourth) {
    return { page: 'company', id: second, ticker: fourth };
  }
  return { page: 'missing' };
}

/** The path of a task's page. */
export function taskPath(id: string): string {
  return `/tasks/${encodeURIComponent(id)}`;
}

/** The path of one company's evidence in a research task. */
export function companyPath(id: string, ticker: string): string {
  return `${taskPath(id)}/companies/${encodeURIComponent(ticker)}`;
}

/** The task list, filtered. */
export function tasksPath(state?: string, mine = false): string {
  const query = new URLSearchParams();
  if (state) query.set('state', state);
  if (mine) query.set('mine', '1');
  const text = query.toString();
  return text ? `/?${text}` : '/';
}
