//! `trade data` end to end without the network: the answers of the SEC and of Yahoo are
//! put in the cache beforehand, in the shapes they come in, and the folder that is built is
//! then used as any other: a backtest and a full task run on it.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use trade_adapters::Hosts;
use trade_core::{PitMarketSource, TaskState, date_of_day, day_number};
use trade_quant::{quant_schedule, settle};
use trade_server::data::{DataArgs, Named, build_root, carried_on};
use trade_server::evaluate::{evaluate, record};
use trade_server::{Harness, Step};

/// Weekdays from 2019 to 2024, as Unix seconds at the market's open.
fn trading_days() -> Vec<i64> {
    (day_number("2019-01-01")..=day_number("2024-12-31"))
        .filter(|day| (day + 3).rem_euclid(7) < 5) // 1970-01-01 was a Thursday
        .map(|day| day * 86_400 + 52_200)
        .collect()
}

/// Yahoo's chart answer for a price that starts at `start` and gains `yearly` a year.
fn chart(start: f64, yearly: f64) -> Value {
    let days = trading_days();
    let closes: Vec<f64> = (0..days.len())
        .map(|k| start * (1.0 + yearly).powf(k as f64 / 252.0))
        .collect();
    json!({"chart": {"error": null, "result": [{
        "timestamp": days,
        "indicators": {
            "quote": [{"close": closes, "volume": vec![5.0e6; days.len()]}],
            "adjclose": [{"adjclose": closes}],
        },
    }]}})
}

/// The SEC's answers for a company with three annual reports. `size` scales every figure;
/// `margin` is its net margin.
fn company(ticker: &str, size: f64, margin: f64) -> (Value, Value, Vec<String>) {
    let mut tags: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut cover = Vec::new();
    let mut add = |tag: &str, row: Value| {
        let rows = tags
            .entry(tag.to_string())
            .or_insert_with(|| json!({"units": {"USD": []}}));
        rows["units"]["USD"].as_array_mut().unwrap().push(row);
    };
    let mut filings = Vec::new();
    for (k, year) in (2021..=2023).enumerate() {
        let (end, start) = (format!("{year}-12-31"), format!("{year}-01-01"));
        let accession = format!("{ticker}-{year}");
        let grown = size * 1.08_f64.powi(k as i32);
        let over_the_year =
            |value: f64| json!({"start": start, "end": end, "val": value, "accn": accession});
        let on_the_day = |value: f64| json!({"end": end, "val": value, "accn": accession});
        add("Revenues", over_the_year(1000.0 * grown));
        add("GrossProfit", over_the_year(450.0 * grown));
        add(
            "OperatingIncomeLoss",
            over_the_year(1000.0 * grown * margin * 1.4),
        );
        add("NetIncomeLoss", over_the_year(1000.0 * grown * margin));
        add("InterestExpense", over_the_year(4.0 * grown));
        add(
            "NetCashProvidedByUsedInOperatingActivities",
            over_the_year(1000.0 * grown * margin * 1.2),
        );
        add(
            "PaymentsToAcquirePropertyPlantAndEquipment",
            over_the_year(40.0 * grown),
        );
        add("Assets", on_the_day(900.0 * grown));
        add("AssetsCurrent", on_the_day(400.0 * grown));
        add("LiabilitiesCurrent", on_the_day(180.0 * grown));
        add("Liabilities", on_the_day(380.0 * grown));
        add("StockholdersEquity", on_the_day(520.0 * grown));
        add(
            "RetainedEarningsAccumulatedDeficit",
            on_the_day(300.0 * grown),
        );
        add("LongTermDebtNoncurrent", on_the_day(100.0 * grown));
        add(
            "CashAndCashEquivalentsAtCarryingValue",
            on_the_day(120.0 * grown),
        );
        cover.push(json!({"end": format!("{}-02-01", year + 1), "val": 100.0, "accn": accession}));
        filings.push((accession, format!("{}-02-15", year + 1), end));
    }
    let facts = json!({"facts": {
        "us-gaap": tags,
        "dei": {"EntityCommonStockSharesOutstanding": {"units": {"shares": cover}}},
    }});
    let column = |pick: fn(&(String, String, String)) -> &String| -> Vec<&String> {
        filings.iter().map(pick).collect()
    };
    let submissions = json!({
        "name": format!("{ticker} Corporation"),
        "sicDescription": "Widgets",
        "filings": {"recent": {
            "form": vec!["10-K"; filings.len()],
            "accessionNumber": column(|f| &f.0),
            "filingDate": column(|f| &f.1),
            "reportDate": column(|f| &f.2),
            "primaryDocument": vec!["annual.htm"; filings.len()],
        }, "files": []},
    });
    (
        facts,
        submissions,
        filings.into_iter().map(|f| f.0).collect(),
    )
}

fn put(folder: &Path, name: &str, content: &Value) {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join(name), content.to_string()).unwrap();
}

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("trade-data-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    path
}

#[tokio::test]
async fn a_data_folder_is_built_from_cached_answers_and_runs_like_any_other() {
    let root = scratch("built");
    let (raw, sec) = (root.join("raw"), root.join("raw/sec"));
    // The data ends on a fixed day, six years long, so the cache names are known.
    let until = "2024-12-31";
    let since = date_of_day(day_number(until) - (6.0_f64 * 365.25) as i64);
    let prices = |ticker: &str| format!("{ticker}-prices-{since}-{until}.json");
    let mut listed = serde_json::Map::new();
    let companies = [
        ("AAA", 1.0, 0.14, 40.0, 0.10),
        ("BBB", 3.0, 0.10, 90.0, 0.04),
        ("CCC", 0.5, 0.18, 25.0, 0.15),
    ];
    for (k, (ticker, size, margin, price, yearly)) in companies.into_iter().enumerate() {
        listed.insert(
            k.to_string(),
            json!({"cik_str": 1000 + k, "ticker": ticker, "title": ticker}),
        );
        let (facts, submissions, accessions) = company(ticker, size, margin);
        put(&sec, &format!("{ticker}-facts.json"), &facts);
        put(&sec, &format!("{ticker}-submissions.json"), &submissions);
        put(&raw, &prices(ticker), &chart(price, yearly));
        // The text of the latest report only; the others would have to be fetched.
        let text = format!(
            "Item 7. Management's Discussion and Analysis {} Item 8. Financial Statements",
            "Sales rose on pricing power. ".repeat(30)
        );
        std::fs::write(sec.join(format!("{}.txt", accessions[2])), text).unwrap();
    }
    put(&sec, "company_tickers.json", &Value::Object(listed));
    put(&raw, &prices("SPY"), &chart(300.0, 0.08));

    let args = || DataArgs {
        root: root.clone(),
        repo: common::root(),
        tickers: ["AAA", "BBB", "CCC", "NOPE"].map(String::from).to_vec(),
        years: 6,
        text_years: 6,
        positions: 2,
        section_chars: 6_000,
        benchmark: "SPY".into(),
        sec_contact: None, // everything is in the cache, so nobody is asked
        refresh: false,
        hosts: trade_adapters::Hosts::default(),
        until: Some(until.into()),
    };
    let summary = build_root(&args()).await.unwrap();
    // Built again for the same last day, nobody is asked and the market file is the same.
    let market = || std::fs::read(root.join("fixtures/market.json")).unwrap();
    let first = market();
    build_root(&args()).await.unwrap();
    assert!(market() == first, "a rebuild changed the market file");
    assert_eq!(
        (&summary["securities"], &summary["annual_reports"]),
        (&json!(3), &json!(9))
    );
    assert_eq!(
        (&summary["texts"], &summary["not_listed_by_the_sec"]),
        (&json!(3), &json!(["NOPE"]))
    );
    // Reports are on file from February 2022, so the first quarter end is March 2022; the
    // last day of prices closes the last period.
    assert_eq!(
        (&summary["from"], &summary["to"]),
        (&json!("2022-03-31"), &json!("2024-12-31"))
    );
    assert_eq!(summary["holding_periods"], 11);
    // A report whose text was neither cached nor fetchable is said, not hidden.
    let notes = summary["notes"]["AAA"].to_string();
    assert!(
        notes.contains("FY2021: text not read (SEC_CONTACT is not set"),
        "{notes}"
    );

    // The folder says what it was built with, the company the SEC does not list too, so
    // that building it again or carrying it on asks for the same.
    let kept = carried_on(&root, &Named::default()).unwrap();
    assert_eq!(kept.tickers, ["AAA", "BBB", "CCC", "NOPE"]);
    assert_eq!((kept.years, kept.text_years, kept.positions), (6, 6, 2));

    // The folder is a root like any other: the backtest runs on it...
    let h = Harness::open(&root, ":memory:").await.unwrap();
    let s = &h.strategy;
    assert_eq!((s.rebalance_dates.len(), s.backtest.top_n), (12, 2));
    let schedule = quant_schedule(&h.market, &s.rebalance_dates, &s.backtest, &s.factors).unwrap();
    let bt = settle(&h.market, &schedule, &s.backtest).unwrap();
    assert_eq!(bt.periods.len(), 11);
    assert!(bt.summary.insufficient_sample && bt.summary.years > 2.7);
    // ...the day's market value is the day's price times the shares on file...
    let last_day = date_of_day(day_number("2024-12-31"));
    let snapshot = {
        use trade_core::AsOfDate;
        let as_of = AsOfDate::new(last_day).unwrap();
        h.market.get_pit_snapshot(&as_of, &s.markets).unwrap()
    };
    let aaa = snapshot.iter().find(|row| row.ticker == "AAA").unwrap();
    assert_eq!(aaa.fin_record_id, "AAA-2023");
    assert!((aaa.market_cap / (aaa.close_price * 100.0) - 1.0).abs() < 1e-12);
    // ...and a task runs to its first approval, with the specialists citing the filings.
    let mut request = h.rebalance_request("2024-12-31");
    request.max_positions = Some(2);
    let (task, _) = h.start("pm_alice", "test", &request).await.unwrap();
    assert!(matches!(task.state(), TaskState::Running));
    let step = h.advance(&task.task_id).await.unwrap();
    assert!(matches!(step, Step::NeedsApproval { .. }), "{step:?}");
    let decisions = h.store.evaluations(&task.task_id).await.unwrap();
    let cited: Vec<&String> = decisions
        .iter()
        .flat_map(|d| &d.worker_outputs)
        .flat_map(|o| &o.cited_record_ids)
        .collect();
    assert!(
        cited.iter().any(|id| id.as_str() == "AAA-2023:mdna"),
        "{cited:?}"
    );

    // The task's research and the evaluation's are the same code on the same inputs.
    let stored = h.store.evaluations(&task.task_id).await.unwrap();
    let as_of = trade_core::AsOfDate::new("2024-12-31").unwrap();
    let snapshots = h.market.get_pit_snapshot(&as_of, &s.markets).unwrap();
    let scored = trade_quant::score_pit_universe(&snapshots, &as_of, &s.factors);
    let examine = trade_research::candidates(&scored, s.research.max_candidates, &[]);
    let view = h
        .market
        .view(s.markets.clone(), h.market.seed_calibrations().clone())
        .official(&s.research.official_sources);
    let mut again = trade_research::review(
        (&scored, &snapshots),
        &examine,
        &view,
        &as_of,
        (&s.specialists, &s.committee),
        None,
    )
    .unwrap();
    again.sort_by(|a, b| a.ticker.cmp(&b.ticker)); // the store keeps them by ticker
    assert_eq!(
        serde_json::to_value(&stored).unwrap(),
        serde_json::to_value(&again).unwrap()
    );

    // The evaluation compares the two on every date, and the ledger counts the trials.
    let evaluated = evaluate(&h.market, s).unwrap();
    assert_eq!(evaluated["committee_vs_quant"]["periods"], 11);
    assert!(evaluated["refused"].as_array().unwrap().len() >= 5);
    let headline = json!({"verdict": evaluated["committee_vs_quant"]["verdict"]});
    let repo = common::root();
    assert_eq!(
        record(&root, &repo, "evaluate", headline.clone()).unwrap(),
        1
    );
    assert_eq!(
        record(&root, &repo, "evaluate", headline.clone()).unwrap(),
        2
    );
    assert_eq!(record(&root, &repo, "backtest", headline).unwrap(), 1);
    let ledger = std::fs::read_to_string(root.join("experiments.jsonl")).unwrap();
    let last: Value = serde_json::from_str(ledger.lines().last().unwrap()).unwrap();
    assert_eq!(last["data_sha256"].as_str().unwrap().len(), 64);
    std::fs::remove_dir_all(&root).unwrap();
}

/// The answers of the SEC and of Yahoo for three companies and the index, kept in `root` for
/// data of six years that ends on `until`; and what `trade data` is asked to build from them.
fn kept_answers(root: &Path, until: &str) -> DataArgs {
    let (raw, sec) = (root.join("raw"), root.join("raw/sec"));
    let since = date_of_day(day_number(until) - (6.0_f64 * 365.25) as i64);
    let prices = |ticker: &str| format!("{ticker}-prices-{since}-{until}.json");
    let mut listed = serde_json::Map::new();
    for (k, ticker) in ["AAA", "BBB", "CCC"].into_iter().enumerate() {
        let row = json!({"cik_str": 1000 + k, "ticker": ticker, "title": ticker});
        listed.insert(k.to_string(), row);
        let (facts, submissions, accessions) = company(ticker, 1.0 + k as f64, 0.12);
        put(&sec, &format!("{ticker}-facts.json"), &facts);
        put(&sec, &format!("{ticker}-submissions.json"), &submissions);
        put(&raw, &prices(ticker), &chart(40.0 + 10.0 * k as f64, 0.06));
        let text = format!(
            "Item 7. Management's Discussion and Analysis {} Item 8. Financial Statements",
            "Sales rose on pricing power. ".repeat(30)
        );
        std::fs::write(sec.join(format!("{}.txt", accessions[2])), text).unwrap();
    }
    put(&sec, "company_tickers.json", &Value::Object(listed));
    put(&raw, &prices("SPY"), &chart(300.0, 0.08));
    DataArgs {
        root: root.to_path_buf(),
        repo: common::root(),
        tickers: ["AAA", "BBB", "CCC"].map(String::from).to_vec(),
        years: 6,
        text_years: 6,
        positions: 2,
        section_chars: 6_000,
        benchmark: "SPY".into(),
        sec_contact: None, // everything is in the cache, so nobody is asked
        refresh: false,
        until: Some(until.into()),
        hosts: Hosts::default(),
    }
}

/// Every file under `folder`, by its path from there, with what it holds.
fn files(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(next) = folders.pop() {
        for entry in std::fs::read_dir(&next).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let name = path.strip_prefix(folder).unwrap().to_path_buf();
                found.insert(name, std::fs::read(&path).unwrap());
            }
        }
    }
    found
}

/// `--refresh` asks the sources again for what changes over time, and deletes nothing to do
/// so. Without a contact the SEC cannot be asked: the build stops, and every kept answer is
/// still there. With sources that have no answer the folder is built from what is kept, the
/// same as without `--refresh`, and the summary names each answer that was not refreshed.
#[tokio::test]
async fn a_refresh_that_fails_leaves_what_was_kept_and_builds_from_it() {
    let root = scratch("refresh");
    let args = kept_answers(&root, "2024-12-31");
    let first = build_root(&args).await.unwrap();
    assert_eq!(first["not_refreshed"], json!({}));
    let market = || std::fs::read(root.join("fixtures/market.json")).unwrap();
    let (built, kept) = (market(), files(&root.join("raw")));
    assert_eq!(
        kept.len(),
        14,
        "three answers a company, its report, the list and the index"
    );

    let nobody_to_say_who_asks = DataArgs {
        refresh: true,
        ..kept_answers(&root, "2024-12-31")
    };
    let stopped = build_root(&nobody_to_say_who_asks).await.unwrap_err();
    assert!(stopped.starts_with("SEC_CONTACT is not set"), "{stopped}");
    assert!(
        files(&root.join("raw")) == kept,
        "a kept answer was lost or changed"
    );

    // Sources that are there and have nothing: every request is answered 404.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let nothing = axum::Router::new().fallback(|| async { axum::http::StatusCode::NOT_FOUND });
    tokio::spawn(async move { axum::serve(listener, nothing).await.unwrap() });
    let unanswered = DataArgs {
        refresh: true,
        sec_contact: Some("a test".into()),
        hosts: Hosts::all_at(&origin),
        ..kept_answers(&root, "2024-12-31")
    };
    let summary = build_root(&unanswered).await.unwrap();
    assert!(
        files(&root.join("raw")) == kept,
        "a kept answer was lost or changed"
    );
    assert!(
        market() == built,
        "the market file is not the one built from what was kept"
    );
    let not_refreshed = summary["not_refreshed"].as_object().unwrap();
    let names: Vec<&str> = not_refreshed.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "AAA-facts.json",
            "AAA-prices-2019-01-01-2024-12-31.json",
            "AAA-submissions.json",
            "BBB-facts.json",
            "BBB-prices-2019-01-01-2024-12-31.json",
            "BBB-submissions.json",
            "CCC-facts.json",
            "CCC-prices-2019-01-01-2024-12-31.json",
            "CCC-submissions.json",
            "SPY-prices-2019-01-01-2024-12-31.json",
            "company_tickers.json",
        ]
    );
    let why = not_refreshed["company_tickers.json"].as_str().unwrap();
    assert_eq!(
        why,
        format!("fetch_failed:404:{origin}/files/company_tickers.json")
    );
    // The run's own record says the same, for whoever reads the folder later.
    let run = std::fs::read_to_string(root.join("run.json")).unwrap();
    let run: Value = serde_json::from_str(&run).unwrap();
    assert_eq!(run["not_refreshed"], summary["not_refreshed"]);
    std::fs::remove_dir_all(&root).unwrap();
}

/// A folder's strategy is the repository's with the folder's dates and size, written again
/// on every build. Built again untouched it is simply replaced; changed by hand in between,
/// the changed file is kept beside the new one and the build says where.
#[tokio::test]
async fn a_strategy_changed_by_hand_is_kept_when_the_folder_is_built_again() {
    let root = scratch("strategy");
    let build = || async {
        build_root(&kept_answers(&root, "2024-12-31"))
            .await
            .unwrap()
    };
    assert_eq!(build().await["edited_strategy_kept_as"], Value::Null);
    let path = root.join("config/strategy.toml");
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains("written again every time the folder is built"));
    assert_eq!(build().await["edited_strategy_kept_as"], Value::Null);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), written);

    let mine = written.replace("top_n = 2", "top_n = 3");
    assert_ne!(mine, written);
    std::fs::write(&path, &mine).unwrap();
    let rebuilt = build().await;
    let kept = PathBuf::from(rebuilt["edited_strategy_kept_as"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), mine);
    assert_eq!(kept.parent(), path.parent());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), written);
    assert_eq!(
        trade_server::Strategy::load(&path).unwrap().backtest.top_n,
        2
    );
    // Nothing more to keep the next time.
    assert_eq!(build().await["edited_strategy_kept_as"], Value::Null);
    std::fs::remove_dir_all(&root).unwrap();
}

/// Data that ends in the past holds no report filed after its last day, though the SEC's
/// answer, asked for today, lists it; and nobody is asked for that report's text.
#[tokio::test]
async fn data_that_ends_in_the_past_holds_no_later_report() {
    let root = scratch("past");
    let (raw, sec) = (root.join("raw"), root.join("raw/sec"));
    // The FY2023 reports were filed on 2024-02-15, after this last day.
    let until = "2024-02-01";
    let since = date_of_day(day_number(until) - (6.0_f64 * 365.25) as i64);
    let prices = |ticker: &str| format!("{ticker}-prices-{since}-{until}.json");
    let mut listed = serde_json::Map::new();
    for (k, ticker) in ["AAA", "BBB", "CCC"].into_iter().enumerate() {
        let row = json!({"cik_str": 1000 + k, "ticker": ticker, "title": ticker});
        listed.insert(k.to_string(), row);
        let (facts, submissions, accessions) = company(ticker, 1.0 + k as f64, 0.12);
        put(&sec, &format!("{ticker}-facts.json"), &facts);
        put(&sec, &format!("{ticker}-submissions.json"), &submissions);
        put(&raw, &prices(ticker), &chart(40.0 + 10.0 * k as f64, 0.06));
        let text = format!(
            "Item 7. Management's Discussion and Analysis {} Item 8. Financial Statements",
            "Sales rose on pricing power. ".repeat(30)
        );
        std::fs::write(sec.join(format!("{}.txt", accessions[1])), text).unwrap();
    }
    put(&sec, "company_tickers.json", &Value::Object(listed));
    put(&raw, &prices("SPY"), &chart(300.0, 0.08));

    let summary = build_root(&DataArgs {
        root: root.clone(),
        repo: common::root(),
        tickers: ["AAA", "BBB", "CCC"].map(String::from).to_vec(),
        years: 6,
        text_years: 6,
        positions: 2,
        section_chars: 6_000,
        benchmark: "SPY".into(),
        sec_contact: None,
        refresh: false,
        hosts: trade_adapters::Hosts::default(),
        until: Some(until.into()),
    })
    .await
    .unwrap();
    assert_eq!(summary["annual_reports"], 6);
    let notes = summary["notes"].to_string();
    assert!(!notes.contains("FY2023"), "{notes}");
    let market = std::fs::read_to_string(root.join("fixtures/market.json")).unwrap();
    assert!(market.contains("AAA-2022") && !market.contains("AAA-2023"));
    std::fs::remove_dir_all(&root).unwrap();
}

/// A company that reorganized under a new registrant keeps the annual reports it filed under
/// the old one, for the years before the new one's first. The SEC lists the ticker under the
/// new registrant only.
#[tokio::test]
async fn reports_filed_under_a_predecessor_registrant_are_kept() {
    let root = scratch("predecessor");
    let (raw, sec) = (root.join("raw"), root.join("raw/sec"));
    let until = "2024-12-31";
    let since = date_of_day(day_number(until) - (6.0_f64 * 365.25) as i64);
    let prices = |ticker: &str| format!("{ticker}-prices-{since}-{until}.json");
    let mut listed = serde_json::Map::new();
    for (k, ticker) in ["AAA", "BBB", "XOM"].into_iter().enumerate() {
        let row = json!({"cik_str": 1000 + k, "ticker": ticker, "title": ticker});
        listed.insert(k.to_string(), row);
        put(&raw, &prices(ticker), &chart(50.0 + 10.0 * k as f64, 0.05));
    }
    for ticker in ["AAA", "BBB"] {
        let (facts, submissions, _) = company(ticker, 1.0, 0.12);
        put(&sec, &format!("{ticker}-facts.json"), &facts);
        put(&sec, &format!("{ticker}-submissions.json"), &submissions);
    }
    // The old registrant filed for 2021 to 2023; the new one only for 2023, the same year.
    let (old_facts, old_submissions, _) = company("XOM", 2.0, 0.10);
    put(&sec, "XOM-34088-facts.json", &old_facts);
    put(&sec, "XOM-34088-submissions.json", &old_submissions);
    let (facts, mut submissions, _) = company("XOMH", 2.0, 0.10);
    let recent = &mut submissions["filings"]["recent"];
    for column in [
        "form",
        "accessionNumber",
        "filingDate",
        "reportDate",
        "primaryDocument",
    ] {
        recent[column].as_array_mut().unwrap().drain(..2);
    }
    put(&sec, "XOM-facts.json", &facts);
    put(&sec, "XOM-submissions.json", &submissions);
    put(&sec, "company_tickers.json", &Value::Object(listed));
    put(&raw, &prices("SPY"), &chart(300.0, 0.08));

    let summary = build_root(&DataArgs {
        root: root.clone(),
        repo: common::root(),
        tickers: ["AAA", "BBB", "XOM"].map(String::from).to_vec(),
        years: 6,
        text_years: 6,
        positions: 2,
        section_chars: 6_000,
        benchmark: "SPY".into(),
        sec_contact: None,
        refresh: false,
        hosts: trade_adapters::Hosts::default(),
        until: Some(until.into()),
    })
    .await
    .unwrap();
    assert_eq!(summary["securities"], 3);
    let path = root.join("fixtures/market.json");
    let market: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut records: Vec<&str> = market["financials"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["ticker"] == "XOM")
        .map(|f| f["record_id"].as_str().unwrap())
        .collect();
    records.sort();
    assert_eq!(records, ["XOM-2021", "XOM-2022", "XOMH-2023"]);
    let notes = summary["notes"]["XOM"].to_string();
    let named = "FY2021 to FY2022: reports of the predecessor XOM Corporation (CIK 34088)";
    assert!(notes.contains(named), "{notes}");
    std::fs::remove_dir_all(&root).unwrap();
}
