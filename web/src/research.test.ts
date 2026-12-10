import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Evaluation, ResearchReport, SpecialistOutput } from './api/types.ts';
import {
  funnel,
  gapsOf,
  hypothesesOf,
  pitfalls,
  quantAgainstCommittee,
  quantVetoed,
  reviewQueue,
  specialistMatrix,
} from './research.ts';

function output(agent: string, score: number, hardVeto = false): SpecialistOutput {
  return {
    ticker: 'X',
    as_of_date: '2026-12-02',
    agent,
    score,
    confidence: 0.8,
    hard_veto: hardVeto,
    evidence: [],
    cited_record_ids: [],
    missingness: 0,
    stale_data: false,
    assumptions: [],
  };
}

function evaluation(ticker: string, quant: number, outputs: SpecialistOutput[] = [], extra: Partial<Evaluation> = {}): Evaluation {
  return {
    ticker,
    as_of_date: '2026-12-02',
    quant_base_score: quant,
    consensus_score: quant,
    dispersion: 0,
    hard_veto: false,
    veto_reasons: [],
    escalate_review: false,
    worker_outputs: outputs,
    ...extra,
  };
}

// Six companies: the screen vetoes DUK, ranks SO too low; four are examined, MO is vetoed by
// a specialist, NKE splits them, the committee holds ADBE and NKE.
const evaluations = [
  evaluation('ADBE', 0.54, [output('moat', 0.7), output('footnote_forensics', 0.2)]),
  evaluation('NKE', 0.16, [output('moat', 0.9), output('footnote_forensics', -0.6)], { escalate_review: true, dispersion: 0.55 }),
  evaluation('MO', 0.3, [output('footnote_forensics', -1, true)], { hard_veto: true, veto_reasons: ['restatement'] }),
  evaluation('AAPL', 0.02, [output('moat', 0.8)]),
  evaluation('DUK', 0.4, [], { hard_veto: true, veto_reasons: ['distress_zscore(Z=0.71<1.80)'] }),
  evaluation('SO', -0.5),
];

const report: ResearchReport = {
  as_of_date: '2026-12-02',
  selection: { ADBE: 6000, NKE: 4000 },
  conclusions: [
    { ticker: 'ADBE', quant_score: 0.54, consensus_score: 0.58, dispersion: 0.21, veto_reasons: [] },
    { ticker: 'NKE', quant_score: 0.16, consensus_score: 0.2, dispersion: 0.55, veto_reasons: [] },
    { ticker: 'MO', quant_score: 0.3, consensus_score: -1, dispersion: 0.1, veto_reasons: ['restatement'] },
    { ticker: 'AAPL', quant_score: 0.02, consensus_score: 0.06, dispersion: 0.43, veto_reasons: [] },
  ],
  citations: ['0000320193-26-000026'],
  data_gaps: ['screened_not_examined:DUK,SO', 'AAPL:stale_financials', 'no_model_reading'],
  open_hypotheses: [
    'NKE: the specialists disagree (dispersion 0.55)',
    'MO: footnote_forensics vetoed it on restatement; nobody has checked this rule\'s hits by hand yet',
  ],
};

test('the funnel counts from the screen to the selection, and tells the screen\'s vetoes apart', () => {
  assert.equal(quantVetoed(evaluations[4]!), true, 'DUK: no specialist vetoed it');
  assert.equal(quantVetoed(evaluations[2]!), false, 'MO: a specialist did');
  assert.deepEqual(funnel(report, evaluations), {
    scored: 6,
    screenVetoed: ['DUK'],
    notExamined: ['DUK', 'SO'],
    examined: 4,
    vetoed: ['MO'],
    escalated: ['NKE'],
    selected: 2,
  });
});

test('the matrix puts each examined company against the specialists in a fixed order', () => {
  const { agents, rows } = specialistMatrix(report, evaluations);
  assert.deepEqual(agents, ['footnote_forensics', 'moat']);
  assert.deepEqual(rows.map((r) => r.ticker), ['ADBE', 'NKE', 'MO', 'AAPL']);
  assert.equal(rows[1]?.outputs.footnote_forensics?.score, -0.6);
  assert.equal(rows[3]?.outputs.footnote_forensics, undefined, 'AAPL had no forensics reading');
  assert.equal(rows[0]?.weight, 6000);
  assert.equal(rows[2]?.weight, undefined);
});

test('what is open about a company is found by its name, not by a mention elsewhere', () => {
  assert.deepEqual(hypothesesOf(report, 'NKE'), ['NKE: the specialists disagree (dispersion 0.55)']);
  assert.deepEqual(hypothesesOf(report, 'NK'), []);
  assert.deepEqual(gapsOf(report, 'AAPL'), ['AAPL:stale_financials']);
  assert.deepEqual(gapsOf(report, 'SO'), ['screened_not_examined:DUK,SO']);
});

test('the review queue holds disagreement and unchecked vetoes, held companies first', () => {
  const queue = reviewQueue(report, evaluations);
  assert.deepEqual(queue.map((q) => [q.ticker, q.selected, q.disagree]), [
    ['NKE', true, true],
    ['MO', false, false],
  ]);
  assert.deepEqual(queue[1]?.vetoReasons, ['restatement']);
});

test('ranking by the quant score alone is set beside the committee, screen vetoes left out', () => {
  const check = quantAgainstCommittee(report, evaluations);
  // DUK has the second best score but the screen vetoed it; MO is ranked: only a specialist
  // vetoed it, which the quant ranking alone would not know.
  assert.deepEqual(check.quantTop, ['ADBE', 'MO']);
  assert.deepEqual(check.shared, ['ADBE']);
  assert.deepEqual(check.onlyQuant, ['MO']);
  assert.deepEqual(check.onlyCommittee, ['NKE']);
});

test('a pitfall is called handled only where the data says so and the check passed', () => {
  const declared = [
    'look_ahead:financials_count_from_their_real_filing_date_and_are_as_first_filed',
    'survivorship:universe_is_stocks_listed_today',
    'costs:prices_are_daily_closes_without_spreads',
    'liquidity:adv_is_the_20_day_average_dollar_volume',
  ];
  const statuses = (list: ReturnType<typeof pitfalls>) => list.map((p) => [p.name, p.status]);
  assert.deepEqual(statuses(pitfalls(declared, true)), [
    ['前视偏差', 'handled'],
    ['幸存者偏差', 'limited'],
    ['过拟合(数据窥探)', 'not_here'],
    ['交易成本和滑点', 'limited'],
    ['忽视流动性', 'handled'],
  ]);
  assert.equal(pitfalls(declared, false)[0]?.status, 'limited', 'no passed check, no claim');
  assert.equal(pitfalls([], true)[1]?.status, 'not_here', 'nothing declared, nothing claimed');
});
