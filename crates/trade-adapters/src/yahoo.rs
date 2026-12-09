//! Daily prices from Yahoo's chart API.
//!
//! Yahoo gives two closes. `close` is already divided by every later split, so it is on
//! today's share basis; `adj_close` is also lowered by dividends paid since. Returns are
//! measured with the second; market value and trading value with the first.
//!
//! A day's close is only known once its trading is over, so nothing is asked for beyond
//! the last day that has closed: see [`last_closed_session`].

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use trade_core::{date_of_day, day_number};

use crate::sec::{Hosts, Kept, cached};

#[derive(Debug, Clone, PartialEq)]
pub struct Day {
    pub date: String,
    pub close: f64,
    pub adj_close: f64,
    pub volume: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PriceHistory {
    pub days: Vec<Day>,
    /// (date, how many shares one share became).
    pub splits: Vec<(String, f64)>,
}

impl PriceHistory {
    /// How many of today's shares one share was on `after`: the product of later splits.
    pub fn split_factor(&self, after: &str) -> f64 {
        self.splits
            .iter()
            .filter(|(date, ratio)| date.as_str() > after && *ratio > 0.0)
            .map(|(_, ratio)| ratio)
            .product()
    }

    /// The close on `date` or the last one before it; zero when the prices start later. A
    /// later close is never given for an earlier day.
    pub fn close_on(&self, date: &str) -> f64 {
        let before = self.days.partition_point(|d| d.date.as_str() <= date);
        let day = before.checked_sub(1).and_then(|at| self.days.get(at));
        day.map_or(0.0, |d| d.close)
    }

    /// The same history without the days after `until`. Later splits stay: the closes are
    /// on the share basis of the day Yahoo answered, and `split_factor` needs every split
    /// up to that day to say how many of those shares an earlier share is.
    pub fn until(mut self, until: &str) -> Self {
        self.days.retain(|day| day.date.as_str() <= until);
        self
    }
}

/// The last day whose trading in New York was over at `now` (seconds since 1970): a
/// weekday, counted as closed from 22:00 UTC, an hour or two after the closing bell. Before
/// that, Yahoo answers the day so far as if it were the close. Holidays are not known
/// here; a holiday has no prices, so asking through one gives the days before it.
pub fn last_closed_session(now: u64) -> i64 {
    let mut day = (now / 86_400) as i64;
    if now % 86_400 < 22 * 3_600 {
        day -= 1;
    }
    // Day 0 was a Thursday: counting from Monday, days 5 and 6 are the weekend.
    while (day + 3).rem_euclid(7) >= 5 {
        day -= 1;
    }
    day
}

/// The chart answer as a price history. Days without a close (holidays in the answer) are
/// skipped.
pub fn parse_chart(chart: &Value) -> Result<PriceHistory, String> {
    let result = chart
        .pointer("/chart/result/0")
        .ok_or_else(|| format!("bad_chart:{}", chart["chart"]["error"]))?;
    let date = |seconds: &Value| seconds.as_i64().map(|s| date_of_day(s.div_euclid(86_400)));
    let column = |path: &str| result.pointer(path).and_then(Value::as_array);
    let (times, closes, volumes) = (
        column("/timestamp").ok_or("bad_chart:no timestamps")?,
        column("/indicators/quote/0/close").ok_or("bad_chart:no closes")?,
        column("/indicators/quote/0/volume").ok_or("bad_chart:no volumes")?,
    );
    let adjusted = column("/indicators/adjclose/0/adjclose");
    let mut days = Vec::with_capacity(times.len());
    for (k, time) in times.iter().enumerate() {
        let number = |cells: &[Value]| cells.get(k).and_then(Value::as_f64);
        if let (Some(date), Some(close), Some(volume)) =
            (date(time), number(closes), number(volumes))
            && close > 0.0
        {
            let adj_close = adjusted.and_then(|a| number(a)).filter(|a| *a > 0.0);
            days.push(Day {
                date,
                close,
                adj_close: adj_close.unwrap_or(close),
                volume,
            });
        }
    }
    let mut splits: Vec<(String, f64)> = result
        .pointer("/events/splits")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(_, split)| {
            let ratio = split["numerator"].as_f64()? / split["denominator"].as_f64()?;
            Some((date(&split["date"])?, ratio))
        })
        .collect();
    splits.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(PriceHistory { days, splits })
}

/// Whether `bytes` are a chart with prices in it: what an answer must be before it is kept.
/// An answer without a single day would stand in `folder` as the one that reaches furthest.
fn is_chart(bytes: &[u8]) -> Result<(), String> {
    let chart = serde_json::from_slice(bytes).map_err(|_| "not_json".to_string())?;
    match parse_chart(&chart)?.days.is_empty() {
        true => Err("bad_chart:no prices".into()),
        false => Ok(()),
    }
}

/// A ticker's daily prices from `since` to `until`, and its splits, cached in `folder`;
/// `hosts` says where Yahoo is asked. With [`Kept::AskAgain`] the range is asked for again,
/// and the second value says why the answer kept before is the one used, when it is.
///
/// When `until` is in the past, Yahoo is asked through the last day that has closed, and
/// the days after `until` are dropped: its closes are on the share basis of the day it
/// answers, so a split since `until` has to come with them.
pub(crate) async fn fetch_prices(
    (http, hosts): (&reqwest::Client, &Hosts),
    folder: &Path,
    ticker: &str,
    (since, until): (&str, &str),
    kept: Kept,
) -> Result<(PriceHistory, Option<String>), String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let closed = last_closed_session(now.map_or(0, |since_1970| since_1970.as_secs()));
    let url = format!(
        "{}/v8/finance/chart/{ticker}?period1={}&period2={}\
         &interval=1d&events=div%2Csplits",
        hosts.yahoo,
        day_number(since) * 86_400,
        (day_number(until).max(closed) + 1) * 86_400,
    );
    // Named by the range asked for, and kept: the same range is asked for again only when
    // the sources are refreshed. The answers of other ranges are never touched: `track`
    // settles from them, and a day long past is built again from its own. Nothing prunes
    // them, so a folder grows by one answer a ticker for every day that closes: about
    // 22 MB a day for fifty tickers and sixteen years.
    let path = folder.join(format!("{ticker}-prices-{since}-{until}.json"));
    // Yahoo answers a browser's name and refuses an empty one.
    let asked = (&*url, "Mozilla/5.0");
    let (body, stale) = cached(http, asked, path, hosts.yahoo_pause, kept, is_chart).await?;
    let chart = serde_json::from_slice(&body).map_err(|e| format!("bad_chart:{ticker}:{e}"))?;
    Ok((parse_chart(&chart)?.until(until), stale))
}

/// The prices kept in `folder` for `ticker`, from the kept answer that reaches furthest.
/// Nobody is asked: `None` when no answer is kept. This is every trading day, where the
/// market file holds month ends only.
pub fn kept_prices(folder: &Path, ticker: &str) -> Result<Option<PriceHistory>, String> {
    let prefix = format!("{ticker}-prices-");
    let mut furthest: Option<(String, PathBuf)> = None;
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // "<since>-<until>.json", two dates of ten characters.
        let dates = (name.strip_prefix(&prefix)).and_then(|rest| rest.strip_suffix(".json"));
        let Some(dates) = dates.filter(|d| d.len() == 21 && d.is_char_boundary(11)) else {
            continue;
        };
        // The later end wins; of two that end together, the longer one.
        let rank = format!("{}{}", &dates[11..], invert(&dates[..10]));
        if furthest.as_ref().is_none_or(|(best, _)| rank > *best) {
            furthest = Some((rank, entry.path()));
        }
    }
    let Some((rank, path)) = furthest else {
        return Ok(None);
    };
    let body = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let chart = serde_json::from_slice(&body).map_err(|e| format!("bad_chart:{ticker}:{e}"))?;
    Ok(Some(parse_chart(&chart)?.until(&rank[..10])))
}

/// A date's digits turned over, so that an earlier date sorts later.
fn invert(date: &str) -> String {
    date.chars()
        .map(|c| c.to_digit(10).map_or(c, |d| char::from(b'9' - d as u8)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_chart_becomes_days_and_splits() {
        // The shape Yahoo answers for WMT around its three-for-one split of 2024-02-26.
        let chart = json!({"chart": {"error": null, "result": [{
            "timestamp": [1708698600, 1708957800, 1709044200],
            "indicators": {
                "quote": [{"close": [58.52, 59.61, null], "volume": [1.0e7, 2.0e7, 3.0e7]}],
                "adjclose": [{"adjclose": [57.10, 58.16, null]}],
            },
            "events": {"splits": {"1708957800": {
                "date": 1708957800, "numerator": 3.0, "denominator": 1.0, "splitRatio": "3:1",
            }}},
        }]}});
        let history = parse_chart(&chart).unwrap();
        assert_eq!(
            history
                .days
                .iter()
                .map(|d| d.date.as_str())
                .collect::<Vec<_>>(),
            ["2024-02-23", "2024-02-26"]
        );
        assert_eq!(
            (history.days[0].close, history.days[0].adj_close),
            (58.52, 57.10)
        );
        assert_eq!(history.splits, [("2024-02-26".to_string(), 3.0)]);
        // A share counted before the split is three of today's; one counted after is one.
        assert_eq!(history.split_factor("2024-01-31"), 3.0);
        assert_eq!(history.split_factor("2024-02-26"), 1.0);
        assert_eq!(history.close_on("2024-02-25"), 58.52);
        // Before the first day there is no price, not a later one.
        assert_eq!(history.close_on("2024-02-01"), 0.0);
        assert!(parse_chart(&json!({"chart": {"error": "nope", "result": null}})).is_err());
    }

    /// Data that ends in the past is asked for through today, so a split since then is
    /// known: the closes Yahoo gives are already divided by it.
    #[test]
    fn a_split_after_the_last_day_kept_still_counts() {
        // 100 shares at 100 on Friday; two for one on Monday, so Yahoo now says 50.
        let chart = json!({"chart": {"error": null, "result": [{
            "timestamp": [1708698600, 1708957800],
            "indicators": {"quote": [{"close": [50.0, 51.0], "volume": [1.0e7, 2.0e7]}]},
            "events": {"splits": {"1708957800": {
                "date": 1708957800, "numerator": 2.0, "denominator": 1.0,
            }}},
        }]}});
        let history = parse_chart(&chart).unwrap().until("2024-02-23");
        assert_eq!(history.days.len(), 1);
        let shares = 100.0 * history.split_factor("2024-02-23");
        assert_eq!(history.close_on("2024-02-23") * shares, 10_000.0);
    }

    #[test]
    fn kept_prices_are_read_from_the_answer_that_reaches_furthest() {
        let folder = std::env::temp_dir().join(format!("kept-prices-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let chart = |close: f64| {
            json!({"chart": {"error": null, "result": [{
                "timestamp": [1708698600, 1708957800],
                "indicators": {"quote": [{"close": [close, close], "volume": [1.0, 1.0]}]},
            }]}})
            .to_string()
        };
        let put = |name: &str, close: f64| std::fs::write(folder.join(name), chart(close)).unwrap();
        put("AA-prices-2020-01-01-2024-02-26.json", 1.0);
        put("A-prices-2020-01-01-2024-02-23.json", 2.0);
        put("A-prices-2020-01-01-2024-02-26.json", 3.0);
        put("A-prices-2021-01-01-2024-02-26.json", 4.0);
        // The later end, and of those the longer history; another ticker's is not taken.
        let kept = kept_prices(&folder, "A").unwrap().unwrap();
        assert_eq!((kept.days.len(), kept.days[0].close), (2, 3.0));
        assert!(kept_prices(&folder, "B").unwrap().is_none());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_day_counts_once_its_trading_is_over() {
        let at = |date: &str, hour: u64| day_number(date) as u64 * 86_400 + hour * 3_600;
        let closed = |date: &str, hour: u64| date_of_day(last_closed_session(at(date, hour)));
        // Friday 2026-11-27: still trading at 15:00 UTC, over by 22:00.
        assert_eq!(closed("2026-11-27", 15), "2026-11-26");
        assert_eq!(closed("2026-11-27", 22), "2026-11-27");
        // The weekend and Monday morning change nothing, across midnight UTC too.
        assert_eq!(closed("2026-11-28", 23), "2026-11-27");
        assert_eq!(closed("2026-11-30", 0), "2026-11-27");
        assert_eq!(closed("2026-11-30", 21), "2026-11-27");
        assert_eq!(closed("2026-11-30", 22), "2026-11-30");
    }
}
