import type { TaskRequest } from '../api/types.ts';
import { Field } from './ui.tsx';

// The fields of a task request, for creating a task and for answering what framing asked:
// the API takes the whole request again in an answer (docs/api.md, "回答"), with what was
// missing filled in.

const ASKED_DATE = ['missing_as_of_date', 'invalid_as_of_date'];
const ASKED_CAPITAL = ['missing_or_non_positive_capital'];
const ASKED_POSITIONS = ['max_positions_must_be_positive'];
const ASKED_MARKETS = ['empty_universe_markets', 'market_outside_authorized_scope'];

/** Which fields the questions ask for. */
export function askedFields(questions: readonly string[]) {
  const asks = (codes: string[]) => questions.some((q) => codes.includes(q));
  return {
    date: asks(ASKED_DATE),
    capital: asks(ASKED_CAPITAL),
    positions: asks(ASKED_POSITIONS),
    markets: asks(ASKED_MARKETS),
  };
}

export function RequestFields({
  type,
  initial = {},
  questions = [],
}: {
  type: string;
  initial?: Partial<TaskRequest>;
  questions?: readonly string[];
}) {
  const asked = askedFields(questions);
  const mark = (yes: boolean) => (yes ? '(要你补上)' : '');
  return (
    <>
      <Field label="目标" error="请写下这个任务要做什么" hint="写进合约,之后不改。">
        {(props) => (
          <textarea
            {...props}
            name="goal"
            required
            maxLength={500}
            defaultValue={initial.goal}
            placeholder="例如:2026-02-10 的价值与质量研究"
          />
        )}
      </Field>

      <Field
        label={`研究日期${mark(asked.date)}`}
        error="请选一个日期"
        hint={
          asked.date
            ? '研究只用这一天之前已经公开的数据。'
            : '只用这一天之前已经公开的数据。可以不填,任务会停下来问你。'
        }
      >
        {(props) => (
          <input {...props} name="as_of_date" type="date" required={asked.date} defaultValue={initial.as_of_date} />
        )}
      </Field>

      <Field
        label={`资金(美元)${mark(asked.capital)}`}
        error="请填一个正数"
        hint="研究任务也要:委员会按它和成交额定每只股票的上限。"
      >
        {(props) => (
          <input
            {...props}
            name="capital"
            type="number"
            min={1}
            step="any"
            inputMode="decimal"
            required={asked.capital}
            defaultValue={initial.portfolio_capital_usd ?? 1_000_000}
          />
        )}
      </Field>

      <Field label={`最多几只${mark(asked.positions)}`} error="请填 1 到 50 之间的整数">
        {(props) => (
          <input
            {...props}
            name="positions"
            type="number"
            min={1}
            max={50}
            step={1}
            required
            defaultValue={initial.max_positions ?? 3}
          />
        )}
      </Field>

      {asked.markets && (
        <Field label="市场(要你补上)" error="请写至少一个市场" hint="用逗号分开,例如 US。">
          {(props) => (
            <input {...props} name="markets" required defaultValue={(initial.markets ?? ['US']).join(',')} />
          )}
        </Field>
      )}

      {type === 'value_committee_rebalance' && (
        <label className="inline">
          <input type="checkbox" name="orders_optional" defaultChecked={initial.orders_optional ?? true} />
          下单的批准被否决时,只交付草稿(不勾:否决下单就以「被否决」结束)
        </label>
      )}
    </>
  );
}

/** The request the fields hold. */
export function readRequest(data: FormData, type: string): TaskRequest {
  const text = (name: string) => String(data.get(name) ?? '').trim();
  const markets = text('markets');
  return {
    task_type: type,
    goal: text('goal'),
    as_of_date: text('as_of_date') || undefined,
    portfolio_capital_usd: text('capital') ? Number(text('capital')) : undefined,
    max_positions: Number(text('positions') || 3),
    markets: markets ? markets.split(/[,,\s]+/).filter(Boolean) : undefined,
    orders_optional: type === 'value_committee_rebalance' ? data.get('orders_optional') === 'on' : undefined,
  };
}

const KEY = (id: string) => `aitrader.request.${id}`;

/** Keep what was asked for, so an answer can start from it: the API does not return it. */
export function rememberRequest(id: string, request: TaskRequest): void {
  try {
    globalThis.localStorage?.setItem(KEY(id), JSON.stringify(request));
  } catch {
    // Without storage the answer starts from the defaults.
  }
}

export function recallRequest(id: string): Partial<TaskRequest> | undefined {
  try {
    const kept = globalThis.localStorage?.getItem(KEY(id));
    return kept ? (JSON.parse(kept) as Partial<TaskRequest>) : undefined;
  } catch {
    return undefined;
  }
}
