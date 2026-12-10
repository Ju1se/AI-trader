//! The single-signal layer of the research blueprint's validation (`docs/资料/deep-research-
//! report.md`, 回测与验证方案): before the composite score is trusted, each signal on its
//! own. On every rebalance date each factor, each bucket and the composite rank the
//! securities, and what the securities earned until the next date says whether the ranking
//! carried information.
//!
//! - Rank IC: the rank correlation of a signal with the next period's returns, over the
//!   securities whose report states what the signal rests on. Its mean; its error, the larger
//!   of the plain error and the Newey-West error over a year of quarters, so that neighbouring
//!   periods moving together cannot make it look surer than it is; the ICIR and hit rate.
//! - Fifths: the securities split into five groups by the signal, each group's mean return
//!   above the universe's mean, lowest fifth first; how monotone that is, and the spread of
//!   the top fifth over the bottom one.
//! - Stability: the mean IC of the first and of the second half of the periods.
//! - Many signals are tested at once, so every verdict allows for all of them (Bonferroni):
//!   with 24 signals, about one would pass a plain 5% test by chance in each run.
//! - The hard vetoes: did the vetoed securities earn less than the kept ones?
//!
//! Every signal is oriented so that higher is meant to be better (cheaper, more profitable,
//! safer), so a positive IC is the signal working as designed. Nothing here is fitted: it
//! measures the factors as `config/strategy.toml` defines them.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use trade_core::{AsOfDate, PitMarketSource, round4};

use crate::backtest::{mean_and_error, newey_west_std_error, rankdata, spearman_ic};
use crate::factors::{FACTOR_NAMES, FactorParams, score_pit_universe, unknown_factors};

/// The buckets of the composite score, as `QuantSecurityResult::bucket_scores` names them.
pub const BUCKETS: [&str; 8] = [
    "valuation",
    "quality_profitability",
    "financial_health",
    "earnings_quality",
    "cash_flow",
    "growth_conservative",
    "capital_allocation",
    "momentum_tiebreak",
];

/// Fewer securities with a value than this, and a period says nothing about the signal.
pub const MIN_NAMES: usize = 10;
/// The level of every test, before it is shared among the signals tested together.
const ALPHA: f64 = 0.05;
/// The normal point for 80% power: the smallest effect a test reliably shows is the critical
/// value plus about this, times the standard error.
const POWER_80: f64 = 0.8416;
/// Newey-West lags for a series of quarters: a year.
const LAGS: usize = 4;

/// One signal over all periods.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SignalTest {
    pub signal: String,
    /// `composite`, `bucket` or `factor`.
    pub kind: &'static str,
    /// Periods with at least `MIN_NAMES` securities that have a value.
    pub periods: usize,
    /// The mean share of each period's securities that have a value.
    pub coverage: f64,
    pub mean_ic: f64,
    pub ic_std_error: Option<f64>,
    pub ic_t: Option<f64>,
    /// The mean IC over its standard deviation, per period.
    pub icir: Option<f64>,
    /// The share of periods with a positive IC.
    pub hit_rate: f64,
    pub first_half_ic: Option<f64>,
    pub second_half_ic: Option<f64>,
    /// The mean return of each fifth above the period's mean, lowest values first.
    pub fifths: Vec<f64>,
    /// The rank correlation of the fifths' order with their returns: +1 when each fifth earned
    /// more than the one below it.
    pub monotonicity: Option<f64>,
    /// The top fifth's return minus the bottom fifth's, per period.
    pub spread: f64,
    pub spread_interval_95: Option<[f64; 2]>,
    /// Two-sided, for a mean IC of zero, under Student's t with `periods - 1` degrees of
    /// freedom.
    pub p_value: Option<f64>,
    /// `p_value` times the number of signals tested together, at most 1.
    pub p_adjusted: Option<f64>,
    /// The smallest mean IC this sample would reliably show, allowing for every signal tested.
    pub min_detectable_ic: Option<f64>,
    /// The mean rank IC with what was earned 1, 2, 3 and 4 periods ahead: how fast what the
    /// signal knows is priced in.
    pub ic_by_lag: Vec<Option<f64>>,
    /// The mean rank correlation of the signal with itself one period later. Near 1, the
    /// ranking barely changes and costs little to follow; near 0, it is new every period.
    pub persistence: Option<f64>,
    /// Whether the signal adds to size, value and momentum: see [`FamaMacBeth`].
    pub fama_macbeth: Option<FamaMacBeth>,
    /// For a signal chosen on the first half of the periods, the one-sided p of its mean IC
    /// on the second half, in the direction it was chosen in: see [`Holdout`].
    pub holdout_p: Option<f64>,
    pub beyond_chance: bool,
    /// Passes a 5% test on its own, but not once every signal tested is allowed for.
    pub suggestive: bool,
    pub verdict: String,
}

/// Did the hard vetoes keep out securities that then did worse?
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VetoTest {
    /// Periods with both vetoed and kept securities that have a return.
    pub periods: usize,
    pub mean_vetoed: f64,
    /// The vetoed securities' mean return minus the kept ones', per period.
    pub mean_difference: f64,
    pub interval_95: Option<[f64; 2]>,
    pub verdict: String,
}

/// Every signal of one run, tested together.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SignalReport {
    pub periods: usize,
    pub from: Option<AsOfDate>,
    pub to: Option<AsOfDate>,
    /// How many signals were tested together; each verdict allows for all of them.
    pub tested: usize,
    /// The |t| a mean IC over all the periods must pass to count as more than chance, after
    /// that allowance (Student's t with one degree of freedom fewer than the periods).
    pub critical_t: f64,
    pub signals: Vec<SignalTest>,
    pub holdout: Holdout,
    pub vetoes: VetoTest,
}

/// A Fama-MacBeth test: in each period, what was earned is regressed on the signal together
/// with size (the log of market value, ranked across the market), value (book-to-market)
/// and momentum, the characteristics a new signal must add to; the signal's coefficients
/// are then averaged over the periods. A control that is the signal itself is left out.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FamaMacBeth {
    pub periods: usize,
    pub controls: Vec<&'static str>,
    /// The return per period of one unit of the signal (its range is -1 to 1), the controls
    /// held fixed.
    pub mean_coefficient: f64,
    pub std_error: Option<f64>,
    pub t: Option<f64>,
    pub p_value: Option<f64>,
    /// Allowing for every signal tested.
    pub p_adjusted: Option<f64>,
    pub adds: bool,
}

/// Chosen on one sample, tested on another. The signals whose IC passes on the first half of
/// the periods alone (p < 0.05) are chosen; each is then tested on the second half, in the
/// direction it was chosen in, allowing for how many were chosen. Nothing about the second
/// half was looked at in choosing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Holdout {
    /// The first date of the second half.
    pub split: Option<AsOfDate>,
    pub chosen: Vec<String>,
    pub confirmed: Vec<String>,
    pub verdict: String,
}

/// One signal in one period.
#[derive(Debug, Clone, PartialEq)]
struct Measure {
    /// Which period, counted from the first.
    at: usize,
    ic: f64,
    fifths: [f64; 5],
}

/// What one signal is, and how to read it off a scored security.
struct Signal {
    name: &'static str,
    kind: &'static str,
}

fn signals() -> Vec<Signal> {
    let mut all = vec![Signal {
        name: "quant_score",
        kind: "composite",
    }];
    all.extend(BUCKETS.iter().map(|name| Signal {
        name,
        kind: "bucket",
    }));
    all.extend(FACTOR_NAMES.iter().map(|name| Signal {
        name,
        kind: "factor",
    }));
    all
}

/// Each security's fifth (0 lowest to 4 highest) by `values`; tied values share a fifth.
fn fifths_of(values: &[f64]) -> Vec<usize> {
    let n = values.len() as f64;
    rankdata(values)
        .into_iter()
        .map(|rank| (((rank - 1.0) * 5.0 / n).floor() as usize).min(4))
        .collect()
}

/// One period of one signal: `pairs` are (signal value, return); `mean` is the mean return of
/// every security the period has a return for.
fn measure(pairs: &[(f64, f64)], mean: f64) -> Option<Measure> {
    if pairs.len() < MIN_NAMES {
        return None;
    }
    let (values, returns): (Vec<f64>, Vec<f64>) = pairs.iter().copied().unzip();
    let ic = spearman_ic(&values, &returns)?;
    let (mut sums, mut counts) = ([0.0; 5], [0usize; 5]);
    for (fifth, earned) in fifths_of(&values).into_iter().zip(&returns) {
        sums[fifth] += earned - mean;
        counts[fifth] += 1;
    }
    let fifths: [f64; 5] = std::array::from_fn(|k| {
        if counts[k] > 0 {
            sums[k] / counts[k] as f64
        } else {
            0.0
        }
    });
    Some(Measure { at: 0, ic, fifths })
}

/// The natural log of the gamma function (Lanczos, g = 7, nine terms; error under 1e-13 for
/// positive arguments).
fn ln_gamma(x: f64) -> f64 {
    const G: [f64; 9] = [
        0.999_999_999_999_809_9,
        676.520_368_121_885_1,
        -1_259.139_216_722_402_8,
        771.323_428_777_653_1,
        -176.615_029_162_140_6,
        12.507_343_278_686_905,
        -0.138_571_095_265_720_12,
        9.984_369_578_019_572e-6,
        1.505_632_735_149_311_6e-7,
    ];
    if x < 0.5 {
        // Reflection: Γ(x)Γ(1-x) = π / sin(πx).
        let pi = std::f64::consts::PI;
        return (pi / (pi * x).sin()).ln() - ln_gamma(1.0 - x);
    }
    let x = x - 1.0;
    let mut sum = G[0];
    for (i, g) in G.iter().enumerate().skip(1) {
        sum += g / (x + i as f64);
    }
    let t = x + 7.5;
    0.5 * (2.0 * std::f64::consts::PI).ln() + (x + 0.5) * t.ln() - t + sum.ln()
}

/// The continued fraction of the incomplete beta function (modified Lentz).
fn beta_fraction(a: f64, b: f64, x: f64) -> f64 {
    const TINY: f64 = 1e-300;
    let (qab, qap, qam) = (a + b, a + 1.0, a - 1.0);
    let mut c = 1.0;
    let mut d = 1.0 - qab * x / qap;
    if d.abs() < TINY {
        d = TINY;
    }
    d = 1.0 / d;
    let mut h = d;
    for m in 1..=300 {
        let m = m as f64;
        let m2 = 2.0 * m;
        let aa = m * (b - m) * x / ((qam + m2) * (a + m2));
        d = 1.0 + aa * d;
        d = if d.abs() < TINY { TINY } else { d };
        c = 1.0 + aa / c;
        c = if c.abs() < TINY { TINY } else { c };
        d = 1.0 / d;
        h *= d * c;
        let aa = -(a + m) * (qab + m) * x / ((a + m2) * (qap + m2));
        d = 1.0 + aa * d;
        d = if d.abs() < TINY { TINY } else { d };
        c = 1.0 + aa / c;
        c = if c.abs() < TINY { TINY } else { c };
        d = 1.0 / d;
        let step = d * c;
        h *= step;
        if (step - 1.0).abs() < 1e-14 {
            break;
        }
    }
    h
}

/// The regularized incomplete beta function I_x(a, b).
fn incomplete_beta(a: f64, b: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let front =
        (ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b) + a * x.ln() + b * (1.0 - x).ln()).exp();
    if x < (a + 1.0) / (a + b + 2.0) {
        front * beta_fraction(a, b, x) / a
    } else {
        1.0 - front * beta_fraction(b, a, 1.0 - x) / b
    }
}

/// The two-sided p-value of `t` under Student's t with `df` degrees of freedom.
pub fn t_two_sided_p(t: f64, df: f64) -> f64 {
    if !t.is_finite() {
        return 0.0;
    }
    incomplete_beta(df / 2.0, 0.5, df / (df + t * t)).clamp(0.0, 1.0)
}

/// The |t| beyond which one of `tested` two-sided tests, each with `df` degrees of freedom,
/// counts at `ALPHA` overall (Bonferroni).
pub fn bonferroni_critical(tested: usize, df: f64) -> f64 {
    let level = ALPHA / tested.max(1) as f64;
    let (mut low, mut high) = (0.0_f64, 100.0_f64);
    for _ in 0..200 {
        let mid = 0.5 * (low + high);
        if t_two_sided_p(mid, df) > level {
            low = mid;
        } else {
            high = mid;
        }
    }
    0.5 * (low + high)
}

fn round6(x: f64) -> f64 {
    (x * 1_000_000.0).round() / 1_000_000.0
}

/// The mean of `xs` with the 95% interval of the mean.
fn mean_interval(xs: &[f64]) -> (f64, Option<[f64; 2]>) {
    let (mean, error) = mean_and_error(xs);
    let interval = error.map(|se| {
        let half = crate::backtest::t_95(xs.len() - 1) * se;
        [round6(mean - half), round6(mean + half)]
    });
    (mean, interval)
}

fn summarize(signal: &Signal, measures: &[Measure], coverage: &[f64], tested: usize) -> SignalTest {
    let ics: Vec<f64> = measures.iter().map(|m| m.ic).collect();
    let n = ics.len();
    let df = n.saturating_sub(1).max(1) as f64;
    let critical = bonferroni_critical(tested, df);
    let (mean_ic, plain) = mean_and_error(&ics);
    // The larger of the two errors: periods that move together widen it, never narrow it.
    let error = match (plain, newey_west_std_error(&ics, LAGS)) {
        (Some(p), Some(w)) => Some(p.max(w)),
        (p, w) => p.or(w),
    };
    let t = error.filter(|se| *se > 1e-12).map(|se| mean_ic / se);
    let p_value = t.map(|t| t_two_sided_p(t, df));
    let p_adjusted = p_value.map(|p| (p * tested as f64).min(1.0));
    let icir = plain
        .filter(|se| *se > 1e-12)
        .map(|se| mean_ic / (se * (n as f64).sqrt()));
    let half = n / 2;
    let half_mean =
        |xs: &[f64]| (!xs.is_empty()).then(|| round4(xs.iter().sum::<f64>() / xs.len() as f64));
    let fifths: [f64; 5] = std::array::from_fn(|k| {
        measures.iter().map(|m| m.fifths[k]).sum::<f64>() / n.max(1) as f64
    });
    let spreads: Vec<f64> = measures.iter().map(|m| m.fifths[4] - m.fifths[0]).collect();
    let (spread, spread_interval) = mean_interval(&spreads);
    let beyond = p_adjusted.is_some_and(|p| p < ALPHA);
    let suggestive = !beyond && p_value.is_some_and(|p| p < ALPHA);
    let detectable = error.map(|se| round4((critical + POWER_80) * se));
    let verdict = match () {
        _ if n < 8 => format!("no verdict: only {n} periods with {MIN_NAMES} or more securities"),
        _ if beyond && mean_ic > 0.0 => format!(
            "works: the rank IC is positive beyond chance, allowing for {tested} signals tested"
        ),
        _ if beyond => format!(
            "reversed: the rank IC is negative beyond chance, allowing for {tested} signals tested"
        ),
        // Passes on its own but not once the other signals are allowed for: worth a second
        // sample, not a weight.
        _ if suggestive => format!(
            "suggestive, {}: p = {:.4} on its own but {:.3} allowing for {tested} signals \
             tested; another sample must confirm it",
            if mean_ic > 0.0 {
                "positive"
            } else {
                "negative"
            },
            p_value.unwrap_or(1.0),
            p_adjusted.unwrap_or(1.0),
        ),
        _ => format!(
            "no signal detected; a mean IC under {:.3} could not be seen",
            detectable.unwrap_or(0.0)
        ),
    };
    SignalTest {
        signal: signal.name.to_string(),
        kind: signal.kind,
        periods: n,
        coverage: round4(coverage.iter().sum::<f64>() / coverage.len().max(1) as f64),
        mean_ic: round4(mean_ic),
        ic_std_error: error.map(round4),
        ic_t: t.map(|t| (t * 100.0).round() / 100.0),
        icir: icir.map(round4),
        hit_rate: round4(ics.iter().filter(|ic| **ic > 0.0).count() as f64 / n.max(1) as f64),
        first_half_ic: half_mean(&ics[..half]),
        second_half_ic: half_mean(&ics[half..]),
        fifths: fifths.iter().map(|f| round6(*f)).collect(),
        monotonicity: (n > 0)
            .then(|| spearman_ic(&[0.0, 1.0, 2.0, 3.0, 4.0], &fifths))
            .flatten(),
        spread: round6(spread),
        spread_interval_95: spread_interval,
        p_value: p_value.map(|p| (p * 10_000.0).round() / 10_000.0),
        p_adjusted: p_adjusted.map(|p| (p * 10_000.0).round() / 10_000.0),
        min_detectable_ic: detectable,
        ic_by_lag: Vec::new(),
        persistence: None,
        fama_macbeth: None,
        holdout_p: None,
        beyond_chance: beyond,
        suggestive,
        verdict,
    }
}

/// How many periods ahead the IC is followed: a year of quarters.
const HORIZON: usize = 4;
/// What a Fama-MacBeth regression holds fixed, by the names the signals have; `size` is
/// not a signal.
pub const CONTROLS: [&str; 3] = ["size", "bm", "momentum_12_1"];

/// One period's cross-section, kept for the tests that look across periods: each signal's
/// known values, what each security earned until the next date, and its controls.
#[derive(Default)]
struct Section {
    values: Vec<BTreeMap<String, f64>>,
    returns: BTreeMap<String, f64>,
    controls: BTreeMap<String, [f64; 3]>,
}

/// The mean, and the larger of the plain and the Newey-West error of it: periods that move
/// together widen the error, never narrow it.
fn mean_and_safe_error(xs: &[f64]) -> (f64, Option<f64>) {
    let (mean, plain) = mean_and_error(xs);
    let error = match (plain, newey_west_std_error(xs, LAGS)) {
        (Some(p), Some(w)) => Some(p.max(w)),
        (p, w) => p.or(w),
    };
    (mean, error)
}

/// The rank correlation of `a` with `b` over the securities in both; `None` with fewer than
/// `MIN_NAMES` of them.
fn rank_correlation(a: &BTreeMap<String, f64>, b: &BTreeMap<String, f64>) -> Option<f64> {
    let (x, y): (Vec<f64>, Vec<f64>) = (a.iter())
        .filter_map(|(ticker, v)| Some((*v, *b.get(ticker)?)))
        .unzip();
    if x.len() < MIN_NAMES {
        return None;
    }
    spearman_ic(&x, &y)
}

/// Least squares with an intercept: the coefficients of `y` on the columns of `x`, the
/// intercept first. `None` when the columns do not determine them.
fn least_squares(x: &[Vec<f64>], y: &[f64]) -> Option<Vec<f64>> {
    let k = x.first()?.len() + 1;
    if y.len() <= k {
        return None;
    }
    // The normal equations, as an augmented matrix.
    let mut a = vec![vec![0.0; k + 1]; k];
    for (row, target) in x.iter().zip(y) {
        let full: Vec<f64> = std::iter::once(1.0).chain(row.iter().copied()).collect();
        for (line, fi) in a.iter_mut().zip(&full) {
            for (cell, fj) in line.iter_mut().zip(&full) {
                *cell += fi * fj;
            }
            line[k] += fi * target;
        }
    }
    // Gauss-Jordan elimination with partial pivoting.
    for col in 0..k {
        let pivot = (col..k).max_by(|p, q| a[*p][col].abs().total_cmp(&a[*q][col].abs()))?;
        if a[pivot][col].abs() < 1e-9 {
            return None;
        }
        a.swap(col, pivot);
        let lead = a[col].clone();
        for (r, line) in a.iter_mut().enumerate() {
            if r != col {
                let factor = line[col] / lead[col];
                for (cell, l) in line.iter_mut().zip(&lead).skip(col) {
                    *cell -= factor * l;
                }
            }
        }
    }
    Some(
        a.iter()
            .enumerate()
            .map(|(i, line)| line[k] / line[i])
            .collect(),
    )
}

/// One security in one regression: the signal, what was earned, the controls.
type Row = (f64, f64, [f64; 3]);

/// Signal `k`'s coefficient in one period's regression of what was earned on it and on the
/// controls in `used` that vary that period. `None` when the signal itself does not vary or
/// too few securities have all of them.
fn fama_macbeth_coefficient(section: &Section, k: usize, used: &[usize]) -> Option<f64> {
    let rows: Vec<Row> = (section.values.get(k)?.iter())
        .filter_map(|(t, v)| Some((*v, *section.returns.get(t)?, *section.controls.get(t)?)))
        .collect();
    if rows.len() < MIN_NAMES {
        return None;
    }
    let varies = |column: &dyn Fn(&Row) -> f64| {
        let first = column(&rows[0]);
        rows.iter().any(|r| (column(r) - first).abs() > 1e-12)
    };
    if !varies(&|r| r.0) {
        return None;
    }
    let kept: Vec<usize> = (used.iter().copied())
        .filter(|c| varies(&|r| r.2[*c]))
        .collect();
    let x: Vec<Vec<f64>> = (rows.iter())
        .map(|r| {
            std::iter::once(r.0)
                .chain(kept.iter().map(|c| r.2[*c]))
                .collect()
        })
        .collect();
    let y: Vec<f64> = rows.iter().map(|r| r.1).collect();
    least_squares(&x, &y).map(|b| b[1])
}

/// The coefficients averaged over the periods, tested as the ICs are.
fn fama_macbeth(
    coefficients: &[f64],
    controls: Vec<&'static str>,
    tested: usize,
) -> Option<FamaMacBeth> {
    if coefficients.len() < 8 {
        return None;
    }
    let (mean, error) = mean_and_safe_error(coefficients);
    let df = (coefficients.len() - 1) as f64;
    let t = error.filter(|se| *se > 1e-12).map(|se| mean / se);
    let p_value = t.map(|t| t_two_sided_p(t, df));
    let p_adjusted = p_value.map(|p| (p * tested as f64).min(1.0));
    Some(FamaMacBeth {
        periods: coefficients.len(),
        controls,
        mean_coefficient: round6(mean),
        std_error: error.map(round6),
        t: t.map(|t| (t * 100.0).round() / 100.0),
        p_value: p_value.map(round4),
        p_adjusted: p_adjusted.map(round4),
        adds: p_adjusted.is_some_and(|p| p < ALPHA),
    })
}

/// The one-sided p of the mean of `second` in the direction of `first`'s mean, and whether
/// `first` passes on its own: `None` when either half is too short to say.
fn holdout_p(first: &[f64], second: &[f64]) -> Option<(bool, f64)> {
    if first.len() < 8 || second.len() < 8 {
        return None;
    }
    let (m1, e1) = mean_and_safe_error(first);
    let chosen = e1
        .filter(|e| *e > 1e-12)
        .is_some_and(|e| t_two_sided_p(m1 / e, (first.len() - 1) as f64) < ALPHA);
    let (m2, e2) = mean_and_safe_error(second);
    let p = e2.filter(|e| *e > 1e-12).map_or(1.0, |e| {
        let two = t_two_sided_p(m2 / e, (second.len() - 1) as f64);
        if m1 * m2 > 0.0 {
            two / 2.0
        } else {
            1.0 - two / 2.0
        }
    });
    Some((chosen, p))
}

/// Test every signal over `dates`: each date's securities, scored as the strategy scores
/// them, against what they earned until the next date.
pub fn test_signals(
    source: &dyn PitMarketSource,
    dates: &[AsOfDate],
    markets: &[String],
    factors: &FactorParams,
) -> Result<SignalReport, String> {
    let all = signals();
    let mut measures: Vec<Vec<Measure>> = vec![Vec::new(); all.len()];
    let mut coverage: Vec<Vec<f64>> = vec![Vec::new(); all.len()];
    let mut veto_differences = Vec::new();
    let mut vetoed_counts = Vec::new();
    // One per period, empty where nothing was earned, so that a period's position is its
    // number.
    let mut sections: Vec<Section> = Vec::new();

    for (at, pair) in dates.windows(2).enumerate() {
        let (now, next) = (&pair[0], &pair[1]);
        let snapshot = source.get_pit_snapshot(now, markets)?;
        let returns = source.get_returns(now, next, markets)?;
        let unknown: BTreeMap<String, BTreeSet<&str>> = snapshot
            .iter()
            .map(|s| (s.ticker.clone(), unknown_factors(s)))
            .collect();
        let scored = score_pit_universe(&snapshot, now, factors);
        let earning: Vec<_> = scored
            .iter()
            .filter_map(|r| returns.get(&r.ticker).map(|earned| (r, *earned)))
            .collect();
        if earning.is_empty() {
            sections.push(Section::default());
            continue;
        }
        let mean = earning.iter().map(|(_, e)| e).sum::<f64>() / earning.len() as f64;
        // Size is ranked across the whole market, -1 the smallest and 1 the largest.
        let value_of: BTreeMap<&str, f64> = (snapshot.iter())
            .map(|s| (s.ticker.as_str(), s.market_cap.max(1.0).ln()))
            .collect();
        let sizes: Vec<f64> = (earning.iter())
            .map(|(r, _)| value_of.get(r.ticker.as_str()).copied().unwrap_or(0.0))
            .collect();
        let last = (earning.len().max(2) - 1) as f64;
        let mut section = Section {
            values: vec![BTreeMap::new(); all.len()],
            returns: returns.clone(),
            controls: BTreeMap::new(),
        };
        for ((r, _), rank) in earning.iter().zip(rankdata(&sizes)) {
            let std = |name: &str| r.std_factors.get(name).copied().unwrap_or(0.0);
            let size = 2.0 * (rank - 1.0) / last - 1.0;
            let controls = [size, std("bm"), std("momentum_12_1")];
            section.controls.insert(r.ticker.clone(), controls);
        }

        for (k, signal) in all.iter().enumerate() {
            let known: Vec<(&str, f64, f64)> = earning
                .iter()
                .filter_map(|(r, earned)| {
                    let value = match signal.kind {
                        "composite" => Some(r.quant_score),
                        "bucket" => r.bucket_scores.get(signal.name).copied(),
                        _ => {
                            let stated = unknown
                                .get(&r.ticker)
                                .is_none_or(|missing| !missing.contains(signal.name));
                            stated
                                .then(|| r.std_factors.get(signal.name).copied())
                                .flatten()
                        }
                    };
                    value.map(|v| (r.ticker.as_str(), v, *earned))
                })
                .collect();
            let pairs: Vec<(f64, f64)> = known.iter().map(|(_, v, e)| (*v, *e)).collect();
            coverage[k].push(pairs.len() as f64 / earning.len() as f64);
            if let Some(mut m) = measure(&pairs, mean) {
                m.at = at;
                measures[k].push(m);
            }
            section.values[k] = known.iter().map(|(t, v, _)| (t.to_string(), *v)).collect();
        }
        sections.push(section);

        let (vetoed, kept): (Vec<_>, Vec<_>) = earning.iter().partition(|(r, _)| r.hard_veto);
        if !vetoed.is_empty() && !kept.is_empty() {
            let avg = |xs: &[&(&crate::QuantSecurityResult, f64)]| {
                xs.iter().map(|(_, e)| e).sum::<f64>() / xs.len() as f64
            };
            veto_differences.push(avg(&vetoed) - avg(&kept));
            vetoed_counts.push(vetoed.len() as f64);
        }
    }

    let tested = all.len();
    let periods = dates.len().saturating_sub(1);
    let critical = bonferroni_critical(tested, periods.saturating_sub(1).max(1) as f64);
    let mut tests: Vec<SignalTest> = all
        .iter()
        .enumerate()
        .map(|(k, signal)| summarize(signal, &measures[k], &coverage[k], tested))
        .collect();
    let mean_of =
        |xs: &[f64]| (!xs.is_empty()).then(|| round4(xs.iter().sum::<f64>() / xs.len() as f64));
    let split = periods / 2;
    let mut chosen: Vec<(usize, f64)> = Vec::new();
    for (k, test) in tests.iter_mut().enumerate() {
        test.ic_by_lag = (1..=HORIZON)
            .map(|lag| {
                let ics: Vec<f64> = (0..sections.len().saturating_sub(lag - 1))
                    .filter_map(|t| {
                        rank_correlation(sections[t].values.get(k)?, &sections[t + lag - 1].returns)
                    })
                    .collect();
                mean_of(&ics)
            })
            .collect();
        let alike: Vec<f64> = (sections.windows(2))
            .filter_map(|w| rank_correlation(w[0].values.get(k)?, w[1].values.get(k)?))
            .collect();
        test.persistence = mean_of(&alike);
        // A control that is the signal itself is left out.
        let name = all[k].name;
        let same = |control: &str| {
            control == name || (control, name) == ("momentum_12_1", "momentum_tiebreak")
        };
        let used: Vec<usize> = (0..CONTROLS.len())
            .filter(|c| !same(CONTROLS[*c]))
            .collect();
        let coefficients: Vec<f64> = (sections.iter())
            .filter_map(|s| fama_macbeth_coefficient(s, k, &used))
            .collect();
        test.fama_macbeth = fama_macbeth(
            &coefficients,
            used.iter().map(|c| CONTROLS[*c]).collect(),
            tested,
        );
        let (first, second): (Vec<&Measure>, Vec<&Measure>) =
            measures[k].iter().partition(|m| m.at < split);
        let ics = |ms: &[&Measure]| ms.iter().map(|m| m.ic).collect::<Vec<f64>>();
        if let Some((true, p)) = holdout_p(&ics(&first), &ics(&second)) {
            chosen.push((k, p));
        }
    }
    let mut confirmed = Vec::new();
    for (k, p) in &chosen {
        tests[*k].holdout_p = Some(round4(*p));
        if (p * chosen.len() as f64).min(1.0) < ALPHA {
            confirmed.push(all[*k].name.to_string());
        }
    }
    let chosen: Vec<String> = chosen
        .iter()
        .map(|(k, _)| all[*k].name.to_string())
        .collect();
    let holdout = Holdout {
        split: dates.get(split).cloned(),
        verdict: match () {
            _ if periods < 16 => format!("no verdict: {periods} periods are too few to split"),
            _ if chosen.is_empty() => {
                "no signal passes on the first half alone, so none is carried to the second"
                    .to_string()
            }
            _ => format!(
                "{} chosen on the first half ({}); {} confirmed on the second, allowing for {} \
                 chosen{}",
                chosen.len(),
                chosen.join(", "),
                confirmed.len(),
                chosen.len(),
                if confirmed.is_empty() {
                    String::new()
                } else {
                    format!(": {}", confirmed.join(", "))
                }
            ),
        },
        chosen,
        confirmed,
    };
    let (difference, interval) = mean_interval(&veto_differences);
    let veto_verdict = match interval {
        _ if veto_differences.len() < 8 => format!(
            "no verdict: only {} periods with both vetoed and kept securities",
            veto_differences.len()
        ),
        Some([_, high]) if high < 0.0 => {
            "the vetoed securities did worse than the kept ones, beyond chance".to_string()
        }
        Some([low, _]) if low > 0.0 => {
            "the vetoed securities did better than the kept ones, beyond chance".to_string()
        }
        _ => "no difference detected between the vetoed and the kept securities".to_string(),
    };
    Ok(SignalReport {
        periods,
        from: dates.first().cloned(),
        to: dates.last().cloned(),
        tested,
        critical_t: round4(critical),
        signals: tests,
        holdout,
        vetoes: VetoTest {
            periods: veto_differences.len(),
            mean_vetoed: round4(
                vetoed_counts.iter().sum::<f64>() / vetoed_counts.len().max(1) as f64,
            ),
            mean_difference: round6(difference),
            interval_95: interval,
            verdict: veto_verdict,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use trade_core::{FilingDate, PeriodEndDate, PitSecuritySnapshot};

    #[test]
    fn students_t_gives_the_tables_points() {
        // The 5% points of the t table: 12.706 at 1, 2.228 at 10, 2.042 at 30, 2.001 at 59.
        for (df, point) in [(1.0, 12.706), (10.0, 2.228), (30.0, 2.042), (59.0, 2.001)] {
            assert!((t_two_sided_p(point, df) - 0.05).abs() < 2e-4, "df {df}");
            assert!((bonferroni_critical(1, df) - point).abs() < 2e-3, "df {df}");
        }
        assert!((t_two_sided_p(0.0, 59.0) - 1.0).abs() < 1e-12);
        // Many degrees of freedom approach the normal: 1.960 for one test, 3.078 for 24.
        assert!((bonferroni_critical(1, 1e6) - 1.960).abs() < 1e-3);
        assert!((bonferroni_critical(24, 1e6) - 3.078).abs() < 1e-3);
        // 24 signals over 60 quarters need |t| above 3.2, not the normal 3.08.
        let sixty = bonferroni_critical(24, 59.0);
        assert!(sixty > 3.2 && sixty < 3.25, "{sixty}");
    }

    /// Sixty periods whose IC averages `mean` and swings by `swing` around it.
    fn periods(mean: f64, swing: f64) -> Vec<Measure> {
        (0..60)
            .map(|k| Measure {
                at: k,
                ic: mean + if k % 2 == 0 { swing } else { -swing },
                fifths: [0.0; 5],
            })
            .collect()
    }

    #[test]
    fn a_verdict_allows_for_every_signal_tested() {
        let signal = Signal {
            name: "x",
            kind: "factor",
        };
        let full = vec![1.0; 60];
        // t = 0.05 / (0.1 / sqrt(59)) = 3.8: beyond chance even among 24.
        let strong = summarize(&signal, &periods(0.05, 0.1), &full, 24);
        assert!(
            strong.beyond_chance && strong.verdict.starts_with("works"),
            "{strong:?}"
        );
        // t = 2.6: passes alone, not among 24.
        let middling = summarize(&signal, &periods(0.034, 0.1), &full, 24);
        assert!(
            !middling.beyond_chance && middling.suggestive,
            "{middling:?}"
        );
        assert!(
            middling.verdict.starts_with("suggestive, positive"),
            "{middling:?}"
        );
        // Tested alone, the same periods pass.
        let alone = summarize(&signal, &periods(0.034, 0.1), &full, 1);
        assert!(alone.beyond_chance, "{alone:?}");
        let weak = summarize(&signal, &periods(0.005, 0.1), &full, 24);
        assert!(weak.verdict.starts_with("no signal detected"), "{weak:?}");
        let reversed = summarize(&signal, &periods(-0.05, 0.1), &full, 24);
        assert!(reversed.verdict.starts_with("reversed"), "{reversed:?}");
    }

    #[test]
    fn securities_fall_in_fifths_and_ties_share_one() {
        let values: Vec<f64> = (0..10).map(f64::from).collect();
        assert_eq!(fifths_of(&values), [0, 0, 1, 1, 2, 2, 3, 3, 4, 4]);
        let tied = [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0];
        assert!(
            fifths_of(&tied)[..9]
                .iter()
                .all(|f| *f == fifths_of(&tied)[0])
        );
    }

    /// `n` companies in one industry; company `i` has a book-to-market that rises with `i`,
    /// and the same everything else, unless a test changes it.
    fn universe(n: usize) -> Vec<PitSecuritySnapshot> {
        (0..n)
            .map(|i| PitSecuritySnapshot {
                ticker: format!("C{i:02}"),
                name: format!("C{i:02}"),
                market: "US".into(),
                industry: "Tech".into(),
                list_date: "2010-01-01".into(),
                fin_record_id: format!("FIN-{i}"),
                period_end: PeriodEndDate::new("2019-12-31").unwrap(),
                filing_date: FilingDate::new("2020-02-01").unwrap(),
                book_value: 100.0 + 50.0 * i as f64,
                market_cap: 1000.0,
                enterprise_value: 950.0,
                revenue: 900.0,
                revenue_3y_ago: 700.0,
                gross_profit: 450.0,
                ebit: 260.0,
                depreciation: 0.0,
                net_income: 150.0,
                interest_expense: 10.0,
                cfo: 220.0,
                capex: 30.0,
                total_assets: 1000.0,
                prev_total_assets: 950.0,
                current_assets: 400.0,
                current_liabilities: 180.0,
                total_debt: 150.0,
                cash: 200.0,
                retained_earnings: 500.0,
                total_liabilities: 350.0,
                shares_out: 98.0,
                prev_shares_out: 100.0,
                goodwill: 40.0,
                prev_goodwill: 40.0,
                sbc_expense: 10.0,
                insider_net_buy_usd: 0.0,
                beneish_m: -2.7,
                roic: 0.24,
                wacc: 0.08,
                trade_date: "2020-03-31".into(),
                close_price: 100.0,
                adv_usd: 20_000_000.0,
                amihud_illiq: 0.01,
                momentum_12_1: 0.10,
                is_halted: false,
                is_st: false,
                sic: None,
                filing_events: Vec::new(),
                not_stated: Vec::new(),
            })
            .collect()
    }

    /// Twenty companies on twelve quarterly dates. What each earns rises with its book-to-
    /// market, with a little noise that changes from period to period; two of them cannot
    /// cover their interest and earn least; four do not state gross profit.
    struct Market {
        dates: Vec<AsOfDate>,
    }

    impl Market {
        fn new() -> Self {
            let dates = (0..12)
                .map(|q| {
                    AsOfDate::new(format!("{}-{:02}-28", 2020 + q / 4, 3 * (q % 4) + 3)).unwrap()
                })
                .collect();
            Self { dates }
        }

        fn rows(&self) -> Vec<PitSecuritySnapshot> {
            let mut rows = universe(20);
            for row in &mut rows[..2] {
                row.interest_expense = 1_000.0;
            }
            for row in &mut rows[10..14] {
                row.not_stated = vec!["gross_profit".into()];
            }
            rows
        }
    }

    impl PitMarketSource for Market {
        fn get_pit_snapshot(
            &self,
            _: &AsOfDate,
            _: &[String],
        ) -> Result<Vec<PitSecuritySnapshot>, String> {
            Ok(self.rows())
        }

        fn get_returns(
            &self,
            from: &AsOfDate,
            _: &AsOfDate,
            _: &[String],
        ) -> Result<BTreeMap<String, f64>, String> {
            let period = self.dates.iter().position(|d| d == from).unwrap_or(0);
            Ok((0..20)
                .map(|i| {
                    let noise = (((i * 7 + period * 13) % 5) as f64 - 2.0) * 0.004;
                    let earned = if i < 2 {
                        -0.05
                    } else {
                        0.002 * i as f64 + noise
                    };
                    (format!("C{i:02}"), earned)
                })
                .collect())
        }
    }

    #[test]
    fn a_factor_that_ranks_what_is_earned_works_and_one_that_ranks_nothing_does_not() {
        let market = Market::new();
        let report = test_signals(
            &market,
            &market.dates,
            &["US".into()],
            &FactorParams::default(),
        )
        .unwrap();
        let of = |name: &str| {
            report
                .signals
                .iter()
                .find(|s| s.signal == name)
                .unwrap()
                .clone()
        };
        assert_eq!((report.periods, report.tested), (11, 24));

        let bm = of("bm");
        assert_eq!(bm.periods, 11);
        assert!(bm.mean_ic > 0.8, "{bm:?}");
        assert!(
            bm.beyond_chance && bm.verdict.starts_with("works"),
            "{bm:?}"
        );
        assert_eq!(bm.hit_rate, 1.0);
        assert_eq!(bm.monotonicity, Some(1.0));
        assert!(bm.fifths[4] > bm.fifths[0] && bm.spread > 0.0);

        // Earnings yield is the same for everyone: no ranking, no information.
        let ep = of("ep");
        assert_eq!(ep.mean_ic, 0.0);
        assert!(!ep.beyond_chance);

        // Gross profit is known for 16 of 20: the rest are left out, not ranked in the middle.
        assert_eq!(of("gp_assets").coverage, 0.8);
        assert_eq!(of("bm").coverage, 1.0);

        // What book-to-market ranks keeps being earned: a year later as much as at once, and
        // the ranking never changes.
        assert!(
            bm.ic_by_lag.iter().all(|ic| ic.is_some_and(|ic| ic > 0.8)),
            "{bm:?}"
        );
        assert_eq!(bm.ic_by_lag.len(), 4);
        assert_eq!(bm.persistence, Some(1.0));
        // It adds to size and momentum (which do not vary here, so they drop out); value is
        // the signal itself and is not a control of it.
        let fm = bm.fama_macbeth.clone().unwrap();
        assert_eq!(fm.controls, ["size", "momentum_12_1"]);
        assert!(fm.adds && fm.mean_coefficient > 0.0, "{fm:?}");
        // A signal that is the same for everyone has no coefficient.
        assert_eq!(ep.fama_macbeth, None);
        // Eleven periods are too few to choose on one half and test on the other.
        assert!(
            report.holdout.verdict.starts_with("no verdict"),
            "{:?}",
            report.holdout
        );

        // The two vetoed for interest coverage earned least, every period.
        assert_eq!(report.vetoes.periods, 11);
        assert_eq!(report.vetoes.mean_vetoed, 2.0);
        assert!(report.vetoes.mean_difference < 0.0);
        assert!(
            report.vetoes.verdict.contains("did worse"),
            "{:?}",
            report.vetoes
        );
    }

    /// Least squares recovers an exact plane, and refuses columns that repeat each other.
    #[test]
    fn least_squares_recovers_what_made_the_data() {
        let x: Vec<Vec<f64>> = (0..12)
            .map(|i| vec![f64::from(i), f64::from((i * 5) % 7)])
            .collect();
        let y: Vec<f64> = x.iter().map(|r| 1.0 + 2.0 * r[0] + 3.0 * r[1]).collect();
        let b = least_squares(&x, &y).unwrap();
        for (got, want) in b.iter().zip([1.0, 2.0, 3.0]) {
            assert!((got - want).abs() < 1e-9, "{b:?}");
        }
        let twice: Vec<Vec<f64>> = x.iter().map(|r| vec![r[0], 2.0 * r[0]]).collect();
        assert_eq!(least_squares(&twice, &y), None);
        assert_eq!(least_squares(&x[..3], &y[..3]), None);
    }

    /// A signal is chosen on the first half when it passes there on its own, and confirmed
    /// when the second half agrees in the same direction.
    #[test]
    fn a_signal_chosen_on_one_half_is_tested_on_the_other() {
        let swing = |mean: f64| -> Vec<f64> {
            (0..20)
                .map(|k| mean + if k % 2 == 0 { 0.03 } else { -0.03 })
                .collect()
        };
        let (chosen, p) = holdout_p(&swing(0.05), &swing(0.05)).unwrap();
        assert!(chosen && p < 1e-6, "{p}");
        // Chosen, then reversed: the second half says no.
        let (_, p) = holdout_p(&swing(0.05), &swing(-0.05)).unwrap();
        assert!(p > 0.99, "{p}");
        // Not passing on the first half: not chosen.
        assert!(!holdout_p(&swing(0.001), &swing(0.05)).unwrap().0);
        assert_eq!(holdout_p(&swing(0.05)[..5], &swing(0.05)), None);
    }

    #[test]
    fn too_few_securities_or_periods_give_no_verdict() {
        let market = Market::new();
        let dates = &market.dates[..4];
        let report =
            test_signals(&market, dates, &["US".into()], &FactorParams::default()).unwrap();
        let bm = report.signals.iter().find(|s| s.signal == "bm").unwrap();
        assert_eq!(bm.periods, 3);
        assert!(bm.verdict.starts_with("no verdict"), "{bm:?}");
        assert!(report.vetoes.verdict.starts_with("no verdict"));
        let few: Vec<(f64, f64)> = (0..MIN_NAMES - 1).map(|i| (i as f64, i as f64)).collect();
        assert_eq!(measure(&few, 0.0), None);
    }
}
