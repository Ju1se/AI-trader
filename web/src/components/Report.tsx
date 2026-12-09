import type { Conclusion, ResearchReport } from '../api/types.ts';
import { byWeight, percentFromBps, plain, score } from '../format.ts';
import { gapText } from '../labels.ts';
import { selectionDifference } from '../report.ts';
import { TableRegion } from './ui.tsx';

function Conclusions({ conclusions, selection, caption }: {
  conclusions: Conclusion[];
  selection: Record<string, number>;
  caption: string;
}) {
  return (
    <TableRegion caption={caption}>
      <thead>
        <tr>
          <th scope="col">股票</th>
          <th scope="col">量化分</th>
          <th scope="col">委员会共识</th>
          <th scope="col">专家分歧</th>
          <th scope="col">结论</th>
          <th scope="col">选中权重</th>
        </tr>
      </thead>
      <tbody>
        {conclusions.map((c) => {
          const weight = selection[c.ticker];
          return (
            <tr key={c.ticker}>
              <th scope="row">{c.ticker}</th>
              <td data-label="量化分" className="num">{score(c.quant_score)}</td>
              <td data-label="委员会共识" className="num">{score(c.consensus_score)}</td>
              <td data-label="专家分歧" className="num">{plain(c.dispersion)}</td>
              <td data-label="结论">
                {c.veto_reasons.length === 0 ? (
                  <span className="ok">
                    <span aria-hidden="true">✓ </span>能持有
                  </span>
                ) : (
                  <span className="bad">
                    <span aria-hidden="true">✕ </span>否决:{c.veto_reasons.join(';')}
                  </span>
                )}
              </td>
              <td data-label="选中权重" className="num">
                {weight === undefined ? '—' : percentFromBps(weight)}
              </td>
            </tr>
          );
        })}
      </tbody>
    </TableRegion>
  );
}

/**
 * A research report (Diagram 5 RESEARCH): what the committee would hold, every examined
 * company's conclusion, what could not be seen, and what is not settled. Conclusions are
 * the server's; nothing here is computed again.
 */
export function ReportView({ report }: { report: ResearchReport }) {
  const selected = byWeight(report.selection);
  const baseline = report.baseline;
  const difference = baseline ? selectionDifference(report, baseline) : undefined;
  return (
    <div className="stack">
      <p>
        研究日期 <strong>{report.as_of_date}</strong>。委员会会持有 {selected.length} 只:
        {selected.length === 0
          ? '一只也没有。'
          : selected.map(([ticker, bps]) => `${ticker} ${percentFromBps(bps)}`).join('、')}
        。这只是结论,不下单。
      </p>

      <Conclusions
        conclusions={report.conclusions}
        selection={report.selection}
        caption={`审过的 ${report.conclusions.length} 只股票,按委员会共识从高到低`}
      />

      <section aria-labelledby="gaps-heading">
        <h3 id="gaps-heading">看不到的(数据缺口)</h3>
        {report.data_gaps.length === 0 ? (
          <p className="muted">没有。</p>
        ) : (
          <ul>
            {report.data_gaps.map((gap) => (
              <li key={gap}>{gapText(gap)}</li>
            ))}
          </ul>
        )}
      </section>

      <section aria-labelledby="hypotheses-heading">
        <h3 id="hypotheses-heading">没有定论的(未决假设)</h3>
        <p className="hint">
          专家分歧大的、专家的每一次否决(规则命中的原句有人核对之前都算未决),以及模型读时关键词报了、模型没报的负面事项。
        </p>
        {report.open_hypotheses.length === 0 ? (
          <p className="muted">没有。</p>
        ) : (
          <ul className="quotes">
            {report.open_hypotheses.map((text) => (
              <li key={text}>{text}</li>
            ))}
          </ul>
        )}
      </section>

      <details>
        <summary>引用的记录({report.citations.length} 条)</summary>
        <p className="hint">验收时核对过:每条记录在研究日期之前已经公开。</p>
        <ul className="codes">
          {report.citations.map((id) => (
            <li key={id}>
              <code>{id}</code>
            </li>
          ))}
        </ul>
      </details>

      {baseline && difference && (
        <section aria-labelledby="baseline-heading">
          <h3 id="baseline-heading">和关键词读法并排比较</h3>
          <p>
            同一天、同一批股票,年报改由关键词读。
            {difference.added.length === 0 && difference.dropped.length === 0
              ? '两种读法选中的股票一样。'
              : `模型版多选了:${difference.added.join('、') || '无'};少选了:${difference.dropped.join('、') || '无'}。`}
          </p>
          <details>
            <summary>关键词版的完整结论</summary>
            <Conclusions
              conclusions={baseline.conclusions}
              selection={baseline.selection}
              caption="关键词读法:审过的股票"
            />
          </details>
        </section>
      )}
    </div>
  );
}
