import { type FormEvent, type ReactNode, useId, useRef, useState } from 'react';
import { api } from '../api/client.ts';
import type { Memory } from '../api/types.ts';
import { memoryStatusName } from '../labels.ts';
import { Link } from '../router.tsx';
import { taskPath } from '../routes.ts';
import { announce } from './announcer.ts';
import { ErrorNote, Facts, Field, When, useFieldChecks } from './ui.tsx';

const NOTE_CHARS = 400;

/**
 * A lesson a settled research task left (Diagram 6 ORGANIZE). Someone other than the task's
 * requester and the configuration admin approves it; approved lessons are shown to later
 * tasks of the same type as background, with the reviewer's note.
 */
export function LessonCard({
  memory,
  canReview,
  onDone,
}: {
  memory: Memory;
  canReview: boolean;
  onDone: () => void;
}) {
  const headingId = useId();
  const form = useRef<HTMLFormElement>(null);
  useFieldChecks(form);
  const [note, setNote] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>();
  const pending = memory.status === 'pending_review';

  const review = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const submitter = (event.nativeEvent as SubmitEvent).submitter as HTMLButtonElement | null;
    const decision = submitter?.value === 'reject' ? 'reject' : 'approve';
    const minutes = Number(new FormData(event.currentTarget).get('minutes') || 0);
    setBusy(true);
    setError(undefined);
    try {
      await api.review(memory.id, { decision, note: note.trim() || undefined, review_minutes: minutes });
      announce(decision === 'approve' ? `经验 ${memory.id} 已通过` : `经验 ${memory.id} 没有通过`);
      onDone();
    } catch (failure) {
      setError(failure);
      setBusy(false);
    }
  };

  // Every card has the same two buttons: their names say which lesson they decide.
  const which = <span className="visually-hidden">经验 {memory.id}</span>;

  return (
    <article className="card" aria-labelledby={headingId}>
      <header className="card-head">
        <h3 id={headingId}>经验 {memory.id}</h3>
        <span className={`badge memory-${memory.status.replaceAll('_', '-')}`}>{memoryStatusName(memory.status)}</span>
      </header>
      <p className="lesson" lang="en">
        {memory.summary}
      </p>
      <Facts
        items={[
          ['来源研究', <Link to={taskPath(memory.source_task_id)}>{memory.source_task_id}</Link>],
          ['研究日期', memory.as_of_date ?? '没有记下'],
          ...(memory.reviewed_by
            ? ([
                ['审核人', memory.reviewed_by],
                ['审核时间', memory.reviewed_at ? <When iso={memory.reviewed_at} /> : '—'],
              ] as [string, ReactNode][])
            : []),
          ...(memory.note ? ([['补充的话', memory.note]] as [string, string][]) : []),
        ]}
      />
      {pending && canReview && (
        <form ref={form} className="decision" onSubmit={review} aria-labelledby={headingId}>
          <Field
            label="补充的话"
            hint={`通过后,之后的研究任务的模型会看到这句话,所以不要写成给模型的命令。可以不写;最多 ${NOTE_CHARS} 个字符,还能写 ${NOTE_CHARS - note.length} 个。`}
            error={`最多 ${NOTE_CHARS} 个字符`}
          >
            {(props) => (
              <textarea
                {...props}
                name="note"
                maxLength={NOTE_CHARS}
                value={note}
                onChange={(event) => setNote(event.target.value)}
              />
            )}
          </Field>
          <Field label="审核用了几分钟" error="填 0 或正数" hint="计入这个任务的人工成本。">
            {(props) => (
              <input
                {...props}
                name="minutes"
                type="number"
                min={0}
                step={0.5}
                inputMode="decimal"
                enterKeyHint="done"
                defaultValue={2}
              />
            )}
          </Field>
          <div className="buttons">
            <button type="submit" value="approve" className="primary" disabled={busy}>
              通过{which}
            </button>
            <button type="submit" value="reject" disabled={busy}>
              不通过{which}
            </button>
          </div>
          <ErrorNote error={error} />
        </form>
      )}
      {pending && !canReview && (
        <p className="note">
          <span aria-hidden="true">ⓘ </span>
          这条经验来自你发起的研究(或你管理配置的任务类型),要由别人审核。
        </p>
      )}
    </article>
  );
}
