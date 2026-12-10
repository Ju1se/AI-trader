import { useId, useState } from 'react';
import { api } from '../api/client.ts';
import type { StateCode } from '../api/types.ts';
import { ErrorNote, Facts, Spinner, StateBadge, TableRegion, When } from '../components/ui.tsx';
import { usd } from '../format.ts';
import { explain, roleName } from '../labels.ts';
import { RESEARCH } from '../research.ts';
import { Link, PAGE_HEADING, navigate, useTitle } from '../router.tsx';
import { taskPath, tasksPath } from '../routes.ts';
import { useUser } from '../state/identity.ts';
import { useResource } from '../state/resource.ts';
import { useServer } from '../state/server.tsx';

const PAGE = 100;

/** The research tasks, filtered by state and by who started them, with their unit economics. */
export function TaskListPage({ state, mine }: { state?: string; mine: boolean }) {
  const user = useUser();
  const { states } = useServer();
  const mineId = useId();
  const [limit, setLimit] = useState(PAGE);
  const filter = states.find((row) => row.state === state);
  useTitle(filter ? `${filter.state_label}的研究` : '研究任务');
  const tasks = useResource(
    (signal) =>
      api.tasks(
        { task_type: RESEARCH, state: filter?.state as StateCode | undefined, requester: mine ? user : undefined, limit },
        signal,
      ),
    [filter?.state, mine, user, limit],
    () => true,
  );
  const scorecard = useResource((signal) => api.scorecard(RESEARCH, signal), [], () => true);
  const counts = scorecard.data?.tasks_by_state ?? {};
  const all = Object.values(counts).reduce((sum, n) => sum + n, 0);
  const economics = scorecard.data?.unit_economics;

  return (
    <article className="page" aria-labelledby={PAGE_HEADING}>
      <header className="page-head with-actions">
        <h1 id={PAGE_HEADING} tabIndex={-1}>
          研究任务
        </h1>
        <Link to="/new" className="button primary">
          新建研究
        </Link>
      </header>

      <search className="filters" aria-label="筛选研究任务">
        <ul role="list">
          <li>
            <Link to={tasksPath(undefined, mine)} aria-current={!filter ? 'page' : undefined}>
              全部 <span className="count">{all}</span>
            </Link>
          </li>
          {states
            .filter((row) => counts[row.state])
            .map((row) => (
              <li key={row.state}>
                <Link to={tasksPath(row.state, mine)} aria-current={filter?.state === row.state ? 'page' : undefined}>
                  {row.state_label} <span className="count">{counts[row.state]}</span>
                </Link>
              </li>
            ))}
        </ul>
        <div className="inline">
          <input
            id={mineId}
            type="checkbox"
            checked={mine}
            onChange={(event) => navigate(tasksPath(filter?.state, event.target.checked), { replace: true })}
          />
          <label htmlFor={mineId}>只看我({user})发起的</label>
        </div>
      </search>

      <ErrorNote error={tasks.error} />
      {!tasks.data && !tasks.error && <Spinner label="正在读取研究任务" />}
      {tasks.data && tasks.data.items.length === 0 && (
        <p className="empty">
          {filter || mine ? '没有符合条件的研究任务。' : '还没有研究任务。'}
          <Link to="/new">新建一个研究</Link>
        </p>
      )}
      {tasks.data && tasks.data.items.length > 0 && (
        <TableRegion
          caption={`${filter ? filter.state_label : '全部'}研究任务,显示 ${tasks.data.items.length} / ${tasks.data.total} 个,新的在前`}
        >
          <thead>
            <tr>
              <th scope="col">研究</th>
              <th scope="col">状态</th>
              <th scope="col">该谁行动</th>
              <th scope="col">期限</th>
              <th scope="col">发起人</th>
              <th scope="col">花费</th>
            </tr>
          </thead>
          <tbody>
            {tasks.data.items.map((task) => (
              <tr key={task.id}>
                <th scope="row">
                  <Link to={taskPath(task.id)}>{task.id}</Link>
                </th>
                <td data-label="状态">
                  <StateBadge state={task.state} label={task.state_label} />
                </td>
                <td data-label="该谁行动">
                  {roleName(task.owner_role)}
                  {task.wait && <span className="muted">({task.wait.owner})</span>}
                </td>
                <td data-label="期限">{task.wait ? <When iso={task.wait.deadline} /> : '—'}</td>
                <td data-label="发起人">{task.requester}</td>
                <td data-label="花费" className="num">
                  {usd(task.usage.spend_usd)}
                </td>
              </tr>
            ))}
          </tbody>
        </TableRegion>
      )}
      {tasks.data && tasks.data.total > tasks.data.items.length && limit < 200 && (
        <div className="buttons">
          <button type="button" onClick={() => setLimit(200)}>
            显示更多
          </button>
        </div>
      )}

      <section className="panel">
        <h2>研究的单位成本</h2>
        {scorecard.error ? (
          <p className="muted">{explain(scorecard.error)}</p>
        ) : (
          economics && (
            <Facts
              items={[
                ['已结束的研究', String(economics.ended_tasks)],
                ['其中完成的', String(economics.completed_tasks)],
                ['接口和工具花费', usd(economics.api_and_tool_usd)],
                ['人工时间', `${economics.human_minutes} 分钟`],
                ['全口径成本', usd(economics.all_in_cost_usd)],
                [
                  '每个完成的研究',
                  economics.cost_per_completed_task_usd === null ? '还没有完成的研究' : usd(economics.cost_per_completed_task_usd),
                ],
              ]}
            />
          )
        )}
        <p className="hint">
          导图 6 的 CALCULATE:只算已经结束的研究,接口和工具的花费加上人工时间(按每小时 {usd(scorecard.data?.human_hourly_rate_usd ?? 0)} 折算),除以完成的研究数。
        </p>
      </section>
    </article>
  );
}
