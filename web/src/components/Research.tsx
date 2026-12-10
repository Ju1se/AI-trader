import type { CSSProperties, ReactNode } from 'react';
import type { Delivery, Evaluation, ResearchReport, SpecialistOutput, TaskType } from '../api/types.ts';
import { byWeight, percentFromBps, plain, score } from '../format.ts';
import { criterionName, gapText, specialistName } from '../labels.ts';
import { selectionDifference } from '../report.ts';
import {
  type Pitfall,
  assumptionText,
  funnel,
  pitfalls,
  quantAgainstCommittee,
  reviewQueue,
  specialistMatrix,
} from '../research.ts';
import { Link } from '../router.tsx';
import { companyPath } from '../routes.ts';
import { Facts, TableRegion } from './ui.tsx';

// The research report as Diagram 5 RESEARCH lays it out: scope and the official-source rule,
// the specialists' split, their evidence, the committee's synthesis with its citations
// checked, then the gaps and open hypotheses. After it, Diagram 6 FALSIFY (does a simpler way
// suffice) and the backtesting pitfalls of docs/资料. Everything shown is the server's.

/** A section of the task page, with its heading as the first child. */
function Part({ id, title, children }: { id: string; title: ReactNode; children: ReactNode }) {
  return (
    <section id={id} className="panel">
      <h2>{title}</h2>
      {children}
    </section>
  );
}

function CompanyLink({ task, ticker }: { task: string; ticker: string }) {
  return <Link to={companyPath(task, ticker)}>{ticker}</Link>;
}

/** From the quant screen to the selection: how many companies each stage kept. */
export function FunnelPart({ report, evaluations }: { report: ResearchReport; evaluations: Evaluation[] }) {
  const f = funnel(report, evaluations);
  const stages: [string, number, string][] = [
    ['量化打分', f.scored, '按 15 个因子给股票池里的每家公司打分'],
    ['量化否决', f.screenVetoed.length, f.screenVetoed.length ? `财务困境等硬规则直接排除:${f.screenVetoed.join('、')}` : '没有'],
    ['专家审读', f.examined, `量化分靠前、没被否决的公司交给三位专家读年报;其余 ${f.notExamined.length} 家只做了筛选`],
    ['专家否决', f.vetoed.length, f.vetoed.length ? f.vetoed.join('、') : '没有'],
    ['分歧大、要人复核', f.escalated.length, f.escalated.length ? f.escalated.join('、') : '没有'],
    ['委员会选中', f.selected, '委员会会持有的,只是结论,不下单'],
  ];
  return (
    <Part id="funnel" title="从筛选到结论">
      <ol className="funnel">
        {stages.map(([name, count, about]) => (
          <li key={name} style={{ '--share': f.scored ? count / f.scored : 0 } as CSSProperties}>
            <span className="stage">{name}</span>
            <span className="count-big">{count}</span>
            <span className="about">{about}</span>
          </li>
        ))}
      </ol>
    </Part>
  );
}

const ROLES: Record<string, string> = {
  footnote_forensics: '财务:读附注、审计意见和风险因素,找重述、内控缺陷、监管调查、持续经营疑虑;命中可以一票否决。',
  moat: '竞争:看回报率能不能持续(ROIC 减资本成本、毛利与资产之比),再读业务描述里的竞争地位。',
  management_capalloc: '管理层:看内部人交易、股本稀释、回购和再投资,判断赚到的钱有没有用对。',
};

/** Who read the filings for a specialist: the model, or the keywords, and why. */
function readerOf(agent: string, type: TaskType | undefined, report: ResearchReport): string {
  if (!type || type.reader === 'keywords') return '关键词';
  const forThisOne = type.reader_specialists.length === 0 || type.reader_specialists.includes(agent);
  if (!forThisOne) return '关键词(只有验证过的专家才让模型读)';
  if (report.data_gaps.includes('no_model_reading')) return '关键词(这类任务要模型读,但服务没配阅读模型)';
  return report.baseline ? '模型(另有关键词读法并排)' : '模型';
}

/** ① What was researched, on which day, from which sources. */
export function ScopePart({
  report,
  delivery,
  markets,
  goal,
}: {
  report: ResearchReport;
  delivery: Delivery | null;
  markets: string[];
  goal: string | undefined;
}) {
  const checked = delivery?.criteria_results.official_sources_only;
  return (
    <Part id="scope" title="① 范围和来源规则">
      <Facts
        items={[
          ['研究目标', goal ?? '—'],
          ['研究日期', report.as_of_date],
          ['市场', markets.join('、') || '—'],
          [
            '来源规则',
            checked === undefined
              ? '只用官方来源(SEC 申报);这次还没有核对结果'
              : checked
                ? '只用官方来源(SEC 申报);验收核对通过'
                : '只用官方来源(SEC 申报);验收核对没通过',
          ],
          ['时间规则', '只用研究日期当天及以前已经公开的数据'],
        ]}
      />
    </Part>
  );
}

/** ② The specialists, what each judges, and who read the filings for it. */
export function SplitPart({
  agents,
  report,
  type,
}: {
  agents: string[];
  report: ResearchReport;
  type: TaskType | undefined;
}) {
  return (
    <Part id="split" title="② 专家分工">
      <dl className="roles">
        {agents.map((agent) => (
          <div key={agent}>
            <dt>{specialistName(agent)}</dt>
            <dd>
              {ROLES[agent] ?? ''}
              <span className="muted"> 读年报的是:{readerOf(agent, type, report)}。</span>
            </dd>
          </div>
        ))}
      </dl>
      <p className="hint">估值、财务健康、盈利质量、成长由量化打分负责;委员会把三位专家的意见按把握加权,硬否决优先,分歧大的升级给人。</p>
    </Part>
  );
}

function Cell({ output }: { output: SpecialistOutput | undefined }) {
  if (!output) return <span className="muted">—</span>;
  const marks = [
    output.hard_veto && '否决',
    output.missingness > 0 && '缺原文',
    output.stale_data && '财报旧',
  ].filter(Boolean);
  return (
    <>
      {score(output.score)}
      {marks.length > 0 && <span className="marks">({marks.join('、')})</span>}
    </>
  );
}

/** ③ Each examined company against each specialist: the evidence, where they agree and where not. */
export function EvidencePart({
  task,
  report,
  evaluations,
}: {
  task: string;
  report: ResearchReport;
  evaluations: Evaluation[];
}) {
  const { agents, rows } = specialistMatrix(report, evaluations);
  return (
    <Part id="evidence" title="③ 专家证据">
      <p>每一格是专家的分数(-1 到 1)。点股票看三位专家各自的证据、引用的原文记录和假设。</p>
      <TableRegion caption={`专家对 ${rows.length} 家公司的意见,按委员会共识从高到低`}>
        <thead>
          <tr>
            <th scope="col">股票</th>
            {agents.map((agent) => (
              <th key={agent} scope="col">
                {specialistName(agent)}
              </th>
            ))}
            <th scope="col">共识</th>
            <th scope="col">分歧</th>
            <th scope="col">结论</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <tr key={row.ticker}>
              <th scope="row">
                <CompanyLink task={task} ticker={row.ticker} />
              </th>
              {agents.map((agent) => (
                <td key={agent} data-label={specialistName(agent)} className="num">
                  <Cell output={row.outputs[agent]} />
                </td>
              ))}
              <td data-label="共识" className="num">
                {score(row.consensus)}
              </td>
              <td data-label="分歧" className="num">
                {plain(row.dispersion)}
                {row.escalate && <span className="marks">(要人复核)</span>}
              </td>
              <td data-label="结论">
                {row.vetoReasons.length > 0 ? (
                  <span className="bad">
                    <span aria-hidden="true">✕ </span>否决
                  </span>
                ) : row.weight !== undefined ? (
                  <span className="ok">
                    <span aria-hidden="true">✓ </span>选中 {percentFromBps(row.weight)}
                  </span>
                ) : (
                  <span>能持有,没选中</span>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </TableRegion>
    </Part>
  );
}

/** ④ What the committee concludes, and the checks its citations passed. */
export function SynthesisPart({ report, delivery }: { report: ResearchReport; delivery: Delivery | null }) {
  const selected = byWeight(report.selection);
  const criteria = Object.entries(delivery?.criteria_results ?? {});
  return (
    <Part id="synthesis" title="④ 综合与引用核对">
      <p>
        委员会会持有 {selected.length} 只
        {selected.length > 0 && <>:{selected.map(([ticker, bps]) => `${ticker} ${percentFromBps(bps)}`).join('、')}</>}
        。这是研究结论,不下单。
      </p>
      {criteria.length > 0 && (
        <ul className="checks" role="list">
          {criteria.map(([criterion, passed]) => (
            <li key={criterion} className={passed ? 'ok' : 'bad'}>
              <span aria-hidden="true">{passed ? '✓ ' : '✕ '}</span>
              {criterionName(criterion)}
              <span className="visually-hidden">{passed ? ':通过' : ':没通过'}</span>
            </li>
          ))}
        </ul>
      )}
      <details>
        <summary>引用的原文记录({report.citations.length} 条)</summary>
        <p className="hint">每条是 SEC 的受理号,带「:节名」的是那份年报里的一节。</p>
        <ul className="codes">
          {report.citations.map((id) => (
            <li key={id}>
              <code>{id}</code>
            </li>
          ))}
        </ul>
      </details>
    </Part>
  );
}

/** ⑤ What could not be seen, and what is not settled: the review queue comes first. */
export function GapsPart({
  task,
  report,
  evaluations,
}: {
  task: string;
  report: ResearchReport;
  evaluations: Evaluation[];
}) {
  const queue = reviewQueue(report, evaluations);
  return (
    <Part id="gaps" title="⑤ 缺口和未决假设">
      <h3>要人复核的</h3>
      <p className="hint">专家意见分歧大的,和专家的每一次否决(规则命中的原句有人核对之前都算未决)。委员会选中的排在前面。</p>
      {queue.length === 0 ? (
        <p className="muted">没有。</p>
      ) : (
        <ul className="lines">
          {queue.map((item) => (
            <li key={item.ticker}>
              <CompanyLink task={task} ticker={item.ticker} />
              {item.selected && <span className="tag">委员会选中</span>}
              {item.disagree && <span className="tag">分歧大</span>}
              {item.vetoReasons.length > 0 && <span className="tag">否决</span>}
              <ul className="quotes">
                {item.hypotheses.map((text) => (
                  <li key={text} lang="en">
                    {text}
                  </li>
                ))}
              </ul>
            </li>
          ))}
        </ul>
      )}
      <h3>看不到的(数据缺口)</h3>
      {report.data_gaps.length === 0 ? (
        <p className="muted">没有。</p>
      ) : (
        <ul>
          {report.data_gaps.map((gap) => (
            <li key={gap}>{gapText(gap)}</li>
          ))}
        </ul>
      )}
    </Part>
  );
}

/** Diagram 6 FALSIFY: would a simpler way have chosen the same? */
export function SimplerPart({ report, evaluations }: { report: ResearchReport; evaluations: Evaluation[] }) {
  const check = quantAgainstCommittee(report, evaluations);
  const baseline = report.baseline;
  const keywords = baseline ? selectionDifference(report, baseline) : undefined;
  const list = (tickers: string[]) => (tickers.length ? tickers.join('、') : '无');
  return (
    <Part id="simpler" title="检验:更简单的做法够不够">
      <p className="hint">
        只比较选了谁,不比较收益。收益要等往前走的记录到期(<code>trade track</code>)才知道;这里只说明专家和委员会改变了什么。
      </p>
      <h3>只按量化分排序</h3>
      <p>
        量化分最高、没被量化否决的 {check.quantTop.length} 家:{list(check.quantTop)}。
      </p>
      <Facts
        items={[
          ['两种做法都选', list(check.shared)],
          ['只有量化排序会选', list(check.onlyQuant)],
          ['只有委员会选', list(check.onlyCommittee)],
        ]}
      />
      {keywords && (
        <>
          <h3>年报改由关键词读</h3>
          <p>
            {keywords.added.length === 0 && keywords.dropped.length === 0
              ? '同一天两种读法选中的股票一样。'
              : `模型读法多选了:${list(keywords.added)};少选了:${list(keywords.dropped)}。`}
          </p>
        </>
      )}
    </Part>
  );
}

const STATUS: Record<Pitfall['status'], string> = {
  handled: '已处理',
  limited: '有局限',
  not_here: '这次不涉及',
};

/** The backtesting pitfalls, against what the data declares and what verification found. */
export function PitfallsPart({ assumptions, delivery }: { assumptions: string[]; delivery: Delivery | null }) {
  const list = pitfalls(assumptions, delivery?.criteria_results.citations_pit_valid);
  const known = new Set(list.flatMap((p) => p.codes));
  const others = assumptions.filter((a) => !known.has(a));
  return (
    <Part id="pitfalls" title="回测陷阱核对">
      <p className="hint">对照 docs/资料 里的回测陷阱练习。只按数据自己的声明和这次的验收结果说,没声明的不算已处理。</p>
      <TableRegion caption="五个常见陷阱">
        <thead>
          <tr>
            <th scope="col">陷阱</th>
            <th scope="col">状态</th>
            <th scope="col">依据</th>
          </tr>
        </thead>
        <tbody>
          {list.map((p) => (
            <tr key={p.name}>
              <th scope="row">{p.name}</th>
              <td data-label="状态">
                <span className={`badge pitfall-${p.status}`}>{STATUS[p.status]}</span>
              </td>
              <td data-label="依据">
                <ul className="plain">
                  {p.said.map((text) => (
                    <li key={text}>{text}</li>
                  ))}
                </ul>
              </td>
            </tr>
          ))}
        </tbody>
      </TableRegion>
      {others.length > 0 && (
        <>
          <h3>数据的其他声明</h3>
          <ul>
            {others.map((code) => (
              <li key={code}>{assumptionText(code)}</li>
            ))}
          </ul>
        </>
      )}
    </Part>
  );
}
