import { useId } from 'react';
import { attachAnnouncer } from './components/announcer.ts';
import { inboxOf, waiting } from './inbox.ts';
import { Link, PAGE_HEADING, useRoute } from './router.tsx';
import { useLive } from './state/changes.ts';
import { PEOPLE, setUser, useUser } from './state/identity.ts';
import { ServerProvider, useServer } from './state/server.tsx';
import { InboxPage, useInboxData } from './pages/Inbox.tsx';
import { NewTaskPage } from './pages/NewTask.tsx';
import { TaskDetailPage } from './pages/TaskDetail.tsx';
import { TaskListPage } from './pages/TaskList.tsx';
import { explain } from './labels.ts';

/** Who the workbench acts as. There is no sign-in yet: the server believes what this says. */
function Identity() {
  const user = useUser();
  const id = useId();
  const people = PEOPLE.some((p) => p.id === user) ? PEOPLE : [{ id: user, role: '' }, ...PEOPLE];
  return (
    <div className="identity">
      <label htmlFor={id}>我是</label>
      <select
        id={id}
        value={user}
        onChange={(event) => setUser(event.target.value)}
        aria-describedby={`${id}-hint`}
      >
        {people.map((p) => (
          <option key={p.id} value={p.id}>
            {p.role ? `${p.id}(${p.role})` : p.id}
          </option>
        ))}
      </select>
      <span id={`${id}-hint`} className="visually-hidden">
        开发期没有登录,服务按这里选的名字认人。
      </span>
    </div>
  );
}

function ServerLine() {
  const { health, error } = useServer();
  const live = useLive();
  if (error) {
    return (
      <p className="server bad" role="alert">
        {explain(error)}
      </p>
    );
  }
  if (!health) return null;
  return (
    <p className="server">
      <span className={live ? 'ok' : 'warn'}>
        <span aria-hidden="true">{live ? '● ' : '○ '}</span>
        {live ? '实时更新' : '实时更新断开,正在重连'}
      </span>
      <span>数据库 {health.database}</span>
      <span>{health.model ? `模型 ${health.model}` : '没接模型:按固定规则推进'}</span>
      <span>{health.auto_advance ? '自动推进' : '手动推进'}</span>
    </p>
  );
}

function Navigation() {
  const route = useRoute();
  const user = useUser();
  const { admins } = useServer();
  const data = useInboxData();
  const d = data.data;
  const count = d ? waiting(inboxOf(user, d.tasks.items, d.approvals.items, d.memories.items, admins)) : 0;
  const here = (page: string) => (route.page === page ? 'page' : undefined);
  return (
    <nav aria-label="主导航" className="main-nav">
      <ul>
        <li>
          <Link to="/" aria-current={here('tasks')}>
            任务
          </Link>
        </li>
        <li>
          <Link to="/inbox" aria-current={here('inbox')}>
            收件箱
            {count > 0 && (
              <span className="count">
                {count}
                <span className="visually-hidden"> 件等你处理</span>
              </span>
            )}
          </Link>
        </li>
        <li>
          <Link to="/new" aria-current={here('new')}>
            新建
          </Link>
        </li>
      </ul>
    </nav>
  );
}

function Page() {
  const route = useRoute();
  switch (route.page) {
    case 'tasks':
      return <TaskListPage state={route.state} mine={route.mine} />;
    case 'new':
      return <NewTaskPage />;
    case 'task':
      return <TaskDetailPage key={route.id} id={route.id} />;
    case 'inbox':
      return <InboxPage />;
    case 'missing':
      return (
        <article className="page" aria-labelledby={PAGE_HEADING}>
          <h1 id={PAGE_HEADING} tabIndex={-1}>
            没有这个页面
          </h1>
          <p>
            <Link to="/">回到任务列表</Link>
          </p>
        </article>
      );
  }
}

export function App() {
  return (
    <ServerProvider>
      <a className="skip-link" href="#main">
        跳到正文
      </a>
      <header className="topbar">
        <Link to="/" className="brand">
          AI 投研工作台
        </Link>
        <Navigation />
        <Identity />
      </header>
      <ServerLine />
      <main id="main" tabIndex={-1}>
        <Page />
      </main>
      <div ref={attachAnnouncer} className="visually-hidden" aria-live="polite" />
    </ServerProvider>
  );
}
