import { api } from '../api/client.ts';
import type { SpecialistOutput } from '../api/types.ts';
import { ErrorNote, Facts, Spinner } from '../components/ui.tsx';
import { percentFromBps, plain, score } from '../format.ts';
import { gapText, specialistName } from '../labels.ts';
import { SPECIALISTS, gapsOf, hypothesesOf, quantVetoed } from '../research.ts';
import { Link, PAGE_HEADING, useTitle } from '../router.tsx';
import { companyPath, taskPath } from '../routes.ts';
import type { Heard } from '../state/changes.ts';
import { useResource } from '../state/resource.ts';

/**
 * One specialist's output, field by field as the research blueprint's message protocol has
 * it: score, confidence, hard veto, evidence, missingness, stale data, assumptions, and the
 * records it cites.
 */
function SpecialistPart({ output }: { output: SpecialistOutput }) {
  return (
    <section className="panel">
      <h2>{specialistName(output.agent)}</h2>
      <Facts
        items={[
          ['分数', score(output.score)],
          ['把握', plain(output.confidence)],
          ['否决', output.hard_veto ? '是,一票否决' : '否'],
          ['数据缺失', output.missingness > 0 ? `${plain(output.missingness)}(读不到年报原文的部分)` : '没有'],
          ['财报过期', output.stale_data ? '是:期末距研究日期超过 480 天' : '否'],
        ]}
      />
      <h3>证据</h3>
      {output.evidence.length === 0 ? (
        <p className="muted">没有。</p>
      ) : (
        <ul className="quotes">
          {output.evidence.map((text, i) => (
            <li key={i} lang="en">
              {text}
            </li>
          ))}
        </ul>
      )}
      {output.cited_record_ids.length > 0 && (
        <>
          <h3>引用的原文记录</h3>
          <ul className="codes">
            {output.cited_record_ids.map((id) => (
              <li key={id}>
                <code>{id}</code>
              </li>
            ))}
          </ul>
        </>
      )}
      {output.assumptions.length > 0 && (
        <>
          <h3>假设</h3>
          <ul className="codes">
            {output.assumptions.map((code) => (
              <li key={code} lang="en">
                <code>{code}</code>
              </li>
            ))}
          </ul>
        </>
      )}
    </section>
  );
}

/** One company in one research task: the committee's conclusion and each specialist's evidence. */
export function CompanyPage({ id, ticker }: { id: string; ticker: string }) {
  const mine = (heard: Heard) => heard.type !== 'resync' && heard.task_id === id;
  const task = useResource((signal) => api.task(id, signal), [id], mine);
  const evaluations = useResource((signal) => api.evaluations(id, signal), [id], mine);
  useTitle(`${ticker} 的证据 · 研究 ${id}`);

  const report = task.data?.delivery?.report;
  const all = evaluations.data ?? [];
  const evaluation = all.find((e) => e.ticker === ticker);
  const conclusion = report?.conclusions.find((c) => c.ticker === ticker);
  const ranked = all.toSorted((a, b) => b.quant_base_score - a.quant_base_score);
  const rank = ranked.findIndex((e) => e.ticker === ticker) + 1;
  const order = report?.conclusions.map((c) => c.ticker) ?? [];
  const at = order.indexOf(ticker);
  const before = at > 0 ? order[at - 1] : undefined;
  const after = at >= 0 && at < order.length - 1 ? order[at + 1] : undefined;
  const weight = report?.selection[ticker];
  const outputs = (evaluation?.worker_outputs ?? []).toSorted(
    (a, b) => SPECIALISTS.indexOf(a.agent as never) - SPECIALISTS.indexOf(b.agent as never),
  );
  const loading = !task.data || !evaluations.data;

  const verdict = () => {
    if (!evaluation) return '—';
    if (evaluation.hard_veto) return `否决:${evaluation.veto_reasons.join(';')}`;
    if (weight !== undefined) return `委员会选中,权重 ${percentFromBps(weight)}`;
    return conclusion ? '能持有,没选中' : '只做了量化筛选,没让专家审';
  };

  return (
    <article className="page" aria-labelledby={PAGE_HEADING}>
      <header className="page-head">
        <nav aria-label="位置" className="crumbs">
          <ol>
            <li>
              <Link to="/">研究任务</Link>
            </li>
            <li>
              <Link to={taskPath(id)}>研究 {id}</Link>
            </li>
            <li aria-current="page">{ticker}</li>
          </ol>
        </nav>
        <h1 id={PAGE_HEADING} tabIndex={-1}>
          {ticker} 的证据
        </h1>
        {report && <p className="muted">研究日期 {report.as_of_date},只用当天及以前已经公开的数据。</p>}
      </header>

      <ErrorNote error={task.error ?? evaluations.error} />
      {loading && !task.error && <Spinner label="正在读取证据" />}
      {!loading && !evaluation && <p className="empty">这次研究里没有 {ticker}。</p>}

      {evaluation && (
        <>
          <section className="panel emphasis">
            <h2>委员会的结论</h2>
            <Facts
              items={[
                ['结论', verdict()],
                ['量化分', `${score(evaluation.quant_base_score)}(第 ${rank} / ${all.length} 名)`],
                ['委员会共识', score(evaluation.consensus_score)],
                ['专家分歧', `${plain(evaluation.dispersion)}${evaluation.escalate_review ? ',分歧大,要人复核' : ''}`],
              ]}
            />
            {quantVetoed(evaluation) && (
              <p className="note">
                <span aria-hidden="true">ⓘ </span>
                量化硬规则直接否决了它(<span lang="en">{evaluation.veto_reasons.join('; ')}</span>),没有交给专家。
              </p>
            )}
          </section>

          {outputs.map((output) => (
            <SpecialistPart key={output.agent} output={output} />
          ))}

          {report && (
            <section className="panel">
              <h2>没有定论的和看不到的</h2>
              {hypothesesOf(report, ticker).length === 0 && gapsOf(report, ticker).length === 0 ? (
                <p className="muted">没有。</p>
              ) : (
                <ul>
                  {hypothesesOf(report, ticker).map((text) => (
                    <li key={text} lang="en">
                      {text}
                    </li>
                  ))}
                  {gapsOf(report, ticker).map((gap) => (
                    <li key={gap}>{gapText(gap)}</li>
                  ))}
                </ul>
              )}
            </section>
          )}

          {(before || after) && (
            <nav aria-label="专家审过的其他公司" className="pager">
              {before && (
                <Link to={companyPath(id, before)} rel="prev">
                  <span aria-hidden="true">← </span>上一家 {before}
                </Link>
              )}
              {after && (
                <Link to={companyPath(id, after)} rel="next">
                  下一家 {after}
                  <span aria-hidden="true"> →</span>
                </Link>
              )}
            </nav>
          )}
        </>
      )}
    </article>
  );
}
