import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { ResearchReport } from './api/types.ts';
import { selectionDifference } from './report.ts';

function report(selection: Record<string, number>): ResearchReport {
  return { as_of_date: '2026-02-10', selection, conclusions: [], citations: [], data_gaps: [], open_hypotheses: [] };
}

test('the two readings of a day are compared by what each selects', () => {
  const model = report({ AAPL: 3000, KO: 3000, MSFT: 4000 });
  const keywords = report({ AAPL: 5000, INTC: 5000 });
  assert.deepEqual(selectionDifference(model, keywords), { added: ['KO', 'MSFT'], dropped: ['INTC'] });
  assert.deepEqual(selectionDifference(model, model), { added: [], dropped: [] });
});
