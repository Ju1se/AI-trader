//! Point-in-time backtest accounting.
//!
//! A strategy says what it wants to hold on each rebalance date. This module settles that:
//! the return earned until the next date, the cost of the trades, an equal-weight benchmark,
//! and how far the result can be trusted. Choosing the weights is not done here, so every
//! strategy is settled by the same code.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use trade_core::{AsOfDate, Bps, PitMarketSource, UsdCents, date_of_day, day_number, round4};

use crate::factors::{FactorParams, QuantSecurityResult, score_pit_universe};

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
    /// What the market index earned over the period, when the data carries one.
    pub market_return: Option<f64>,
    /// The net return from the start of the period to each month end inside it, for the
    /// drawdown: a fall and recovery between two rebalances is seen at the month ends. A
    /// month without a price for what is held is not marked.
    pub month_ends: Vec<f64>,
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
    /// Annualised return over annualised volatility. Not a Sharpe ratio: that subtracts a
    /// risk-free rate, and this data has none.
    pub return_to_volatility: Option<f64>,
    /// Annualised return over the annualised deviation of the periods that lost money
    /// (Sortino, with zero as the target).
    pub sortino_ratio: Option<f64>,
    /// Annualised return over the largest fall from a peak (Calmar).
    pub calmar_ratio: Option<f64>,
    /// The largest fall from a peak, at month ends: one that recovers within a month is
    /// not seen, so it may be deeper.
    pub max_drawdown: Option<f64>,
    /// The annualised spread of the return against the benchmark (tracking error).
    pub tracking_error: Option<f64>,
    /// The annualised mean return against the benchmark over the tracking error.
    pub information_ratio: Option<f64>,
    /// The share of periods that beat the benchmark after costs.
    pub hit_rate: Option<f64>,
    /// The first and the second half of the periods on their own: a result that holds in
    /// one stretch only is not one to rely on.
    pub halves: Vec<Stretch>,
    /// Against the market index, when the data carries one for every period.
    pub market: Option<MarketComparison>,
}

/// The strategy and its universe against a broad market index. A universe chosen from
/// today's companies is flattered by having survived, but the gap between the two
/// benchmarks mixes that with what the universe holds (its sectors, its equal weights), and
/// can go either way: it is not a measure of the bias.
#[derive(Debug, Clone, Serialize)]
pub struct MarketComparison {
    pub index_annualized_return: f64,
    /// The equal-weight universe benchmark, annualised, and its lead over the index.
    pub universe_annualized_return: f64,
    pub universe_minus_index: f64,
    /// Net return minus the index's, per period: mean and 95% interval.
    pub mean_excess_return: f64,
    pub excess_interval_95: Option<[f64; 2]>,
    /// How the strategy moved with the index, and what it earned beyond that, a year.
    pub beta: Option<f64>,
    pub alpha_annualized: Option<f64>,
    pub alpha_interval_95: Option<[f64; 2]>,
}

/// Some consecutive periods on their own.
#[derive(Debug, Clone, Serialize)]
pub struct Stretch {
    pub from: AsOfDate,
    pub to: AsOfDate,
    pub periods: usize,
    pub annualized_return: f64,
    pub benchmark_annualized_return: f64,
    pub mean_excess_return: f64,
    pub excess_interval_95: Option<[f64; 2]>,
}

/// The last day of every month that ends after `from` and before `to`.
fn month_ends_between(from: &AsOfDate, to: &AsOfDate) -> Vec<AsOfDate> {
    let (start, end) = (day_number(from.as_str()), day_number(to.as_str()));
    let part = |range: std::ops::Range<usize>| from.as_str()[range].parse::<i64>().unwrap_or(1);
    let (mut year, mut month) = (part(0..4), part(5..7));
    let mut ends = Vec::new();
    loop {
        (year, month) = if month == 12 {
            (year + 1, 1)
        } else {
            (year, month + 1)
        };
        let last = day_number(&format!("{year:04}-{month:02}-01")) - 1;
        if last >= end {
            return ends;
        }
        if last > start {
            ends.extend(AsOfDate::new(date_of_day(last)).ok());
        }
    }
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

/// Ranks from 1, tied values sharing the mean of their ranks.
pub(crate) fn rankdata(xs: &[f64]) -> Vec<f64> {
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

/// The rank correlation of scores with what was earned; `None` under three securities.
pub fn spearman_ic(scores: &[f64], returns: &[f64]) -> Option<f64> {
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

/// What the quant screen alone holds from `date`, after holding `held`: the best unvetoed
/// securities by quant score, `scored` ranking them best first.
pub fn quant_rebalance(
    date: &AsOfDate,
    scored: &[QuantSecurityResult],
    held: &BTreeMap<String, f64>,
    config: &BacktestConfig,
) -> Rebalance {
    let (vetoed, kept): (Vec<_>, Vec<_>) = scored.iter().partition(|r| r.hard_veto);
    let ranked: Vec<Candidate> = kept
        .iter()
        .map(|r| Candidate {
            ticker: r.ticker.clone(),
            score: r.quant_score,
            adv_usd: r.adv_usd,
        })
        .collect();
    Rebalance {
        date: date.clone(),
        weights: equal_weight_top(&ranked, held, config),
        scores: ranked.into_iter().map(|c| (c.ticker, c.score)).collect(),
        vetoed: vetoed.iter().map(|r| r.ticker.clone()).collect(),
    }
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
        let rebalance = quant_rebalance(date, &scored, &held, config);
        held.clone_from(&rebalance.weights);
        schedule.push(rebalance);
    }
    Ok(schedule)
}

/// The weights `weights` drift to over a period that earned `returns`: each holding grows
/// with its own return and what was not invested stays in cash, earning nothing.
pub fn drifted(
    weights: &BTreeMap<String, f64>,
    returns: &BTreeMap<String, f64>,
) -> BTreeMap<String, f64> {
    let grown: BTreeMap<String, f64> = (weights.iter())
        .map(|(t, w)| {
            (
                t.clone(),
                w * (1.0 + returns.get(t).copied().unwrap_or(0.0)),
            )
        })
        .collect();
    let cash = 1.0 - weights.values().sum::<f64>();
    let total = grown.values().sum::<f64>() + cash;
    if total <= 0.0 {
        return BTreeMap::new();
    }
    grown.into_iter().map(|(t, v)| (t, v / total)).collect()
}

/// Settle a schedule. Each entry is held until the next entry's date, so N entries give
/// N-1 periods and the last entry only closes the last period. Trades are counted from the
/// weights the previous entry drifted to with prices: bringing a winner back down to its
/// target is a trade, and it costs.
pub fn settle(
    source: &dyn PitMarketSource,
    schedule: &[Rebalance],
    config: &BacktestConfig,
) -> Result<BacktestResult, String> {
    let capital = config.portfolio_capital.to_dollars().max(1.0);
    let cost = config.one_way_cost.as_ratio();
    let mut periods = Vec::with_capacity(schedule.len().saturating_sub(1));
    // What the portfolio held when the period before ended.
    let mut previous: BTreeMap<String, f64> = BTreeMap::new();

    for pair in schedule.windows(2) {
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

        let mut gross = 0.0;
        for (ticker, weight) in &now.weights {
            let earned = returns
                .get(ticker)
                .ok_or_else(|| format!("missing_return:{ticker}:{}", now.date.as_str()))?;
            gross += weight * earned;
        }
        let mut traded = 0.0;
        let mut participation = 0.0_f64;
        let tickers: BTreeSet<&String> = now.weights.keys().chain(previous.keys()).collect();
        for ticker in tickers {
            let change = (now.weights.get(ticker).copied().unwrap_or(0.0)
                - previous.get(ticker).copied().unwrap_or(0.0))
            .abs();
            traded += change;
            if let Some(volume) = adv.get(ticker).filter(|v| **v > 0.0) {
                participation = participation.max(change * capital / volume);
            }
        }
        previous = drifted(&now.weights, &returns);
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
            market_return: source.get_market_return(&now.date, &next.date)?.map(round6),
            month_ends: month_ends_between(&now.date, &next.date)
                .iter()
                .filter_map(|end| source.get_returns(&now.date, end, &config.markets).ok())
                .filter(|so_far| now.weights.keys().all(|t| so_far.contains_key(t)))
                .map(|so_far| {
                    let grown: f64 = (now.weights.iter()).map(|(t, w)| w * so_far[t]).sum();
                    round6(grown - traded * cost)
                })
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
        for so_far in &p.month_ends {
            let marked = nav * (1.0 + so_far);
            peak = peak.max(marked);
            drawdown = drawdown.min(marked / peak - 1.0);
        }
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
    let per_year = if years > 0.0 { (n as f64) / years } else { 0.0 };
    // The standard deviation of one period, annualised: the standard error of the mean
    // times sqrt(n), times the square root of the periods in a year.
    let annual_spread = |xs: &[f64]| {
        mean_and_error(xs)
            .1
            .filter(|_| enough && years > 0.0)
            .map(|se| se * (n as f64).sqrt() * per_year.sqrt())
    };
    let net: Vec<f64> = periods.iter().map(|p| p.net_return).collect();
    let volatility = annual_spread(&net);
    let tracking_error = annual_spread(&excess);
    let downside = (enough && years > 0.0).then(|| {
        let losses = net.iter().map(|r| r.min(0.0).powi(2)).sum::<f64>();
        (losses / (n as f64)).sqrt() * per_year.sqrt()
    });
    let ratio = |over: Option<f64>| over.filter(|v| *v > 1e-9).map(|v| round4(annualized / v));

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
        return_to_volatility: ratio(volatility),
        sortino_ratio: ratio(downside),
        calmar_ratio: ratio(enough.then_some(-drawdown)),
        max_drawdown: enough.then(|| round4(drawdown)),
        tracking_error: tracking_error.map(round4),
        information_ratio: tracking_error
            .filter(|v| *v > 1e-9)
            .map(|v| round4(mean_excess * per_year / v)),
        hit_rate: enough.then(|| {
            let beat = excess.iter().filter(|x| **x > 0.0).count();
            round4(beat as f64 / n as f64)
        }),
        halves: if n >= 8 {
            vec![stretch(&periods[..n / 2]), stretch(&periods[n / 2..])]
        } else {
            Vec::new()
        },
        market: market_comparison(periods, years),
    }
}

/// The comparison with the index, when every period has its return.
fn market_comparison(periods: &[Period], years: f64) -> Option<MarketComparison> {
    let index: Vec<f64> = periods
        .iter()
        .map(|p| p.market_return)
        .collect::<Option<_>>()?;
    if index.is_empty() || years <= 0.0 {
        return None;
    }
    let yearly = |of: &mut dyn Iterator<Item = f64>| {
        let grown: f64 = of.map(|r| 1.0 + r).product();
        if grown > 0.0 {
            grown.powf(1.0 / years) - 1.0
        } else {
            -1.0
        }
    };
    let index_yearly = yearly(&mut index.iter().copied());
    let universe_yearly = yearly(&mut periods.iter().map(|p| p.benchmark_return));
    let net: Vec<f64> = periods.iter().map(|p| p.net_return).collect();
    let excess: Vec<f64> = net.iter().zip(&index).map(|(r, m)| r - m).collect();
    let (mean, error) = mean_and_error(&excess);
    let n = periods.len() as f64;
    let (mean_net, mean_index) = (net.iter().sum::<f64>() / n, index.iter().sum::<f64>() / n);
    let together: f64 = (net.iter().zip(&index))
        .map(|(r, m)| (r - mean_net) * (m - mean_index))
        .sum();
    let spread: f64 = index.iter().map(|m| (m - mean_index).powi(2)).sum();
    let beta = (spread > 1e-12).then(|| together / spread);
    let per_year = n / years;
    // The intercept's error: residual spread times sqrt(1/n + mean^2 / spread).
    let alpha_interval = beta.filter(|_| periods.len() > 2).map(|b| {
        let a = mean_net - b * mean_index;
        let residual: f64 = (net.iter().zip(&index))
            .map(|(r, m)| (r - a - b * m).powi(2))
            .sum::<f64>()
            / (n - 2.0);
        let se = (residual * (1.0 / n + mean_index.powi(2) / spread)).sqrt();
        let half = t_95(periods.len() - 2) * se;
        [round4((a - half) * per_year), round4((a + half) * per_year)]
    });
    Some(MarketComparison {
        index_annualized_return: round4(index_yearly),
        universe_annualized_return: round4(universe_yearly),
        universe_minus_index: round4(universe_yearly - index_yearly),
        mean_excess_return: round6(mean),
        excess_interval_95: error.map(|se| {
            let half = t_95(periods.len() - 1) * se;
            [round6(mean - half), round6(mean + half)]
        }),
        beta: beta.map(round4),
        alpha_annualized: beta.map(|b| round4((mean_net - b * mean_index) * per_year)),
        alpha_interval_95: alpha_interval,
    })
}

/// `periods` on their own: what they earned a year, against the benchmark.
fn stretch(periods: &[Period]) -> Stretch {
    let (first, last) = (&periods[0], &periods[periods.len() - 1]);
    let years = (first.start.days_until(&last.end) as f64) / 365.25;
    let yearly = |growth: f64| {
        if years > 0.0 && growth > 0.0 {
            round4(growth.powf(1.0 / years) - 1.0)
        } else {
            0.0
        }
    };
    let grown = |of: fn(&Period) -> f64| periods.iter().map(|p| 1.0 + of(p)).product::<f64>();
    let excess: Vec<f64> = periods.iter().map(|p| p.excess_return).collect();
    let (mean, error) = mean_and_error(&excess);
    Stretch {
        from: first.start.clone(),
        to: last.end.clone(),
        periods: periods.len(),
        annualized_return: yearly(grown(|p| p.net_return)),
        benchmark_annualized_return: yearly(grown(|p| p.benchmark_return)),
        mean_excess_return: round6(mean),
        excess_interval_95: error.map(|se| {
            let half = t_95(periods.len() - 1) * se;
            [round6(mean - half), round6(mean + half)]
        }),
    }
}

/// Two strategies settled on the same dates, compared period by period: is `b` better than
/// `a`, and could this sample tell? Fundamentals change about once a year while prices move
/// every quarter, so whether neighbouring periods move together is measured, not assumed:
/// the headline interval comes from calendar-year sums, and the plain and Newey-West errors
/// and the autocorrelations are shown beside it.
#[derive(Debug, Clone, Serialize)]
pub struct Comparison {
    pub periods: usize,
    /// Net return of `b` minus `a`, per period.
    pub mean_difference: f64,
    pub plain_std_error: Option<f64>,
    /// With four lags: a year of quarters.
    pub newey_west_std_error: Option<f64>,
    /// At lags 1 to 4.
    pub autocorrelation: Vec<Option<f64>>,
    /// The differences summed by the calendar year a period starts in.
    pub yearly: BTreeMap<String, f64>,
    pub mean_yearly_difference: f64,
    pub yearly_std_error: Option<f64>,
    pub yearly_interval_95: Option<[f64; 2]>,
    /// The smallest yearly difference this sample would reliably show: 2.8 standard errors,
    /// for a 5% test with 80% power.
    pub min_detectable_yearly: Option<f64>,
    pub periods_holdings_differ: usize,
    pub stretches_holdings_differ: usize,
    pub verdict: String,
}

/// Autocovariance at `lag` of values around their mean, divided by the count.
fn autocovariance(xs: &[f64], mean: f64, lag: usize) -> f64 {
    let n = xs.len() as f64;
    xs.iter()
        .skip(lag)
        .zip(xs)
        .map(|(now, before)| (now - mean) * (before - mean))
        .sum::<f64>()
        / n
}

/// The standard error of the mean with Newey and West's correction for `lags` lags.
pub fn newey_west_std_error(xs: &[f64], lags: usize) -> Option<f64> {
    if xs.len() <= lags + 1 {
        return None;
    }
    let mean = xs.iter().sum::<f64>() / (xs.len() as f64);
    let mut variance = autocovariance(xs, mean, 0);
    for lag in 1..=lags {
        let weight = 1.0 - (lag as f64) / ((lags + 1) as f64);
        variance += 2.0 * weight * autocovariance(xs, mean, lag);
    }
    (variance > 0.0).then(|| (variance / (xs.len() as f64)).sqrt())
}

/// The correlation of the values with themselves `lag` places earlier.
pub fn autocorrelation(xs: &[f64], lag: usize) -> Option<f64> {
    if xs.len() <= lag + 2 {
        return None;
    }
    let mean = xs.iter().sum::<f64>() / (xs.len() as f64);
    let spread = autocovariance(xs, mean, 0);
    (spread > 0.0).then(|| round4(autocovariance(xs, mean, lag) / spread))
}

/// `b` against `a`. Both must cover the same periods.
pub fn compare(a: &BacktestResult, b: &BacktestResult) -> Result<Comparison, String> {
    if a.periods.len() != b.periods.len()
        || a.periods
            .iter()
            .zip(&b.periods)
            .any(|(x, y)| x.start != y.start)
    {
        return Err("compare_needs_the_same_periods".into());
    }
    let differences: Vec<f64> = a
        .periods
        .iter()
        .zip(&b.periods)
        .map(|(x, y)| y.net_return - x.net_return)
        .collect();
    let (mean, plain) = mean_and_error(&differences);
    let mut yearly: BTreeMap<String, f64> = BTreeMap::new();
    for (period, difference) in a.periods.iter().zip(&differences) {
        *yearly
            .entry(period.start.as_str()[..4].to_string())
            .or_default() += difference;
    }
    let sums: Vec<f64> = yearly.values().copied().collect();
    let (yearly_mean, yearly_error) = mean_and_error(&sums);
    let interval = yearly_error.map(|se| {
        let half = t_95(sums.len() - 1) * se;
        [round6(yearly_mean - half), round6(yearly_mean + half)]
    });
    let differ: Vec<bool> = a
        .periods
        .iter()
        .zip(&b.periods)
        .map(|(x, y)| !x.weights.keys().eq(y.weights.keys()))
        .collect();
    let periods_differ = differ.iter().filter(|d| **d).count();
    let stretches = differ
        .iter()
        .enumerate()
        .filter(|(k, d)| **d && (*k == 0 || !differ[k - 1]))
        .count();
    // With no variation at all there is no error to scale, and nothing to detect.
    let detectable = yearly_error
        .filter(|se| *se > 0.0)
        .map(|se| round6(2.8 * se));
    let verdict = match interval {
        _ if periods_differ < 8 => format!(
            "no verdict: the two hold different securities in only {periods_differ} periods"
        ),
        None => "no verdict: too few years".into(),
        Some([low, _]) if low > 0.0 => "b is ahead by more than chance would explain".into(),
        Some([_, high]) if high < 0.0 => "b is behind by more than chance would explain".into(),
        Some(_) => format!(
            "no difference detected; a yearly difference under {:.2}% could not be seen",
            detectable.unwrap_or(0.0) * 100.0
        ),
    };
    Ok(Comparison {
        periods: differences.len(),
        mean_difference: round6(mean),
        plain_std_error: plain.map(round6),
        newey_west_std_error: newey_west_std_error(&differences, 4).map(round6),
        autocorrelation: (1..=4)
            .map(|lag| autocorrelation(&differences, lag))
            .collect(),
        yearly: yearly.into_iter().map(|(y, d)| (y, round6(d))).collect(),
        mean_yearly_difference: round6(yearly_mean),
        yearly_std_error: yearly_error.map(round6),
        yearly_interval_95: interval,
        min_detectable_yearly: detectable,
        periods_holdings_differ: periods_differ,
        stretches_holdings_differ: stretches,
        verdict,
    })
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
        // Buy A: 100% traded. Then half into B: 100% traded (50% out, 50% in). Then all B,
        // from the halves as they drifted: A fell to 0.475 and B grew to 0.525, so 95%.
        assert_eq!(
            p.iter().map(|x| x.turnover).collect::<Vec<_>>(),
            [0.5, 0.5, 0.475]
        );
        assert_eq!(
            p.iter().map(|x| x.net_return).collect::<Vec<_>>(),
            [0.099, -0.001, 0.09905]
        );
        assert_eq!(
            p.iter().map(|x| x.benchmark_return).collect::<Vec<_>>(),
            [0.05, 0.0, 0.15]
        );
        let s = &bt.summary;
        // 1.099 * 0.999 * 1.09905 = 1.206648; two years and a day from first date to last.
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
        assert!(s.return_to_volatility.is_some() && s.max_drawdown.is_some());
        // Excess 0.049, -0.001 and -0.05095 (0.09905 against 0.15): one period in three.
        assert_eq!(s.hit_rate, Some(0.3333));
        // No period lost more than the one 0.1% cost: the downside is tiny, Sortino large.
        assert!(s.sortino_ratio.unwrap() > 50.0);
        // Never below a peak by more than that 0.1%.
        assert!((s.max_drawdown.unwrap() + 0.001).abs() < 1e-4);
        let (te, ir) = (s.tracking_error.unwrap(), s.information_ratio.unwrap());
        assert!(te > 0.0 && ir < 0.0, "{te} {ir}");
    }

    /// Holding the same equal weights is not free: what drifted is traded back.
    #[test]
    fn drift_is_traded_back_to_the_target() {
        let market = Returns(vec![
            ("2024-01-01", "A", 0.20),
            ("2024-01-01", "B", 0.00),
            ("2024-04-01", "A", 0.00),
            ("2024-04-01", "B", 0.00),
        ]);
        let halves = [("A", 0.5), ("B", 0.5)];
        let schedule = [
            hold("2024-01-01", &halves),
            hold("2024-04-01", &halves),
            hold("2024-07-01", &[]),
        ];
        let p = settle(&market, &schedule, &config(10, 2)).unwrap().periods;
        // A grew to 0.6 of 1.1 and B is 0.5 of it: 0.0455 is sold of A and bought of B.
        assert_eq!(p[1].turnover, 0.0455);
        assert!((p[1].cost_drag - 0.5 / 5.5 * 0.001).abs() < 1e-6);
        // Half in cash: the cash does not grow, so the holding's share grows less.
        let half = drifted(
            &[("A".to_string(), 0.5)].into(),
            &[("A".to_string(), 0.2)].into(),
        );
        assert!((half["A"] - 0.6 / 1.1).abs() < 1e-12);
    }

    /// A market that answers by both dates: `(from, to, ticker, return)`.
    struct Path(Vec<(&'static str, &'static str, &'static str, f64)>);

    impl PitMarketSource for Path {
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
            to: &AsOfDate,
            _: &[String],
        ) -> Result<BTreeMap<String, f64>, String> {
            let rows = self.0.iter();
            let on = rows.filter(|(f, t, _, _)| *f == from.as_str() && *t == to.as_str());
            Ok(on
                .map(|(_, _, ticker, r)| (ticker.to_string(), *r))
                .collect())
        }

        /// The index is the ticker `SPY` in the table.
        fn get_market_return(&self, from: &AsOfDate, to: &AsOfDate) -> Result<Option<f64>, String> {
            Ok(self.get_returns(from, to, &[])?.get("SPY").copied())
        }
    }

    /// Against the index: the strategy moved one for one with it and earned 1% a quarter
    /// more, so its beta is 1 and its alpha 4% a year.
    #[test]
    fn the_strategy_is_set_against_the_market() {
        let dates = [
            "2024-01-01",
            "2024-04-01",
            "2024-07-01",
            "2024-10-01",
            "2025-01-01",
        ];
        let index = [0.03, -0.02, 0.05, 0.01];
        let mut rows = Vec::new();
        for (k, m) in index.iter().enumerate() {
            rows.push((dates[k], dates[k + 1], "SPY", *m));
            rows.push((dates[k], dates[k + 1], "A", m + 0.01));
        }
        let market = Path(rows);
        let schedule: Vec<Rebalance> = dates.iter().map(|d| hold(d, &[("A", 1.0)])).collect();
        let bt = settle(&market, &schedule, &config(0, 2)).unwrap();
        let m = bt.summary.market.unwrap();
        assert_eq!(m.beta, Some(1.0));
        assert!((m.mean_excess_return - 0.01).abs() < 1e-9, "{m:?}");
        assert!((m.alpha_annualized.unwrap() - 0.04).abs() < 1e-3, "{m:?}");
        // An exact fit leaves no error: the interval closes on the alpha.
        let [low, high] = m.alpha_interval_95.unwrap();
        assert!((high - low).abs() < 1e-3, "{m:?}");
    }

    /// A fall and recovery between two rebalances is seen at the month ends: down 30% at
    /// the end of February, up 10% by the end of April, so the drawdown is 30%, not 0.
    #[test]
    fn the_drawdown_is_measured_at_month_ends() {
        let market = Path(vec![
            ("2024-01-31", "2024-04-30", "A", 0.10),
            ("2024-01-31", "2024-02-29", "A", -0.30),
            ("2024-01-31", "2024-03-31", "A", -0.10),
            ("2024-04-30", "2024-07-31", "A", 0.0),
        ]);
        let schedule = [
            hold("2024-01-31", &[("A", 1.0)]),
            hold("2024-04-30", &[("A", 1.0)]),
            hold("2024-07-31", &[]),
        ];
        let bt = settle(&market, &schedule, &config(0, 2)).unwrap();
        assert_eq!(bt.periods[0].month_ends, [-0.3, -0.1]);
        // The second period has no month-end prices: nothing is marked.
        assert!(bt.periods[1].month_ends.is_empty());
        assert_eq!(bt.summary.max_drawdown, Some(-0.3));
        let ends: Vec<String> = month_ends_between(
            &AsOfDate::new("2024-01-31").unwrap(),
            &AsOfDate::new("2024-04-30").unwrap(),
        )
        .iter()
        .map(|d| d.as_str().to_string())
        .collect();
        assert_eq!(ends, ["2024-02-29", "2024-03-31"]);
    }

    /// With eight periods or more, each half is reported on its own.
    #[test]
    fn each_half_is_reported_on_its_own() {
        let dates = [
            "2022-01-01",
            "2022-04-01",
            "2022-07-01",
            "2022-10-01",
            "2023-01-01",
            "2023-04-01",
            "2023-07-01",
            "2023-10-01",
            "2024-01-01",
        ];
        let early: Vec<_> = dates[..4].iter().map(|d| (*d, "A", 0.02)).collect();
        let late: Vec<_> = dates[4..8].iter().map(|d| (*d, "A", -0.01)).collect();
        let market = Returns(early.into_iter().chain(late).collect());
        let schedule: Vec<Rebalance> = dates.iter().map(|d| hold(d, &[("A", 1.0)])).collect();
        let s = settle(&market, &schedule, &config(0, 2)).unwrap().summary;
        assert_eq!(s.halves.len(), 2);
        let (first, second) = (&s.halves[0], &s.halves[1]);
        assert_eq!(
            (first.periods, first.from.as_str(), first.to.as_str()),
            (4, "2022-01-01", "2023-01-01")
        );
        assert_eq!((second.periods, second.from.as_str()), (4, "2023-01-01"));
        // 1.02 to the fourth over a year, and 0.99 to the fourth.
        assert!((first.annualized_return - 0.0824).abs() < 1e-3, "{first:?}");
        assert!(second.annualized_return < 0.0, "{second:?}");
    }

    #[test]
    fn a_short_sample_withholds_risk_figures() {
        let market = Returns(vec![("2024-01-01", "A", 0.10)]);
        let schedule = [hold("2024-01-01", &[("A", 1.0)]), hold("2024-07-01", &[])];
        let s = settle(&market, &schedule, &config(10, 24)).unwrap().summary;
        assert!(s.insufficient_sample);
        assert_eq!(
            (
                s.return_to_volatility,
                s.annualized_volatility,
                s.max_drawdown
            ),
            (None, None, None)
        );
        assert_eq!(
            (s.information_ratio, s.hit_rate, s.calmar_ratio),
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

    /// Newey-West against a hand-worked case: with no lags it is the error of the mean with
    /// n in the denominator; positive autocorrelation makes it larger.
    #[test]
    fn newey_west_and_autocorrelation_by_hand() {
        let xs = [1.0, 2.0, 3.0, 4.0];
        // Mean 2.5; squared deviations 2.25, 0.25, 0.25, 2.25 sum to 5, over n is 1.25.
        let no_lags = newey_west_std_error(&xs, 0).unwrap();
        assert!((no_lags - (1.25_f64 / 4.0).sqrt()).abs() < 1e-12);
        // Lag-1 products: 0.75 - 0.25 + 0.75 = 1.25, over n is 0.3125; weight 1/2.
        let one_lag = newey_west_std_error(&xs, 1).unwrap();
        assert!((one_lag - ((1.25 + 2.0 * 0.5 * 0.3125) / 4.0_f64).sqrt()).abs() < 1e-12);
        assert!(one_lag > no_lags);
        let trend = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        assert!(autocorrelation(&trend, 1).unwrap() > 0.4);
        let zigzag = [1.0, -1.0, 1.0, -1.0, 1.0, -1.0];
        assert!(autocorrelation(&zigzag, 1).unwrap() < -0.8);
        assert_eq!(newey_west_std_error(&xs, 3), None);
    }

    /// Two strategies on the same dates: yearly sums, where they differ, and a verdict that
    /// refuses to speak when they hold the same securities.
    #[test]
    fn two_strategies_are_compared_period_by_period() {
        let market = Returns(vec![
            ("2024-01-01", "A", 0.02),
            ("2024-01-01", "B", 0.05),
            ("2024-04-01", "A", 0.01),
            ("2024-04-01", "B", -0.01),
            ("2025-01-01", "A", 0.03),
            ("2025-01-01", "B", 0.04),
        ]);
        let dates = ["2024-01-01", "2024-04-01", "2025-01-01", "2025-04-01"];
        let all = |ticker: &str| -> Vec<Rebalance> {
            dates.iter().map(|d| hold(d, &[(ticker, 1.0)])).collect()
        };
        let config = config(0, 2);
        let (a, b) = (
            settle(&market, &all("A"), &config).unwrap(),
            settle(&market, &all("B"), &config).unwrap(),
        );
        let c = compare(&a, &b).unwrap();
        assert_eq!(c.periods, 3);
        assert_eq!(c.yearly.keys().collect::<Vec<_>>(), ["2024", "2025"]);
        // 2024: (0.05 - 0.02) + (-0.01 - 0.01) = 0.01; 2025: 0.04 - 0.03 = 0.01.
        assert!((c.yearly["2024"] - 0.01).abs() < 1e-9 && (c.yearly["2025"] - 0.01).abs() < 1e-9);
        assert_eq!(
            (c.periods_holdings_differ, c.stretches_holdings_differ),
            (3, 1)
        );
        assert!(c.verdict.starts_with("no verdict"), "{}", c.verdict);
        // The same strategy twice differs nowhere.
        let same = compare(&a, &a).unwrap();
        assert_eq!(
            (same.periods_holdings_differ, same.mean_difference),
            (0, 0.0)
        );
        // Different dates cannot be compared.
        let short = settle(&market, &all("A")[..3], &config).unwrap();
        assert!(compare(&a, &short).is_err());
    }

    #[test]
    fn the_t_table_meets_its_tail() {
        assert_eq!(t_95(1), 12.706);
        assert_eq!(t_95(30), 2.042);
        assert!((t_95(31) - 2.0395).abs() < 1e-3 && (t_95(120) - 1.9799).abs() < 1e-3);
    }
}
