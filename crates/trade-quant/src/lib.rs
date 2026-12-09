#![forbid(unsafe_code)]
//! Deterministic 15-factor value/quality/health engine and point-in-time backtest accounting.

pub mod backtest;
pub mod factors;

pub use backtest::{
    BacktestConfig, BacktestResult, Candidate, Comparison, Period, Pitfall, Rebalance, Summary,
    autocorrelation, compare, equal_weight_top, mean_and_error, newey_west_std_error, pitfalls,
    quant_rebalance, quant_schedule, settle, spearman_ic, t_95,
};
pub use factors::{
    BucketWeights, EARNINGS_FLOOR, EV_FLOOR, FACTOR_NAMES, FactorParams, MIN_GROUP, POOLED,
    PenaltyParams, QuantSecurityResult, VetoParams, score_pit_universe, unknown_factors,
};
