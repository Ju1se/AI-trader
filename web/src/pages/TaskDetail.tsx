import { api } from '../api/client.ts';
import type { TaskDetail, TaskType } from '../api/types.ts';
import {
  EvidencePart,
  FunnelPart,
  GapsPart,
  PitfallsPart,
  ScopePart,
  SimplerPart,
  SplitPart,
  SynthesisPart,
} from '../components/Research.tsx';
import { TaskActions } from '../components/TaskActions.tsx';
import { ErrorNote, Facts, Spinner, StateBadge, TableRegion, When } from '../components/ui.tsx';
import { duration, localTime, usd, usdFromCents } from '../format.ts';
import { completenessName, eventName, gapText, planStatusName, roleName, timeoutName, toolName } from '../labels.ts';
import { RESEARCH, SPECIALISTS, specialistMatrix } from '../research.ts';
import { Link, PAGE_HEADING, useTitle } from '../router.tsx';
import type { Heard } from '../state/changes.ts';
import { useUser } from '../state/identity.ts';
import { useResource } from '../state/resource.ts';
import { useServer } from '../state/server.tsx';

function Usage({ task, type }: { task: TaskDetail; type: TaskType | undefined }) {
  const u = task.usage;
  const limits = type?.budget_limits;
  return (
    <Facts
      items={[
        ['轮数', `${u.turns}${limits ? ` / ${limits.max_turns}` : ''}${u.granted_turns ? `(另加 ${u.granted_turns})` : ''}`],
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

/** The sections of a research task's page, for the in-page navigation. */
const SECTIONS: [string, string, boolean][] = [
  ['next', '下一步', false],
  ['funnel', '漏斗', true],
  ['scope', '① 范围', true],
  ['split', '② 分工', true],
  ['evidence', '③ 证据', true],
  ['synthesis', '④ 综合', true],
  ['gaps', '⑤ 缺口', true],
  ['simpler', '检验', true],
  ['pitfalls', '陷阱', true],
  ['delivery', '交付', false],
  ['plan', '计划', false],
  ['timeline', '时间线', false],
];

export function TaskDetailPage({ id }: { id: string }) {
  const user = useUser();
  const { taskTypes } = useServer();
  const mine = (heard: Heard) => heard.type !== 'resync' && heard.task_id === id;
  const task = useResource((signal) => api.task(id, signal), [id], mine);
  const events = useResource((signal) => api.events(id, signal), [id], mine);
  const evaluations = useResource((signal) => api.evaluations(id, signal), [id], mine);
  const reload = () => {
    task.reload();
    events.reload();
    evaluations.reload();
  };

  const t = task.data;
  useTitle(`研究 ${id}`);
  const type = t && taskTypes.find((candidate) => candidate.task_type === t.task_type);
  const report = t?.delivery?.report;
  const scored = evaluations.data ?? [];
  const agents = report ? specialistMatrix(report, scored).agents : [...SPECIALISTS];
  const research = t?.task_type === RESEARCH;

  return (
    <article className="page" aria-labelledby={PAGE_HEADING}>
      <header className="page-head">
        <nav aria-label="位置" className="crumbs">
          <ol>
            <li>
              <Link to="/">研究任务</Link>
            </li>
            <li aria-current="page">{id}</li>
          </ol>
        </nav>
        <h1 id={PAGE_HEADING} tabIndex={-1}>
          研究 <code>{id}</code>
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
        {t?.state_detail && (
          <p className="muted">
            状态说明:<code>{t.state_detail}</code>
          </p>
        )}
      </header>

      <ErrorNote error={task.error} />
      {!t && !task.error && <Spinner label="正在读取研究" />}

      {t && !research && (
        <p className="note">
          这是一个{t.task_type === 'value_committee_rebalance' ? '调仓' : t.task_type}任务。工作台现在只做投研,交易相关的任务请用接口或命令行查看。
        </p>
      )}

      {t && research && (
        <>
          <nav aria-label="本页" className="toc">
            <ul>
              {SECTIONS.filter(([, , needsReport]) => !needsReport || report).map(([anchor, name]) => (
                <li key={anchor}>
                  <a href={`#${anchor}`}>{name}</a>
                </li>
              ))}
            </ul>
          </nav>

          <section id="next" className="panel emphasis">
            <h2>下一步</h2>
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

          {!report && (
            <p className="empty">研究报告在任务交付之后出现。{t.state === 'RUNNING' && '研究正在进行。'}</p>
          )}

          {report && (
            <>
              <ErrorNote error={evaluations.error} />
              <FunnelPart report={report} evaluations={scored} />
              <ScopePart report={report} delivery={t.delivery} markets={t.markets} goal={t.contract?.goal} />
              <SplitPart agents={agents} report={report} type={type} />
              <EvidencePart task={id} report={report} evaluations={scored} />
              <SynthesisPart report={report} delivery={t.delivery} />
              <GapsPart task={id} report={report} evaluations={scored} />
              <SimplerPart report={report} evaluations={scored} />
              <PitfallsPart assumptions={t.contract?.assumptions ?? t.delivery?.assumptions ?? []} delivery={t.delivery} />
            </>
          )}

          <section id="delivery" className="panel">
            <h2>交付</h2>
            {!t.delivery ? (
              <p className="muted">还没有交付。</p>
            ) : (
              <>
                <Facts
                  items={[
                    ['完整程度', completenessName(t.delivery.completeness)],
                    ['这次研究的花费', usdFromCents(t.delivery.total_spend)],
                    ['之后交给', t.delivery.next_owner],
                    ['最多选几只', t.contract ? String(t.contract.max_positions) : '—'],
                    ['资金', t.contract ? usdFromCents(t.contract.portfolio_capital) : '—'],
                  ]}
                />
                {t.delivery.gaps.length > 0 && (
                  <>
                    <h3>交付清单里的缺口</h3>
                    <ul>
                      {t.delivery.gaps.map((gap) => (
                        <li key={gap}>{gapText(gap)}</li>
                      ))}
                    </ul>
                  </>
                )}
              </>
            )}
          </section>

          <section id="plan" className="panel">
            <h2>计划{t.plan && <span className="muted">(第 {t.plan.version} 版)</span>}</h2>
            {!t.plan ? (
              <p className="muted">还没有计划:合约定下来之后才有。</p>
            ) : (
              <ol className="plan">
                {t.plan.steps.map((step) => (
                  <li key={step.id} className={`step-${step.status}`}>
                    <strong>{toolName(step.tool)}</strong>
                    <span className="tag">{planStatusName(step.status)}</span>
                    {step.depends_on.length > 0 && <span className="muted">在 {step.depends_on.join('、')} 之后</span>}
                  </li>
                ))}
              </ol>
            )}
          </section>

          <section id="timeline" className="panel deferred">
            <h2>时间线</h2>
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
                  {events.data.map((e) => {
                    // A model's words and what it was told are English; codes are too.
                    const english = e.kind.startsWith('agent.') || /^[\x20-\x7e]*$/.test(e.detail);
                    return (
                      <tr key={e.seq}>
                        <th scope="row" className="num">
                          {e.seq}
                        </th>
                        <td data-label="时间">
                          <time dateTime={e.at}>{localTime(e.at)}</time>
                        </td>
                        <td data-label="事件">{eventName(e.kind)}</td>
                        <td data-label="谁">{e.actor}</td>
                        <td data-label="状态">
                          {e.from_state && e.from_state !== e.to_state ? `${e.from_state} → ${e.to_state}` : (e.to_state ?? '')}
                        </td>
                        <td data-label="详情" className="detail" lang={english ? 'en' : undefined}>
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
                    );
                  })}
                </tbody>
              </TableRegion>
            )}
          </section>
        </>
      )}
    </article>
  );
}
