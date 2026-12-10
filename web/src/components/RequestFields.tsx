import type { TaskRequest } from '../api/types.ts';
import { RESEARCH } from '../research.ts';
import { Field } from './ui.tsx';

// The fields of a research request, for starting a research task and for answering what
// framing asked: the API takes the whole request again in an answer (docs/api.md, "回答"),
// with what was missing filled in.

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

const ASKED = '任务在问这一项。';

export function RequestFields({
  initial = {},
  questions = [],
}: {
  initial?: Partial<TaskRequest>;
  questions?: readonly string[];
}) {
  const asked = askedFields(questions);
  return (
    <>
      <Field label="研究目标" required error="请写下这次研究要回答什么" hint="写进合约,之后不改。">
        {(props) => (
          <textarea
            {...props}
            name="goal"
            maxLength={500}
            defaultValue={initial.goal}
            placeholder="例如:2026-12-02 的价值与质量研究"
          />
        )}
      </Field>

      <Field
        label="研究日期"
        required={asked.date}
        error="请选一个日期"
        hint={
          asked.date
            ? `${ASKED}只用这一天之前已经公开的数据。`
            : '只用这一天之前已经公开的数据。不填时,任务会停下来问你。'
        }
      >
        {(props) => (
          <input {...props} name="as_of_date" type="date" enterKeyHint="next" defaultValue={initial.as_of_date} />
        )}
      </Field>

      <Field
        label="资金(美元)"
        required={asked.capital}
        error="请填一个正数"
        hint={`${asked.capital ? ASKED : ''}委员会按它和成交额给每只股票定上限。`}
      >
        {(props) => (
          <input
            {...props}
            name="capital"
            type="number"
            min={1}
            step="any"
            inputMode="decimal"
            enterKeyHint="next"
            defaultValue={initial.portfolio_capital_usd ?? 1_000_000}
          />
        )}
      </Field>

      <Field
        label="最多选几只"
        required
        error="请填 1 到 50 之间的整数"
        hint={asked.positions ? ASKED : undefined}
      >
        {(props) => (
          <input
            {...props}
            name="positions"
            type="number"
            min={1}
            max={50}
            step={1}
            enterKeyHint={asked.markets ? 'next' : 'done'}
            defaultValue={initial.max_positions ?? 10}
          />
        )}
      </Field>

      {asked.markets && (
        <Field label="市场" required error="请写至少一个市场" hint={`${ASKED}用逗号分开,例如 US。`}>
          {(props) => (
            <input
              {...props}
              name="markets"
              enterKeyHint="done"
              autoCapitalize="characters"
              autoCorrect="off"
              spellCheck={false}
              defaultValue={(initial.markets ?? ['US']).join(',')}
            />
          )}
        </Field>
      )}
    </>
  );
}

/** The research request the fields hold. */
export function readRequest(data: FormData): TaskRequest {
  const text = (name: string) => String(data.get(name) ?? '').trim();
  const markets = text('markets');
  return {
    task_type: RESEARCH,
    goal: text('goal'),
    as_of_date: text('as_of_date') || undefined,
    portfolio_capital_usd: text('capital') ? Number(text('capital')) : undefined,
    max_positions: Number(text('positions') || 10),
    markets: markets ? markets.split(/[,,\s]+/).filter(Boolean) : undefined,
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
