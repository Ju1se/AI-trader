import assert from 'node:assert/strict';
import { test } from 'node:test';
import { byWeight, duration, fromNow, percentFromBps, plain, score, usd, usdFromCents } from './format.ts';

test('money is dollars, and cents become dollars', () => {
  assert.equal(usd(0.21), 'US$0.21');
  assert.equal(usdFromCents(100_000_000), 'US$1,000,000.00');
  assert.equal(usdFromCents(25), 'US$0.25');
});

test('basis points are a percentage with two decimals', () => {
  assert.equal(percentFromBps(2681), '26.81%');
  assert.equal(percentFromBps(10_000), '100.00%');
});

test('a score carries its sign, and what is not a number is a dash', () => {
  assert.equal(score(0.25), '+0.25');
  assert.equal(score(-0.1), '-0.10');
  assert.equal(score(0), '0.00');
  assert.equal(score(Number.NaN), '—');
  assert.equal(plain(0.123, 1), '0.1');
});

test('a time is said in its largest whole unit, before or after now', () => {
  const now = Date.parse('2026-12-09T12:00:00Z');
  assert.equal(fromNow('2026-12-12T12:00:00Z', now), '3天后');
  assert.equal(fromNow('2026-12-09T11:55:00Z', now), '5分钟前');
  assert.equal(fromNow('2026-12-09T14:30:00Z', now), '3小时后', 'two and a half hours round up');
  assert.equal(fromNow('2026-12-09T12:00:00Z', now), '现在');
  assert.equal(fromNow('not a time', now), 'not a time');
  // A deadline three days off, a few seconds later, is still three days off.
  assert.equal(fromNow('2026-12-12T11:59:30Z', now), '3天后');
  assert.equal(fromNow('2026-12-11T11:59:00Z', now), '后天');
});

test('durations are minutes, or hours and minutes', () => {
  assert.equal(duration(1_800_000), '30 分钟');
  assert.equal(duration(3_600_000), '1 小时');
  assert.equal(duration(5_400_000), '1 小时 30 分钟');
});

test('weights are listed largest first, ties by name', () => {
  assert.deepEqual(byWeight({ B: 100, A: 100, C: 300 }), [
    ['C', 300],
    ['A', 100],
    ['B', 100],
  ]);
});
