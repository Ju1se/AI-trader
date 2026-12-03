//! `trade evaluate`: does the research add anything to the quant screen?
//!
//! On every rebalance date of the strategy, the quant screen alone and the committee (the
//! quant screen with the rule specialists) each rank the securities they may hold. Both are
//! held equally weighted with the same buffer band, so the comparison is about choosing,
//! not weighting. The committee's own weights are settled as well, to show what weighting
//! does. The research is the code the task runs (`trade_research::review`).
//!
//! Beside the comparison: how each specialist behaved, and how often the open questions
//! about the factors would matter on this data. Every run is written to an append-only
//! ledger in the data folder, so the number of trials on the same data is always known.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use trade_adapters::FixtureMarket;
use trade_core::{
    AgentEvidenceOutput, CommitteeDecision, PitMarketSource, PitSecuritySnapshot, date_of_day,
    round4, sha256_hex,
};
use trade_quant::{
    BacktestResult, Candidate, QuantSecurityResult, Rebalance, compare, equal_weight_top,
    score_pit_universe, settle, spearman_ic,
};
use trade_research::{candidates, review};

use crate::config::Strategy;

/// What the evaluation does not conclude, stated with every result.
const REFUSED: [&str; 5] = [
    "risk figures (Sharpe, volatility, drawdown) of the difference",
    "significance for a single year or a single industry group",
    "intervals for the specialists' rank correlations, which are diagnostics only",
    "any verdict while the two hold different securities in fewer than 8 periods",
    "the value of vetoes: a universe of companies listed today holds none that failed",
];

/// How one specialist behaved over all dates.
#[derive(Default)]
struct Specialist {
    examined: usize,
    vetoes: usize,
    stale: usize,
    /// (specialist score, quant score) of every security examined.
    against_quant: Vec<(f64, f64)>,
    /// Rank correlation with the next period's return, one per date.
    rank_ic: Vec<f64>,
    /// "label: term @ section" → hits.
    hits: BTreeMap<String, usize>,
}

/// How often the questions left open about the factors bite on this data.
#[derive(Default)]
struct Frequencies {
    security_dates: usize,
    pooled_small_groups: usize,
    dates_with_a_pool_under_3: usize,
    operating_loss: usize,
    cash_above_market_value: usize,
    earnings_near_zero: usize,
    capped_single_weights: usize,
    quant_industry_cap_breaches: usize,
}

/// The keyword hits in one piece of evidence, as (label, term, section). Evidence reads
/// `Label=term(record),term(record)`; a 10-K record is `accession:section`.
fn hits(evidence: &str) -> Vec<(String, String, String)> {
    let Some((label, rest)) = evidence.split_once('=') else {
        return Vec::new();
    };
    if !rest.ends_with(')') {
        return Vec::new();
    }
    rest.split("),")
        .filter_map(|piece| {
            let (term, record) = piece.trim_end_matches(')').rsplit_once('(')?;
            let section = record.split_once(':').map_or("text", |(_, s)| s);
            Some((label.into(), term.into(), section.into()))
        })
        .collect()
}

fn pearson(pairs: &[(f64, f64)]) -> Option<f64> {
    let n = pairs.len() as f64;
    if pairs.len() < 3 {
        return None;
    }
    let (mx, my) = (
        pairs.iter().map(|p| p.0).sum::<f64>() / n,
        pairs.iter().map(|p| p.1).sum::<f64>() / n,
    );
    let (mut num, mut dx, mut dy) = (0.0, 0.0, 0.0);
    for (x, y) in pairs {
        num += (x - mx) * (y - my);
        dx += (x - mx).powi(2);
        dy += (y - my).powi(2);
    }
    (dx > 0.0 && dy > 0.0).then(|| round4(num / (dx * dy).sqrt()))
}

fn ranked(pairs: Vec<(String, f64, f64)>) -> Vec<Candidate> {
    pairs
        .into_iter()
        .map(|(ticker, score, adv_usd)| Candidate {
            ticker,
            score,
            adv_usd,
        })
        .collect()
}

/// The three portfolios over the strategy's dates, and the diagnostics.
pub fn evaluate(market: &FixtureMarket, strategy: &Strategy) -> Result<Value, String> {
    let (s, config) = (strategy, &strategy.backtest);
    let view = market
        .view(s.markets.clone(), market.seed_calibrations().clone())
        .official(&s.research.official_sources);
    let dates = &s.rebalance_dates;
    let (mut quant_arm, mut committee_arm, mut own_arm) = (vec![], vec![], vec![]);
    let (mut held_quant, mut held_committee) = (BTreeMap::new(), BTreeMap::new());
    let mut specialists: BTreeMap<String, Specialist> = BTreeMap::new();
    let mut seen = Frequencies::default();

    for (k, date) in dates.iter().enumerate() {
        let snapshots = market.get_pit_snapshot(date, &config.markets)?;
        let scored = score_pit_universe(&snapshots, date, &s.factors);
        let vetoed_quant: Vec<String> = scored
            .iter()
            .filter(|q| q.hard_veto)
            .map(|q| q.ticker.clone())
            .collect();
        // The quant screen ranks the unvetoed best first.
        let quant_ranked = ranked(
            scored
                .iter()
                .filter(|q| !q.hard_veto)
                .map(|q| (q.ticker.clone(), q.quant_score, q.adv_usd))
                .collect(),
        );
        held_quant = equal_weight_top(&quant_ranked, &held_quant, config);
        let scores =
            |list: &[Candidate]| list.iter().map(|c| (c.ticker.clone(), c.score)).collect();
        quant_arm.push(Rebalance {
            date: date.clone(),
            weights: held_quant.clone(),
            scores: scores(&quant_ranked),
            vetoed: vetoed_quant,
        });

        // The committee may hold what the specialists examined and did not veto, with a
        // positive consensus, best consensus first.
        let examine = candidates(
            &scored,
            s.research.max_candidates,
            &s.research.audit_tickers,
        );
        let decisions = review(
            (&scored, &snapshots),
            &examine,
            &view,
            date,
            (&s.specialists, &s.committee),
            None, // history is never judged by a model: it has read what came next
        )
        .map_err(|e| e.0)?;
        let adv: BTreeMap<&str, f64> = scored
            .iter()
            .map(|q| (q.ticker.as_str(), q.adv_usd))
            .collect();
        let mut eligible: Vec<&CommitteeDecision> = decisions
            .iter()
            .filter(|d| d.reviewed() && !d.hard_veto && d.consensus_score > 0.0)
            .collect();
        eligible.sort_by(|a, b| {
            b.consensus_score
                .total_cmp(&a.consensus_score)
                .then_with(|| a.ticker.cmp(&b.ticker))
        });
        let committee_ranked = ranked(
            eligible
                .iter()
                .map(|d| (d.ticker.clone(), d.consensus_score, adv[d.ticker.as_str()]))
                .collect(),
        );
        held_committee = equal_weight_top(&committee_ranked, &held_committee, config);
        let vetoed_committee: Vec<String> = decisions
            .iter()
            .filter(|d| d.hard_veto)
            .map(|d| d.ticker.clone())
            .collect();
        committee_arm.push(Rebalance {
            date: date.clone(),
            weights: held_committee.clone(),
            scores: scores(&committee_ranked),
            vetoed: vetoed_committee.clone(),
        });
        let quant_by_ticker: BTreeMap<String, QuantSecurityResult> = scored
            .iter()
            .map(|q| (q.ticker.clone(), q.clone()))
            .collect();
        let own = s.committee.build_target_weights(
            &decisions,
            &quant_by_ticker,
            s.research.portfolio_capital,
            s.research.max_positions,
        );
        let cap = s.committee.max_single_weight;
        seen.capped_single_weights += own.weights.values().filter(|w| **w == cap).count();
        own_arm.push(Rebalance {
            date: date.clone(),
            weights: own
                .weights
                .iter()
                .map(|(t, w)| (t.clone(), w.as_ratio()))
                .collect(),
            scores: scores(&committee_ranked),
            vetoed: vetoed_committee,
        });

        let next = dates.get(k + 1);
        let returns = match next {
            Some(next) => market.get_returns(date, next, &config.markets)?,
            None => BTreeMap::new(),
        };
        observe(&decisions, &scored, &returns, &mut specialists);
        count(&snapshots, &scored, &held_quant, s, &mut seen);
    }

    let settled = |schedule: &[Rebalance]| settle(market, schedule, config);
    let (quant, committee, own) = (
        settled(&quant_arm)?,
        settled(&committee_arm)?,
        settled(&own_arm)?,
    );
    let summary =
        |result: &BacktestResult| serde_json::to_value(&result.summary).unwrap_or_default();
    Ok(json!({
        "dates": dates.len(),
        "from": dates.first(),
        "to": dates.last(),
        "arms": {
            "quant_only": summary(&quant),
            "committee": summary(&committee),
            "committee_own_weights": summary(&own),
        },
        "committee_vs_quant": compare(&quant, &committee)?,
        "own_weights_vs_equal": compare(&committee, &own)?,
        "specialists": specialists
            .iter()
            .map(|(name, sp)| {
                let mut top: Vec<(&String, &usize)> = sp.hits.iter().collect();
                top.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
                let mean_ic = (!sp.rank_ic.is_empty())
                    .then(|| round4(sp.rank_ic.iter().sum::<f64>() / sp.rank_ic.len() as f64));
                (name.clone(), json!({
                    "examined": sp.examined,
                    "vetoes": sp.vetoes,
                    "stale": sp.stale,
                    "correlation_with_quant": pearson(&sp.against_quant),
                    "mean_rank_ic": mean_ic,
                    "keyword_hits": top.into_iter().take(15).collect::<BTreeMap<_, _>>(),
                }))
            })
            .collect::<BTreeMap<_, _>>(),
        "frequencies": {
            "security_dates": seen.security_dates,
            "in_pooled_small_groups": seen.pooled_small_groups,
            "dates_with_a_pool_under_3": seen.dates_with_a_pool_under_3,
            "operating_loss": seen.operating_loss,
            "cash_above_market_value": seen.cash_above_market_value,
            "earnings_near_zero": seen.earnings_near_zero,
            "capped_single_weights": seen.capped_single_weights,
            "quant_industry_cap_breaches": seen.quant_industry_cap_breaches,
        },
        "refused": REFUSED,
    }))
}

/// Each specialist's view of the date: who it examined, what it vetoed, how its scores sit
/// beside the quant score and the next period's return, and what its keywords hit.
fn observe(
    decisions: &[CommitteeDecision],
    scored: &[QuantSecurityResult],
    returns: &BTreeMap<String, f64>,
    specialists: &mut BTreeMap<String, Specialist>,
) {
    let quant: BTreeMap<&str, f64> = scored
        .iter()
        .map(|q| (q.ticker.as_str(), q.quant_score))
        .collect();
    let mut by_specialist: BTreeMap<&str, Vec<&AgentEvidenceOutput>> = BTreeMap::new();
    for output in decisions.iter().flat_map(|d| &d.worker_outputs) {
        by_specialist
            .entry(output.agent.as_str())
            .or_default()
            .push(output);
    }
    for (name, outputs) in by_specialist {
        let sp = specialists.entry(name.to_string()).or_default();
        let (mut mine, mut earned) = (Vec::new(), Vec::new());
        for output in outputs {
            sp.examined += 1;
            sp.vetoes += usize::from(output.hard_veto);
            sp.stale += usize::from(output.stale_data);
            sp.against_quant
                .push((output.score, quant[output.ticker.as_str()]));
            if let Some(r) = returns.get(&output.ticker) {
                mine.push(output.score);
                earned.push(*r);
            }
            for evidence in &output.evidence {
                for (label, term, section) in hits(evidence) {
                    *sp.hits
                        .entry(format!("{label}: {term} @ {section}"))
                        .or_default() += 1;
                }
            }
        }
        sp.rank_ic.extend(spearman_ic(&mine, &earned));
    }
}

/// The open questions about the factors, counted on one date.
fn count(
    snapshots: &[PitSecuritySnapshot],
    scored: &[QuantSecurityResult],
    held_quant: &BTreeMap<String, f64>,
    s: &Strategy,
    seen: &mut Frequencies,
) {
    seen.security_dates += snapshots.len();
    let pooled = scored
        .iter()
        .filter(|q| {
            q.assumptions
                .iter()
                .any(|a| a == "standardized_by_market_fallback")
        })
        .count();
    seen.pooled_small_groups += pooled;
    seen.dates_with_a_pool_under_3 += usize::from((1..3).contains(&pooled));
    for snap in snapshots {
        seen.operating_loss += usize::from(snap.ebit <= 0.0);
        seen.cash_above_market_value += usize::from(snap.enterprise_value <= 0.1 * snap.market_cap);
        seen.earnings_near_zero += usize::from(snap.net_income.abs() < 0.01 * snap.revenue);
    }
    let industry: BTreeMap<&str, &str> = snapshots
        .iter()
        .map(|snap| (snap.ticker.as_str(), snap.industry.as_str()))
        .collect();
    let mut by_industry: BTreeMap<&str, f64> = BTreeMap::new();
    for (ticker, weight) in held_quant {
        *by_industry.entry(industry[ticker.as_str()]).or_default() += weight;
    }
    let cap = s.committee.max_industry_weight.as_ratio();
    seen.quant_industry_cap_breaches += usize::from(by_industry.values().any(|w| *w > cap + 1e-9));
}

/// The time now, in UTC to the second, as the ledger and the labels write it.
pub fn now_utc() -> Result<String, String> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs() as i64;
    Ok(format!(
        "{}T{:02}:{:02}:{:02}Z",
        date_of_day(seconds.div_euclid(86_400)),
        seconds.rem_euclid(86_400) / 3_600,
        seconds.rem_euclid(3_600) / 60,
        seconds.rem_euclid(60)
    ))
}

/// Append one run to `<root>/experiments.jsonl` and say which trial it is: how many runs of
/// this kind there have been on exactly this data, this one included. The data and the
/// strategy are identified by their SHA-256, the code by its commit.
pub fn record(root: &Path, repo: &Path, kind: &str, headline: Value) -> Result<usize, String> {
    let hash = |file: &str| {
        let path = root.join(file);
        std::fs::read(&path)
            .map(|bytes| sha256_hex(&bytes))
            .map_err(|e| format!("{}: {e}", path.display()))
    };
    let (data, strategy) = (hash("fixtures/market.json")?, hash("config/strategy.toml")?);
    let ledger = root.join("experiments.jsonl");
    let earlier = std::fs::read_to_string(&ledger).unwrap_or_default();
    let trial = 1 + earlier
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["kind"] == kind && line["data_sha256"] == data.as_str())
        .count();
    let commit = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(repo)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map_or("unknown".into(), |out| {
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        });
    let line = json!({
        "at": now_utc()?, "kind": kind, "trial": trial, "commit": commit,
        "data_sha256": data, "strategy_sha256": strategy, "headline": headline,
    });
    let mut text = earlier;
    text.push_str(&line.to_string());
    text.push('\n');
    std::fs::write(&ledger, text).map_err(|e| format!("{}: {e}", ledger.display()))?;
    Ok(trial)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_hits_are_read_from_the_evidence() {
        let found = hits("MoatSignals=pricing power(A24:mdna),switching cost(FIL-X)");
        assert_eq!(
            found,
            [
                ("MoatSignals".into(), "pricing power".into(), "mdna".into()),
                ("MoatSignals".into(), "switching cost".into(), "text".into()),
            ]
        );
        assert!(hits("ROIC-WACC=12.00%").is_empty());
        assert!(hits("UntrustedPromptInjectionIgnored=true").is_empty());
    }
}
