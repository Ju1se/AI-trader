import { type FormEvent, useRef, useState } from 'react';
import { api } from '../api/client.ts';
import { announce } from '../components/announcer.ts';
import { RequestFields, readRequest, rememberRequest } from '../components/RequestFields.tsx';
import { ErrorNote, useFieldChecks } from '../components/ui.tsx';
import { TASK_TYPES } from '../labels.ts';
import { PAGE_HEADING, navigate } from '../router.tsx';
import { taskPath } from '../routes.ts';
import { useServer } from '../state/server.tsx';

export function NewTaskPage() {
  const { taskTypes } = useServer();
  const form = useRef<HTMLFormElement>(null);
  useFieldChecks(form);
  const [type, setType] = useState('equity_research');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>();
  const offered = taskTypes.length ? taskTypes.map((t) => t.task_type) : Object.keys(TASK_TYPES);

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const body = readRequest(new FormData(event.currentTarget), type);
    setBusy(true);
    setError(undefined);
    try {
      const { created, task } = await api.create(body);
      rememberRequest(task.id, body);
      announce(created ? `已创建任务 ${task.id}` : `同样的请求已经有任务 ${task.id},已打开它`);
      navigate(taskPath(task.id));
    } catch (failure) {
      setError(failure);
      setBusy(false);
    }
  };

  return (
    <article className="page narrow" aria-labelledby={PAGE_HEADING}>
      <header className="page-head">
        <h1 id={PAGE_HEADING} tabIndex={-1}>
          新建任务
        </h1>
        <p className="muted">任务建好后,系统先定合约;缺的东西会停下来问你。</p>
      </header>
      <form ref={form} className="stack panel" onSubmit={submit}>
        <fieldset>
          <legend>做什么</legend>
          {offered.map((code) => (
            <label key={code} className="choice">
              <input
                type="radio"
                name="task_type"
                value={code}
                checked={type === code}
                onChange={() => setType(code)}
              />
              <span>
                <strong>{TASK_TYPES[code]?.name ?? code}</strong>
                <span className="hint">{TASK_TYPES[code]?.about ?? ''}</span>
              </span>
            </label>
          ))}
        </fieldset>

        <RequestFields type={type} />

        <ErrorNote error={error} />
        <div className="buttons">
          <button type="submit" className="primary" disabled={busy}>
            {busy ? '创建中…' : '创建'}
          </button>
        </div>
      </form>
    </article>
  );
}
