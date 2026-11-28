//! `trade data`: build a folder of real market data that every other command runs on with
//! `--root`. Annual reports come from SEC EDGAR as they were filed, prices from Yahoo.
//!
//! The folder holds `fixtures/market.json` (the market file), `config/strategy.toml` (the
//! repository's strategy with this data's rebalance dates), links to the repository's task
//! types and prompts, `run.json` (the dates and what every number rests on) and `raw/` (what
//! the sources answered, so a rerun does not ask again).

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use trade_adapters::{Sources, build_dataset};
use trade_core::date_of_day;

/// Fifty large United States companies across industries, all listed today. Banks and
/// insurers are left out: the factor model's ratios do not describe them.
pub const DEFAULT_TICKERS: &str = "AAPL,MSFT,GOOGL,IBM,INTC,CSCO,ORCL,TXN,QCOM,ADBE,\
    JNJ,PFE,MRK,ABT,LLY,AMGN,MDT,BMY,XOM,CVX,COP,SLB,KO,PEP,PG,CL,MO,GIS,KMB,\
    CAT,DE,HON,MMM,EMR,GD,UPS,UNP,WMT,HD,MCD,NKE,TGT,LOW,SBUX,T,VZ,DIS,CMCSA,DUK,SO";

pub struct DataArgs {
    /// The folder to write. Never the repository itself.
    pub root: PathBuf,
    /// The repository: its strategy, task types, prompts and starting calibration are used.
    pub repo: PathBuf,
    pub tickers: Vec<String>,
    pub years: u32,
    pub positions: usize,
    /// The length each section of a 10-K is cut to.
    pub section_chars: usize,
    /// A broad index, for each company's cost of capital.
    pub benchmark: String,
    /// Who the SEC should see asking; see `trade_adapters::SecClient`.
    pub sec_contact: Option<String>,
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
    let mut set = |table: &str, key: &str, value: toml::Value| {
        if let Some(toml::Value::Table(table)) = strategy.get_mut(table) {
            table.insert(key.into(), value);
        }
    };
    set("research", "audit_tickers", toml::Value::Array(vec![]));
    set("research", "max_positions", (positions as i64).into());
    set("backtest", "top_n", (positions as i64).into());
    let body = toml::to_string(&strategy).map_err(|e| e.to_string())?;
    Ok(format!(
        "# Written by `trade data` from the repository's config/strategy.toml, with this \
         data's\n# rebalance dates. Edit it to try other settings on this data.\n\n{body}"
    ))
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
    let today = (seconds / 86_400) as i64;
    let (since, until) = (
        date_of_day(today - (f64::from(args.years) * 365.25) as i64),
        date_of_day(today),
    );
    let sources = Sources::new(args.root.join("raw"), args.sec_contact.clone())?;
    let listed = sources.listed().await?;
    let benchmark = sources.prices(&args.benchmark, &since, &until).await?;

    let mut companies = Vec::new();
    let mut unlisted = Vec::new();
    for ticker in &args.tickers {
        let Some(cik) = listed.get(ticker) else {
            unlisted.push(ticker.clone());
            continue;
        };
        eprintln!("reading {ticker}");
        companies.push(
            sources
                .company(ticker, *cik, &since, &until, args.section_chars)
                .await?,
        );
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
    let (market, run) = (&built.market, &built.run);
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
    let pretty = serde_json::to_string_pretty(run).map_err(|e| e.to_string())?;
    write(&args.root.join("run.json"), &pretty)?;
    write(
        &args.root.join("config/strategy.toml"),
        &strategy_for(&args.repo, &run["rebalance_dates"], args.positions)?,
    )?;
    for shared in ["config/task_types", "prompts"] {
        let (link, target) = (args.root.join(shared), args.repo.join(shared));
        if !link.exists() {
            let target = target
                .canonicalize()
                .map_err(|e| format!("{}: {e}", target.display()))?;
            std::os::unix::fs::symlink(&target, &link)
                .map_err(|e| format!("{}: {e}", link.display()))?;
        }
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
        "notes": run["notes"],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(made.research.audit_tickers.is_empty());
        // The specialists, the committee and the factors are the repository's.
        assert_eq!(made.specialists, base.specialists);
        assert_eq!(made.factors, base.factors);
        assert_eq!(made.backtest.one_way_cost, base.backtest.one_way_cost);
    }

    #[tokio::test]
    async fn data_is_never_written_into_the_repository() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let args = DataArgs {
            root: repo.clone(),
            repo,
            tickers: vec![],
            years: 1,
            positions: 3,
            section_chars: 100,
            benchmark: "SPY".into(),
            sec_contact: None,
        };
        let err = build_root(&args).await.unwrap_err();
        assert!(
            err.starts_with("refusing to write data into the repository"),
            "{err}"
        );
    }
}
