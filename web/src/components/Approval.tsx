import { type FormEvent, type ReactNode, useId, useState } from 'react';
import { api } from '../api/client.ts';
import type { Approval } from '../api/types.ts';
import { byWeight, percentFromBps, usdFromCents } from '../format.ts';
import { approvalStatusName, toolName } from '../labels.ts';
import { Link } from '../router.tsx';
import { taskPath } from '../routes.ts';
import { announce } from './announcer.ts';
import { ErrorNote, Facts, TableRegion, When } from './ui.tsx';

const TIERS: Record<string, string> = {
  R3: 'R3:后果重大、不可撤回。你批准的是下面这份确切的内容,只能用一次。',
  R2: 'R2:可以撤回的写入。这类任务的每个动作都要一个人批准。',
};

interface OrderPayload {
  draft_id?: string;
  as_of_date?: string;
  weights_bps?: Record<string, number>;
  markets?: string[];
  portfolio_capital_cents?: number | null;
}

/** The exact content of an approval, the thing a person approves: weights first. */
function Payload({ payload }: { payload: unknown }) {
  const known = (payload ?? {}) as OrderPayload;
  if (!known.weights_bps) {
    return <pre className="payload">{JSON.stringify(payload, null, 2)}</pre>;
  }
  const facts: [string, string][] = [];
  if (known.as_of_date) facts.push(['调仓日', known.as_of_date]);
  if (typeof known.portfolio_capital_cents === 'number') {
    facts.push(['资金', usdFromCents(known.portfolio_capital_cents)]);
  }
  if (known.markets) facts.push(['市场', known.markets.join('、')]);
  if (known.draft_id) facts.push(['草稿', known.draft_id]);
  return (
    <>
      <Facts items={facts} />
      <TableRegion caption="批准的权重">
        <thead>
          <tr>
            <th scope="col">股票</th>
            <th scope="col">权重</th>
          </tr>
        </thead>
        <tbody>
          {byWeight(known.weights_bps).map(([ticker, bps]) => (
            <tr key={ticker}>
              <th scope="row">{ticker}</th>
              <td data-label="权重" className="num">
                {percentFromBps(bps)}
              </td>
            </tr>
          ))}
        </tbody>
      </TableRegion>
    </>
  );
}

/**
 * One approval: what is asked, under which rule, the exact content, and, for a person who
 * may decide it, the decision. The rule and the content come first (docs/api.md).
 */
export function ApprovalCard({
  approval,
  canDecide,
  why,
  showTask = true,
  onDone,
}: {
  approval: Approval;
  canDecide: boolean;
  why?: string;
  showTask?: boolean;
  onDone: () => void;
}) {
  const headingId = useId();
  const reasonId = useId();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>();
  const pending = approval.status === 'PENDING';

  const decide = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const submitter = (event.nativeEvent as SubmitEvent).submitter as HTMLButtonElement | null;
    const decision = submitter?.value === 'reject' ? 'reject' : 'approve';
    const reason = String(new FormData(event.currentTarget).get('reason') ?? '').trim();
    setBusy(true);
    setError(undefined);
    try {
      await api.decide(approval.id, decision, reason);
      announce(decision === 'approve' ? `已批准${toolName(approval.tool)}` : `已否决${toolName(approval.tool)}`);
      onDone();
    } catch (failure) {
      setError(failure);
      setBusy(false);
    }
  };

  return (
    <article className="card" aria-labelledby={headingId}>
      <header className="card-head">
        <h3 id={headingId}>
          {toolName(approval.tool)}
          {approval.tier && <span className="tag">{approval.tier}</span>}
        </h3>
        <span className={`badge approval-${approval.status.toLowerCase()}`}>
          {approvalStatusName(approval.status)}
        </span>
      </header>
      <p className="rule">{(approval.tier && TIERS[approval.tier]) || approval.rule}</p>
      <Payload payload={approval.payload} />
      <Facts
        items={[
          ...(showTask
            ? ([['任务', <Link to={taskPath(approval.task_id)}>{approval.task_id}</Link>]] as [string, ReactNode][])
            : []),
          ['发起人', approval.requester],
          [pending ? '过期' : '到期', <When iso={approval.expires_at} />],
          ['内容指纹', <code>{approval.payload_hash.slice(0, 16)}</code>],
          ...(approval.approver ? ([['处理人', approval.approver]] as [string, string][]) : []),
          ...(approval.note ? ([['说明', approval.note]] as [string, string][]) : []),
        ]}
      />
      {pending && canDecide && (
        <form className="decision" onSubmit={decide}>
          <label htmlFor={reasonId}>理由(可以不写)</label>
          <textarea id={reasonId} name="reason" rows={2} maxLength={500} />
          <div className="buttons">
            <button type="submit" value="approve" className="primary" disabled={busy}>
              批准
            </button>
            <button type="submit" value="reject" className="danger" disabled={busy}>
              否决
            </button>
          </div>
          <ErrorNote error={error} />
        </form>
      )}
      {pending && !canDecide && why && (
        <p className="note">
          <span aria-hidden="true">ⓘ </span>
          {why},不能批准。请换成别人(比如 bob)来批。
        </p>
      )}
    </article>
  );
}
