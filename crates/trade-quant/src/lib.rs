#![forbid(unsafe_code)]
//! Deterministic 15-factor value/quality/health engine and point-in-time backtest accounting.

pub mod backtest;
pub mod factors;

pub use backtest::{
    BacktestConfig, BacktestResult, Candidate, Period, Pitfall, Rebalance, Summary,
    equal_weight_top, mean_and_error, pitfalls, quant_schedule, settle, t_95,
};
pub use factors::{
    BucketWeights, FACTOR_NAMES, FactorParams, PenaltyParams, QuantSecurityResult, VetoParams,
    score_pit_universe,
};
