//! `trade data`: build a folder of real market data that every other command runs on with
//! `--root`. Annual reports come from SEC EDGAR as they were filed, prices from Yahoo.
//!
//! The folder holds `fixtures/market.json` (the market file), `config/strategy.toml` (the
//! repository's strategy with this data's rebalance dates), links to the repository's task
//! types and prompts, `run.json` (the dates and what every number rests on) and `raw/` (what
//! the sources answered, so a rerun does not ask again).

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{Value, json};
use trade_adapters::{Sources, build_dataset, last_closed_session};
use trade_core::{AsOfDate, date_of_day, day_number};

/// Fifty large United States companies across industries, all listed today. Banks and
/// insurers are left out: the factor model's ratios do not describe them.
pub const DEFAULT_TICKERS: &str = "AAPL,MSFT,GOOGL,IBM,INTC,CSCO,ORCL,TXN,QCOM,ADBE,\
    JNJ,PFE,MRK,ABT,LLY,AMGN,MDT,BMY,XOM,CVX,COP,SLB,KO,PEP,PG,CL,MO,GIS,KMB,\
    CAT,DE,HON,MMM,EMR,GD,UPS,UNP,WMT,HD,MCD,NKE,TGT,LOW,SBUX,T,VZ,DIS,CMCSA,DUK,SO";

/// The broad index: each company's cost of capital is measured against it, and so is every
/// forward record.
pub const BENCHMARK: &str = "SPY";

pub struct DataArgs {
    /// The folder to write. Never the repository itself.
    pub root: PathBuf,
    /// The repository: its strategy, task types, prompts and starting calibration are used.
    pub repo: PathBuf,
    pub tickers: Vec<String>,
    pub years: u32,
    /// Years of 10-K text, counted back like `years`. The text effect can be tested only
    /// over the years that have text, so this is normally `years`.
    pub text_years: u32,
    pub positions: usize,
    /// The length each section of a 10-K is cut to.
    pub section_chars: usize,
    /// A broad index, for each company's cost of capital.
    pub benchmark: String,
    /// Who the SEC should see asking; see `trade_adapters::SecClient`.
    pub sec_contact: Option<String>,
    /// Ask again for what changes over time (the SEC's list of tickers, each company's
    /// facts and filings list, and prices) instead of using the cache. 10-K texts never
    /// change and stay cached.
    pub refresh: bool,
    /// The last day of data: the last day whose trading is over, or this earlier day.
    pub until: Option<String>,
}

/// Forget the cached answers that change over time; see `DataArgs::refresh`.
fn forget_changing_answers(raw: &Path) -> Result<usize, String> {
    let mut forgotten = 0;
    for folder in [raw.to_path_buf(), raw.join("sec")] {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let changes = name == "company_tickers.json"
                || name.ends_with("-facts.json")
                || (name.ends_with("-submissions.json") && !name.starts_with("CIK"))
                || name.contains("-prices-");
            if changes {
                std::fs::remove_file(entry.path()).map_err(|e| format!("{name}: {e}"))?;
                forgotten += 1;
            }
        }
    }
    Ok(forgotten)
}

fn write(path: &Path, content: &str) -> Result<(), String> {
    std::fs::write(path, content).map_err(|e| format!("{}: {e}", path.display()))
}

/// The repository's strategy with this data's dates and portfolio size.
fn strategy_for(repo: &Path, dates: &Value, positions: usize) -> Result<String, String> {
    let path = repo.join("config/strategy.toml");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut strategy: toml::Table = text
        .parse()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let dates: Vec<toml::Value> = dates
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| Some(toml::Value::from(d.as_str()?)))
        .collect();
    strategy.insert("rebalance_dates".into(), dates.into());
    // Only securities the specialists examined may be held, so they examine at least
    // twice as many as the portfolio holds.
    let examined = strategy
        .get("research")
        .and_then(|r| r.get("max_candidates"))
        .and_then(toml::Value::as_integer)
        .unwrap_or(0)
        .max(2 * positions as i64);
    let mut set = |table: &str, key: &str, value: toml::Value| {
        if let Some(toml::Value::Table(table)) = strategy.get_mut(table) {
            table.insert(key.into(), value);
        }
    };
    set("research", "audit_tickers", toml::Value::Array(vec![]));
    set("research", "max_positions", (positions as i64).into());
    set("research", "max_candidates", examined.into());
    set("backtest", "top_n", (positions as i64).into());
    let body = toml::to_string(&strategy).map_err(|e| e.to_string())?;
    Ok(format!(
        "# Written by `trade data` from the repository's config/strategy.toml, with this \
         data's\n# rebalance dates. Edit it to try other settings on this data.\n\n{body}"
    ))
}

/// `target` made available at `link`: a symbolic link, or a copy where the disk takes no
/// links (Google Drive in Colab). A copy is made again on every run, so it follows the
/// repository.
fn share(target: &Path, link: &Path) -> Result<(), String> {
    if link.is_symlink() {
        return Ok(());
    }
    if !link.exists() && std::os::unix::fs::symlink(target, link).is_ok() {
        return Ok(());
    }
    copy_folder(target, link)
}

fn copy_folder(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    let entries = std::fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let (source, copy) = (entry.path(), to.join(entry.file_name()));
        if source.is_dir() {
            copy_folder(&source, &copy)?;
        } else {
            std::fs::copy(&source, &copy).map_err(|e| format!("{}: {e}", copy.display()))?;
        }
    }
    Ok(())
}

/// Fetch, build and write. Returns a summary: what was written and every note.
pub async fn build_root(args: &DataArgs) -> Result<Value, String> {
    if args.root.join("Cargo.toml").exists() {
        return Err("refusing to write data into the repository; give --root a new folder".into());
    }
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    // A day still trading has no close yet, so the data never ends later than the last day
    // that has. The dates, and with them the names of the cached prices, then stay the
    // same until a new day closes: not across midnight, and not over a weekend.
    let closed = last_closed_session(seconds);
    let last = match &args.until {
        Some(day) => {
            let asked = day_number(AsOfDate::new(day.as_str()).map_err(|e| e.0)?.as_str());
            if asked > closed {
                eprintln!(
                    "{day} has not closed: the data ends on {}",
                    date_of_day(closed)
                );
            }
            asked.min(closed)
        }
        None => closed,
    };
    let back = |years: u32| date_of_day(last - (f64::from(years) * 365.25) as i64);
    let (since, text_since, until) = (back(args.years), back(args.text_years), date_of_day(last));
    let raw = args.root.join("raw");
    if args.refresh {
        eprintln!("forgot {} cached answers", forget_changing_answers(&raw)?);
    }
    let sources = Sources::new(raw, args.sec_contact.clone())?;
    let listed = sources.listed().await?;
    let mut failed = serde_json::Map::new();
    // Without the index each company's cost of capital uses a beta of 1: noted, not fatal.
    let benchmark = match sources.prices(&args.benchmark, &since, &until).await {
        Ok(prices) => prices,
        Err(why) if why.starts_with("refused:") => return Err(why),
        Err(why) => {
            failed.insert(args.benchmark.clone(), json!(why));
            Default::default()
        }
    };

    let mut companies = Vec::new();
    let mut unlisted = Vec::new();
    for ticker in &args.tickers {
        let Some(cik) = listed.get(ticker) else {
            unlisted.push(ticker.clone());
            continue;
        };
        eprintln!("reading {ticker}");
        let range = (since.as_str(), text_since.as_str(), until.as_str());
        match sources
            .company(ticker, *cik, range, args.section_chars)
            .await
        {
            Ok(company) => companies.push(company),
            // The SEC refusing us is not one company's problem: stop.
            Err(why) if why.starts_with("refused:") => return Err(why),
            Err(why) => {
                failed.insert(ticker.clone(), json!(why));
            }
        }
    }
    let fixture = args.repo.join("fixtures/market.json");
    let calibration: Value = std::fs::read_to_string(&fixture)
        .map_err(|e| format!("{}: {e}", fixture.display()))
        .and_then(|text| serde_json::from_str(&text).map_err(|e| e.to_string()))?;
    let quarters = (args.years * 4) as usize;
    let built = build_dataset(
        &companies,
        &benchmark,
        &calibration["agent_calibration"],
        quarters,
    );
    let (market, mut run) = (&built.market, built.run.clone());
    run["failed"] = Value::Object(failed);
    run["text_from"] = json!(text_since);
    let count = |table: &str| market[table].as_array().map_or(0, Vec::len);
    let dates = run["rebalance_dates"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if count("securities") < 3 || dates.len() < 2 {
        return Err(format!("not enough usable data: {}", run["notes"]));
    }

    for folder in ["fixtures", "config"] {
        let path = args.root.join(folder);
        std::fs::create_dir_all(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    write(&args.root.join("fixtures/market.json"), &market.to_string())?;
    let pretty = serde_json::to_string_pretty(&run).map_err(|e| e.to_string())?;
    write(&args.root.join("run.json"), &pretty)?;
    write(
        &args.root.join("config/strategy.toml"),
        &strategy_for(&args.repo, &run["rebalance_dates"], args.positions)?,
    )?;
    for shared in ["config/task_types", "prompts"] {
        let target = args.repo.join(shared);
        let target = target
            .canonicalize()
            .map_err(|e| format!("{}: {e}", target.display()))?;
        share(&target, &args.root.join(shared))?;
    }
    Ok(json!({
        "root": args.root,
        "securities": count("securities"),
        "annual_reports": count("financials"),
        "texts": count("filings"),
        "holding_periods": dates.len() - 1,
        "from": dates.first(),
        "to": dates.last(),
        "not_listed_by_the_sec": unlisted,
        "failed": run["failed"],
        "notes": run["notes"],
    }))
}

pub struct TextArgs {
    /// The folder to write. Never the repository itself.
    pub root: PathBuf,
    /// The repository: its strategy, task types and prompts are used.
    pub repo: PathBuf,
    /// The reports wanted, one JSON object a line.
    pub list: PathBuf,
    pub section_chars: usize,
    pub sec_contact: Option<String>,
}

/// One line of the list: a 10-K by its company's SEC number and its accession number. What
/// else the line holds (a name, why the report was chosen) is for people.
#[derive(Debug, Deserialize)]
struct Wanted {
    cik: u64,
    accession: String,
}

/// `trade texts`: a folder holding the text of the 10-Ks a list names and nothing else, for
/// `read-check --root`. Each listed report comes with a report of the same company some
/// years away to hold against it. There are no prices and no figures, so nothing but
/// `read-check` can run on the folder.
pub async fn build_texts(args: &TextArgs) -> Result<Value, String> {
    if args.root.join("Cargo.toml").exists() {
        return Err("refusing to write data into the repository; give --root a new folder".into());
    }
    let named = |e: &dyn std::fmt::Display| format!("{}: {e}", args.list.display());
    let list = std::fs::read_to_string(&args.list).map_err(|e| named(&e))?;
    let wanted: Vec<Wanted> = (list.lines().filter(|line| !line.trim().is_empty()))
        .map(|line| serde_json::from_str(line).map_err(|e| named(&e)))
        .collect::<Result<_, _>>()?;
    let sources = Sources::new(args.root.join("raw"), args.sec_contact.clone())?;
    let (mut companies, mut rows) = (Vec::new(), Vec::new());
    let mut failed = serde_json::Map::new();
    for want in &wanted {
        eprintln!("reading {}", want.accession);
        let read = sources.texts(want.cik, &want.accession, args.section_chars);
        match read.await {
            Ok((about, texts)) => {
                companies.push(about);
                rows.extend(texts);
            }
            // Refused, or nobody to say who is asking: not one report's problem. Stop.
            Err(why) if why.starts_with("refused:") || why.starts_with("SEC_CONTACT") => {
                return Err(why);
            }
            Err(why) => {
                failed.insert(want.accession.clone(), json!(why));
            }
        }
    }
    let reports = |role: &str| -> usize {
        let of = |c: &Value| {
            c["reports"].as_array().map_or(0, |r| {
                r.iter().filter(|report| report["role"] == role).count()
            })
        };
        companies.iter().map(of).sum()
    };
    let summary = json!({
        "root": args.root,
        "listed": wanted.len(),
        "reports": reports("event"),
        "held_against_them": reports("control"),
        "texts": rows.len(),
        "failed": failed,
    });
    for folder in ["fixtures", "config"] {
        let path = args.root.join(folder);
        std::fs::create_dir_all(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let market = json!({
        "securities": [], "financials": [], "prices": [], "filings": rows,
        "assumptions": [
            "texts_only:no_prices_and_no_figures",
            "selection:reports_listed_for_what_went_wrong_each_with_one_of_the_same_company_years_away",
        ],
    });
    write(&args.root.join("fixtures/market.json"), &market.to_string())?;
    let run = json!({"companies": companies, "failed": summary["failed"]});
    let pretty = serde_json::to_string_pretty(&run).map_err(|e| e.to_string())?;
    write(&args.root.join("run.json"), &pretty)?;
    let strategy = args.repo.join("config/strategy.toml");
    std::fs::copy(&strategy, args.root.join("config/strategy.toml"))
        .map_err(|e| format!("{}: {e}", strategy.display()))?;
    for shared in ["config/task_types", "prompts"] {
        let target = args.repo.join(shared);
        let target = target
            .canonicalize()
            .map_err(|e| format!("{}: {e}", target.display()))?;
        share(&target, &args.root.join(shared))?;
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use trade_adapters::FixtureMarket;

    #[test]
    fn the_strategy_for_a_data_folder_keeps_everything_but_dates_and_size() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let dates = json!(["2024-03-28", "2024-06-28", "2024-09-30"]);
        let text = strategy_for(&repo, &dates, 10).unwrap();
        let path = std::env::temp_dir().join(format!("strategy-{}.toml", std::process::id()));
        std::fs::write(&path, text).unwrap();
        let (made, base) = (
            crate::Strategy::load(&path).unwrap(),
            crate::Strategy::load(repo.join("config/strategy.toml")).unwrap(),
        );
        std::fs::remove_file(&path).unwrap();
        let listed: Vec<&str> = made.rebalance_dates.iter().map(|d| d.as_str()).collect();
        assert_eq!(listed, ["2024-03-28", "2024-06-28", "2024-09-30"]);
        assert_eq!((made.research.max_positions, made.backtest.top_n), (10, 10));
        assert_eq!(made.research.max_candidates, 20);
        assert!(made.research.audit_tickers.is_empty());
        // The specialists, the committee and the factors are the repository's.
        assert_eq!(made.specialists, base.specialists);
        assert_eq!(made.factors, base.factors);
        assert_eq!(made.backtest.one_way_cost, base.backtest.one_way_cost);
    }

    /// Where a folder (not a link) is already in place, as on a disk that takes no links,
    /// it is filled with a fresh copy.
    #[test]
    fn a_shared_folder_is_copied_where_it_cannot_be_linked() {
        let scratch = std::env::temp_dir().join(format!("share-{}", std::process::id()));
        let (target, link) = (scratch.join("target"), scratch.join("link"));
        std::fs::create_dir_all(target.join("inner")).unwrap();
        std::fs::write(target.join("a.toml"), "new").unwrap();
        std::fs::write(target.join("inner/b.md"), "deep").unwrap();
        std::fs::create_dir_all(&link).unwrap();
        std::fs::write(link.join("a.toml"), "old").unwrap();
        share(&target, &link).unwrap();
        assert_eq!(std::fs::read_to_string(link.join("a.toml")).unwrap(), "new");
        assert_eq!(
            std::fs::read_to_string(link.join("inner/b.md")).unwrap(),
            "deep"
        );
        // Where nothing is in place, a link is made.
        let fresh = scratch.join("fresh");
        share(&target, &fresh).unwrap();
        assert!(fresh.is_symlink());
        std::fs::remove_dir_all(&scratch).unwrap();
    }

    /// A folder of texts is built from a list: each listed report and one of the same
    /// company three years away, with no prices and no figures. It loads as a market file
    /// whose reports `read-check` can read. From the cache nobody is asked; with nothing
    /// cached and nobody to say who is asking, it stops.
    #[tokio::test]
    async fn a_folder_of_texts_holds_the_listed_reports_and_ones_to_hold_against_them() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let root = std::env::temp_dir().join(format!("texts-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sec = root.join("raw/sec");
        std::fs::create_dir_all(&sec).unwrap();
        let list = root.join("list.jsonl");
        let line = r#"{"cik": 7, "accession": "0000000007-20-000001", "name": "Widget Co"}"#;
        std::fs::write(&list, format!("{line}\n\n")).unwrap();
        let args = TextArgs {
            root: root.clone(),
            repo: repo.clone(),
            list,
            section_chars: 3_000,
            sec_contact: None,
        };
        let err = build_texts(&args).await.unwrap_err();
        assert!(err.starts_with("SEC_CONTACT is not set"), "{err}");

        let filed = json!({"name": "Widget Co", "tickers": [], "filings": {"recent": {
            "form": ["10-K", "10-K", "10-K"],
            "accessionNumber": [
                "0000000007-20-000001", "0000000007-18-000001", "0000000007-17-000001",
            ],
            "filingDate": ["2020-02-20", "2018-02-20", "2017-02-20"],
            "reportDate": ["2019-12-31", "2017-12-31", "2016-12-31"],
            "primaryDocument": ["a19.htm", "a17.htm", "a16.htm"],
        }}});
        std::fs::write(sec.join("filer-7-submissions.json"), filed.to_string()).unwrap();
        let report = |controls: &str| {
            format!(
                "PART I Item 1. Business {}Item 1A. Risk Factors {}Item 1B. Unresolved Staff \
                 Comments None. Item 7. Management\u{2019}s Discussion and Analysis {}Item 7A. \
                 Market Risk Little. Item 9A. Controls and Procedures {}Item 9B. Other Information",
                "We make widgets and sell them. ".repeat(40),
                "Demand may fall. ".repeat(60),
                "Sales rose. ".repeat(80),
                controls.repeat(20),
            )
        };
        let weak = report("We identified a material weakness in internal control. ");
        std::fs::write(sec.join("0000000007-20-000001.txt"), weak).unwrap();
        let sound = report("Internal control was effective. ");
        std::fs::write(sec.join("0000000007-17-000001.txt"), sound).unwrap();

        let summary = build_texts(&args).await.unwrap();
        assert_eq!(
            (
                &summary["listed"],
                &summary["reports"],
                &summary["held_against_them"]
            ),
            (&json!(1), &json!(1), &json!(1))
        );
        assert_eq!(summary["failed"], json!({}));
        let market = FixtureMarket::load(root.join("fixtures/market.json")).unwrap();
        let reports = market.reports(&["SEC_EDGAR_10K".to_string()]).unwrap();
        // Oldest first: the report of FY2016 is held against the listed one of FY2019.
        let ids =
            |k: usize| -> Vec<&str> { reports[k].iter().map(|f| f.record_id.as_str()).collect() };
        assert_eq!(reports.len(), 2);
        assert!(
            ids(0).contains(&"0000000007-17-000001:controls"),
            "{:?}",
            ids(0)
        );
        assert!(
            ids(1).contains(&"0000000007-20-000001:controls"),
            "{:?}",
            ids(1)
        );
        let weak = reports[1].iter().find(|f| f.section == "controls").unwrap();
        assert!(weak.says("material weakness") && weak.ticker == "CIK7");
        let run: Value =
            serde_json::from_str(&std::fs::read_to_string(root.join("run.json")).unwrap()).unwrap();
        assert_eq!(run["companies"][0]["reports"][1]["role"], "control");
        assert!(root.join("config/strategy.toml").exists() && root.join("prompts").exists());

        // A report that is not one of the company's 10-Ks is said, not fatal; the repository
        // is never written into.
        std::fs::write(
            &args.list,
            r#"{"cik": 7, "accession": "0000000007-21-000009"}"#,
        )
        .unwrap();
        let missing = build_texts(&args).await.unwrap();
        assert!(
            missing["failed"]["0000000007-21-000009"]
                .as_str()
                .unwrap()
                .starts_with("not_an_annual_report_of_this_company"),
            "{missing}"
        );
        let inside = TextArgs {
            root: repo.clone(),
            ..args
        };
        assert!(
            build_texts(&inside)
                .await
                .unwrap_err()
                .starts_with("refusing")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn data_is_never_written_into_the_repository() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let args = DataArgs {
            root: repo.clone(),
            repo,
            tickers: vec![],
            years: 1,
            text_years: 1,
            positions: 3,
            section_chars: 100,
            benchmark: "SPY".into(),
            sec_contact: None,
            refresh: false,
            until: None,
        };
        let err = build_root(&args).await.unwrap_err();
        assert!(
            err.starts_with("refusing to write data into the repository"),
            "{err}"
        );
    }
}
