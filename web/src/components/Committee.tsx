import type { Evaluation } from '../api/types.ts';
import { plain, score } from '../format.ts';
import { specialistName } from '../labels.ts';
import { TableRegion } from './ui.tsx';

/**
 * The committee's view of each company and the evidence each specialist gave: the scores
 * the code computed and the sentences it quotes from the filings, with the records cited.
 */
export function Committee({ evaluations }: { evaluations: Evaluation[] }) {
  if (evaluations.length === 0) return <p className="muted">还没有委员会结论。</p>;
  const sorted = evaluations.toSorted((a, b) => b.consensus_score - a.consensus_score);
  return (
    <div className="stack">
      {sorted.map((e) => (
        <details key={e.ticker} className="company">
          <summary>
            <strong>{e.ticker}</strong>
            <span>共识 {score(e.consensus_score)}</span>
            <span>量化 {score(e.quant_base_score)}</span>
            <span>分歧 {plain(e.dispersion)}</span>
            {e.hard_veto && (
              <span className="bad">
                <span aria-hidden="true">✕ </span>否决
              </span>
            )}
            {e.escalate_review && (
              <span className="warn">
                <span aria-hidden="true">! </span>分歧大,需要人复核
              </span>
            )}
          </summary>
          {e.veto_reasons.length > 0 && <p className="bad">否决原因:{e.veto_reasons.join(';')}</p>}
          <TableRegion caption={`${e.ticker} 的三位专家`}>
            <thead>
              <tr>
                <th scope="col">专家</th>
                <th scope="col">分数</th>
                <th scope="col">把握</th>
                <th scope="col">数据缺失</th>
                <th scope="col">否决</th>
                <th scope="col">财报过期</th>
              </tr>
            </thead>
            <tbody>
              {e.worker_outputs.map((w) => (
                <tr key={w.agent}>
                  <th scope="row">{specialistName(w.agent)}</th>
                  <td data-label="分数" className="num">{score(w.score)}</td>
                  <td data-label="把握" className="num">{plain(w.confidence)}</td>
                  <td data-label="数据缺失" className="num">{plain(w.missingness)}</td>
                  <td data-label="否决">{w.hard_veto ? '是' : '否'}</td>
                  <td data-label="财报过期">{w.stale_data ? '是' : '否'}</td>
                </tr>
              ))}
            </tbody>
          </TableRegion>
          {e.worker_outputs.map((w) => (
            <section key={w.agent} aria-label={`${specialistName(w.agent)}的证据`} className="evidence">
              <h4>{specialistName(w.agent)}的证据</h4>
              {w.evidence.length === 0 ? (
                <p className="muted">没有。</p>
              ) : (
                <ul className="quotes">
                  {w.evidence.map((text, i) => (
                    <li key={i}>{text}</li>
                  ))}
                </ul>
              )}
              {w.cited_record_ids.length > 0 && (
                <p className="hint">
                  引用:{w.cited_record_ids.map((id) => <code key={id}>{id}</code>)}
                </p>
              )}
            </section>
          ))}
        </details>
      ))}
    </div>
  );
}
