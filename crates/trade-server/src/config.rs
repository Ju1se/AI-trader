//! Settings read from files at start-up, so they change without recompiling: the strategy
//! (`config/strategy.toml`, D1) and the task-type profiles (`config/task_types/*.toml`, D2).

use std::path::Path;

use std::collections::BTreeSet;

use serde::Deserialize;
use trade_core::{AsOfDate, PASSAGES, TaskTypeConfig, UsdCents, WeightBps};
use trade_quant::{BacktestConfig, FactorParams};
use trade_research::{InvestmentCommittee, Specialists};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Strategy {
    pub markets: Vec<String>,
    pub rebalance_dates: Vec<AsOfDate>,
    #[serde(default)]
    pub research: ResearchParams,
    #[serde(default)]
    pub factors: FactorParams,
    #[serde(default)]
    pub committee: InvestmentCommittee,
    #[serde(default)]
    pub specialists: Specialists,
    #[serde(default)]
    pub backtest: BacktestConfig,
    #[serde(default)]
    pub track: TrackParams,
}

/// How forward records are followed up (`trade track`). Set before any record is due, so
/// that nobody picks the horizon that looks best afterwards.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TrackParams {
    /// Days after a record's date at which it is settled.
    pub horizons_days: Vec<u32>,
}

impl Default for TrackParams {
    fn default() -> Self {
        Self {
            horizons_days: vec![30, 90, 180, 365],
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResearchParams {
    /// The specialists examine this many of the best securities the quant screen kept...
    pub max_candidates: usize,
    /// ...and read only texts from these sources. An empty list lets them read everything.
    pub official_sources: Vec<String>,
    /// ...plus these, even when vetoed, to audit the veto.
    pub audit_tickers: Vec<String>,
    pub max_positions: usize,
    pub portfolio_capital: UsdCents,
    /// Booked per security the specialists examine, until model calls are metered.
    pub worker_cost: UsdCents,
}

impl Default for ResearchParams {
    fn default() -> Self {
        Self {
            max_candidates: 8,
            official_sources: vec![trade_adapters::SOURCE_10K.into()],
            audit_tickers: vec![],
            max_positions: 3,
            portfolio_capital: UsdCents::from_dollars(1_000_000.0),
            worker_cost: UsdCents::from_cents(3),
        }
    }
}

impl Strategy {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        let mut strategy: Self = toml::from_str(&read(path.as_ref())?)
            .map_err(|e| format!("{}: {e}", path.as_ref().display()))?;
        // Dates and weights deserialize without their constructors' checks; run them here.
        for date in &strategy.rebalance_dates {
            AsOfDate::new(date.as_str()).map_err(|e| e.0)?;
        }
        let committee = &strategy.committee;
        for bps in [committee.max_single_weight, committee.max_industry_weight] {
            WeightBps::new(bps.bps()).map_err(|e| e.0)?;
        }
        strategy.backtest.markets = strategy.markets.clone();
        // A data folder's copy may be older than these checks: building the folder again
        // writes it anew from the repository's, and does not read this one.
        strategy.names_hold().map_err(|e| {
            let path = path.as_ref().display();
            format!(
                "{path}: {e} (in a data folder, `trade data --root DIR` writes this file again)"
            )
        })?;
        Ok(strategy)
    }

    /// Whether the names the strategy matches by are names there are. A misspelt one would
    /// not fail: a committee weight would fall back to its default, a section would not be
    /// skipped, an item's meaning would not reach the model.
    fn names_hold(&self) -> Result<(), String> {
        let specialists = self.specialists.readers();
        let mut members: BTreeSet<&str> = specialists.iter().map(|(name, _)| *name).collect();
        members.insert("quant");
        let weighted: BTreeSet<&str> = self.committee.weights.keys().map(String::as_str).collect();
        if weighted != members {
            return Err(format!(
                "[committee.weights] names {weighted:?}; the committee is {members:?}"
            ));
        }
        let sections: BTreeSet<&str> = trade_adapters::section_names().chain([PASSAGES]).collect();
        let mut items = BTreeSet::new();
        for (name, rules) in &specialists {
            if let Some(odd) = (rules.skip_sections.iter()).find(|s| !sections.contains(s.as_str()))
            {
                return Err(format!(
                    "[specialists.{name}.filings] skip_sections names {odd:?}; the sections \
                     are {sections:?}"
                ));
            }
            items.extend(
                rules
                    .negative
                    .iter()
                    .chain(&rules.positive)
                    .map(String::as_str),
            );
        }
        let meant: BTreeSet<&str> = self
            .specialists
            .meanings
            .keys()
            .map(String::as_str)
            .collect();
        if !meant.is_empty() && meant != items {
            let unmeant: Vec<&&str> = items.difference(&meant).collect();
            let unused: Vec<&&str> = meant.difference(&items).collect();
            return Err(format!(
                "[specialists.meanings]: no meaning for {unmeant:?}; no item named {unused:?}"
            ));
        }
        Ok(())
    }
}

/// Every task-type profile in `dir`, validated.
pub fn load_task_types(dir: impl AsRef<Path>) -> Result<Vec<TaskTypeConfig>, String> {
    let dir = dir.as_ref();
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|ext| ext == "toml"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let config: TaskTypeConfig =
                toml::from_str(&read(path)?).map_err(|e| format!("{}: {e}", path.display()))?;
            config
                .validate()
                .map_err(|e| format!("{}: {}", path.display(), e.0))?;
            Ok(config)
        })
        .collect()
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strategy() -> Strategy {
        Strategy::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/strategy.toml"))
            .unwrap()
    }

    #[test]
    fn a_misspelt_name_in_the_strategy_stops_it_loading() {
        assert!(strategy().names_hold().is_ok());

        let mut weights = strategy();
        let moat = weights.committee.weights.remove("moat").unwrap();
        weights.committee.weights.insert("moats".into(), moat);
        assert!(
            weights
                .names_hold()
                .unwrap_err()
                .starts_with("[committee.weights]")
        );

        let mut skipped = strategy();
        skipped.specialists.footnote_forensics.filings.skip_sections = vec!["risk-factors".into()];
        let error = skipped.names_hold().unwrap_err();
        assert!(
            error.contains("skip_sections names \"risk-factors\""),
            "{error}"
        );

        let mut meant = strategy();
        let (item, meaning) = meant.specialists.meanings.pop_first().unwrap();
        meant
            .specialists
            .meanings
            .insert(format!("{item}s"), meaning);
        let error = meant.names_hold().unwrap_err();
        assert!(
            error.contains(&format!("no meaning for [{item:?}]")),
            "{error}"
        );
    }
}
