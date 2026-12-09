import { type FormEvent, type ReactNode, useEffect, useRef, useState } from 'react';
import { api } from '../api/client.ts';
import type { Step, TaskDetail } from '../api/types.ts';
import { completenessName, gapText, questionText, timeoutName, toolName } from '../labels.ts';
import { useServer } from '../state/server.tsx';
import { ApprovalCard } from './Approval.tsx';
import { RequestFields, readRequest, recallRequest, rememberRequest } from './RequestFields.tsx';
import { ErrorNote, Field, Modal, Spinner, When, useFieldChecks } from './ui.tsx';

/** What `advance` stopped at, in words. */
export function stepText(step: Step, stateLabel: (code: string) => string): string {
  switch (step.kind) {
    case 'needs_approval':
      return `停下等批准:${toolName(step.tool)}。批准人在收件箱里处理。`;
    case 'denied':
      return `闸门拒绝了这个动作:${step.reason}`;
    case 'delivered': {
      const gaps = step.gaps.length ? `;缺口:${step.gaps.map(gapText).join(';')}` : '';
      return `已验收并交付(${completenessName(step.completeness)})${gaps}。请发起人验收。`;
    }
    case 'handed_off':
      return `已转人工,接手人是 ${step.owner}。`;
    case 'waiting':
      return `任务停在「${stateLabel(step.state)}」。`;
  }
}

/** A form inside a modal dialog, mounted each time the dialog opens. */
function DialogForm({
  submitLabel,
  danger = false,
  onCancel,
  onSubmit,
  children,
}: {
  submitLabel: string;
  danger?: boolean;
  onCancel: () => void;
  onSubmit: (data: FormData) => Promise<void>;
  children: ReactNode;
}) {
  const form = useRef<HTMLFormElement>(null);
  useFieldChecks(form);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>();
  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    setBusy(true);
    setError(undefined);
    try {
      await onSubmit(new FormData(event.currentTarget));
    } catch (failure) {
      setError(failure);
      setBusy(false);
    }
  };
  return (
    <form ref={form} className="stack" onSubmit={submit}>
      {children}
      <ErrorNote error={error} />
      <div className="buttons">
        <button type="submit" className={danger ? 'danger' : 'primary'} disabled={busy}>
          {busy ? '处理中…' : submitLabel}
        </button>
        <button type="button" onClick={onCancel} data-autofocus={danger ? '' : undefined}>
          {danger ? '不了' : '取消'}
        </button>
      </div>
    </form>
  );
}

type Dialog = 'accept' | 'return' | 'reopen' | 'cancel' | 'grant' | 'deliver' | null;

/**
 * The next step of a task for the person looking at it: what they may do now, and if it is
 * someone else's turn, whose and until when. The server checks every rule again.
 */
export function TaskActions({
  task,
  user,
  onChanged,
}: {
  task: TaskDetail;
  user: string;
  onChanged: () => void;
}) {
  const { health, states, admins } = useServer();
  const [dialog, setDialog] = useState<Dialog>(null);
  const [advancing, setAdvancing] = useState(false);
  // What the last action did. It takes the focus: the control that started the action is
  // often gone once the task moves on, and focus would otherwise fall to the page's top.
  const [result, setResult] = useState<{ text: string; at: number }>();
  const resultRef = useRef<HTMLParagraphElement>(null);
  useEffect(() => {
    if (result) resultRef.current?.focus();
  }, [result]);
  const [error, setError] = useState<unknown>();
  const stateLabel = (code: string) => states.find((s) => s.state === code)?.state_label ?? code;
  const isRequester = user === task.requester;
  const waitsForUser = task.wait?.owner === user;
  const close = () => setDialog(null);

  /** Run an action, then say so and load the task again. */
  const done = (said: string) => {
    setDialog(null);
    setResult({ text: said, at: Date.now() });
    setError(undefined);
    onChanged();
  };
  const failed = (failure: unknown) => {
    setError(failure);
    onChanged();
  };

  const advance = async () => {
    setAdvancing(true);
    setError(undefined);
    setResult(undefined);
    try {
      const { step } = await api.advance(task.id);
      done(stepText(step, stateLabel));
    } catch (failure) {
      failed(failure);
    } finally {
      setAdvancing(false);
    }
  };

  const blocks: ReactNode[] = [];
  const turnOf = (who: string, what: string) => (
    <p className="note" key="turn">
      <span aria-hidden="true">ⓘ </span>
      等 <strong>{who}</strong> {what}
      {task.wait && (
        <>
          ,期限 <When iso={task.wait.deadline} />,到期{timeoutName(task.wait.on_timeout)}
        </>
      )}
      。
    </p>
  );

  switch (task.state) {
    case 'RUNNING':
    case 'OUTCOME_UNKNOWN':
      blocks.push(
        <div key="advance" className="stack">
          {health?.auto_advance ? (
            <p className="note">
              <Spinner label="任务在运行" /> 服务开着自动推进,任务会在几秒内自己往下走;也可以现在手动推进。
            </p>
          ) : (
            <p className="note">
              任务在运行,等有人推进。{task.state === 'OUTCOME_UNKNOWN' && '推进时会先向券商对账。'}
            </p>
          )}
          <div className="buttons">
            <button type="button" className="primary" onClick={advance} disabled={advancing}>
              {advancing ? '推进中…' : '推进'}
            </button>
            {advancing && <Spinner label="推进中" />}
          </div>
          {advancing && <p className="hint">接了模型时,一次推进可能要几分钟。</p>}
        </div>,
      );
      break;
    case 'AWAITING_INPUT':
      blocks.push(
        isRequester ? (
          <AnswerForm key="answer" task={task} onDone={done} />
        ) : (
          turnOf(task.requester, `回答:${task.open_questions.map(questionText).join(';')}`)
        ),
      );
      break;
    case 'AWAITING_APPROVAL': {
      const pending = task.approvals.filter((a) => a.status === 'PENDING');
      const admin = admins[task.task_type];
      for (const approval of pending) {
        const why =
          approval.requester === user
            ? '你是这个任务的发起人'
            : admin === user
              ? '你是这类任务的配置管理员'
              : undefined;
        blocks.push(
          <ApprovalCard
            key={approval.id}
            approval={approval}
            canDecide={!why}
            why={why}
            showTask={false}
            onDone={() => done('批准已处理。')}
          />,
        );
      }
      break;
    }
    case 'SETTLING':
      blocks.push(
        isRequester ? (
          <div key="settle" className="stack">
            <p>
              任务已交付,请验收。验收窗口到 {task.wait && <When iso={task.wait.deadline} />}
              ,到期不处理按验收通过结案。
            </p>
            <div className="buttons">
              <button type="button" className="primary" onClick={() => setDialog('accept')}>
                验收
              </button>
              <button type="button" onClick={() => setDialog('return')}>
                退回
              </button>
            </div>
          </div>
        ) : (
          turnOf(task.requester, '验收')
        ),
      );
      break;
    case 'COMPLETED':
      if (isRequester) {
        blocks.push(
          <div key="reopen" className="buttons">
            <button type="button" onClick={() => setDialog('reopen')}>
              重开
            </button>
          </div>,
        );
      } else {
        blocks.push(<p key="done" className="muted">任务已完成。</p>);
      }
      break;
    case 'LIMIT_REACHED': {
      const onlyDeliver = task.state_detail === 'max_reworks' || task.state_detail === 'max_retries';
      blocks.push(
        <p key="why">
          用完了上限:<code>{task.state_detail}</code>。
        </p>,
      );
      blocks.push(
        waitsForUser ? (
          <div key="limit" className="buttons">
            {!onlyDeliver && (
              <button type="button" className="primary" onClick={() => setDialog('grant')}>
                加额度
              </button>
            )}
            <button type="button" onClick={() => setDialog('deliver')}>
              交付已完成的部分
            </button>
          </div>
        ) : (
          turnOf(task.wait?.owner ?? '负责人', '处理')
        ),
      );
      break;
    }
    case 'HANDED_OFF':
      blocks.push(
        waitsForUser ? (
          <HandBack key="handoff" task={task} onDone={done} onFailed={failed} />
        ) : (
          turnOf(task.wait?.owner ?? '接手人', '接手处理')
        ),
      );
      break;
    case 'VERIFYING':
      blocks.push(<p key="verifying" className="note">系统在验收,不用操作。</p>);
      break;
    default:
      blocks.push(
        <p key="ended" className="muted">
          任务已结束{task.state_detail ? `:${task.state_detail}` : ''}。
        </p>,
      );
  }

  const cancellable = isRequester && task.allowed_next_states.includes('CANCELLED');

  return (
    <div className="stack">
      {blocks}
      {cancellable && (
        <div className="buttons">
          <button type="button" className="quiet danger-text" onClick={() => setDialog('cancel')}>
            取消任务
          </button>
        </div>
      )}
      {result && (
        <p ref={resultRef} tabIndex={-1} className="note ok">
          {result.text}
        </p>
      )}
      <ErrorNote error={error} />

      <Modal open={dialog === 'accept'} title="验收这个任务" onClose={close}>
        <DialogForm
          submitLabel="验收"
          onCancel={close}
          onSubmit={async (data) => {
            await api.settle(task.id, {
              decision: 'accept',
              review_minutes: Number(data.get('minutes') || 0),
            });
            done('已验收。任务结束,系统写下了一条经验,等别人审核。');
          }}
        >
          <p>验收后任务结束。系统会按这个任务的记录写下一条经验,等发起人以外的人审核。</p>
          <Field label="你看报告用了几分钟" error="填 0 或正数" hint="计入人工成本。">
            {(props) => (
              <input {...props} name="minutes" type="number" min={0} step={0.5} defaultValue={3} data-autofocus="" />
            )}
          </Field>
        </DialogForm>
      </Modal>

      <Modal open={dialog === 'return'} title="退回这个任务" onClose={close}>
        <DialogForm
          submitLabel="退回"
          onCancel={close}
          onSubmit={async (data) => {
            await api.settle(task.id, { decision: 'return', comment: String(data.get('comment')) });
            done('已退回,任务重新运行,算一次返工。');
          }}
        >
          <p>退回会让任务重新运行,算一次返工。</p>
          <Field label="为什么退回" error="请写下退回的原因">
            {(props) => <textarea {...props} name="comment" required data-autofocus="" />}
          </Field>
        </DialogForm>
      </Modal>

      <Modal open={dialog === 'reopen'} title="重开这个任务" onClose={close}>
        <DialogForm
          submitLabel="重开"
          onCancel={close}
          onSubmit={async (data) => {
            await api.reopen(task.id, String(data.get('reason')));
            done('已重开,任务重新运行,算一次返工。');
          }}
        >
          <p>重开会让已完成的任务重新运行,算一次返工。返工次数用完时不能重开。</p>
          <Field label="为什么重开" error="请写下重开的原因">
            {(props) => <textarea {...props} name="reason" required data-autofocus="" />}
          </Field>
        </DialogForm>
      </Modal>

      <Modal open={dialog === 'cancel'} title="取消这个任务?" onClose={close}>
        <DialogForm
          submitLabel="取消任务"
          danger
          onCancel={close}
          onSubmit={async (data) => {
            await api.cancel(task.id, String(data.get('reason') ?? ''));
            done('任务已取消。');
          }}
        >
          <p>取消之后任务结束,它还没处理的批准会作废。还有已发出、结果未定的动作时不能取消。</p>
          <Field label="原因(可以不写)" error="">
            {(props) => <textarea {...props} name="reason" />}
          </Field>
        </DialogForm>
      </Modal>

      <Modal open={dialog === 'grant'} title="给这个任务加额度" onClose={close}>
        <DialogForm
          submitLabel="加额度"
          onCancel={close}
          onSubmit={async (data) => {
            await api.limit(task.id, {
              decision: 'grant',
              extra_turns: Number(data.get('turns') || 0),
              extra_spend_usd: Number(data.get('spend') || 0),
              reason: String(data.get('reason') ?? ''),
            });
            done('已加额度,任务重新运行。');
          }}
        >
          <p>额度只加在这个任务上。至少要加轮数或花费中的一项;连续被拒的次数清零,时间从现在重新算。</p>
          <Field label="多给几轮" error="填 0 或正整数">
            {(props) => <input {...props} name="turns" type="number" min={0} step={1} defaultValue={10} data-autofocus="" />}
          </Field>
          <Field label="多给多少美元" error="填 0 或正数">
            {(props) => <input {...props} name="spend" type="number" min={0} step={0.01} defaultValue={1} />}
          </Field>
          <Field label="原因" error="请写下原因">
            {(props) => <textarea {...props} name="reason" required />}
          </Field>
        </DialogForm>
      </Modal>

      <Modal open={dialog === 'deliver'} title="交付已完成的部分?" onClose={close}>
        <DialogForm
          submitLabel="交付"
          onCancel={close}
          onSubmit={async () => {
            await api.limit(task.id, { decision: 'deliver' });
            done('已交付已完成的部分,等发起人验收。');
          }}
        >
          <p>系统会验收并交付已经完成的部分,交付清单标为「部分」,缺口里写明因触上限停下。什么都没做成时转人工。</p>
        </DialogForm>
      </Modal>
    </div>
  );
}

/**
 * The requester's answer to what framing asked. The API frames the task again from a whole
 * request, so every field is here, with the ones asked about marked; it starts from what
 * this browser sent when it created the task.
 */
function AnswerForm({ task, onDone }: { task: TaskDetail; onDone: (said: string) => void }) {
  const form = useRef<HTMLFormElement>(null);
  useFieldChecks(form);
  const [error, setError] = useState<unknown>();
  const [busy, setBusy] = useState(false);
  const initial = recallRequest(task.id);

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const body = readRequest(new FormData(event.currentTarget), task.task_type);
    setBusy(true);
    setError(undefined);
    try {
      const answered = await api.answer(task.id, body);
      rememberRequest(task.id, body);
      onDone(
        answered.open_questions.length
          ? `还缺:${answered.open_questions.map(questionText).join(';')}`
          : '已回答,合约定下来了,任务开始运行。',
      );
    } catch (failure) {
      setError(failure);
    } finally {
      setBusy(false);
    }
  };

  return (
    <form ref={form} className="stack" onSubmit={submit}>
      <p>任务在定合约时停下来问你:</p>
      <ul>
        {task.open_questions.map((q) => (
          <li key={q}>{questionText(q)}</li>
        ))}
      </ul>
      <p className="hint">
        回答时要把整份请求再交一次,补上缺的那项。
        {initial ? '下面填的是你建任务时写的内容。' : '这个任务不是在这个浏览器里建的,请把目标也写上。'}
      </p>
      <RequestFields type={task.task_type} initial={initial} questions={task.open_questions} />
      <div className="buttons">
        <button type="submit" className="primary" disabled={busy}>
          {busy ? '提交中…' : '回答'}
        </button>
      </div>
      <ErrorNote error={error} />
    </form>
  );
}

/** For the person a handed-off task waits for: settle what the system could not, then hand it back. */
function HandBack({
  task,
  onDone,
  onFailed,
}: {
  task: TaskDetail;
  onDone: (said: string) => void;
  onFailed: (failure: unknown) => void;
}) {
  const pending = task.handoff?.pending_actions ?? [];
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<'sent' | 'not_sent'>('sent');

  const handBack = async () => {
    setBusy(true);
    try {
      await api.handBack(task.id);
      onDone('已交回,任务重新运行。');
    } catch (failure) {
      onFailed(failure);
    } finally {
      setBusy(false);
    }
  };

  const resolve = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const data = new FormData(event.currentTarget);
    setBusy(true);
    try {
      await api.resolve(task.id, {
        idempotency_key: String(data.get('key')),
        outcome,
        receipt_id: outcome === 'sent' ? String(data.get('receipt') || '') || undefined : undefined,
      });
      onDone('已记下这个动作的结果。');
    } catch (failure) {
      onFailed(failure);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="stack">
      <p>任务转给了你。原因:{task.handoff?.trigger_reason ?? task.state_detail ?? '没有记下'}。</p>
      {pending.length > 0 && (
        <form className="stack card" onSubmit={resolve}>
          <h3>记下一个系统查不清的动作</h3>
          <p className="hint">动作发出去了,但券商那边的记录对不上。查明之后在这里记下;交付前系统仍会自己向券商核对。</p>
          <label>
            动作
            <select name="key" required>
              {pending.map((key) => (
                <option key={key} value={key}>
                  {key}
                </option>
              ))}
            </select>
          </label>
          <fieldset>
            <legend>实际怎样了</legend>
            <label>
              <input type="radio" name="outcome" checked={outcome === 'sent'} onChange={() => setOutcome('sent')} />
              发出去了
            </label>
            <label>
              <input type="radio" name="outcome" checked={outcome === 'not_sent'} onChange={() => setOutcome('not_sent')} />
              没发出去(它用过的批准会退回,交回后用同一个幂等键重发)
            </label>
          </fieldset>
          {outcome === 'sent' && (
            <label>
              券商回执号
              <input name="receipt" />
            </label>
          )}
          <div className="buttons">
            <button type="submit" disabled={busy}>
              记下
            </button>
          </div>
        </form>
      )}
      <div className="buttons">
        <button type="button" className="primary" onClick={handBack} disabled={busy}>
          交回 Agent
        </button>
      </div>
    </div>
  );
}
