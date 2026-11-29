//! Daily prices from Yahoo's chart API.
//!
//! Yahoo gives two closes. `close` is already divided by every later split, so it is on
//! today's share basis; `adj_close` is also lowered by dividends paid since. Returns are
//! measured with the second; market value and trading value with the first.

use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use trade_core::{date_of_day, day_number};

use crate::sec::cached;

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

/// A ticker's daily prices and splits from `since` to `until`, cached in `folder`.
pub async fn fetch_prices(
    http: &reqwest::Client,
    folder: &Path,
    ticker: &str,
    since: &str,
    until: &str,
) -> Result<PriceHistory, String> {
    let url = format!(
        "https://query1.finance.yahoo.com/v8/finance/chart/{ticker}?period1={}&period2={}\
         &interval=1d&events=div%2Csplits",
        day_number(since) * 86_400,
        (day_number(until) + 1) * 86_400,
    );
    // Named by the range asked for: another range, or another day, is fetched afresh.
    let path = folder.join(format!("{ticker}-prices-{since}-{until}.json"));
    // Yahoo answers a browser's name and refuses an empty one.
    let body = cached(http, &url, path, "Mozilla/5.0", Duration::from_secs(1)).await?;
    let chart = serde_json::from_slice(&body).map_err(|e| format!("bad_chart:{ticker}:{e}"))?;
    parse_chart(&chart)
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
}
