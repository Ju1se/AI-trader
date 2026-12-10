//! The Rust port reproduces the Python MVP (`trade_ai@f47db05`) item by item: on every
//! rebalance date the universe, factor scores and vetoes, committee results and weights,
//! and what the backtest selects. The golden file was produced by the Python code. The
//! backtest's returns are this code's own (see `golden/backtest.json`).

mod common;

use serde_json::Value;
use trade_adapters::FixtureMarket;
use trade_core::{AsOfDate, Bps, PitMarketSource};
use trade_quant::{
    BacktestConfig, Rebalance, pitfalls, quant_schedule, score_pit_universe, settle,
};
use trade_research::Specialists;
use trade_server::{ORDER_TOOL, Step, Strategy};

fn golden() -> Value {
    serde_json::from_str(include_str!("golden/python-mvp.json")).unwrap()
}

fn near(rust: f64, python: &Value, what: &str) {
    let python = python
        .as_f64()
        .unwrap_or_else(|| panic!("{what}: not a number"));
    assert!(
        (rust - python).abs() < 1e-6,
        "{what}: rust {rust} vs python {python}"
    );
}

fn sorted(values: &Value) -> Vec<String> {
    let mut list: Vec<String> = values
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    list.sort();
    list
}

#[tokio::test]
async fn research_matches_the_python_mvp_on_every_rebalance_date() {
    let golden = golden();
    let h = common::harness().await;
    for (date, want) in golden["dates"].as_object().unwrap() {
        let as_of = AsOfDate::new(date.as_str()).unwrap();
        let snapshot = h
            .market
            .get_pit_snapshot(&as_of, &h.strategy.markets)
            .unwrap();
        let quant = score_pit_universe(&snapshot, &as_of, &h.strategy.factors);
        let mut universe: Vec<String> = quant.iter().map(|q| q.ticker.clone()).collect();
        universe.sort();
        assert_eq!(universe, sorted(&want["universe"]), "{date} universe");
        for q in &quant {
            let expected = &want["quant"][&q.ticker];
            near(
                q.quant_score,
                &expected["score"],
                &format!("{date} {} score", q.ticker),
            );
            assert_eq!(
                Value::from(q.hard_veto),
                expected["hard_veto"],
                "{date} {}",
                q.ticker
            );
            // Same reasons; the golden file lists them alphabetically.
            let mut reasons = q.veto_reasons.clone();
            reasons.sort();
            assert_eq!(
                reasons,
                sorted(&expected["veto_reasons"]),
                "{date} {}",
                q.ticker
            );
        }

        // The committee, through the governed workflow.
        let task = common::start(&h, date).await;
        let step = h.advance(&task).await.unwrap();
        assert!(
            matches!(step, Step::NeedsApproval { .. }),
            "{date}: {step:?}"
        );
        for d in h.store.evaluations(&task).await.unwrap() {
            let expected = &want["committee"][&d.ticker];
            let what = format!("{date} {}", d.ticker);
            near(d.consensus_score, &expected["consensus"], &what);
            near(d.dispersion, &expected["dispersion"], &what);
            assert_eq!(Value::from(d.hard_veto), expected["hard_veto"], "{what}");
            assert_eq!(
                Value::from(d.escalate_review),
                expected["escalate"],
                "{what}"
            );
        }
        let (_, portfolio) = h.proposal(&task).await.unwrap();
        let want_weights = want["weights"].as_object().unwrap();
        assert_eq!(
            portfolio.weights.keys().collect::<Vec<_>>(),
            want_weights.keys().collect::<Vec<_>>(),
            "{date} holdings"
        );
        for (ticker, weight) in &portfolio.weights {
            near(
                weight.as_ratio(),
                &want_weights[ticker],
                &format!("{date} {ticker} weight"),
            );
        }
        let vetoed: Vec<String> = portfolio.vetoed.keys().cloned().collect();
        assert_eq!(vetoed, sorted(&want["vetoed"]), "{date} vetoed");
        assert_eq!(
            serde_json::to_value(&portfolio.escalated).unwrap(),
            want["escalated"],
            "{date} escalated"
        );

        // Once approved, the draft is written with exactly those weights.
        assert_eq!(want["draft_status"], "EXECUTED");
        let step = common::approve(&h, step).await;
        assert!(matches!(step, Step::NeedsApproval { ref tool, .. } if tool == ORDER_TOOL));
        let draft = h.store.latest_draft(&task).await.unwrap().unwrap();
        assert_eq!(draft.weights, portfolio.weights, "{date} draft");
    }
}

/// The quant screen picks and vetoes the same securities as the Python MVP on every date.
/// The returns are not compared with it: Python credited one month after each rebalance,
/// and this backtest holds until the next one. They are pinned in `golden/backtest.json`,
/// which this code produced.
#[test]
fn the_backtest_selects_like_the_python_mvp_and_matches_its_own_baseline() {
    let root = common::root();
    let strategy = Strategy::load(root.join("config/strategy.toml")).unwrap();
    let market = FixtureMarket::load(root.join("fixtures/market.json")).unwrap();
    let schedule = quant_schedule(
        &market,
        &strategy.rebalance_dates,
        &strategy.backtest,
        &strategy.factors,
    )
    .unwrap();

    let python = golden();
    let python = python["backtest"]["periods"].as_array().unwrap();
    assert_eq!(schedule.len(), python.len());
    for (rebalance, want) in schedule.iter().zip(python) {
        let date = rebalance.date.as_str();
        assert_eq!(Value::from(date), want["date"]);
        let selected: Vec<String> = rebalance.weights.keys().cloned().collect();
        assert_eq!(selected, sorted(&want["selected"]), "{date} selected");
        let mut vetoed = rebalance.vetoed.clone();
        vetoed.sort();
        assert_eq!(vetoed, sorted(&want["vetoed"]), "{date} vetoed");
    }

    let bt = settle(&market, &schedule, &strategy.backtest).unwrap();
    let pinned: Value = serde_json::from_str(include_str!("golden/backtest.json")).unwrap();
    let ours = serde_json::json!({
        "summary": bt.summary,
        "periods": bt.periods,
        "pitfalls": pitfalls(&bt, &strategy.backtest, &market.assumptions()),
    });
    // `PIN_GOLDEN=1 cargo test` writes what this code gives as the new pin.
    if std::env::var_os("PIN_GOLDEN").is_some() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/backtest.json");
        std::fs::write(path, serde_json::to_string_pretty(&ours).unwrap() + "\n").unwrap();
    }
    assert_eq!(
        ours, pinned,
        "the backtest moved; if intended, pin it again with PIN_GOLDEN=1"
    );
    // Four dates are three holding periods: too few for a Sharpe ratio, and it says so.
    assert_eq!(bt.periods.len(), 3);
    assert!(bt.summary.insufficient_sample && bt.summary.return_to_volatility.is_none());
}

/// The survivorship exercise of `docs/资料/8 Common Backtesting Pitfalls Exercise.pdf`, run
/// on the engine: A gains 30%, B loses 20%, and C is delisted with a 90% loss. A market
/// that lists only today's survivors reports +5%; the full one reports -26.7%.
#[test]
fn the_survivorship_exercise_runs_on_the_engine() {
    fn market(with_delisted: bool) -> FixtureMarket {
        let fixture: Value =
            serde_json::from_str(include_str!("../../../fixtures/market.json")).unwrap();
        let like = |table: &str| fixture[table][0].clone();
        let mut data = serde_json::json!({
            "securities": [], "financials": [], "prices": [], "filings": [],
        });
        let mut add = |table: &str, mut row: Value, fields: Value| {
            for (key, value) in fields.as_object().unwrap() {
                row[key] = value.clone();
            }
            data[table].as_array_mut().unwrap().push(row);
        };
        for (ticker, sold_at) in [("A", Some(130.0)), ("B", Some(80.0)), ("C", None)] {
            if sold_at.is_none() && !with_delisted {
                continue;
            }
            let delisting = match sold_at {
                Some(_) => serde_json::json!({"ticker": ticker}),
                None => serde_json::json!({
                    "ticker": ticker, "delist_date": "2023-06-30", "delist_return": -0.9,
                }),
            };
            add("securities", like("securities"), delisting);
            add(
                "financials",
                like("financials"),
                serde_json::json!({
                    "ticker": ticker, "record_id": format!("FIN-{ticker}"),
                    "period_end": "2017-12-31", "filing_date": "2018-03-01",
                }),
            );
            let bought = serde_json::json!({
                "ticker": ticker, "trade_date": "2019-01-02", "close_price": 100.0,
            });
            add("prices", like("prices"), bought);
            if let Some(price) = sold_at {
                let sold = serde_json::json!({
                    "ticker": ticker, "trade_date": "2023-12-29", "close_price": price,
                });
                add("prices", like("prices"), sold);
            }
        }
        FixtureMarket::parse(&data.to_string()).unwrap()
    }

    let config = BacktestConfig {
        one_way_cost: Bps(0),
        ..Default::default()
    };
    let (bought, sold) = (
        AsOfDate::new("2019-01-02").unwrap(),
        AsOfDate::new("2023-12-29").unwrap(),
    );
    let run = |with_delisted: bool| {
        let market = market(with_delisted);
        let universe = market.get_pit_snapshot(&bought, &config.markets).unwrap();
        let equal = 1.0 / (universe.len() as f64);
        let hold = |date: &AsOfDate, weights| Rebalance {
            date: date.clone(),
            weights,
            scores: Default::default(),
            vetoed: Vec::new(),
        };
        let all = universe.into_iter().map(|s| (s.ticker, equal)).collect();
        let schedule = [hold(&bought, all), hold(&sold, Default::default())];
        settle(&market, &schedule, &config).unwrap()
    };
    let (survivors, everyone) = (run(false), run(true));
    let (kept, real) = (
        survivors.periods[0].gross_return,
        everyone.periods[0].gross_return,
    );
    let gain_points = ((kept - real) * 1000.0).round() / 10.0;

    // The same three numbers the Python MVP printed for the exercise.
    let want = &golden()["survivorship_exercise"];
    near(kept, &want["survivors_only_return"], "survivors only");
    near(
        (real * 1e4).round() / 1e4,
        &want["survivor_bias_free_return"],
        "bias free",
    );
    near(gain_points, &want["artificial_gain_pct_points"], "gain");
    // Only the full market can show that a security left; the survivors' data cannot.
    assert_eq!(everyone.summary.left_universe, 1);
    assert_eq!(survivors.summary.left_universe, 0);
}

/// The specialists' values in `config/strategy.toml` are the Python MVP's, which are also
/// the defaults, so the comparisons above cover the file and the defaults alike. What the
/// items mean is new, written for a model that reads; every item has a meaning and no
/// meaning is for an item that does not exist.
#[test]
fn the_strategy_file_holds_the_specialists_defaults() {
    let strategy = Strategy::load(common::root().join("config/strategy.toml")).unwrap();
    let mut specialists = strategy.specialists;
    let meanings = std::mem::take(&mut specialists.meanings);
    assert_eq!(specialists, Specialists::default());
    let mut items: Vec<&String> = (specialists.readers().iter())
        .flat_map(|(_, rules)| rules.positive.iter().chain(&rules.negative))
        .collect();
    items.sort();
    assert_eq!(items, meanings.keys().collect::<Vec<_>>());
}
