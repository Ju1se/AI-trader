//! Deterministic 15-factor cross-sectional engine + Hard Veto risk overlay.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use trade_core::{AsOfDate, FilingDate, PeriodEndDate, PitSecuritySnapshot, round4};

/// Weights and thresholds of the factor model. The defaults reproduce the Python
/// baseline; `config/strategy.toml` can override any of them without recompiling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FactorParams {
    /// Securities trading less than this per day are vetoed as illiquid.
    pub min_adv_usd: f64,
    pub weights: BucketWeights,
    /// Weight of momentum, used only to break near-ties.
    pub momentum_tiebreak: f64,
    pub penalty: PenaltyParams,
    pub veto: VetoParams,
}

/// How much each factor bucket contributes to the alpha score.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BucketWeights {
    pub valuation: f64,
    pub quality: f64,
    pub financial_health: f64,
    pub earnings_quality: f64,
    pub cash_flow: f64,
    pub growth: f64,
    pub capital_allocation: f64,
}

/// Soft risk penalties: half a point per breached threshold, then weighted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PenaltyParams {
    pub altman_z_below: f64,
    pub interest_cov_below: f64,
    pub beneish_m_above: f64,
    pub accruals_above: f64,
    pub distress_weight: f64,
    pub manipulation_weight: f64,
    pub illiquidity_weight: f64,
}

/// Hard vetoes: any one of them excludes the security.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VetoParams {
    pub altman_z_below: f64,
    pub interest_cov_below: f64,
    pub beneish_m_above: f64,
    /// ...together with accruals at or above this quantile of the universe.
    pub accruals_quantile: f64,
}

impl Default for FactorParams {
    fn default() -> Self {
        Self {
            min_adv_usd: 1_000_000.0,
            weights: BucketWeights::default(),
            momentum_tiebreak: 0.05,
            penalty: PenaltyParams::default(),
            veto: VetoParams::default(),
        }
    }
}

impl Default for BucketWeights {
    fn default() -> Self {
        Self {
            valuation: 0.30,
            quality: 0.20,
            financial_health: 0.15,
            earnings_quality: 0.10,
            cash_flow: 0.10,
            growth: 0.10,
            capital_allocation: 0.05,
        }
    }
}

impl Default for PenaltyParams {
    fn default() -> Self {
        Self {
            altman_z_below: 2.99,
            interest_cov_below: 4.0,
            beneish_m_above: -2.20,
            accruals_above: 0.05,
            distress_weight: 0.15,
            manipulation_weight: 0.15,
            illiquidity_weight: 0.10,
        }
    }
}

impl Default for VetoParams {
    fn default() -> Self {
        Self {
            altman_z_below: 1.8,
            interest_cov_below: 1.5,
            beneish_m_above: -1.78,
            accruals_quantile: 0.80,
        }
    }
}

pub const FACTOR_NAMES: [&str; 15] = [
    "bm",
    "ep",
    "ebit_ev",
    "fcf_ev",
    "gp_assets",
    "roic",
    "net_debt_ebitda_inv",
    "interest_cov",
    "altman_z",
    "accruals_inv",
    "cfo_ni",
    "beneish_m_inv",
    "sales_cagr_3y",
    "asset_growth_inv",
    "net_share_issuance_inv",
];

/// The factors that rest on each statement item. When a report does not state the item
/// ([`PitSecuritySnapshot::not_stated`]), they are unknown for the company: it ranks in the
/// middle on them, and no penalty or veto is taken from them. A placeholder is not a figure:
/// gross profit set to revenue, or interest set to zero, once ranked such companies first.
const RESTS_ON: [(&str, &[&str]); 10] = [
    ("gross_profit", &["gp_assets"]),
    (
        "operating_income",
        &[
            "ebit_ev",
            "roic",
            "net_debt_ebitda_inv",
            "interest_cov",
            "altman_z",
        ],
    ),
    ("interest_expense", &["interest_cov"]),
    ("depreciation", &["net_debt_ebitda_inv"]),
    (
        "total_debt",
        &["ebit_ev", "fcf_ev", "roic", "net_debt_ebitda_inv"],
    ),
    (
        "cash",
        &["ebit_ev", "fcf_ev", "roic", "net_debt_ebitda_inv"],
    ),
    ("capex", &["fcf_ev"]),
    ("current_assets", &["altman_z"]),
    ("current_liabilities", &["altman_z"]),
    ("retained_earnings", &["altman_z"]),
];

/// The SEC industry codes of manufacturing, the only firms Altman's Z was estimated on. Its
/// weights and its cut-offs (1.8 and 2.99) do not hold elsewhere: an electric utility or a
/// telephone company, with plant worth many years of sales, scores in "distress" while
/// rated investment grade. Altman's own version for other firms (Z'') rests on book equity,
/// which buybacks have taken below zero at some of the soundest companies, so it is no
/// better here.
pub const ALTMAN_Z_SIC: std::ops::RangeInclusive<u32> = 2000..=3999;
/// What a company outside manufacturing says among its assumptions.
pub const ALTMAN_NOT_APPLICABLE: &str = "altman_z_not_applicable_outside_manufacturing";

/// Whether Altman's Z applies to `row`: to manufacturing, and to any company whose industry
/// the data does not give, as before the data gave it.
pub fn altman_z_applies(row: &PitSecuritySnapshot) -> bool {
    row.sic.is_none_or(|sic| ALTMAN_Z_SIC.contains(&sic))
}

/// The factors unknown for `row`: those its report does not state what they rest on, and
/// Altman's Z outside the industries it holds for.
pub fn unknown_factors(row: &PitSecuritySnapshot) -> BTreeSet<&'static str> {
    let missing = |item: &str| row.not_stated.iter().any(|n| n == item);
    let rest = RESTS_ON.iter().filter(|(item, _)| missing(item));
    let mut unknown: BTreeSet<&'static str> = rest
        .flat_map(|(_, factors)| factors.iter().copied())
        .collect();
    if !altman_z_applies(row) {
        unknown.insert("altman_z");
    }
    unknown
}

#[derive(Debug, Clone)]
pub struct QuantSecurityResult {
    pub ticker: String,
    pub name: String,
    pub market: String,
    pub industry: String,
    pub as_of_date: AsOfDate,
    pub fin_record_id: String,
    pub filing_date: FilingDate,
    pub period_end: PeriodEndDate,
    pub raw_factors: BTreeMap<String, f64>,
    pub std_factors: BTreeMap<String, f64>,
    pub bucket_scores: BTreeMap<String, f64>,
    pub raw_accruals: f64,
    pub alpha_score: f64,
    pub risk_penalty: f64,
    pub quant_score: f64,
    pub hard_veto: bool,
    pub veto_reasons: Vec<String>,
    pub adv_usd: f64,
    pub assumptions: Vec<String>,
}

fn quantile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let pos = q * ((sorted.len() - 1) as f64);
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = pos - (lo as f64);
        sorted[lo] * (1.0 - frac) + sorted[hi] * frac
    }
}

fn winsorize_and_rank_to_signed(values: &[f64]) -> Vec<f64> {
    let n = values.len();
    if n <= 1 {
        return vec![0.0; n];
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    if (sorted[n - 1] - sorted[0]).abs() <= 1e-12 {
        return vec![0.0; n];
    }
    let lo = quantile(&sorted, 0.05);
    let hi = quantile(&sorted, 0.95).max(lo);
    let clipped: Vec<f64> = values.iter().map(|v| v.clamp(lo, hi)).collect();

    let min_v = clipped.iter().copied().fold(f64::INFINITY, f64::min);
    let max_v = clipped.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if (max_v - min_v).abs() <= 1e-12 {
        return vec![0.0; n];
    }

    let mut indexed: Vec<(usize, f64)> = clipped.into_iter().enumerate().collect();
    indexed.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut ranks = vec![0.0; n];
    let mut i = 0;
    while i < n {
        let mut j = i;
        while j + 1 < n && (indexed[j + 1].1 - indexed[i].1).abs() <= 1e-12 {
            j += 1;
        }
        let avg_rank = 0.5 * ((i + j) as f64);
        let signed = 2.0 * (avg_rank / ((n - 1) as f64)) - 1.0;
        for item in indexed.iter().take(j + 1).skip(i) {
            ranks[item.0] = signed;
        }
        i = j + 1;
    }
    ranks
}

/// Enterprise value counts as at least this share of the market value: cash above the market
/// value makes it zero or negative, and a yield on that has no meaning.
pub const EV_FLOOR: f64 = 0.1;
/// Earnings count as at least this share of revenue, so that cash conversion stays finite.
pub const EARNINGS_FLOOR: f64 = 0.01;
/// The fewest companies of one industry and market that are ranked among themselves; a
/// smaller group is ranked with its whole market, and says so.
pub const MIN_GROUP: usize = 3;
/// What a company ranked with its whole market says among its assumptions.
pub const POOLED: &str = "standardized_by_market_fallback";

pub fn compute_raw_factors(row: &PitSecuritySnapshot) -> (BTreeMap<String, f64>, f64) {
    let market_cap = row.market_cap.max(1e-6);
    // Cash above the market value makes enterprise value zero or negative, and a yield on
    // that has no meaning. It counts as at least a tenth of the market value, which still
    // ranks such a company as very cheap.
    let ev = row.enterprise_value.max(EV_FLOOR * market_cap);
    let total_assets = row.total_assets.max(1e-6);
    let prev_total_assets = row.prev_total_assets.max(1e-6);
    let avg_ta = 0.5 * (total_assets + prev_total_assets);
    let total_liabilities = row.total_liabilities.max(1e-6);
    let shares_out = row.shares_out.max(1e-6);
    let prev_shares_out = row.prev_shares_out.max(1e-6);
    let revenue_3y_ago = row.revenue_3y_ago.max(1e-6);
    let revenue = row.revenue.max(0.0);

    let fcf = row.cfo - row.capex;
    let net_debt = row.total_debt - row.cash;
    let wc = row.current_assets - row.current_liabilities;

    let altman_z = 1.2 * (wc / total_assets)
        + 1.4 * (row.retained_earnings / total_assets)
        + 3.3 * (row.ebit / total_assets)
        + 0.6 * (market_cap / total_liabilities)
        + 1.0 * (revenue / total_assets);

    let raw_accruals = (row.net_income - row.cfo) / avg_ta;
    // Earnings near zero would make cash conversion arbitrarily large, so they count as at
    // least 1% of revenue.
    let earnings = row.net_income.abs().max(EARNINGS_FLOOR * revenue);
    let cfo_ni = if earnings > 1e-9 {
        row.cfo / earnings
    } else {
        0.0
    };
    // Years of EBITDA (operating profit with depreciation and amortisation added back) it
    // takes to repay net debt. Without it there is nothing to repay from: net debt is then
    // the worst case, and net cash is no burden (zero), behind every company with EBITDA
    // that also holds net cash.
    let ebitda = row.ebit + row.depreciation;
    let years_to_repay = if ebitda > 0.0 {
        net_debt / ebitda.max(0.01 * revenue)
    } else if net_debt > 0.0 {
        1e6
    } else {
        0.0
    };
    let sales_cagr = if revenue > 0.0 {
        (revenue / revenue_3y_ago).powf(1.0 / 3.0) - 1.0
    } else {
        -1.0
    };

    let mut f = BTreeMap::new();
    f.insert("bm".into(), row.book_value / market_cap);
    f.insert("ep".into(), row.net_income / market_cap);
    f.insert("ebit_ev".into(), row.ebit / ev);
    f.insert("fcf_ev".into(), fcf / ev);
    f.insert("gp_assets".into(), row.gross_profit / total_assets);
    f.insert("roic".into(), row.roic);
    f.insert("net_debt_ebitda_inv".into(), -years_to_repay);
    f.insert(
        "interest_cov".into(),
        row.ebit / row.interest_expense.max(1e-6),
    );
    f.insert("altman_z".into(), altman_z);
    f.insert("accruals_inv".into(), -raw_accruals);
    f.insert("cfo_ni".into(), cfo_ni);
    f.insert("beneish_m_inv".into(), -row.beneish_m);
    f.insert("sales_cagr_3y".into(), sales_cagr);
    f.insert(
        "asset_growth_inv".into(),
        -((total_assets - prev_total_assets) / prev_total_assets),
    );
    f.insert(
        "net_share_issuance_inv".into(),
        -((shares_out - prev_shares_out) / prev_shares_out),
    );
    (f, raw_accruals)
}

pub fn score_pit_universe(
    snapshots: &[PitSecuritySnapshot],
    as_of_date: &AsOfDate,
    params: &FactorParams,
) -> Vec<QuantSecurityResult> {
    let (w, pen, veto) = (&params.weights, &params.penalty, &params.veto);
    if snapshots.is_empty() {
        return Vec::new();
    }

    let n = snapshots.len();
    let mut raw_list = Vec::with_capacity(n);
    let mut accruals_vec = Vec::with_capacity(n);

    for row in snapshots {
        // Compile-time & runtime PIT guard: FilingDate MUST be visible at as_of_date!
        debug_assert!(row.filing_date.is_visible_at(as_of_date));
        let (mut rf, raw_acc) = compute_raw_factors(row);
        rf.insert("momentum_12_1".into(), row.momentum_12_1);
        rf.insert("amihud_illiq".into(), row.amihud_illiq);
        raw_list.push(rf);
        accruals_vec.push(raw_acc);
    }

    let mut sorted_acc = accruals_vec.clone();
    sorted_acc.sort_by(|a, b| a.total_cmp(b));
    let accruals_veto_level = quantile(&sorted_acc, veto.accruals_quantile);

    // Group by (market, industry), falling back to (market, "__fallback__") if group < 3
    let mut initial_groups: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    for (idx, row) in snapshots.iter().enumerate() {
        initial_groups
            .entry((row.market.clone(), row.industry.clone()))
            .or_default()
            .push(idx);
    }

    let mut effective_groups: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    let mut assumptions = vec![Vec::<String>::new(); n];
    for ((mkt, ind), idxs) in initial_groups {
        if idxs.len() >= MIN_GROUP {
            effective_groups.insert((mkt, ind), idxs);
        } else {
            for &i in &idxs {
                assumptions[i].push(POOLED.into());
            }
            effective_groups
                .entry((mkt, "__fallback__".into()))
                .or_default()
                .extend(idxs);
        }
    }

    let mut all_keys: Vec<&str> = FACTOR_NAMES.to_vec();
    all_keys.push("momentum_12_1");
    all_keys.push("amihud_illiq");

    // A factor a company's report cannot support is left out of the ranking and counts as
    // the middle (0) for that company.
    let unknown: Vec<BTreeSet<&str>> = snapshots.iter().map(unknown_factors).collect();
    for (idx, row) in snapshots.iter().enumerate() {
        let notes = row
            .not_stated
            .iter()
            .map(|item| format!("not_stated:{item}"));
        assumptions[idx].extend(notes);
        if !altman_z_applies(row) {
            assumptions[idx].push(ALTMAN_NOT_APPLICABLE.into());
        }
    }
    let mut std_rows: Vec<BTreeMap<String, f64>> = vec![BTreeMap::new(); n];
    for idxs in effective_groups.values() {
        for &fk in &all_keys {
            let known: Vec<usize> = (idxs.iter().copied())
                .filter(|&i| !unknown[i].contains(fk))
                .collect();
            let vals: Vec<f64> = known.iter().map(|&i| raw_list[i][fk]).collect();
            let ranked = winsorize_and_rank_to_signed(&vals);
            for &i in idxs {
                std_rows[i].insert(fk.to_string(), 0.0);
            }
            for (pos, &i) in known.iter().enumerate() {
                std_rows[i].insert(fk.to_string(), ranked[pos]);
            }
        }
    }

    let mut results = Vec::with_capacity(n);
    for (idx, row) in snapshots.iter().enumerate() {
        let mut rf = raw_list[idx].clone();
        rf.remove("momentum_12_1");
        rf.remove("amihud_illiq");
        let sf = &std_rows[idx];
        let raw_acc = accruals_vec[idx];

        // A bucket is the mean of the factors in it that are known for the company: one it
        // cannot support is left out, not counted as the middle, so a company missing one
        // item is not pulled toward the middle of every bucket that item feeds.
        let bucket = |names: &[&str]| -> f64 {
            let known: Vec<f64> = (names.iter())
                .filter(|name| !unknown[idx].contains(*name))
                .map(|name| sf[*name])
                .collect();
            if known.is_empty() {
                0.0
            } else {
                known.iter().sum::<f64>() / known.len() as f64
            }
        };
        let val_b = bucket(&["bm", "ep", "ebit_ev", "fcf_ev"]);
        let qual_b = bucket(&["gp_assets", "roic"]);
        let health_b = bucket(&["altman_z", "interest_cov", "net_debt_ebitda_inv"]);
        let eq_b = bucket(&["accruals_inv", "cfo_ni", "beneish_m_inv"]);
        let cf_b = bucket(&["fcf_ev", "cfo_ni"]);
        let growth_b = bucket(&["sales_cagr_3y", "asset_growth_inv"]);
        let cap_b = bucket(&["net_share_issuance_inv"]);
        let mom_b = sf["momentum_12_1"];

        let alpha_score = w.valuation * val_b
            + w.quality * qual_b
            + w.financial_health * health_b
            + w.earnings_quality * eq_b
            + w.cash_flow * cf_b
            + w.growth * growth_b
            + w.capital_allocation * cap_b;

        let mut bucket_scores = BTreeMap::new();
        bucket_scores.insert("valuation".into(), round4(val_b));
        bucket_scores.insert("quality_profitability".into(), round4(qual_b));
        bucket_scores.insert("financial_health".into(), round4(health_b));
        bucket_scores.insert("earnings_quality".into(), round4(eq_b));
        bucket_scores.insert("cash_flow".into(), round4(cf_b));
        bucket_scores.insert("growth_conservative".into(), round4(growth_b));
        bucket_scores.insert("capital_allocation".into(), round4(cap_b));
        bucket_scores.insert("momentum_tiebreak".into(), round4(mom_b));

        let known = |factor: &str| !unknown[idx].contains(factor);
        let mut d_pen = 0.0;
        if known("altman_z") && rf["altman_z"] < pen.altman_z_below {
            d_pen += 0.5;
        }
        if known("interest_cov") && rf["interest_cov"] < pen.interest_cov_below {
            d_pen += 0.5;
        }
        let mut m_pen = 0.0;
        if row.beneish_m > pen.beneish_m_above {
            m_pen += 0.5;
        }
        if raw_acc > pen.accruals_above {
            m_pen += 0.5;
        }
        // A change of auditor is often routine, but it is also how trouble with the
        // accounts first shows: a half point, and said so for a person to look at.
        let event =
            |kind: &str| (row.filing_events.iter()).any(|e| e.split(':').next() == Some(kind));
        if event("auditor_change") {
            m_pen += 0.5;
        }
        let l_pen = sf["amihud_illiq"].max(0.0);
        let risk_penalty = pen.distress_weight * d_pen
            + pen.manipulation_weight * m_pen
            + pen.illiquidity_weight * l_pen;
        let quant_score =
            (alpha_score + params.momentum_tiebreak * mom_b - risk_penalty).clamp(-1.0, 1.0);

        let mut veto_reasons = Vec::new();
        if known("altman_z") && rf["altman_z"] < veto.altman_z_below {
            veto_reasons.push(format!(
                "distress_zscore(Z={:.2}<{:.2})",
                rf["altman_z"], veto.altman_z_below
            ));
        }
        if known("interest_cov") && rf["interest_cov"] < veto.interest_cov_below {
            veto_reasons.push(format!(
                "low_interest_coverage(IC={:.2}<{:.2})",
                rf["interest_cov"], veto.interest_cov_below
            ));
        }
        if row.beneish_m > veto.beneish_m_above && raw_acc >= accruals_veto_level {
            veto_reasons.push(format!(
                "earnings_manipulation_risk(M={:.2}>{:.2},Acc={:.3})",
                row.beneish_m, veto.beneish_m_above, raw_acc
            ));
        }
        if row.cfo < 0.0 && row.net_income > 0.0 {
            veto_reasons.push("negative_cfo_positive_ni".into());
        }
        // Within the year: the company said its earlier statements cannot be relied on, or
        // could not file a 10-K or 10-Q on time.
        if event("non_reliance") {
            veto_reasons.push("non_reliance_on_past_statements".into());
        }
        if event("late_filing") {
            veto_reasons.push("late_filing_notice".into());
        }
        if row.adv_usd < params.min_adv_usd || row.is_halted || row.is_st {
            veto_reasons.push("illiquidity_or_restricted".into());
        }

        let mut assumptions = assumptions[idx].clone();
        assumptions.extend(
            row.filing_events
                .iter()
                .map(|e| format!("filing_event:{e}")),
        );
        results.push(QuantSecurityResult {
            ticker: row.ticker.clone(),
            name: row.name.clone(),
            market: row.market.clone(),
            industry: row.industry.clone(),
            as_of_date: as_of_date.clone(),
            fin_record_id: row.fin_record_id.clone(),
            filing_date: row.filing_date.clone(),
            period_end: row.period_end.clone(),
            raw_factors: rf,
            std_factors: sf.clone(),
            bucket_scores,
            raw_accruals: raw_acc,
            alpha_score: round4(alpha_score),
            risk_penalty: round4(risk_penalty),
            quant_score: round4(quant_score),
            hard_veto: !veto_reasons.is_empty(),
            veto_reasons,
            adv_usd: row.adv_usd,
            assumptions,
        });
    }

    results.sort_by(|a, b| {
        a.hard_veto
            .cmp(&b.hard_veto)
            .then_with(|| b.quant_score.total_cmp(&a.quant_score))
            .then_with(|| a.ticker.cmp(&b.ticker))
    });
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A profitable company with net cash; each test changes what it is about.
    fn company(ticker: &str) -> PitSecuritySnapshot {
        PitSecuritySnapshot {
            ticker: ticker.into(),
            name: ticker.into(),
            market: "US".into(),
            industry: "Tech".into(),
            list_date: "2015-01-01".into(),
            fin_record_id: format!("FIN-{ticker}"),
            period_end: PeriodEndDate::new("2025-12-31").unwrap(),
            filing_date: FilingDate::new("2026-02-01").unwrap(),
            book_value: 900.0,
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
            insider_net_buy_usd: 200_000.0,
            beneish_m: -2.7,
            roic: 0.24,
            wacc: 0.08,
            trade_date: "2026-02-10".into(),
            close_price: 100.0,
            adv_usd: 20_000_000.0,
            amihud_illiq: 0.01,
            momentum_12_1: 0.10,
            is_halted: false,
            is_st: false,
            sic: None,
            filing_events: Vec::new(),
            not_stated: Vec::new(),
        }
    }

    fn factor(row: &PitSecuritySnapshot, name: &str) -> f64 {
        compute_raw_factors(row).0[name]
    }

    /// A report that does not state an item gives no opinion on what rests on it. With
    /// placeholders ranked as figures, a company with no tagged gross profit or interest
    /// came first on quality and on financial health; now it is in the middle on those, is
    /// not penalised or vetoed on them, and the others rank among themselves.
    #[test]
    fn what_a_report_does_not_state_ranks_in_the_middle() {
        let as_of = AsOfDate::new("2026-02-10").unwrap();
        let small = PitSecuritySnapshot {
            gross_profit: 100.0,
            ..company("LOW")
        };
        let placeholders = PitSecuritySnapshot {
            gross_profit: 1_000.0, // all of revenue, for want of a figure
            interest_expense: 0.0,
            ebit: -5.0,
            ..company("GAP")
        };
        let rank = |rows: &[PitSecuritySnapshot], ticker: &str, factor: &str| {
            let scored = score_pit_universe(rows, &as_of, &FactorParams::default());
            let row = scored.into_iter().find(|r| r.ticker == ticker).unwrap();
            (row.std_factors[factor], row.veto_reasons, row.assumptions)
        };
        // Taken at face value: best gross profitability, and vetoed on a coverage of zero.
        let believed = [company("MID"), small.clone(), placeholders.clone()];
        assert_eq!(rank(&believed, "GAP", "gp_assets").0, 1.0);
        assert!(rank(&believed, "GAP", "interest_cov").1[0].starts_with("low_interest_coverage"));

        let honest = PitSecuritySnapshot {
            not_stated: vec!["gross_profit".into(), "operating_income".into()],
            ..placeholders
        };
        let rows = [company("MID"), small, honest];
        let (gp, vetoes, notes) = rank(&rows, "GAP", "gp_assets");
        assert_eq!((gp, rank(&rows, "GAP", "interest_cov").0), (0.0, 0.0));
        assert!(vetoes.is_empty(), "{vetoes:?}");
        assert!(notes.contains(&"not_stated:gross_profit".to_string()));
        // The two that state it are ranked against each other alone.
        assert_eq!(
            (
                rank(&rows, "LOW", "gp_assets").0,
                rank(&rows, "MID", "gp_assets").0
            ),
            (-1.0, 1.0)
        );
        // What rests on stated items is untouched.
        assert_eq!(rank(&rows, "GAP", "bm").0, rank(&believed, "GAP", "bm").0);
    }

    /// A bucket is the mean of the factors known for the company: one it cannot support is
    /// left out, not counted as the middle.
    #[test]
    fn a_bucket_is_the_mean_of_what_is_known() {
        let as_of = AsOfDate::new("2026-02-10").unwrap();
        let no_gross_profit = PitSecuritySnapshot {
            not_stated: vec!["gross_profit".into()],
            roic: 0.40, // the best return on capital of the three
            ..company("NOGP")
        };
        let weaker = PitSecuritySnapshot {
            roic: 0.10,
            ..company("B")
        };
        let rows = [company("A"), weaker, no_gross_profit];
        let scored = score_pit_universe(&rows, &as_of, &FactorParams::default());
        let row = scored.iter().find(|r| r.ticker == "NOGP").unwrap();
        assert_eq!(
            (row.std_factors["gp_assets"], row.std_factors["roic"]),
            (0.0, 1.0)
        );
        // Its quality is its return on capital, the best: not halved by a middle.
        assert_eq!(row.bucket_scores["quality_profitability"], 1.0);
    }

    /// Altman's Z holds for manufacturing only. An electric utility with a "distress" score
    /// is neither vetoed nor penalised on it and ranks in the middle on it; a manufacturer
    /// with the same figures is vetoed, and so is a company whose industry is not given,
    /// as before the data gave it.
    #[test]
    fn altman_z_holds_for_manufacturing_only() {
        let as_of = AsOfDate::new("2026-02-10").unwrap();
        // Plant worth ten years of sales and little working capital: Z is 0.73.
        let heavy = |ticker: &str, sic: Option<u32>| PitSecuritySnapshot {
            revenue: 200.0,
            total_assets: 2000.0,
            prev_total_assets: 1900.0,
            current_assets: 100.0,
            current_liabilities: 150.0,
            retained_earnings: 50.0,
            total_liabilities: 1400.0,
            ebit: 120.0,
            sic,
            ..company(ticker)
        };
        let rows = [
            company("A"),
            company("B"),
            heavy("UTIL", Some(4911)),
            heavy("MAKER", Some(3523)),
            heavy("UNKNOWN", None),
        ];
        let scored = score_pit_universe(&rows, &as_of, &FactorParams::default());
        let get = |t: &str| scored.iter().find(|r| r.ticker == t).unwrap();
        assert!((get("MAKER").raw_factors["altman_z"] - 0.7316).abs() < 1e-3);
        let utility = get("UTIL");
        assert!(
            utility.veto_reasons.is_empty(),
            "{:?}",
            utility.veto_reasons
        );
        assert_eq!(utility.std_factors["altman_z"], 0.0);
        assert!(
            utility
                .assumptions
                .contains(&ALTMAN_NOT_APPLICABLE.to_string())
        );
        assert!(utility.risk_penalty < get("MAKER").risk_penalty);
        for vetoed in ["MAKER", "UNKNOWN"] {
            assert!(get(vetoed).veto_reasons[0].starts_with("distress_zscore"));
        }
    }

    /// Within a year of an 8-K saying earlier statements cannot be relied on, or of a notice
    /// that a report will be late, a company is vetoed; a change of auditor costs a half
    /// point of the manipulation penalty and is put in front of a person.
    #[test]
    fn filings_that_say_the_accounts_went_wrong_count() {
        let as_of = AsOfDate::new("2026-02-10").unwrap();
        let with = |ticker: &str, event: &str| PitSecuritySnapshot {
            filing_events: vec![format!("{event}:2025-11-03")],
            ..company(ticker)
        };
        let rows = [
            company("A"),
            with("RESTATED", "non_reliance"),
            with("LATE", "late_filing"),
            with("AUDITOR", "auditor_change"),
        ];
        let scored = score_pit_universe(&rows, &as_of, &FactorParams::default());
        let get = |t: &str| scored.iter().find(|r| r.ticker == t).unwrap();
        assert_eq!(
            get("RESTATED").veto_reasons,
            ["non_reliance_on_past_statements"]
        );
        assert_eq!(get("LATE").veto_reasons, ["late_filing_notice"]);
        let auditor = get("AUDITOR");
        assert!(auditor.veto_reasons.is_empty());
        assert!((auditor.risk_penalty - get("A").risk_penalty - 0.15 * 0.5).abs() < 1e-4);
        assert!(
            auditor
                .assumptions
                .contains(&"filing_event:auditor_change:2025-11-03".to_string())
        );
    }

    #[test]
    fn profit_reported_without_cash_is_vetoed() {
        let as_of = AsOfDate::new("2026-02-10").unwrap();
        let trap = PitSecuritySnapshot {
            cfo: -50.0,
            beneish_m: -1.1,
            ..company("TRAP")
        };
        let rows = [company("A"), company("B"), trap];
        let scored = score_pit_universe(&rows, &as_of, &FactorParams::default());
        let trap = scored.iter().find(|r| r.ticker == "TRAP").unwrap();
        assert!(trap.hard_veto);
        assert!(
            trap.veto_reasons
                .contains(&"negative_cfo_positive_ni".to_string())
        );
    }

    /// A company losing money is not the healthiest borrower in the market because it
    /// holds cash: it ranks behind a profitable one with the same cash, and one with debt
    /// and no profit ranks last.
    #[test]
    fn leverage_is_not_flattered_by_a_loss() {
        let healthy = company("OK");
        let loss_with_cash = PitSecuritySnapshot {
            ebit: -40.0,
            ..company("LOSS")
        };
        let loss_with_debt = PitSecuritySnapshot {
            ebit: -40.0,
            total_debt: 600.0,
            ..company("DEBT")
        };
        let name = "net_debt_ebitda_inv";
        assert!(factor(&healthy, name) > factor(&loss_with_cash, name));
        assert_eq!(factor(&loss_with_cash, name), 0.0);
        assert!(factor(&loss_with_cash, name) > factor(&loss_with_debt, name));
        // A profit of next to nothing does not make the ratio explode either.
        let barely = PitSecuritySnapshot {
            ebit: 0.001,
            ..company("THIN")
        };
        assert!(factor(&barely, name) < 10.0);
    }

    #[test]
    fn yields_and_cash_conversion_stay_finite_at_the_edges() {
        // More cash than market value: enterprise value is negative.
        let cash_rich = PitSecuritySnapshot {
            enterprise_value: -200.0,
            ..company("CASH")
        };
        assert_eq!(factor(&cash_rich, "ebit_ev"), 260.0 / 100.0);
        // Break-even earnings with solid cash flow: not five thousand times covered.
        let break_even = PitSecuritySnapshot {
            net_income: -0.01,
            cfo: 50.0,
            ..company("EVEN")
        };
        assert_eq!(factor(&break_even, "cfo_ni"), 50.0 / 9.0);
        // Ordinary companies are untouched by either guard.
        let ordinary = company("OK");
        assert_eq!(factor(&ordinary, "ebit_ev"), 260.0 / 950.0);
        assert_eq!(factor(&ordinary, "cfo_ni"), 220.0 / 150.0);
        assert_eq!(factor(&ordinary, "net_debt_ebitda_inv"), 50.0 / 260.0);
    }

    /// Net debt is set against EBITDA: depreciation and amortisation are added back to
    /// operating income, so plant-heavy companies are not counted as more indebted than the
    /// cash they earn says. A report without them leaves the factor unknown.
    #[test]
    fn net_debt_is_measured_in_years_of_ebitda() {
        let plant = PitSecuritySnapshot {
            total_debt: 600.0,
            depreciation: 140.0,
            ..company("PLANT")
        };
        // Net debt 600 - 200 = 400, over 260 + 140 = 400: one year.
        assert_eq!(factor(&plant, "net_debt_ebitda_inv"), -1.0);
        let silent = PitSecuritySnapshot {
            not_stated: vec!["depreciation".into()],
            ..plant
        };
        assert!(unknown_factors(&silent).contains("net_debt_ebitda_inv"));
    }
}
