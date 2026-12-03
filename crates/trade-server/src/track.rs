//! `trade track`: what became of each forward record (Agent 6 FALSIFY, Agent 7 CLOSE).
//!
//! A forward record is a `research` line of the data folder's ledger: what would be held on
//! a day, written down before anyone knew what came next. This settles each record at fixed
//! horizons against the prices kept since, and sets the selections of one record side by
//! side: the model's reading, the keywords', and the quant screen alone.
//!
//! Nothing is guessed. A horizon whose day has not closed is `pending`; a holding without a
//! price on the first or the last day leaves the horizon unsettled and is named. Returns are
//! measured as the backtest measures them: from close to close with the dividend-adjusted
//! close, the cost of buying taken off once, and what is not invested earning nothing. The
//! index is measured over the same two days.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};
use trade_adapters::kept_prices;
use trade_core::{date_of_day, day_number};

/// With fewer settled records than this, a mean says nothing yet: the backtest's own bar.
const ENOUGH: usize = 24;

fn round6(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

/// A ticker's dividend-adjusted closes by day, from the kept prices.
type Closes = BTreeMap<String, f64>;

/// The kept prices of every ticker asked for; `None` for one that has none.
struct Kept<'a> {
    folder: &'a Path,
    seen: BTreeMap<String, Option<Closes>>,
}

impl Kept<'_> {
    fn of(&mut self, ticker: &str) -> Result<Option<&Closes>, String> {
        if !self.seen.contains_key(ticker) {
            let closes = kept_prices(self.folder, ticker)?.map(|history| {
                (history.days.into_iter())
                    .map(|day| (day.date, day.adj_close))
                    .collect()
            });
            self.seen.insert(ticker.to_string(), closes);
        }
        Ok(self.seen[ticker].as_ref())
    }

    /// What `ticker` earned from the close of `from` to the close of `to`; `None` without a
    /// price on either day.
    fn earned(&mut self, ticker: &str, from: &str, to: &str) -> Result<Option<f64>, String> {
        let Some(closes) = self.of(ticker)? else {
            return Ok(None);
        };
        Ok(match (closes.get(from), closes.get(to)) {
            (Some(first), Some(last)) if *first > 0.0 => Some(last / first - 1.0),
            _ => None,
        })
    }
}

/// The weights a ledger line holds under `key`, if it holds any.
fn weights(headline: &Value, key: &str) -> Option<BTreeMap<String, f64>> {
    let held = headline.get(key)?.as_object()?;
    Some(
        held.iter()
            .filter_map(|(ticker, weight)| Some((ticker.clone(), weight.as_f64()?)))
            .collect(),
    )
}

/// One selection settled from `from` to `to`. Every holding needs a price on both days.
fn settle(
    kept: &mut Kept<'_>,
    held: &BTreeMap<String, f64>,
    (from, to): (&str, &str),
    days: &[String],
    cost: f64,
) -> Result<Value, String> {
    let (mut gross, mut missing, mut each) = (0.0, Vec::new(), BTreeMap::new());
    for (ticker, weight) in held {
        match kept.earned(ticker, from, to)? {
            Some(earned) => {
                gross += weight * earned;
                each.insert(ticker.clone(), round6(earned));
            }
            None => missing.push(ticker.clone()),
        }
    }
    if !missing.is_empty() {
        return Ok(json!({"status": "missing_prices", "from": from, "to": to, "missing": missing}));
    }
    // The worst fall from a high on the way, each holding left to drift from its weight.
    let invested: f64 = held.values().sum();
    let (mut high, mut worst) = (1.0_f64, 0.0_f64);
    for day in days
        .iter()
        .filter(|d| d.as_str() > from && d.as_str() <= to)
    {
        let mut value = 1.0 - invested;
        for (ticker, weight) in held {
            let closes = kept.of(ticker)?.expect("priced above");
            let then = closes.range(..=day.clone()).next_back().map(|(_, c)| *c);
            value += weight * then.unwrap_or(closes[from]) / closes[from];
        }
        high = high.max(value);
        worst = worst.min(value / high - 1.0);
    }
    let drag = invested * cost;
    Ok(json!({
        "status": "settled", "from": from, "to": to,
        "gross_return": round6(gross), "cost_drag": round6(drag),
        "net_return": round6(gross - drag), "max_drawdown": round6(worst),
        "returns": each,
    }))
}

/// Settle every forward record of `root` at each of `horizons` days. `cost` is the one-way
/// cost of trading as a ratio, and `index` the ticker everything is set against.
///
/// A selection is named by who chose it: the reading model, `keywords`, or `quant`. A day
/// may have several lines (a model read later what it could not read at first; two models
/// read the same day): each selection of a day counts once, from the latest line that has it.
pub fn track(root: &Path, horizons: &[u32], cost: f64, index: &str) -> Result<Value, String> {
    let ledger = root.join("experiments.jsonl");
    let text =
        std::fs::read_to_string(&ledger).map_err(|e| format!("{}: {e}", ledger.display()))?;
    let raw = root.join("raw");
    let mut kept = Kept {
        folder: &raw,
        seen: BTreeMap::new(),
    };
    // The index's days are the trading days: everything is measured between two of them.
    let days: Vec<String> = match kept.of(index)? {
        Some(closes) => closes.keys().cloned().collect(),
        None => return Err(format!("no kept prices for {index} in {}", raw.display())),
    };
    let last = days.last().cloned().unwrap_or_default();
    let mut lines = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        // A line this cannot read is said, not skipped: the ledger is the record.
        let line: Value =
            serde_json::from_str(line).map_err(|e| format!("bad ledger line: {e}"))?;
        if line["kind"] == "research" {
            lines.push(line);
        }
    }

    let mut records = Vec::new();
    let mut counted: BTreeSet<(String, String)> = BTreeSet::new();
    // By horizon and selection: what each settled record earned, net and over the index.
    let mut settled: BTreeMap<(u32, String), Vec<(f64, f64)>> = BTreeMap::new();
    let mut waiting: BTreeMap<(u32, String), (usize, usize)> = BTreeMap::new();
    let mut apart: BTreeMap<(u32, String), (Vec<f64>, usize)> = BTreeMap::new();
    // The latest line first, so that it is the one a day's selection counts from.
    for line in lines.iter().rev() {
        let headline = &line["headline"];
        let Some(as_of) = headline["as_of_date"].as_str() else {
            return Err(format!("a research line of {} has no date", line["at"]));
        };
        let reader = headline["reader"].as_str().unwrap_or("keywords");
        let gaps = headline["reading_gaps"].as_array().into_iter().flatten();
        let unread = gaps.clone().any(|g| g == "no_model_reading");
        // What the line holds, by who chose it. With no reading by the model, what is held
        // is the keywords' choice, whatever model was named.
        let mut held: Vec<(String, BTreeMap<String, f64>)> = Vec::new();
        match (
            weights(headline, "selection"),
            weights(headline, "keyword_selection"),
        ) {
            (Some(model), Some(keywords)) => {
                held.extend([(reader.to_string(), model), ("keywords".into(), keywords)])
            }
            (Some(only), None) if reader == "keywords" || unread => {
                held.push(("keywords".into(), only))
            }
            (Some(only), None) => held.push((reader.to_string(), only)),
            (None, _) => {
                return Err(format!("the research line of {as_of} holds no selection"));
            }
        }
        held.extend(weights(headline, "quant_selection").map(|quant| ("quant".into(), quant)));
        // Every selection of the line is settled, so that the line's own two readings can
        // be set side by side; but in the totals a day's selection counts once.
        let counts: BTreeSet<String> = (held.iter())
            .filter(|(who, _)| counted.insert((as_of.to_string(), who.clone())))
            .map(|(who, _)| who.clone())
            .collect();
        let universe: Vec<String> = (headline["universe"].as_array().into_iter().flatten())
            .filter_map(|t| t.as_str().map(str::to_string))
            .collect();

        // Bought at the last close known on the record's day.
        let from = days.iter().rev().find(|d| d.as_str() <= as_of);
        let mut by_horizon = serde_json::Map::new();
        for &horizon in horizons {
            let due = date_of_day(day_number(as_of) + i64::from(horizon));
            let to = days.iter().find(|d| **d >= due);
            let mut out = serde_json::Map::new();
            let (Some(from), Some(to)) = (from, to) else {
                // The day has not closed, or the prices kept do not reach it.
                for who in &counts {
                    waiting.entry((horizon, who.clone())).or_default().0 += 1;
                }
                out.insert("status".into(), json!("pending"));
                out.insert("settles_on_or_after".into(), json!(due));
                by_horizon.insert(horizon.to_string(), Value::Object(out));
                continue;
            };
            let span = (from.as_str(), to.as_str());
            let over_index = kept.earned(index, from, to)?.map(round6);
            out.insert("from".into(), json!(from));
            out.insert("to".into(), json!(to));
            out.insert(format!("{index}_return"), json!(over_index));
            if !universe.is_empty() {
                // The equal-weight benchmark of the backtest, over the record's own universe.
                let (mut sum, mut priced, mut unpriced) = (0.0, 0usize, Vec::new());
                for ticker in &universe {
                    match kept.earned(ticker, from, to)? {
                        Some(earned) => (sum, priced) = (sum + earned, priced + 1),
                        None => unpriced.push(ticker.clone()),
                    }
                }
                let mean = (priced > 0).then(|| round6(sum / priced as f64));
                out.insert(
                    "universe".into(),
                    json!({"equal_weight_return": mean, "priced": priced, "missing": unpriced}),
                );
            }
            let mut nets = BTreeMap::new();
            for (who, weights) in &held {
                let mut result = settle(&mut kept, weights, span, &days, cost)?;
                let key = (horizon, who.clone());
                match (result["net_return"].as_f64(), over_index) {
                    (Some(net), Some(index_return)) => {
                        result["excess_return"] = json!(round6(net - index_return));
                        if counts.contains(who) {
                            let earned = (net, net - index_return);
                            settled.entry(key).or_default().push(earned);
                        }
                        nets.insert(who.as_str(), (net, weights, result["returns"].clone()));
                    }
                    _ if counts.contains(who) => waiting.entry(key).or_default().1 += 1,
                    _ => {}
                }
                out.insert(who.clone(), result);
            }
            // Where the model's reading and the keywords' led to different holdings.
            let both = (nets.get(reader), nets.get("keywords"));
            if let (Some((model, mine, earned)), Some((keywords, theirs, their_earned)), true) =
                (both.0, both.1, reader != "keywords")
            {
                let only = |held: &BTreeMap<String, f64>,
                            other: &BTreeMap<String, f64>,
                            earned: &Value| {
                    (held.iter())
                        .filter(|(ticker, _)| !other.contains_key(*ticker))
                        .map(|(ticker, weight)| {
                            json!({"ticker": ticker, "weight": weight, "return": earned[ticker]})
                        })
                        .collect::<Vec<Value>>()
                };
                let same = mine.keys().eq(theirs.keys());
                if counts.contains(reader) {
                    let gap = apart.entry((horizon, reader.to_string())).or_default();
                    gap.0.push(model - keywords);
                    gap.1 += usize::from(!same);
                }
                out.insert(
                    "against_keywords".into(),
                    json!({"net_return_difference": round6(model - keywords), "same_names": same,
                           "only_model": only(mine, theirs, earned),
                           "only_keywords": only(theirs, mine, their_earned)}),
                );
            }
            by_horizon.insert(horizon.to_string(), Value::Object(out));
        }
        records.push(json!({
            "as_of_date": as_of, "recorded_at": line["at"], "commit": line["commit"],
            "data_sha256": line["data_sha256"], "reader": reader,
            // Readings the model was to make and the keywords made instead.
            "fell_back": headline["fell_back"],
            "held": held.iter().map(|(who, _)| who).collect::<Vec<_>>(),
            // Selections a later line of the same day has too: counted there, not here.
            "superseded": (held.iter().map(|(who, _)| who))
                .filter(|who| !counts.contains(*who))
                .collect::<Vec<_>>(),
            "horizons": by_horizon,
        }));
    }
    records.reverse();

    let mean =
        |xs: &[f64]| (!xs.is_empty()).then(|| round6(xs.iter().sum::<f64>() / xs.len() as f64));
    let mut summary = serde_json::Map::new();
    for &horizon in horizons {
        let mut by = serde_json::Map::new();
        let whos: BTreeSet<&String> = (settled.keys().chain(waiting.keys()))
            .filter(|(h, _)| *h == horizon)
            .map(|(_, who)| who)
            .collect();
        for who in whos {
            let key = (horizon, who.clone());
            let done = settled.get(&key).map_or(&[][..], Vec::as_slice);
            let (pending, unpriced) = waiting.get(&key).copied().unwrap_or_default();
            let (nets, over): (Vec<f64>, Vec<f64>) = done.iter().copied().unzip();
            by.insert(
                who.clone(),
                json!({"settled": done.len(), "pending": pending, "missing_prices": unpriced,
                       "mean_net_return": mean(&nets), "mean_excess_return": mean(&over),
                       "insufficient_sample": done.len() < ENOUGH}),
            );
        }
        for ((_, reader), (gaps, differed)) in apart.iter().filter(|((h, _), _)| *h == horizon) {
            by.insert(
                format!("{reader}_against_keywords"),
                json!({"settled": gaps.len(), "with_different_names": differed,
                       "mean_net_return_difference": mean(gaps),
                       "insufficient_sample": gaps.len() < ENOUGH}),
            );
        }
        summary.insert(horizon.to_string(), Value::Object(by));
    }
    Ok(json!({
        "records": records, "summary": summary, "horizons_days": horizons,
        "index": index, "prices_through": last, "one_way_cost": cost,
        "note": "Horizons of records made close together overlap, so their results are not \
                 independent; a mean over fewer than 24 settled records says nothing yet.",
    }))
}

/// The ledger's latest research line for `as_of` by `reader`: when it was written, and how
/// many readings fell back to the keywords in it. Lines written before that count was kept
/// say it in their list of gaps.
pub fn latest_line(root: &Path, as_of: &str, reader: &str) -> Option<(String, u64)> {
    let ledger = std::fs::read_to_string(root.join("experiments.jsonl")).ok()?;
    let lines = (ledger.lines()).filter_map(|l| serde_json::from_str::<Value>(l).ok());
    let mut matching = lines.filter(|line| {
        let headline = &line["headline"];
        line["kind"] == "research"
            && headline["as_of_date"] == as_of
            && headline["reader"].as_str().unwrap_or("keywords") == reader
    });
    let line = matching.next_back()?;
    let headline = &line["headline"];
    let fell_back = match headline["fell_back"].as_u64() {
        _ if reader == "keywords" => 0,
        Some(fell_back) => fell_back,
        None if headline["reading_gaps"]
            .as_array()
            .is_none_or(Vec::is_empty) =>
        {
            0
        }
        None => u64::MAX,
    };
    Some((line["at"].as_str()?.to_string(), fell_back))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Weekdays from `first` to `last`.
    fn weekdays(first: &str, last: &str) -> Vec<String> {
        (day_number(first)..=day_number(last))
            .filter(|day| (day + 3).rem_euclid(7) < 5)
            .map(date_of_day)
            .collect()
    }

    /// A folder with kept prices for `closes` (a ticker, and its close on the k-th day) over
    /// `days`, and a ledger of `lines`.
    fn folder(
        name: &str,
        days: &[String],
        closes: &[(&str, &dyn Fn(usize) -> f64)],
        lines: &[Value],
    ) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("track-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("raw")).unwrap();
        for (ticker, close) in closes {
            let times: Vec<i64> = days
                .iter()
                .map(|d| day_number(d) * 86_400 + 52_200)
                .collect();
            let prices: Vec<f64> = (0..days.len()).map(close).collect();
            let chart = json!({"chart": {"error": null, "result": [{
                "timestamp": times,
                "indicators": {"quote": [{"close": prices, "volume": vec![1.0e6; days.len()]}],
                               "adjclose": [{"adjclose": prices}]},
            }]}});
            let file = format!("{ticker}-prices-{}-{}.json", days[0], days[days.len() - 1]);
            std::fs::write(root.join("raw").join(file), chart.to_string()).unwrap();
        }
        let ledger: Vec<String> = lines.iter().map(Value::to_string).collect();
        std::fs::write(root.join("experiments.jsonl"), ledger.join("\n") + "\n").unwrap();
        root
    }

    fn near(value: &Value, expected: f64) -> bool {
        value.as_f64().is_some_and(|x| (x - expected).abs() < 2e-6)
    }

    /// A record is bought at its day's close and settled at the first close on or after the
    /// horizon, net of the cost of buying, and set against the index over the same two days.
    #[test]
    fn a_record_is_settled_between_two_closes_and_set_against_the_index() {
        let days = weekdays("2026-01-01", "2026-03-31");
        let at = |date: &str| days.iter().position(|d| d == date).unwrap();
        let (bought, sold) = (at("2026-01-09"), at("2026-02-09"));
        let spy = |k: usize| 100.0 + k as f64;
        let aaa = |k: usize| 50.0 * (1.0 + 0.01 * k as f64);
        let flat = |_: usize| 20.0;
        let ccc = |k: usize| 10.0 + 0.1 * k as f64;
        // Falls by a fifth the day after it is bought, and is back above by the last day.
        let dip = |k: usize| {
            if k <= bought {
                10.0
            } else if k < sold {
                8.0
            } else {
                12.0
            }
        };
        let line = json!({"kind": "research", "at": "2026-01-10T01:00:00Z", "commit": "abc", "data_sha256": "d",
            "headline": {"as_of_date": "2026-01-09", "reader": "qwen3.8:27b",
                "selection": {"AAA": 0.5, "BBB": 0.3},
                "keyword_selection": {"AAA": 0.5, "CCC": 0.3},
                "quant_selection": {"DIP": 0.5},
                "universe": ["AAA", "BBB", "CCC", "DIP"]}});
        let other = json!({"kind": "evaluate", "headline": {}});
        let closes: [(&str, &dyn Fn(usize) -> f64); 5] = [
            ("SPY", &spy),
            ("AAA", &aaa),
            ("BBB", &flat),
            ("CCC", &ccc),
            ("DIP", &dip),
        ];
        let root = folder("settled", &days, &closes, &[other, line]);
        let out = track(&root, &[30, 365], 0.0015, "SPY").unwrap();
        let earned = |close: &dyn Fn(usize) -> f64| close(sold) / close(bought) - 1.0;

        assert_eq!(out["records"].as_array().unwrap().len(), 1);
        let month = &out["records"][0]["horizons"]["30"];
        // Thirty days on is a Sunday: settled at Monday's close.
        assert_eq!(
            (&month["from"], &month["to"]),
            (&json!("2026-01-09"), &json!("2026-02-09"))
        );
        assert!(near(&month["SPY_return"], earned(&spy)));
        let model = 0.5 * earned(&aaa) + 0.3 * earned(&flat) - 0.8 * 0.0015;
        assert_eq!(month["qwen3.8:27b"]["status"], "settled");
        assert!(near(&month["qwen3.8:27b"]["net_return"], model));
        assert!(near(
            &month["qwen3.8:27b"]["excess_return"],
            model - earned(&spy)
        ));
        let keywords = 0.5 * earned(&aaa) + 0.3 * earned(&ccc) - 0.8 * 0.0015;
        assert!(near(&month["keywords"]["net_return"], keywords));
        // Half in a stock that fell a fifth on the way: a tenth off the high, though it ended up.
        assert!(near(&month["quant"]["max_drawdown"], -0.1));
        assert!(near(
            &month["quant"]["net_return"],
            0.5 * 0.2 - 0.5 * 0.0015
        ));
        assert!(near(
            &month["universe"]["equal_weight_return"],
            (earned(&aaa) + earned(&flat) + earned(&ccc) + earned(&dip)) / 4.0
        ));
        // The two readings differ in one name each, and by what those names earned.
        let against = &month["against_keywords"];
        assert_eq!(against["same_names"], false);
        assert_eq!(against["only_model"][0]["ticker"], "BBB");
        assert_eq!(against["only_keywords"][0]["ticker"], "CCC");
        assert!(near(&against["net_return_difference"], model - keywords));

        // A year on has not come: pending, with no number in its place.
        let year = &out["records"][0]["horizons"]["365"];
        assert_eq!(
            (&year["status"], &year["settles_on_or_after"]),
            (&json!("pending"), &json!("2027-01-09"))
        );
        assert!(year.get("qwen3.8:27b").is_none());
        let summary = &out["summary"];
        assert_eq!(
            (
                &summary["30"]["qwen3.8:27b"]["settled"],
                &summary["365"]["qwen3.8:27b"]["pending"]
            ),
            (&json!(1), &json!(1))
        );
        assert_eq!(summary["30"]["qwen3.8:27b"]["insufficient_sample"], true);
        assert_eq!(
            summary["30"]["qwen3.8:27b_against_keywords"]["with_different_names"],
            1
        );
        assert!(summary["365"]["qwen3.8:27b"]["mean_net_return"].is_null());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A day read twice counts once. Here the model could not be reached at first, so the
    /// line held the keywords' choice under the model's name; read again later, the day has
    /// the model's own choice, and the keywords' is counted from that line alone.
    #[test]
    fn a_day_read_again_counts_once_from_the_later_line() {
        let days = weekdays("2026-01-01", "2026-03-31");
        let spy = |k: usize| 100.0 + k as f64;
        let aaa = |k: usize| 50.0 + k as f64;
        let flat = |_: usize| 20.0;
        let first = json!({"kind": "research", "at": "2026-01-10T01:00:00Z",
            "headline": {"as_of_date": "2026-01-09", "reader": "qwen3.8:27b", "fell_back": 2,
                "reading_gaps": ["model_reading_fell_back_to_keywords:2", "no_model_reading"],
                "selection": {"AAA": 0.5}}});
        let again = json!({"kind": "research", "at": "2026-01-12T01:00:00Z",
            "headline": {"as_of_date": "2026-01-09", "reader": "qwen3.8:27b", "fell_back": 0,
                "reading_gaps": [], "selection": {"BBB": 0.5}, "keyword_selection": {"AAA": 0.5}}});
        let closes: [(&str, &dyn Fn(usize) -> f64); 3] =
            [("SPY", &spy), ("AAA", &aaa), ("BBB", &flat)];
        let root = folder("again", &days, &closes, &[first.clone(), again]);
        let out = track(&root, &[30], 0.0015, "SPY").unwrap();
        let (earlier, later) = (&out["records"][0], &out["records"][1]);
        assert_eq!(
            (&earlier["held"], &earlier["superseded"]),
            (&json!(["keywords"]), &json!(["keywords"]))
        );
        assert_eq!(later["held"], json!(["qwen3.8:27b", "keywords"]));
        assert_eq!(later["superseded"], json!([]));
        // The later line's own two readings are still set side by side.
        assert_eq!(
            later["horizons"]["30"]["against_keywords"]["same_names"],
            false
        );
        let month = &out["summary"]["30"];
        assert_eq!(
            (
                &month["keywords"]["settled"],
                &month["qwen3.8:27b"]["settled"]
            ),
            (&json!(1), &json!(1))
        );
        // Left as it first was, the day is the keywords' alone: nothing is the model's.
        std::fs::write(root.join("experiments.jsonl"), first.to_string() + "\n").unwrap();
        let alone = track(&root, &[30], 0.0015, "SPY").unwrap();
        assert_eq!(alone["records"][0]["held"], json!(["keywords"]));
        assert!(alone["summary"]["30"].get("qwen3.8:27b").is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A day has a line once every reading was made; until then it may be written again.
    #[test]
    fn a_day_is_recorded_once_every_reading_is_made() {
        let line = |at: &str, reader: &str, more: Value| {
            let mut headline = json!({"as_of_date": "2026-01-09", "reader": reader});
            headline
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            json!({"kind": "research", "at": at, "headline": headline})
        };
        let lines = [
            line("t1", "qwen3.8:27b", json!({"fell_back": 3})),
            line(
                "t2",
                "keywords",
                json!({"reading_gaps": ["no_model_reading"]}),
            ),
            line("t3", "qwen3.8:27b", json!({"fell_back": 1})),
            // Written before the count was kept: its list of gaps says it.
            line("t4", "old-model", json!({"reading_gaps": []})),
            line(
                "t5",
                "older-model",
                json!({"reading_gaps": ["model_reading_fell_back_to_keywords:2"]}),
            ),
        ];
        let root = folder(
            "recorded",
            &weekdays("2026-01-01", "2026-01-09"),
            &[],
            &lines,
        );
        let latest = |reader: &str| latest_line(&root, "2026-01-09", reader);
        assert_eq!(latest("qwen3.8:27b"), Some(("t3".into(), 1)));
        assert_eq!(latest("keywords"), Some(("t2".into(), 0)));
        assert_eq!(latest("old-model"), Some(("t4".into(), 0)));
        assert_eq!(latest("older-model"), Some(("t5".into(), u64::MAX)));
        assert_eq!(latest_line(&root, "2026-01-08", "keywords"), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A holding without a price on the first or the last day is named and the horizon left
    /// unsettled; a line written before the newer fields is read as it is.
    #[test]
    fn a_holding_without_a_price_is_named_not_dropped() {
        let days = weekdays("2026-01-01", "2026-03-31");
        let spy = |k: usize| 100.0 + k as f64;
        let flat = |_: usize| 20.0;
        // Read by the keywords alone, on a Saturday, as lines were first written.
        let old = json!({"kind": "research", "at": "2026-01-11T01:00:00Z",
            "headline": {"as_of_date": "2026-01-10", "selection": {"BBB": 0.5, "GONE": 0.5}}});
        let closes: [(&str, &dyn Fn(usize) -> f64); 2] = [("SPY", &spy), ("BBB", &flat)];
        let root = folder("missing", &days, &closes, &[old]);
        let out = track(&root, &[30], 0.0015, "SPY").unwrap();
        let month = &out["records"][0]["horizons"]["30"];
        // Bought at Friday's close, the last one known on the Saturday.
        assert_eq!(month["from"], "2026-01-09");
        assert_eq!(month["keywords"]["status"], "missing_prices");
        assert_eq!(month["keywords"]["missing"], json!(["GONE"]));
        assert!(month["keywords"].get("net_return").is_none());
        assert_eq!(out["summary"]["30"]["keywords"]["missing_prices"], 1);
        assert_eq!(out["summary"]["30"]["keywords"]["settled"], 0);
        // Without the index there is nothing to measure between.
        std::fs::remove_file(root.join("raw").join(format!(
            "SPY-prices-{}-{}.json",
            days[0],
            days[days.len() - 1]
        )))
        .unwrap();
        assert!(
            track(&root, &[30], 0.0015, "SPY")
                .unwrap_err()
                .contains("SPY")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
