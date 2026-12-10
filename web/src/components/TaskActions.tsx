import { type FormEvent, type ReactNode, useEffect, useId, useRef, useState } from 'react';
import { api } from '../api/client.ts';
import type { Step, TaskDetail } from '../api/types.ts';
import { completenessName, gapText, questionText, timeoutName, toolName } from '../labels.ts';
import { useServer } from '../state/server.tsx';
import { RequestFields, readRequest, recallRequest, rememberRequest } from './RequestFields.tsx';
import { ErrorNote, Field, Modal, Spinner, When, useFieldChecks } from './ui.tsx';

/** What `advance` stopped at, in words. */
export function stepText(step: Step, stateLabel: (code: string) => string): string {
  switch (step.kind) {
    case 'needs_approval':
      return `停下等批准:${toolName(step.tool)}。`;
    case 'denied':
      return `闸门拒绝了这个动作:${step.reason}`;
    case 'delivered': {
      const gaps = step.gaps.length ? `;缺口:${step.gaps.map(gapText).join(';')}` : '';
      return `研究已验收并交付(${completenessName(step.completeness)})${gaps}。请发起人验收。`;
    }
    case 'handed_off':
      return `已转人工,接手人是 ${step.owner}。`;
    case 'waiting':
      return `任务停在「${stateLabel(step.state)}」。`;
  }
}

/**
 * A form inside a modal dialog, mounted each time the dialog opens. Its cancel button closes
 * the dialog the native way, `formmethod="dialog"` (Modern Web Guidance, dialog); the dialog
 * then tells the page it closed.
 */
function DialogForm({
  submitLabel,
  danger = false,
  onSubmit,
  children,
}: {
  submitLabel: string;
  danger?: boolean;
  onSubmit: (data: FormData) => Promise<void>;
  children: ReactNode;
}) {
  const form = useRef<HTMLFormElement>(null);
  useFieldChecks(form);
  // A page may hold several forms: this one takes the dialog's title as its name.
  useEffect(() => {
    const titled = form.current?.closest('dialog')?.getAttribute('aria-labelledby');
    if (titled) form.current?.setAttribute('aria-labelledby', titled);
  }, []);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>();
  const submit = async (event: FormEvent<HTMLFormElement>) => {
    const submitter = (event.nativeEvent as SubmitEvent).submitter;
    if (submitter?.getAttribute('formmethod') === 'dialog') return;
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
        <button type="submit" formMethod="dialog" formNoValidate value="cancel" data-autofocus={danger ? '' : undefined}>
          {danger ? '不了' : '取消'}
        </button>
      </div>
    </form>
  );
}

type Dialog = 'accept' | 'return' | 'reopen' | 'cancel' | 'grant' | 'deliver';

/**
 * The next step of a research task for the person looking at it: what they may do now, and
 * if it is someone else's turn, whose and until when. The server checks every rule again.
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
  const { health, states } = useServer();
  // Which dialog is open, and the how-manyth opening it is: see Modal.
  const [dialog, setDialog] = useState<{ name: Dialog | null; round: number }>({ name: null, round: 0 });
  const show = (name: Dialog) => setDialog((d) => ({ name, round: d.round + 1 }));
  const roundOf = (name: Dialog) => (dialog.name === name ? dialog.round : 0);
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

  /** Say what an action did and load the task again. */
  const done = (said: string) => {
    setDialog((d) => ({ name: null, round: d.round }));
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
      blocks.push(
        <div key="advance" className="stack">
          {health?.auto_advance ? (
            <p className="note">
              <Spinner label="研究在进行" /> 服务开着自动推进,研究会在几秒内自己往下走;也可以现在手动推进。
            </p>
          ) : (
            <p className="note">研究在运行,等有人推进。</p>
          )}
          <div className="buttons">
            <button type="button" className="primary" onClick={advance} disabled={advancing}>
              {advancing ? '推进中…' : '推进研究'}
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
    case 'AWAITING_APPROVAL':
    case 'OUTCOME_UNKNOWN':
      blocks.push(
        <p key="trading" className="note">
          这一步属于交易流程(批准写操作、和券商对账)。工作台现在只做投研,这一步请用接口或命令行处理。
        </p>,
      );
      break;
    case 'SETTLING':
      blocks.push(
        isRequester ? (
          <div key="settle" className="stack">
            <p>
              研究已交付,请验收。验收窗口到 {task.wait && <When iso={task.wait.deadline} />}
              ,到期不处理按验收通过结案。
            </p>
            <div className="buttons">
              <button type="button" className="primary" onClick={() => show('accept')}>
                验收
              </button>
              <button type="button" onClick={() => show('return')}>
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
            <button type="button" onClick={() => show('reopen')}>
              重开
            </button>
          </div>,
        );
      } else {
        blocks.push(
          <p key="done" className="muted">
            研究已完成。
          </p>,
        );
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
              <button type="button" className="primary" onClick={() => show('grant')}>
                加额度
              </button>
            )}
            <button type="button" onClick={() => show('deliver')}>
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
      blocks.push(
        <p key="verifying" className="note">
          系统在验收,不用操作。
        </p>,
      );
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
          <button type="button" className="quiet danger-text" onClick={() => show('cancel')}>
            取消研究
          </button>
        </div>
      )}
      {result && (
        <p ref={resultRef} tabIndex={-1} className="note ok">
          {result.text}
        </p>
      )}
      <ErrorNote error={error} />

      <Modal round={roundOf('accept')} title="验收这次研究">
        <DialogForm
          submitLabel="验收"
          onSubmit={async (data) => {
            await api.settle(task.id, { decision: 'accept', review_minutes: Number(data.get('minutes') || 0) });
            done('已验收。研究结束,系统写下了一条经验,等别人审核。');
          }}
        >
          <p>验收后研究结束。系统会按这个任务的记录写下一条经验,等发起人以外的人审核。</p>
          <Field label="你看报告用了几分钟" error="填 0 或正数" hint="计入人工成本。">
            {(props) => (
              <input
                {...props}
                name="minutes"
                type="number"
                min={0}
                step={0.5}
                enterKeyHint="done"
                defaultValue={3}
                data-autofocus=""
              />
            )}
          </Field>
        </DialogForm>
      </Modal>

      <Modal round={roundOf('return')} title="退回这次研究">
        <DialogForm
          submitLabel="退回"
          onSubmit={async (data) => {
            await api.settle(task.id, { decision: 'return', comment: String(data.get('comment')) });
            done('已退回,研究重新运行,算一次返工。');
          }}
        >
          <p>退回会让研究重新运行,算一次返工。现在系统还不会读退回的理由,重新运行后可能交出同样的报告。</p>
          <Field label="为什么退回" required error="请写下退回的原因">
            {(props) => <textarea {...props} name="comment" data-autofocus="" />}
          </Field>
        </DialogForm>
      </Modal>

      <Modal round={roundOf('reopen')} title="重开这次研究">
        <DialogForm
          submitLabel="重开"
          onSubmit={async (data) => {
            await api.reopen(task.id, String(data.get('reason')));
            done('已重开,研究重新运行,算一次返工。');
          }}
        >
          <p>重开会让已完成的研究重新运行,算一次返工。返工次数用完时不能重开。</p>
          <Field label="为什么重开" required error="请写下重开的原因">
            {(props) => <textarea {...props} name="reason" data-autofocus="" />}
          </Field>
        </DialogForm>
      </Modal>

      <Modal round={roundOf('cancel')} title="取消这次研究?">
        <DialogForm
          submitLabel="取消研究"
          danger
          onSubmit={async (data) => {
            await api.cancel(task.id, String(data.get('reason') ?? ''));
            done('研究已取消。');
          }}
        >
          <p>取消之后任务结束,不能恢复。</p>
          <Field label="原因" error="">
            {(props) => <textarea {...props} name="reason" />}
          </Field>
        </DialogForm>
      </Modal>

      <Modal round={roundOf('grant')} title="给这次研究加额度">
        <DialogForm
          submitLabel="加额度"
          onSubmit={async (data) => {
            await api.limit(task.id, {
              decision: 'grant',
              extra_turns: Number(data.get('turns') || 0),
              extra_spend_usd: Number(data.get('spend') || 0),
              reason: String(data.get('reason') ?? ''),
            });
            done('已加额度,研究重新运行。');
          }}
        >
          <p>额度只加在这个任务上。至少要加轮数或花费中的一项;连续被拒的次数清零,时间从现在重新算。</p>
          <Field label="多给几轮" error="填 0 或正整数">
            {(props) => (
              <input {...props} name="turns" type="number" min={0} step={1} enterKeyHint="next" defaultValue={10} data-autofocus="" />
            )}
          </Field>
          <Field label="多给多少美元" error="填 0 或正数">
            {(props) => <input {...props} name="spend" type="number" min={0} step={0.01} enterKeyHint="next" defaultValue={1} />}
          </Field>
          <Field label="原因" required error="请写下原因">
            {(props) => <textarea {...props} name="reason" />}
          </Field>
        </DialogForm>
      </Modal>

      <Modal round={roundOf('deliver')} title="交付已完成的部分?">
        <DialogForm
          submitLabel="交付"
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
  const headingId = useId();
  useFieldChecks(form);
  const [error, setError] = useState<unknown>();
  const [busy, setBusy] = useState(false);
  const initial = recallRequest(task.id);

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const body = readRequest(new FormData(event.currentTarget));
    setBusy(true);
    setError(undefined);
    try {
      const answered = await api.answer(task.id, body);
      rememberRequest(task.id, body);
      onDone(
        answered.open_questions.length
          ? `还缺:${answered.open_questions.map(questionText).join(';')}`
          : '已回答,合约定下来了,研究开始运行。',
      );
    } catch (failure) {
      setError(failure);
    } finally {
      setBusy(false);
    }
  };

  return (
    <form ref={form} className="stack" onSubmit={submit} aria-labelledby={headingId}>
      <h3 id={headingId}>回答任务的问题</h3>
      <p>任务在定合约时停下来问你:</p>
      <ul>
        {task.open_questions.map((q) => (
          <li key={q}>{questionText(q)}</li>
        ))}
      </ul>
      <p className="hint">
        回答时要把整份请求再交一次,补上缺的那项。
        {initial ? '下面填的是你建任务时写的内容。' : '这个任务不是在这个浏览器里建的,请把研究目标也写上。'}
      </p>
      <RequestFields initial={initial} questions={task.open_questions} />
      <div className="buttons">
        <button type="submit" className="primary" disabled={busy}>
          {busy ? '提交中…' : '提交回答'}
        </button>
      </div>
      <ErrorNote error={error} />
    </form>
  );
}

/** For the person a handed-off research task waits for: hand it back to the agent. */
function HandBack({
  task,
  onDone,
  onFailed,
}: {
  task: TaskDetail;
  onDone: (said: string) => void;
  onFailed: (failure: unknown) => void;
}) {
  const [busy, setBusy] = useState(false);
  const handBack = async () => {
    setBusy(true);
    try {
      await api.handBack(task.id);
      onDone('已交回,研究重新运行。');
    } catch (failure) {
      onFailed(failure);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="stack">
      <p>研究转给了你。原因:{task.handoff?.trigger_reason ?? task.state_detail ?? '没有记下'}。</p>
      <div className="buttons">
        <button type="button" className="primary" onClick={handBack} disabled={busy}>
          交回 Agent
        </button>
      </div>
    </div>
  );
}
