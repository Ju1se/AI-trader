//! Point-in-time backtest accounting.
//!
//! A strategy says what it wants to hold on each rebalance date. This module settles that:
//! the return earned until the next date, the cost of the trades, an equal-weight benchmark,
//! and how far the result can be trusted. Choosing the weights is not done here, so every
//! strategy is settled by the same code.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use trade_core::{AsOfDate, Bps, PitMarketSource, UsdCents, round4};

use crate::factors::{FactorParams, score_pit_universe};

/// What a strategy wants to hold from `date` until the next rebalance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rebalance {
    pub date: AsOfDate,
    pub weights: BTreeMap<String, f64>,
    /// The scores the weights were chosen from, for the rank IC. May be empty.
    pub scores: BTreeMap<String, f64>,
    pub vetoed: Vec<String>,
}

/// Backtest settings. Loaded from `config/strategy.toml`, so they change without recompiling.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BacktestConfig {
    pub markets: Vec<String>,
    pub top_n: usize,
    pub portfolio_capital: UsdCents,
    /// Commission plus slippage, charged on every dollar traded.
    pub one_way_cost: Bps,
    pub max_adv_participation: f64,
    pub max_single_weight: f64,
    pub buffer_band_pct: f64,
    /// With fewer holding periods than this, volatility, Sharpe and drawdown are withheld.
    pub min_periods: usize,
}

impl Default for BacktestConfig {
    fn default() -> Self {
        Self {
            markets: vec!["US".into()],
            top_n: 3,
            portfolio_capital: UsdCents::from_dollars(1_000_000.0),
            one_way_cost: Bps(15),
            max_adv_participation: 0.10,
            max_single_weight: 0.40,
            buffer_band_pct: 0.20,
            min_periods: 24,
        }
    }
}

/// One holding period: the weights set on `start`, settled on `end`.
#[derive(Debug, Clone, Serialize)]
pub struct Period {
    pub start: AsOfDate,
    pub end: AsOfDate,
    pub weights: BTreeMap<String, f64>,
    pub vetoed_tickers: Vec<String>,
    pub turnover: f64,
    pub cost_drag: f64,
    pub gross_return: f64,
    pub net_return: f64,
    /// Every security tradable on `start`, equally weighted, without costs.
    pub benchmark_return: f64,
    pub excess_return: f64,
    /// The largest trade as a share of that security's average daily trading value.
    pub max_adv_participation: f64,
    pub rank_ic: Option<f64>,
    /// Securities in the universe on `start` and gone by `end`. Their last return counts.
    pub left_universe: Vec<String>,
}

/// The whole run. Figures that need a longer sample are `None` when it is too short.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub periods: usize,
    pub years: f64,
    pub cumulative_return: f64,
    pub annualized_return: f64,
    pub benchmark_cumulative_return: f64,
    /// Net return minus the benchmark, per period: mean, standard error, 95% interval.
    pub mean_excess_return: f64,
    pub excess_std_error: Option<f64>,
    pub excess_interval_95: Option<[f64; 2]>,
    pub avg_turnover: f64,
    /// The one-way cost at which the mean excess return is zero. Zero or below means the
    /// strategy trails the benchmark before any cost, so no cost leaves it ahead.
    pub break_even_cost_bps: Option<f64>,
    pub max_adv_participation: f64,
    pub avg_rank_ic: Option<f64>,
    pub rank_ic_std_error: Option<f64>,
    pub left_universe: usize,
    pub insufficient_sample: bool,
    pub annualized_volatility: Option<f64>,
    /// Annualised return over annualised volatility; no risk-free rate is subtracted.
    pub sharpe_ratio: Option<f64>,
    pub max_drawdown: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BacktestResult {
    pub summary: Summary,
    pub periods: Vec<Period>,
}

/// One of the five backtesting pitfalls: what this run did about it, and what the data says
/// about itself.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Pitfall {
    pub pitfall: &'static str,
    pub engine: String,
    pub data: Vec<String>,
}

fn round6(x: f64) -> f64 {
    (x * 1_000_000.0).round() / 1_000_000.0
}

fn rankdata(xs: &[f64]) -> Vec<f64> {
    let n = xs.len();
    let mut indexed: Vec<(usize, f64)> = xs.iter().copied().enumerate().collect();
    indexed.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut ranks = vec![0.0; n];
    let mut i = 0;
    while i < n {
        let mut j = i;
        while j + 1 < n && (indexed[j + 1].1 - indexed[i].1).abs() <= 1e-12 {
            j += 1;
        }
        let avg = 0.5 * ((i + j) as f64) + 1.0;
        for item in indexed.iter().take(j + 1).skip(i) {
            ranks[item.0] = avg;
        }
        i = j + 1;
    }
    ranks
}

fn spearman_ic(scores: &[f64], returns: &[f64]) -> Option<f64> {
    if scores.len() < 3 {
        return None;
    }
    let rx = rankdata(scores);
    let ry = rankdata(returns);
    let n = rx.len() as f64;
    let mx = rx.iter().sum::<f64>() / n;
    let my = ry.iter().sum::<f64>() / n;
    let mut num = 0.0;
    let mut dx = 0.0;
    let mut dy = 0.0;
    for (a, b) in rx.iter().zip(ry.iter()) {
        num += (a - mx) * (b - my);
        dx += (a - mx).powi(2);
        dy += (b - my).powi(2);
    }
    if dx <= 1e-12 || dy <= 1e-12 {
        return Some(0.0);
    }
    Some(round4(num / (dx.sqrt() * dy.sqrt())))
}

/// Mean, and the standard error of the mean when there are at least two values.
pub fn mean_and_error(xs: &[f64]) -> (f64, Option<f64>) {
    let n = xs.len() as f64;
    if xs.is_empty() {
        return (0.0, None);
    }
    let mean = xs.iter().sum::<f64>() / n;
    if xs.len() < 2 {
        return (mean, None);
    }
    let var = xs.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0);
    (mean, Some((var / n).sqrt()))
}

/// The two-sided 95% point of Student's t.
pub fn t_95(degrees_of_freedom: usize) -> f64 {
    const TABLE: [f64; 30] = [
        12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228, 2.201, 2.179, 2.160,
        2.145, 2.131, 2.120, 2.110, 2.101, 2.093, 2.086, 2.080, 2.074, 2.069, 2.064, 2.060, 2.056,
        2.052, 2.048, 2.045, 2.042,
    ];
    match degrees_of_freedom {
        0 => f64::INFINITY,
        df @ 1..=30 => TABLE[df - 1],
        df => {
            // The normal point, widened by the first two terms of the series in 1/df.
            let df = df as f64;
            1.96 + 2.372 / df + 2.823 / (df * df)
        }
    }
}

/// A security a strategy may hold, with the score it is ranked by.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub ticker: String,
    pub score: f64,
    pub adv_usd: f64,
}

/// Equal weights for the best `top_n` of `ranked` (best first). A security already held
/// stays while it ranks inside the buffer band, so small changes in rank cause no trades.
/// Each weight is capped by `max_single_weight` and by the share of the security's daily
/// trading value the portfolio may take; what the caps leave over stays in cash.
pub fn equal_weight_top(
    ranked: &[Candidate],
    held: &BTreeMap<String, f64>,
    config: &BacktestConfig,
) -> BTreeMap<String, f64> {
    let band = ((config.top_n as f64) * (1.0 + config.buffer_band_pct)).ceil() as usize;
    let band = band.max(config.top_n).min(ranked.len());
    let mut chosen: Vec<&Candidate> = ranked[..band]
        .iter()
        .filter(|c| held.contains_key(&c.ticker))
        .take(config.top_n)
        .collect();
    for candidate in ranked {
        if chosen.len() >= config.top_n {
            break;
        }
        if !chosen.iter().any(|c| c.ticker == candidate.ticker) {
            chosen.push(candidate);
        }
    }
    if chosen.is_empty() {
        return BTreeMap::new();
    }
    let equal = 1.0 / (chosen.len() as f64);
    let capital = config.portfolio_capital.to_dollars().max(1.0);
    chosen
        .into_iter()
        .filter_map(|c| {
            let by_volume = config.max_adv_participation * c.adv_usd / capital;
            let weight = equal.min(config.max_single_weight).min(by_volume);
            (weight > 0.0).then(|| (c.ticker.clone(), round6(weight)))
        })
        .collect()
}

/// The quant screen as a strategy: on each date, the best unvetoed securities by quant score.
pub fn quant_schedule(
    source: &dyn PitMarketSource,
    dates: &[AsOfDate],
    config: &BacktestConfig,
    factors: &FactorParams,
) -> Result<Vec<Rebalance>, String> {
    let mut held = BTreeMap::new();
    let mut schedule = Vec::with_capacity(dates.len());
    for date in dates {
        let snapshot = source.get_pit_snapshot(date, &config.markets)?;
        let scored = score_pit_universe(&snapshot, date, factors);
        let (vetoed, kept): (Vec<_>, Vec<_>) = scored.iter().partition(|r| r.hard_veto);
        let ranked: Vec<Candidate> = kept
            .iter()
            .map(|r| Candidate {
                ticker: r.ticker.clone(),
                score: r.quant_score,
                adv_usd: r.adv_usd,
            })
            .collect();
        held = equal_weight_top(&ranked, &held, config);
        schedule.push(Rebalance {
            date: date.clone(),
            weights: held.clone(),
            scores: ranked.into_iter().map(|c| (c.ticker, c.score)).collect(),
            vetoed: vetoed.iter().map(|r| r.ticker.clone()).collect(),
        });
    }
    Ok(schedule)
}

/// Settle a schedule. Each entry is held until the next entry's date, so N entries give
/// N-1 periods and the last entry only closes the last period. Trades are counted from the
/// previous target weights, not from weights that drifted with prices.
pub fn settle(
    source: &dyn PitMarketSource,
    schedule: &[Rebalance],
    config: &BacktestConfig,
) -> Result<BacktestResult, String> {
    let capital = config.portfolio_capital.to_dollars().max(1.0);
    let cost = config.one_way_cost.as_ratio();
    let none = BTreeMap::new();
    let mut periods = Vec::with_capacity(schedule.len().saturating_sub(1));

    for (idx, pair) in schedule.windows(2).enumerate() {
        let (now, next) = (&pair[0], &pair[1]);
        let returns = source.get_returns(&now.date, &next.date, &config.markets)?;
        let adv: BTreeMap<String, f64> = source
            .get_pit_snapshot(&now.date, &config.markets)?
            .into_iter()
            .map(|s| (s.ticker, s.adv_usd))
            .collect();
        let still_there: BTreeSet<String> = source
            .get_pit_snapshot(&next.date, &config.markets)?
            .into_iter()
            .map(|s| s.ticker)
            .collect();
        let previous = if idx == 0 {
            &none
        } else {
            &schedule[idx - 1].weights
        };

        let mut gross = 0.0;
        for (ticker, weight) in &now.weights {
            let earned = returns
                .get(ticker)
                .ok_or_else(|| format!("missing_return:{ticker}:{}", now.date.as_str()))?;
            gross += weight * earned;
        }
        let mut traded = 0.0;
        let mut participation = 0.0_f64;
        for ticker in now.weights.keys().chain(previous.keys()) {
            // A ticker in both maps is visited twice, so each visit counts half.
            let both = now.weights.contains_key(ticker) && previous.contains_key(ticker);
            let change = (now.weights.get(ticker).copied().unwrap_or(0.0)
                - previous.get(ticker).copied().unwrap_or(0.0))
            .abs();
            traded += if both { 0.5 * change } else { change };
            if let Some(volume) = adv.get(ticker).filter(|v| **v > 0.0) {
                participation = participation.max(change * capital / volume);
            }
        }
        let benchmark = if returns.is_empty() {
            0.0
        } else {
            returns.values().sum::<f64>() / (returns.len() as f64)
        };
        let net = gross - traded * cost;
        let (scores, earned): (Vec<f64>, Vec<f64>) = now
            .scores
            .iter()
            .filter_map(|(ticker, score)| returns.get(ticker).map(|r| (*score, *r)))
            .unzip();

        periods.push(Period {
            start: now.date.clone(),
            end: next.date.clone(),
            weights: now.weights.clone(),
            vetoed_tickers: now.vetoed.clone(),
            turnover: round4(0.5 * traded),
            cost_drag: round6(traded * cost),
            gross_return: round6(gross),
            net_return: round6(net),
            benchmark_return: round6(benchmark),
            excess_return: round6(net - benchmark),
            max_adv_participation: round4(participation),
            rank_ic: spearman_ic(&scores, &earned),
            left_universe: returns
                .keys()
                .filter(|t| !still_there.contains(*t))
                .cloned()
                .collect(),
        });
    }
    Ok(BacktestResult {
        summary: summarize(&periods, config),
        periods,
    })
}

fn summarize(periods: &[Period], config: &BacktestConfig) -> Summary {
    let n = periods.len();
    let years = match (periods.first(), periods.last()) {
        (Some(first), Some(last)) => (first.start.days_until(&last.end) as f64) / 365.25,
        _ => 0.0,
    };
    let (mut nav, mut peak, mut drawdown, mut benchmark_nav) = (1.0_f64, 1.0_f64, 0.0_f64, 1.0);
    for p in periods {
        nav *= 1.0 + p.net_return;
        benchmark_nav *= 1.0 + p.benchmark_return;
        peak = peak.max(nav);
        drawdown = drawdown.min(nav / peak - 1.0);
    }
    let annualized = if years > 0.0 && nav > 0.0 {
        nav.powf(1.0 / years) - 1.0
    } else {
        0.0
    };

    let excess: Vec<f64> = periods.iter().map(|p| p.excess_return).collect();
    let (mean_excess, excess_error) = mean_and_error(&excess);
    let interval = excess_error.map(|se| {
        let half = t_95(n - 1) * se;
        [round6(mean_excess - half), round6(mean_excess + half)]
    });
    let ics: Vec<f64> = periods.iter().filter_map(|p| p.rank_ic).collect();
    let (mean_ic, ic_error) = mean_and_error(&ics);

    // Net excess = gross excess - traded * cost, so it is zero where cost = gross / traded.
    let mean_traded = periods.iter().map(|p| 2.0 * p.turnover).sum::<f64>() / (n.max(1) as f64);
    let mean_gross_excess = periods
        .iter()
        .map(|p| p.gross_return - p.benchmark_return)
        .sum::<f64>()
        / (n.max(1) as f64);
    let break_even =
        (mean_traded > 1e-9).then(|| (mean_gross_excess / mean_traded * 1e5).round() / 10.0);

    let enough = n >= config.min_periods.max(2);
    let net: Vec<f64> = periods.iter().map(|p| p.net_return).collect();
    let volatility = mean_and_error(&net)
        .1
        .filter(|_| enough && years > 0.0)
        // The standard error times sqrt(n) is the standard deviation of one period.
        .map(|se| se * (n as f64).sqrt() * ((n as f64) / years).sqrt());

    Summary {
        periods: n,
        years: round4(years),
        cumulative_return: round4(nav - 1.0),
        annualized_return: round4(annualized),
        benchmark_cumulative_return: round4(benchmark_nav - 1.0),
        mean_excess_return: round6(mean_excess),
        excess_std_error: excess_error.map(round6),
        excess_interval_95: interval,
        avg_turnover: round4(periods.iter().map(|p| p.turnover).sum::<f64>() / (n.max(1) as f64)),
        break_even_cost_bps: break_even,
        max_adv_participation: periods
            .iter()
            .map(|p| p.max_adv_participation)
            .fold(0.0, f64::max),
        avg_rank_ic: (!ics.is_empty()).then(|| round4(mean_ic)),
        rank_ic_std_error: ic_error.map(round4),
        left_universe: periods.iter().map(|p| p.left_universe.len()).sum(),
        insufficient_sample: !enough,
        annualized_volatility: volatility.map(round4),
        sharpe_ratio: volatility
            .filter(|v| *v > 1e-9)
            .map(|v| round4(annualized / v)),
        max_drawdown: enough.then(|| round4(drawdown)),
    }
}

/// The five pitfalls of the backtesting exercise, for one run. `assumptions` is what the
/// data states about itself, each entry prefixed with the pitfall it bears on, such as
/// `survivorship:universe_is_stocks_listed_today`.
pub fn pitfalls(
    result: &BacktestResult,
    config: &BacktestConfig,
    assumptions: &[String],
) -> Vec<Pitfall> {
    let s = &result.summary;
    let stated = |name: &str| -> Vec<String> {
        let found: Vec<String> = assumptions
            .iter()
            .filter_map(|a| a.strip_prefix(name)?.strip_prefix(':'))
            .map(str::to_string)
            .collect();
        if found.is_empty() {
            vec!["not_stated".into()]
        } else {
            found
        }
    };
    let row = |pitfall: &'static str, engine: String| Pitfall {
        pitfall,
        engine,
        data: stated(pitfall),
    };
    vec![
        row(
            "look_ahead",
            "each date sees only records filed and prices traded on or before it; returns \
             are read after the weights are fixed"
                .into(),
        ),
        row(
            "survivorship",
            format!(
                "the universe on each date is what the data lists then; securities that \
                 left it during the sample, with their last returns counted: {}",
                s.left_universe
            ),
        ),
        row(
            "overfitting",
            format!(
                "{} periods over {:.1} years; fewer than {} is reported as an insufficient \
                 sample; no parameter was fitted to this sample",
                s.periods, s.years, config.min_periods
            ),
        ),
        row(
            "costs",
            format!(
                "{} bps one way on every trade; {}",
                config.one_way_cost.0,
                match s.break_even_cost_bps {
                    Some(bps) if bps > 0.0 => {
                        format!("the mean excess return is zero at {bps} bps")
                    }
                    Some(_) => "the strategy trails the benchmark before costs, so no cost \
                                leaves it ahead"
                        .into(),
                    None => "nothing was traded".into(),
                }
            ),
        ),
        row(
            "liquidity",
            format!(
                "positions are capped at {:.0}% of average daily trading value; the largest \
                 trade was {:.2}% of it",
                config.max_adv_participation * 100.0,
                s.max_adv_participation * 100.0
            ),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use trade_core::PitSecuritySnapshot;

    /// A market that is only a table of returns: `(from, ticker, return)`.
    struct Returns(Vec<(&'static str, &'static str, f64)>);

    impl PitMarketSource for Returns {
        fn get_pit_snapshot(
            &self,
            _: &AsOfDate,
            _: &[String],
        ) -> Result<Vec<PitSecuritySnapshot>, String> {
            Ok(Vec::new())
        }

        fn get_returns(
            &self,
            from: &AsOfDate,
            _: &AsOfDate,
            _: &[String],
        ) -> Result<BTreeMap<String, f64>, String> {
            Ok(self
                .0
                .iter()
                .filter(|(day, _, _)| *day == from.as_str())
                .map(|(_, ticker, r)| (ticker.to_string(), *r))
                .collect())
        }
    }

    fn hold(date: &str, weights: &[(&str, f64)]) -> Rebalance {
        Rebalance {
            date: AsOfDate::new(date).unwrap(),
            weights: weights.iter().map(|(t, w)| (t.to_string(), *w)).collect(),
            scores: BTreeMap::new(),
            vetoed: Vec::new(),
        }
    }

    fn config(cost_bps: u32, min_periods: usize) -> BacktestConfig {
        BacktestConfig {
            one_way_cost: Bps(cost_bps),
            min_periods,
            ..Default::default()
        }
    }

    /// Three periods worked by hand.
    #[test]
    fn periods_are_settled_to_the_next_date_and_annualised_by_the_calendar() {
        let market = Returns(vec![
            ("2024-01-01", "A", 0.10),
            ("2024-01-01", "B", 0.00),
            ("2024-07-01", "A", -0.05),
            ("2024-07-01", "B", 0.05),
            ("2025-01-01", "A", 0.20),
            ("2025-01-01", "B", 0.10),
        ]);
        let schedule = [
            hold("2024-01-01", &[("A", 1.0)]),
            hold("2024-07-01", &[("A", 0.5), ("B", 0.5)]),
            hold("2025-01-01", &[("B", 1.0)]),
            hold("2026-01-01", &[]),
        ];
        let bt = settle(&market, &schedule, &config(10, 3)).unwrap();
        let p = &bt.periods;
        assert_eq!(p.len(), 3);
        // Buy A: 100% traded. Then half into B: 100% traded (50% out, 50% in). Then all B.
        assert_eq!(
            p.iter().map(|x| x.turnover).collect::<Vec<_>>(),
            [0.5, 0.5, 0.5]
        );
        assert_eq!(
            p.iter().map(|x| x.net_return).collect::<Vec<_>>(),
            [0.099, -0.001, 0.099]
        );
        assert_eq!(
            p.iter().map(|x| x.benchmark_return).collect::<Vec<_>>(),
            [0.05, 0.0, 0.15]
        );
        let s = &bt.summary;
        // 1.099 * 0.999 * 1.099 = 1.206593; two years and a day from first date to last.
        assert_eq!(s.cumulative_return, 0.2066);
        assert!((s.years - 2.0014).abs() < 1e-4);
        assert!((s.annualized_return - 0.0984).abs() < 2e-4);
        assert_eq!(s.benchmark_cumulative_return, 0.2075);
        // Gross excess is 0.05, 0.0 and -0.05: zero on average, so no cost is affordable,
        // and the list of pitfalls says so instead of naming a cost.
        assert_eq!(s.break_even_cost_bps, Some(0.0));
        let costs = &pitfalls(&bt, &config(10, 3), &[])[3];
        assert!(
            costs.engine.contains("trails the benchmark before costs"),
            "{costs:?}"
        );
        assert!(!s.insufficient_sample);
        assert!(s.sharpe_ratio.is_some() && s.max_drawdown.is_some());
    }

    #[test]
    fn a_short_sample_withholds_risk_figures() {
        let market = Returns(vec![("2024-01-01", "A", 0.10)]);
        let schedule = [hold("2024-01-01", &[("A", 1.0)]), hold("2024-07-01", &[])];
        let s = settle(&market, &schedule, &config(10, 24)).unwrap().summary;
        assert!(s.insufficient_sample);
        assert_eq!(
            (s.sharpe_ratio, s.annualized_volatility, s.max_drawdown),
            (None, None, None)
        );
        assert_eq!(s.excess_interval_95, None);
    }

    #[test]
    fn a_held_security_without_a_return_is_an_error() {
        let market = Returns(vec![("2024-01-01", "A", 0.10)]);
        let schedule = [hold("2024-01-01", &[("B", 1.0)]), hold("2024-07-01", &[])];
        let err = settle(&market, &schedule, &config(10, 24)).unwrap_err();
        assert_eq!(err, "missing_return:B:2024-01-01");
    }

    #[test]
    fn a_higher_cost_never_helps() {
        let market = Returns(vec![("2024-01-01", "A", 0.10), ("2024-07-01", "A", 0.02)]);
        let schedule = [
            hold("2024-01-01", &[("A", 0.6)]),
            hold("2024-07-01", &[("A", 0.3)]),
            hold("2025-01-01", &[]),
        ];
        let net = |bps| {
            settle(&market, &schedule, &config(bps, 2))
                .unwrap()
                .summary
                .cumulative_return
        };
        assert!(net(0) > net(15) && net(15) > net(100));
    }

    #[test]
    fn held_securities_stay_inside_the_buffer_band() {
        let ranked: Vec<Candidate> = ["A", "B", "C", "D", "E"]
            .iter()
            .enumerate()
            .map(|(i, t)| Candidate {
                ticker: t.to_string(),
                score: 1.0 - (i as f64) * 0.1,
                adv_usd: 1e9,
            })
            .collect();
        let config = BacktestConfig {
            top_n: 3,
            buffer_band_pct: 0.34, // a band of five
            ..Default::default()
        };
        let fresh = equal_weight_top(&ranked, &BTreeMap::new(), &config);
        assert_eq!(fresh.keys().collect::<Vec<_>>(), ["A", "B", "C"]);
        // D is held and still inside the band, so it stays and C is not bought.
        let held: BTreeMap<String, f64> = [("D".to_string(), 0.3)].into();
        let kept = equal_weight_top(&ranked, &held, &config);
        assert_eq!(kept.keys().collect::<Vec<_>>(), ["A", "B", "D"]);
    }

    #[test]
    fn the_data_speaks_for_itself_in_the_pitfall_list() {
        let market = Returns(vec![("2024-01-01", "A", 0.10)]);
        let schedule = [hold("2024-01-01", &[("A", 1.0)]), hold("2024-07-01", &[])];
        let config = config(10, 24);
        let bt = settle(&market, &schedule, &config).unwrap();
        let stated = ["survivorship:universe_is_stocks_listed_today".to_string()];
        let list = pitfalls(&bt, &config, &stated);
        assert_eq!(
            list.iter().map(|p| p.pitfall).collect::<Vec<_>>(),
            [
                "look_ahead",
                "survivorship",
                "overfitting",
                "costs",
                "liquidity"
            ]
        );
        assert_eq!(list[1].data, ["universe_is_stocks_listed_today"]);
        assert_eq!(list[0].data, ["not_stated"]);
    }

    #[test]
    fn the_t_table_meets_its_tail() {
        assert_eq!(t_95(1), 12.706);
        assert_eq!(t_95(30), 2.042);
        assert!((t_95(31) - 2.0395).abs() < 1e-3 && (t_95(120) - 1.9799).abs() < 1e-3);
    }
}
