// What the research workbench shows about one research task, worked out from the report
// and the committee's evaluations the API returns. Pure, so it is tested without a browser
// (research.test.ts). Nothing here scores or weighs a company again: it sorts, counts and
// sets side by side what the server decided.

import type { Evaluation, ResearchReport, SpecialistOutput } from './api/types.ts';

/** The research task type: the only one the workbench shows for now. */
export const RESEARCH = 'equity_research';

/** The specialists in the order the workbench lists them. */
export const SPECIALISTS = ['footnote_forensics', 'moat', 'management_capalloc'] as const;

const SCREENED = 'screened_not_examined:';

/** Companies the quant screen scored but no specialist read. */
export function screenedOut(report: ResearchReport): string[] {
  return report.data_gaps
    .filter((gap) => gap.startsWith(SCREENED))
    .flatMap((gap) => gap.slice(SCREENED.length).split(','))
    .filter(Boolean);
}

/**
 * Vetoed by the quant screen itself: a veto no specialist gave. Specialists' vetoes come
 * with their output marked; a company that has both counts as the specialists'.
 */
export function quantVetoed(evaluation: Evaluation): boolean {
  return evaluation.hard_veto && !evaluation.worker_outputs.some((o) => o.hard_veto);
}

export interface Funnel {
  /** Companies the quant screen scored. */
  scored: number;
  /** Of those, vetoed by the screen before any specialist read them. */
  screenVetoed: string[];
  /** Read by no specialist: vetoed by the screen, or ranked too low. */
  notExamined: string[];
  /** Read by the specialists and judged by the committee. */
  examined: number;
  /** Of those, vetoed by a specialist or the committee. */
  vetoed: string[];
  /** Of those, sent to a person because the specialists disagree. */
  escalated: string[];
  /** What the committee would hold. */
  selected: number;
}

/** From the quant screen to the committee's selection, in counts. */
export function funnel(report: ResearchReport, evaluations: Evaluation[]): Funnel {
  const examined = new Set(report.conclusions.map((c) => c.ticker));
  return {
    scored: Math.max(evaluations.length, examined.size + screenedOut(report).length),
    screenVetoed: evaluations.filter((e) => !examined.has(e.ticker) && quantVetoed(e)).map((e) => e.ticker),
    notExamined: screenedOut(report),
    examined: examined.size,
    vetoed: report.conclusions.filter((c) => c.veto_reasons.length > 0).map((c) => c.ticker),
    escalated: evaluations.filter((e) => examined.has(e.ticker) && e.escalate_review).map((e) => e.ticker),
    selected: Object.keys(report.selection).length,
  };
}

export interface MatrixRow {
  ticker: string;
  consensus: number;
  dispersion: number;
  vetoReasons: string[];
  escalate: boolean;
  /** Basis points, when the committee would hold it. */
  weight: number | undefined;
  /** Each specialist's output, by specialist. */
  outputs: Partial<Record<string, SpecialistOutput>>;
}

/** The examined companies against the specialists: where they agree and where they do not. */
export function specialistMatrix(
  report: ResearchReport,
  evaluations: Evaluation[],
): { agents: string[]; rows: MatrixRow[] } {
  const byTicker = new Map(evaluations.map((e) => [e.ticker, e]));
  const seen = new Set<string>();
  const rows = report.conclusions.map((c) => {
    const evaluation = byTicker.get(c.ticker);
    const outputs: Partial<Record<string, SpecialistOutput>> = {};
    for (const output of evaluation?.worker_outputs ?? []) {
      outputs[output.agent] = output;
      seen.add(output.agent);
    }
    return {
      ticker: c.ticker,
      consensus: c.consensus_score,
      dispersion: c.dispersion,
      vetoReasons: c.veto_reasons,
      escalate: evaluation?.escalate_review ?? false,
      weight: report.selection[c.ticker],
      outputs,
    };
  });
  const known: string[] = SPECIALISTS.filter((agent) => seen.has(agent));
  const others = [...seen].filter((agent) => !known.includes(agent)).toSorted();
  return { agents: [...known, ...others], rows };
}

/** What the report leaves open about one company: its hypotheses, by their `TICKER: ` prefix. */
export function hypothesesOf(report: ResearchReport, ticker: string): string[] {
  return report.open_hypotheses.filter((h) => h.startsWith(`${ticker}: `));
}

/** The data gaps that name one company. */
export function gapsOf(report: ResearchReport, ticker: string): string[] {
  return report.data_gaps.filter(
    (gap) => gap.startsWith(`${ticker}:`) || (gap.startsWith(SCREENED) && screenedOut(report).includes(ticker)),
  );
}

export interface ReviewItem {
  ticker: string;
  /** Why a person should look: the specialists disagree, a veto nobody has checked, or both. */
  disagree: boolean;
  vetoReasons: string[];
  hypotheses: string[];
  selected: boolean;
}

/**
 * The review queue of the research blueprint: examined companies a person should look at
 * before the conclusion is trusted. The ones the committee would hold come first.
 */
export function reviewQueue(report: ResearchReport, evaluations: Evaluation[]): ReviewItem[] {
  const byTicker = new Map(evaluations.map((e) => [e.ticker, e]));
  const items: ReviewItem[] = [];
  for (const c of report.conclusions) {
    const hypotheses = hypothesesOf(report, c.ticker);
    const disagree = byTicker.get(c.ticker)?.escalate_review ?? false;
    if (!disagree && hypotheses.length === 0 && c.veto_reasons.length === 0) continue;
    items.push({
      ticker: c.ticker,
      disagree,
      vetoReasons: c.veto_reasons,
      hypotheses,
      selected: c.ticker in report.selection,
    });
  }
  return items.toSorted((a, b) => Number(b.selected) - Number(a.selected));
}

export interface SimplerCheck {
  /** As many companies as the committee holds, by quant score alone, screen vetoes left out. */
  quantTop: string[];
  committee: string[];
  /** In both. */
  shared: string[];
  /** Only the quant ranking would hold these. */
  onlyQuant: string[];
  /** Only the committee holds these. */
  onlyCommittee: string[];
}

/**
 * Diagram 6 FALSIFY, "test whether simpler workflows suffice": would ranking by the quant
 * score alone have chosen the same companies? This compares who is chosen, not returns;
 * returns come from the forward record once its horizons are due.
 */
export function quantAgainstCommittee(report: ResearchReport, evaluations: Evaluation[]): SimplerCheck {
  const committee = Object.keys(report.selection).toSorted();
  const quantTop = evaluations
    .filter((e) => !quantVetoed(e))
    .toSorted((a, b) => b.quant_base_score - a.quant_base_score || a.ticker.localeCompare(b.ticker))
    .slice(0, committee.length)
    .map((e) => e.ticker);
  const chosen = new Set(committee);
  const ranked = new Set(quantTop);
  return {
    quantTop,
    committee,
    shared: committee.filter((t) => ranked.has(t)),
    onlyQuant: quantTop.filter((t) => !chosen.has(t)).toSorted(),
    onlyCommittee: committee.filter((t) => !ranked.has(t)),
  };
}

export type PitfallStatus = 'handled' | 'limited' | 'not_here';

export interface Pitfall {
  /** The pitfall, as the backtesting exercise names it. */
  name: string;
  status: PitfallStatus;
  /** What the data and this task do about it. */
  said: string[];
  /** The assumption codes it rests on. */
  codes: string[];
}

const DECLARED: Record<string, string> = {
  'look_ahead:financials_count_from_their_real_filing_date_and_are_as_first_filed':
    '财务数据从真实的提交日起才算数,用的是第一次提交的版本(不用后来的重述)',
  'look_ahead:market_value_is_each_days_close_times_the_shares_on_file':
    '市值是每天的收盘价乘以当时在册的股数',
  'survivorship:universe_is_stocks_listed_today': '股票池只有今天还在交易的公司,退市和破产的不在里面',
  'costs:prices_are_daily_closes_without_spreads': '价格是每天的收盘价,没算买卖价差和冲击成本',
  'liquidity:adv_is_the_20_day_average_dollar_volume': '流动性按 20 日平均成交额算,单只仓位按它设上限',
  'data:items_a_report_does_not_tag_are_left_neutral_not_guessed': '财报没标注的项目按中性处理,不猜',
};

/** What an assumption code says, in words, or the code itself. */
export function assumptionText(code: string): string {
  return DECLARED[code] ?? code;
}

/**
 * The five backtesting pitfalls of the exercise in docs/资料, checked against what the
 * data declares and what this task's verification found. A pitfall the data says nothing
 * about is not claimed to be handled.
 */
export function pitfalls(assumptions: string[], citationsChecked: boolean | undefined): Pitfall[] {
  const of = (prefix: string) => assumptions.filter((a) => a.startsWith(prefix));
  const said = (codes: string[]) => codes.map(assumptionText);
  const lookAhead = of('look_ahead:');
  const survivorship = of('survivorship:');
  const costs = of('costs:');
  const liquidity = of('liquidity:');
  return [
    {
      name: '前视偏差',
      status: lookAhead.length > 0 && citationsChecked === true ? 'handled' : 'limited',
      said: [
        ...said(lookAhead),
        citationsChecked === true
          ? '验收核对过:引用的每条记录在研究日期之前已经公开'
          : '引用的记录有没有在研究日期之前公开,这次没有核对结果',
      ],
      codes: lookAhead,
    },
    {
      name: '幸存者偏差',
      status: survivorship.includes('survivorship:universe_is_stocks_listed_today') ? 'limited' : 'not_here',
      said: survivorship.length > 0 ? said(survivorship) : ['数据没有说明股票池怎么来的'],
      codes: survivorship,
    },
    {
      name: '过拟合(数据窥探)',
      status: 'not_here',
      said: ['研究任务不调参数,只按配置里事先定好的规则打分。调过多少次参数,要看实验台账里的试验次数。'],
      codes: [],
    },
    {
      name: '交易成本和滑点',
      status: costs.length > 0 ? 'limited' : 'not_here',
      said: costs.length > 0 ? [...said(costs), '研究任务不下单,这一项只影响以后用这份结论去交易时的估计'] : ['数据没有说明成本'],
      codes: costs,
    },
    {
      name: '忽视流动性',
      status: liquidity.length > 0 ? 'handled' : 'not_here',
      said: liquidity.length > 0 ? said(liquidity) : ['数据没有说明流动性'],
      codes: liquidity,
    },
  ];
}
