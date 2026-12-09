import type { ReactNode } from 'react';
import { api } from '../api/client.ts';
import type { Approval, Memory, Page, Task } from '../api/types.ts';
import { ApprovalCard } from '../components/Approval.tsx';
import { LessonCard } from '../components/Lesson.tsx';
import { ErrorNote, Spinner, StateBadge, When } from '../components/ui.tsx';
import { inboxOf } from '../inbox.ts';
import { taskTypeName } from '../labels.ts';
import { Link, PAGE_HEADING } from '../router.tsx';
import { taskPath } from '../routes.ts';
import { useUser } from '../state/identity.ts';
import { type Resource, useResource } from '../state/resource.ts';
import { useServer } from '../state/server.tsx';

export interface InboxData {
  tasks: Page<Task>;
  approvals: Page<Approval>;
  memories: Page<Memory>;
}

/** Everything the inbox is worked out from, loaded again on every change. */
export function useInboxData(): Resource<InboxData> {
  return useResource(
    async (signal) => {
      const [tasks, approvals, memories] = await Promise.all([
        api.tasks({ limit: 200 }, signal),
        api.approvals('PENDING', signal),
        api.memories('pending_review', signal),
      ]);
      return { tasks, approvals, memories };
    },
    [],
    () => true,
  );
}

function Group({ id, title, count, children }: { id: string; title: string; count: number; children: ReactNode }) {
  return (
    <section aria-labelledby={id} className="panel">
      <h2 id={id} tabIndex={-1}>
        {title} <span className="count">{count}</span>
      </h2>
      {count === 0 ? <p className="muted">没有。</p> : children}
    </section>
  );
}

function TaskLine({ task, children }: { task: Task; children: ReactNode }) {
  return (
    <li>
      <Link to={taskPath(task.id)}>{task.id}</Link> <span>{taskTypeName(task.task_type)}</span>{' '}
      <StateBadge state={task.state} label={task.state_label} /> {children}
    </li>
  );
}

export function InboxPage() {
  const user = useUser();
  const { admins } = useServer();
  const data = useInboxData();
  const d = data.data;
  const inbox = d && inboxOf(user, d.tasks.items, d.approvals.items, d.memories.items, admins);
  // A decided card leaves its group: the group's heading takes the focus it held.
  const decided = (heading: string) => () => {
    data.reload();
    document.getElementById(heading)?.focus();
  };

  return (
    <article className="page" aria-labelledby={PAGE_HEADING}>
      <header className="page-head">
        <h1 id={PAGE_HEADING} tabIndex={-1}>
          收件箱
        </h1>
        <p className="muted">
          以 <strong>{user}</strong> 的身份看:等你批准、回答、验收、处理和审核的事。换人在页面右上角。
        </p>
      </header>
      <ErrorNote error={data.error} />
      {!inbox && !data.error && <Spinner label="正在读取收件箱" />}
      {inbox && (
        <>
          <Group id="approve-heading" title="等你批准" count={inbox.toApprove.length}>
            <div className="cards">
              {inbox.toApprove.map((approval) => (
                <ApprovalCard key={approval.id} approval={approval} canDecide onDone={decided('approve-heading')} />
              ))}
            </div>
          </Group>

          <Group id="answer-heading" title="等你回答或验收" count={inbox.toAnswer.length + inbox.toSettle.length}>
            <ul className="lines">
              {inbox.toAnswer.map((task) => (
                <TaskLine key={task.id} task={task}>
                  任务在问你问题
                  {task.wait && (
                    <>
                      ,期限 <When iso={task.wait.deadline} />
                    </>
                  )}
                </TaskLine>
              ))}
              {inbox.toSettle.map((task) => (
                <TaskLine key={task.id} task={task}>
                  已交付,等你验收
                  {task.wait && (
                    <>
                      ,到 <When iso={task.wait.deadline} /> 不处理按验收通过结案
                    </>
                  )}
                </TaskLine>
              ))}
            </ul>
          </Group>

          <Group id="handle-heading" title="等你处理" count={inbox.toHandle.length}>
            <ul className="lines">
              {inbox.toHandle.map((task) => (
                <TaskLine key={task.id} task={task}>
                  {task.state === 'LIMIT_REACHED' ? `用完了上限(${task.state_detail ?? ''})` : '转给你了'}
                  {task.wait && (
                    <>
                      ,期限 <When iso={task.wait.deadline} />
                    </>
                  )}
                </TaskLine>
              ))}
            </ul>
          </Group>

          <Group id="review-heading" title="等你审核的经验" count={inbox.toReview.length}>
            <p className="hint">
              任务验收完成时,系统按它自己的记录写下一条经验:用了几轮、交付的缺口、被闸门拒绝和被验收打回的类别和次数,不写公司名。通过的经验会作为背景给之后同类任务的模型看。
            </p>
            <div className="cards">
              {inbox.toReview.map((memory) => (
                <LessonCard key={memory.id} memory={memory} canReview onDone={decided('review-heading')} />
              ))}
            </div>
          </Group>

          {(inbox.notTheirs.length > 0 || inbox.reviewedByOthers.length > 0) && (
            <details className="panel">
              <summary>
                要别人处理的({inbox.notTheirs.length + inbox.reviewedByOthers.length})
              </summary>
              <ul className="lines">
                {inbox.notTheirs.map(({ approval, why }) => (
                  <li key={approval.id}>
                    <Link to={taskPath(approval.task_id)}>{approval.task_id}</Link> 的批准:{why},要别人批。
                  </li>
                ))}
                {inbox.reviewedByOthers.map((memory) => (
                  <li key={memory.id}>
                    经验 {memory.id}(来自 <Link to={taskPath(memory.source_task_id)}>{memory.source_task_id}</Link>
                    ):来自你发起的任务,要别人审核。
                  </li>
                ))}
              </ul>
            </details>
          )}
        </>
      )}
      {d && d.tasks.total > d.tasks.items.length && (
        <p className="hint">只看了最新的 {d.tasks.items.length} 个任务。</p>
      )}
    </article>
  );
}
