// Numbers, money and times as the workbench shows them. Pure functions, so they are tested
// without a browser (format.test.ts).

const LOCALE = 'zh-CN';

const dollars = new Intl.NumberFormat(LOCALE, {
  style: 'currency',
  currency: 'USD',
  maximumFractionDigits: 2,
});

/** Dollars, as `usage.spend_usd` and the scorecard give them. */
export function usd(amount: number): string {
  return dollars.format(amount);
}

/** Cents, as a contract or a delivery gives them. */
export function usdFromCents(cents: number): string {
  return dollars.format(cents / 100);
}

/** Basis points as a percentage: 2681 is 26.81%. */
export function percentFromBps(bps: number): string {
  return `${(bps / 100).toFixed(2)}%`;
}

/** A score or a share with a sign where it matters: 0.25 is "+0.25". */
export function score(value: number, digits = 2): string {
  if (!Number.isFinite(value)) return '—';
  const text = value.toFixed(digits);
  return value > 0 ? `+${text}` : text;
}

export function plain(value: number, digits = 2): string {
  return Number.isFinite(value) ? value.toFixed(digits) : '—';
}

const dateTime = new Intl.DateTimeFormat(LOCALE, { dateStyle: 'medium', timeStyle: 'short' });

/** An ISO 8601 time in the reader's own time zone. */
export function localTime(iso: string): string {
  const time = Date.parse(iso);
  return Number.isNaN(time) ? iso : dateTime.format(time);
}

const relative = new Intl.RelativeTimeFormat(LOCALE, { numeric: 'auto' });

const UNITS: [Intl.RelativeTimeFormatUnit, number][] = [
  ['day', 86_400],
  ['hour', 3_600],
  ['minute', 60],
];

/** How far `iso` is from `now`, rounded in the largest unit it fills: "3 天后", "5 分钟前". */
export function fromNow(iso: string, now: number = Date.now()): string {
  const time = Date.parse(iso);
  if (Number.isNaN(time)) return iso;
  const seconds = Math.round((time - now) / 1000);
  for (const [unit, size] of UNITS) {
    if (Math.abs(seconds) >= size) return relative.format(Math.round(seconds / size), unit);
  }
  return relative.format(seconds, 'second');
}

/** Milliseconds as hours and minutes: 1800000 is "30 分钟". */
export function duration(ms: number): string {
  const minutes = Math.round(ms / 60_000);
  if (minutes < 60) return `${minutes} 分钟`;
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest ? `${hours} 小时 ${rest} 分钟` : `${hours} 小时`;
}

/** Weights in basis points, largest first. */
export function byWeight(weights: Record<string, number>): [string, number][] {
  return Object.entries(weights).toSorted(([a, x], [b, y]) => y - x || a.localeCompare(b));
}
