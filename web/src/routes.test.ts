import assert from 'node:assert/strict';
import { test } from 'node:test';
import { companyPath, parse, taskPath, tasksPath } from './routes.ts';

test('each path names its page', () => {
  assert.deepEqual(parse('/'), { page: 'tasks', state: undefined, mine: false });
  assert.deepEqual(parse('/new'), { page: 'new' });
  assert.deepEqual(parse('/inbox/'), { page: 'inbox' });
  assert.deepEqual(parse('/tasks/TASK-40f4d4b068'), { page: 'task', id: 'TASK-40f4d4b068' });
  assert.deepEqual(parse('/tasks'), { page: 'missing' });
  assert.deepEqual(parse('/tasks/a/b'), { page: 'missing' });
  assert.deepEqual(parse('/tasks/T-1/companies/BRK.B'), { page: 'company', id: 'T-1', ticker: 'BRK.B' });
  assert.deepEqual(parse('/nothing'), { page: 'missing' });
});

test('the task list keeps its filter in the address', () => {
  assert.equal(tasksPath(), '/');
  assert.equal(tasksPath('SETTLING'), '/?state=SETTLING');
  assert.equal(tasksPath('SETTLING', true), '/?state=SETTLING&mine=1');
  const [path, search] = tasksPath('AWAITING_APPROVAL', true).split('?');
  assert.deepEqual(parse(path ?? '', `?${search}`), { page: 'tasks', state: 'AWAITING_APPROVAL', mine: true });
});

test('a task path survives an id that needs escaping', () => {
  const id = 'TASK-a/b c';
  const path = taskPath(id);
  assert.equal(path, '/tasks/TASK-a%2Fb%20c');
  assert.deepEqual(parse(path), { page: 'task', id });
  const company = companyPath(id, 'BRK/B');
  assert.deepEqual(parse(company), { page: 'company', id, ticker: 'BRK/B' });
});
