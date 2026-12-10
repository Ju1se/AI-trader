import { type FormEvent, useRef, useState } from 'react';
import { api } from '../api/client.ts';
import { announce } from '../components/announcer.ts';
import { RequestFields, readRequest, rememberRequest } from '../components/RequestFields.tsx';
import { ErrorNote, useFieldChecks } from '../components/ui.tsx';
import { PAGE_HEADING, navigate, useTitle } from '../router.tsx';
import { taskPath } from '../routes.ts';

/** Start a research task: the quant screen, three specialists, the committee, a report. */
export function NewTaskPage() {
  const form = useRef<HTMLFormElement>(null);
  useFieldChecks(form);
  useTitle('新建研究');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>();

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const body = readRequest(new FormData(event.currentTarget));
    setBusy(true);
    setError(undefined);
    try {
      const { created, task } = await api.create(body);
      rememberRequest(task.id, body);
      announce(created ? `已开始研究 ${task.id}` : `同样的请求已经有研究 ${task.id},已打开它`);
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
          新建研究
        </h1>
        <p className="muted">
          量化筛选股票池,三位专家读最新的年报,投资委员会给出结论,交付一份研究报告。只研究,不下单。任务建好后系统先定合约,缺的东西会停下来问你。
        </p>
      </header>
      <form ref={form} className="stack panel" onSubmit={submit} aria-labelledby={PAGE_HEADING}>
        <RequestFields />
        <ErrorNote error={error} />
        <div className="buttons">
          <button type="submit" className="primary" disabled={busy}>
            {busy ? '开始中…' : '开始研究'}
          </button>
        </div>
      </form>
    </article>
  );
}
