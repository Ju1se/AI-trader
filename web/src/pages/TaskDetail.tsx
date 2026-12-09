import { api } from '../api/client.ts';
import type { Heard } from '../state/changes.ts';
import type { TaskDetail, TaskType } from '../api/types.ts';
import { ApprovalCard } from '../components/Approval.tsx';
import { Committee } from '../components/Committee.tsx';
import { ReportView } from '../components/Report.tsx';
import { TaskActions } from '../components/TaskActions.tsx';
import { ErrorNote, Facts, Spinner, StateBadge, TableRegion, When } from '../components/ui.tsx';
import { byWeight, duration, localTime, percentFromBps, usd, usdFromCents } from '../format.ts';
import {
  completenessName,
  criterionName,
  eventName,
  gapText,
  planStatusName,
  roleName,
  taskTypeName,
  timeoutName,
  toolName,
} from '../labels.ts';
import { PAGE_HEADING } from '../router.tsx';
import { useUser } from '../state/identity.ts';
import { useResource } from '../state/resource.ts';
import { useServer } from '../state/server.tsx';

function Usage({ task, type }: { task: TaskDetail; type: TaskType | undefined }) {
  const u = task.usage;
  const limits = type?.budget_limits;
  const extra = (n: number, unit = '') => (n ? `(另加 ${n}${unit})` : '');
  return (
    <Facts
      items={[
        ['轮数', `${u.turns}${limits ? ` / ${limits.max_turns}` : ''}${extra(u.granted_turns)}`],
        [
          '花费',
          `${usd(u.spend_usd)}${limits ? ` / ${usdFromCents(limits.max_spend)}` : ''}${u.granted_spend_usd ? `(另加 ${usd(u.granted_spend_usd)})` : ''}`,
        ],
        ['返工', `${u.reworks}${limits ? ` / ${limits.max_reworks}` : ''}`],
        ['连续被拒', `${u.consecutive_denials}${limits ? ` / ${limits.max_consecutive_denials}` : ''}`],
        ...(limits ? ([['每段运行时间上限', duration(limits.max_wall_ms)]] as [string, string][]) : []),
      ]}
    />
  );
}

const SECTIONS: [string, string][] = [
  ['next', '下一步'],
  ['report', '研究报告'],
  ['committee', '委员会'],
  ['delivery', '交付'],
  ['contract', '合约'],
  ['plan', '计划'],
  ['approvals', '批准'],
  ['timeline', '时间线'],
  ['actions', '动作'],
];

export function TaskDetailPage({ id }: { id: string }) {
  const user = useUser();
  const { taskTypes, admins } = useServer();
  const mine = (heard: Heard) => heard.type !== 'resync' && heard.task_id === id;
  const task = useResource((signal) => api.task(id, signal), [id], mine);
  const events = useResource((signal) => api.events(id, signal), [id], mine);
  const evaluations = useResource((signal) => api.evaluations(id, signal), [id], mine);
  const actions = useResource((signal) => api.actions(id, signal), [id], mine);
  const reload = () => {
    task.reload();
    events.reload();
    evaluations.reload();
    actions.reload();
  };

  const t = task.data;
  const type = t && taskTypes.find((candidate) => candidate.task_type === t.task_type);
  const report = t?.delivery?.report;

  return (
    <article className="page" aria-labelledby={PAGE_HEADING}>
      <header className="page-head">
        <h1 id={PAGE_HEADING} tabIndex={-1}>
          {t ? `${taskTypeName(t.task_type)}任务` : '任务'} <code>{id}</code>
        </h1>
        {t && (
          <div className="head-line">
            <StateBadge state={t.state} label={t.state_label} />
            <span>
              该<strong>{roleName(t.owner_role)}</strong>行动
              {t.wait && (
                <>
                  :{t.wait.owner},期限 <When iso={t.wait.deadline} />,到期{timeoutName(t.wait.on_timeout)}
                </>
              )}
            </span>
            {task.loading && <Spinner label="正在读取" />}
          </div>
        )}
        {t?.state_detail && <p className="muted">状态说明:<code>{t.state_detail}</code></p>}
        {t?.contract && (
          <p className="goal">
            <span className="muted">目标:</span>
            {t.contract.goal}
            <span className="muted"> · 研究日期 </span>
            {t.contract.as_of_date}
            <span className="muted"> · 发起人 </span>
            {t.requester}
          </p>
        )}
      </header>

      <ErrorNote error={task.error} />
      {!t && !task.error && <Spinner label="正在读取任务" />}

      {t && (
        <>
          <nav aria-label="本页" className="toc">
            <ul>
              {SECTIONS.filter(([anchor]) => anchor !== 'report' || report).map(([anchor, name]) => (
                <li key={anchor}>
                  <a href={`#${anchor}`}>{name}</a>
                </li>
              ))}
            </ul>
          </nav>

          <section id="next" aria-labelledby="next-heading" className="panel emphasis">
            <h2 id="next-heading">下一步</h2>
            <TaskActions task={t} user={user} onChanged={reload} />
            <details>
              <summary>用量和上限</summary>
              <Usage task={t} type={type} />
              {type && type.version !== t.config_version && (
                <p className="hint">
                  这个任务按 {t.config_version} 版配置运行;上限按现在的 {type.version} 版显示。
                </p>
              )}
            </details>
          </section>

          {report && (
            <section id="report" aria-labelledby="report-heading" className="panel">
              <h2 id="report-heading">研究报告</h2>
              <ReportView report={report} />
            </section>
          )}

          <section id="committee" aria-labelledby="committee-heading" className="panel">
            <h2 id="committee-heading">委员会和专家的证据</h2>
            <ErrorNote error={evaluations.error} />
            {evaluations.data && <Committee evaluations={evaluations.data} />}
          </section>

          <section id="delivery" aria-labelledby="delivery-heading" className="panel">
            <h2 id="delivery-heading">交付</h2>
            {!t.delivery ? (
              <p className="muted">还没有交付。</p>
            ) : (
              <div className="stack">
                <Facts
                  items={[
                    ['完整程度', completenessName(t.delivery.completeness)],
                    ['总花费', usdFromCents(t.delivery.total_spend)],
                    ['之后交给', t.delivery.next_owner],
                    ...(t.delivery.draft_id ? ([['草稿', t.delivery.draft_id]] as [string, string][]) : []),
                  ]}
                />
                <h3>验收标准</h3>
                <ul className="checks">
                  {Object.entries(t.delivery.criteria_results).map(([criterion, passed]) => (
                    <li key={criterion} className={passed ? 'ok' : 'bad'}>
                      <span aria-hidden="true">{passed ? '✓ ' : '✕ '}</span>
                      {criterionName(criterion)}
                      <span className="visually-hidden">{passed ? ':通过' : ':没通过'}</span>
                    </li>
                  ))}
                </ul>
                {t.delivery.gaps.length > 0 && (
                  <>
                    <h3>缺口</h3>
                    <ul>
                      {t.delivery.gaps.map((gap) => (
                        <li key={gap}>{gapText(gap)}</li>
                      ))}
                    </ul>
                  </>
                )}
                {Object.keys(t.delivery.weights).length > 0 && (
                  <Weights weights={t.delivery.weights} caption="交付的权重" />
                )}
                {t.delivery.assumptions.length > 0 && (
                  <>
                    <h3>假设</h3>
                    <ul>
                      {t.delivery.assumptions.map((text) => (
                        <li key={text}>{text}</li>
                      ))}
                    </ul>
                  </>
                )}
              </div>
            )}
            {t.draft && !t.delivery && <Weights weights={t.draft.weights} caption={`草稿 ${t.draft.draft_id} 的权重`} />}
          </section>

          <section id="contract" aria-labelledby="contract-heading" className="panel">
            <h2 id="contract-heading">合约</h2>
            {!t.contract ? (
              <p className="muted">合约还没定下来。</p>
            ) : (
              <>
                <Facts
                  items={[
                    ['目标', t.contract.goal],
                    ['研究日期', t.contract.as_of_date],
                    ['市场', t.contract.universe_markets.join('、')],
                    ['资金', usdFromCents(t.contract.portfolio_capital)],
                    ['最多几只', String(t.contract.max_positions)],
                    ['验收标准', t.contract.done_checks.map(criterionName).join(';')],
                  ]}
                />
                {t.contract.assumptions.length > 0 && (
                  <>
                    <h3>数据声明的假设</h3>
                    <ul>
                      {t.contract.assumptions.map((text) => (
                        <li key={text}>{text}</li>
                      ))}
                    </ul>
                  </>
                )}
              </>
            )}
          </section>

          <section id="plan" aria-labelledby="plan-heading" className="panel">
            <h2 id="plan-heading">计划{t.plan && <span className="muted">(第 {t.plan.version} 版)</span>}</h2>
            {!t.plan ? (
              <p className="muted">还没有计划。</p>
            ) : (
              <ol className="plan">
                {t.plan.steps.map((step) => (
                  <li key={step.id} className={`step-${step.status}`}>
                    <strong>{toolName(step.tool)}</strong>
                    <span className="tag">{planStatusName(step.status)}</span>
                    {step.depends_on.length > 0 && <span className="muted">在 {step.depends_on.join('、')} 之后</span>}
                    {step.skippable && <span className="muted">可以跳过</span>}
                  </li>
                ))}
              </ol>
            )}
          </section>

          <section id="approvals" aria-labelledby="approvals-heading" className="panel">
            <h2 id="approvals-heading">批准</h2>
            {t.approvals.length === 0 ? (
              <p className="muted">这个任务没有要批准的动作。</p>
            ) : (
              <div className="cards">
                {t.approvals.map((approval) => (
                  <ApprovalCard
                    key={approval.id}
                    approval={approval}
                    canDecide={approval.requester !== user && admins[t.task_type] !== user}
                    showTask={false}
                    onDone={reload}
                  />
                ))}
              </div>
            )}
          </section>

          {t.handoff && (
            <section aria-labelledby="handoff-heading" className="panel">
              <h2 id="handoff-heading">交接包</h2>
              <Facts
                items={[
                  ['原因', t.handoff.trigger_reason],
                  ['原始请求', t.handoff.original_request],
                  ['已完成的动作', t.handoff.completed_actions.join(';') || '无'],
                  ['未完成的动作', t.handoff.pending_actions.join(';') || '无'],
                ]}
              />
            </section>
          )}

          <section id="timeline" aria-labelledby="timeline-heading" className="panel">
            <h2 id="timeline-heading">时间线</h2>
            <ErrorNote error={events.error} />
            {events.data && (
              <TableRegion caption={`审计记录,共 ${events.data.length} 条,只追加`}>
                <thead>
                  <tr>
                    <th scope="col">序号</th>
                    <th scope="col">时间</th>
                    <th scope="col">事件</th>
                    <th scope="col">谁</th>
                    <th scope="col">状态</th>
                    <th scope="col">详情</th>
                  </tr>
                </thead>
                <tbody>
                  {events.data.map((e) => (
                    <tr key={e.seq}>
                      <th scope="row" className="num">{e.seq}</th>
                      <td data-label="时间">
                        <time dateTime={e.at}>{localTime(e.at)}</time>
                      </td>
                      <td data-label="事件">{eventName(e.kind)}</td>
                      <td data-label="谁">{e.actor}</td>
                      <td data-label="状态">
                        {e.from_state && e.from_state !== e.to_state ? `${e.from_state} → ${e.to_state}` : (e.to_state ?? '')}
                      </td>
                      <td data-label="详情" className="detail">
                        {e.detail.length > 160 ? (
                          <details>
                            <summary>{e.detail.slice(0, 120)}…</summary>
                            <p className="pre">{e.detail}</p>
                          </details>
                        ) : (
                          e.detail
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </TableRegion>
            )}
          </section>

          <section id="actions" aria-labelledby="actions-heading" className="panel">
            <h2 id="actions-heading">动作</h2>
            <ErrorNote error={actions.error} />
            {actions.data && actions.data.length === 0 && <p className="muted">还没有发出的动作。</p>}
            {actions.data && actions.data.length > 0 && (
              <TableRegion caption="过闸门的动作(读也算)">
                <thead>
                  <tr>
                    <th scope="col">工具</th>
                    <th scope="col">对象</th>
                    <th scope="col">状态</th>
                    <th scope="col">回执</th>
                    <th scope="col">回读核对</th>
                  </tr>
                </thead>
                <tbody>
                  {actions.data.map((a) => (
                    <tr key={a.idempotency_key}>
                      <th scope="row">{toolName(a.tool_name)}</th>
                      <td data-label="对象">{a.target}</td>
                      <td data-label="状态">{a.status}</td>
                      <td data-label="回执">{a.backend_receipt_id ?? '—'}</td>
                      <td data-label="回读核对">{a.readback_verified ? '通过' : '没有'}</td>
                    </tr>
                  ))}
                </tbody>
              </TableRegion>
            )}
          </section>
        </>
      )}
    </article>
  );
}

function Weights({ weights, caption }: { weights: Record<string, number>; caption: string }) {
  return (
    <TableRegion caption={caption}>
      <thead>
        <tr>
          <th scope="col">股票</th>
          <th scope="col">权重</th>
        </tr>
      </thead>
      <tbody>
        {byWeight(weights).map(([ticker, bps]) => (
          <tr key={ticker}>
            <th scope="row">{ticker}</th>
            <td data-label="权重" className="num">
              {percentFromBps(bps)}
            </td>
          </tr>
        ))}
      </tbody>
    </TableRegion>
  );
}
