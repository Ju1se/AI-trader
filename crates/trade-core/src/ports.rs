//! Read-only data access that research and quant code needs. The market adapter implements
//! these traits, so neither research nor quant reads files or a database itself.

use std::collections::BTreeMap;

use crate::contracts::PitSecuritySnapshot;
use crate::types::{AsOfDate, UntrustedFiling};

/// What a specialist worker may read: filings in its authorised markets and its calibration.
pub trait ReadOnlyPitView {
    fn get_pit_filings(
        &self,
        ticker: &str,
        as_of: &AsOfDate,
    ) -> Result<Vec<UntrustedFiling>, String>;
    fn get_agent_calibration(&self, agent_name: &str) -> f64;
}

/// Point-in-time market data for scoring and backtests.
pub trait PitMarketSource {
    /// Data that was public on `as_of`. Contains no future information.
    fn get_pit_snapshot(
        &self,
        as_of: &AsOfDate,
        markets: &[String],
    ) -> Result<Vec<PitSecuritySnapshot>, String>;

    /// What a holder of each security tradable on `from` earned by `to`: the change in
    /// price, or the delisting return if it was delisted in between. A decision made at a
    /// close cannot trade at that close, so where the data gives the next trading day's
    /// close, a holding is bought and sold at it; otherwise at the day's own. A security
    /// with no price by `to` is an error, never a zero. Only the backtest calls this;
    /// snapshots handed to research never carry returns, so look-ahead cannot reach the
    /// workers.
    fn get_returns(
        &self,
        from: &AsOfDate,
        to: &AsOfDate,
        markets: &[String],
    ) -> Result<BTreeMap<String, f64>, String>;

    /// What a broad market index earned from `from` to `to`, traded as the securities are;
    /// `None` when the data carries no index.
    fn get_market_return(&self, _from: &AsOfDate, _to: &AsOfDate) -> Result<Option<f64>, String> {
        Ok(None)
    }
}
