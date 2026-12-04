#![forbid(unsafe_code)]
//! Command line: `trade <serve|agent|backtest|evaluate|research|track|read-check> [--db URL]
//! [--root DIR] [--as-of DATE] [--addr HOST:PORT] [--dev] [--auto-advance] [--model-url URL]
//! [--model NAME] [--reader-model NAME] [--reader-replies DIR] [--reader-concurrency N]
//! [--reports N] [--specialist NAME] [--passages] [--approve-as NAME]`, `trade data --root DIR [--as-of DATE] [--tickers A,B,C] [--years N]
//! [--text-years N] [--positions N] [--refresh]`, `trade forward --root DIR` with the options
//! of `data` and of `research`, `trade texts --root DIR --filings FILE`, `trade
//! <label-sheet|label-enter|label-check> --root DIR [--sheet PATH] [--first-row N]
//! [--answers FILE] [--by NAME] [--revise] [--pin]`, and `trade changes --root DIR --ticker T
//! [--as-of DATE]`.
//!
//! `serve` and `agent` use a model behind an OpenAI-compatible API when `--model-url` and
//! `--model` are given (or `AITRADER_MODEL_URL` and `AITRADER_MODEL`; `AITRADER_MODEL_API_KEY`
//! is sent if set). Without one, ACT follows fixed rules. Each reply is booked at
//! `AITRADER_MODEL_USD_PER_MTOK_IN` and `AITRADER_MODEL_USD_PER_MTOK_OUT` (dollars per million
//! prompt and completion tokens) plus `AITRADER_MODEL_USD_PER_HOUR` (dollars per hour of reply
//! time, for a model you run yourself); unset, it costs nothing. `backtest` and `evaluate`
//! never use a model.
//!
//! `serve --auto-advance` advances every running task by itself, within two seconds of its
//! being framed, of a person's decision, or of a deadline that sends it back to work.
//! Without it a task waits until someone calls `POST /v1/tasks/{id}/advance`, and that
//! wait counts as working time.
//!
//! `--reader-model NAME` (at `--model-url`) reads the filings for the specialists of a task
//! type that asks for it, the research-only one: `serve`, `research` and `read-check` take
//! it. Its replies are kept in the data folder's `readings.jsonl`, so a filing is read once
//! per model and prompt; on the repository's demo data they are kept in memory only.
//! `read-check` measures how well the keywords and that model read, against the labels in
//! `fixtures/reading_labels.jsonl`, and lists what nobody has labelled yet.
//! `--reader-replies DIR` is for a reader that is not a server, such as a person or an
//! agent: each prompt is left in DIR as `<key>.prompt.txt`, the reading waits, and a reply
//! written there as `<key>.reply.json` is read on the next run.
//! `--reader-concurrency N` asks for N replies at once instead of one: for a model server
//! that answers several together (Ollama with `OLLAMA_NUM_PARALLEL`, or a hosted API). The
//! readings come out the same; a server asked for more than it answers together makes the
//! rest wait.
//!
//! `evaluate` compares the quant screen alone with the committee on the strategy's dates
//! and says what this sample can and cannot show; with `--root` it also writes the run to
//! that folder's ledger (`experiments.jsonl`), as `backtest` does.
//!
//! `research` runs a research-only task and prints its report; nothing is drafted or
//! placed. Without `--as-of` it researches the last day the data has, and with `--root` it
//! adds the report's selection and scores to the ledger: dated before anyone knows what
//! comes next, these lines are the forward record. Read by a model, the line holds the
//! keywords' selection and scores beside the model's.
//!
//! A research line also says what it rests on: the last day of the data, the task type's
//! version, who read for each specialist and how many readings fell back to the keywords,
//! the quant screen's own selection and the companies it chose from, and what the run took.
//!
//! `track --root DIR` settles every research line of that folder's ledger at the horizons
//! the strategy sets (`[track] horizons_days`), against the daily prices the folder keeps:
//! what each selection earned net of the cost of buying, against the index over the same
//! two days, and where the model's reading and the keywords' held different names. A
//! horizon that has not closed is `pending`; a holding without a price is named.
//!
//! `forward --root DIR` does one period in one go: `data` up to the last day that has
//! closed, `research` on that day unless the ledger has it already, then `track`. Prices
//! need nobody's leave; new annual reports are only looked for with `--refresh`, which needs
//! `SEC_CONTACT`. With `--reader-model`, readings the model made before come from the
//! folder's cache whether or not the model can be reached; a report it has not read and
//! cannot read now goes to the keywords and is counted in the line.
//!
//! `read-check --reports N` reads that many reports instead of 40, and `--specialist NAME`
//! reads and scores for that specialist alone. `--passages` checks the reading of the
//! passages found by search in the rest of each report, apart from the sections: they are
//! read in a call of their own, for the items a report is vetoed for, and count for nothing
//! in `research` until they pass here.
//!
//! `data` builds a folder of real market data for `--root`: annual reports from SEC EDGAR
//! and prices from Yahoo. The SEC asks who is calling, so `SEC_CONTACT` must be set to a name
//! and an email address; it is sent to sec.gov and kept nowhere. The data ends with the last
//! day whose trading is over, or on `--as-of` when that is earlier. Prices are kept under
//! the dates asked for, so they are asked for again only once another day has closed.
//!
//! `texts` builds a folder with only the text of the 10-Ks listed in FILE (one JSON object a
//! line, with `cik` and `accession`), each with a report of the same company some years
//! away. It is for `read-check` on reports of companies the strategy does not trade.
//!
//! `label-sheet --sheet PATH` takes the options of `read-check` and writes what nobody has
//! judged yet as a sheet for a person, `PATH.md`, with its rows in `PATH.json`: the pairs a
//! reader reports and, with `--passages`, every item whose words are in a report's
//! passages, so that those are judged before a model reads them. The sheet shows the text
//! and what each item means, not who reported a pair. Rows are numbered from `--first-row`.
//! `label-enter --sheet PATH --answers FILE --by NAME` writes the answers (`144,是` a line,
//! or the sheet itself filled in) to `fixtures/reading_labels.jsonl`, each with who gave
//! it, when, and the text it judged; an answer against a label there is needs `--revise`.
//! `label-check` says where the labels stand against the texts of `--root`: a label whose
//! record has another text now counts for nothing in `read-check`. `--pin` gives the labels
//! that name no text the text their record has in this folder.
//!
//! `changes --ticker T` sets a company's latest annual report against the one before it:
//! the passages of the business and risk-factor sections that are new, those that are gone,
//! and the sentences reworded. The sections are compared whole, cut from the text of each
//! report as the folder keeps it; no model reads anything and nothing is fetched. With
//! `--as-of` the latest report is the latest one filed by that day.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process;
use std::time::Instant;

use serde_json::json;
use trade_adapters::ChatModel;
use trade_core::{
    AsOfDate, CommitteeDecision, PitMarketSource, ReaderKind, ResearchReport, TaskState,
    TaskTypeConfig,
};
use trade_quant::{pitfalls, quant_schedule, settle};
use trade_server::agent::{ModelPrice, OBSERVATION, REPLY};
use trade_server::api::step_view;
use trade_server::changes::report_changes;
use trade_server::data::{BENCHMARK, DEFAULT_TICKERS, DataArgs, TextArgs, build_root, build_texts};
use trade_server::evaluate::{evaluate, record};
use trade_server::labels::{self, Row, Texts};
use trade_server::readcheck::{Scope, read_check};
use trade_server::reader::{ReaderModel, ReadingCache};
use trade_server::track::{latest_line, track};
use trade_server::{AgentModel, App, Harness, RESEARCH, Step};

/// The demo data's day, for `agent` without `--as-of`.
const DEMO_DAY: &str = "2026-02-10";

const USAGE: &str = "usage: trade <serve|agent|backtest|evaluate|research|track|read-check> [--db URL] \
    [--root DIR] [--as-of DATE] [--addr HOST:PORT] [--dev] [--auto-advance] [--model-url URL] \
    [--model NAME] [--reader-model NAME] [--reader-replies DIR] [--reader-concurrency N] \
    [--reports N] [--specialist NAME] [--passages] [--approve-as NAME]\n       \
    trade data --root DIR [--as-of DATE] [--tickers A,B,C] [--years N] [--text-years N] \
    [--positions N] [--refresh]\n       \
    trade forward --root DIR [the options of data and of research]\n       \
    trade texts --root DIR --filings FILE\n       \
    trade label-sheet --root DIR --sheet PATH [--first-row N] [the options of read-check]\n       \
    trade label-enter --root DIR --sheet PATH --answers FILE --by NAME [--revise]\n       \
    trade label-check --root DIR [--pin]\n       \
    trade changes --root DIR --ticker T [--as-of DATE]";

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Args {
    command: String,
    db: String,
    as_of: Option<String>,
    root: PathBuf,
    addr: String,
    dev: bool,
    /// `serve`: advance running tasks without being asked.
    auto_advance: bool,
    model_url: Option<String>,
    model: Option<String>,
    /// The model that reads for the specialists, at `model_url`.
    reader_model: Option<String>,
    /// Where that reader's prompts are left and its replies found, when it is not a server.
    reader_replies: Option<PathBuf>,
    /// How many replies the reader is asked for at once.
    reader_concurrency: usize,
    approve_as: Option<String>,
    /// `--root` as given; `data` writes there and nowhere by default.
    out: Option<PathBuf>,
    tickers: String,
    years: u32,
    /// Years of 10-K text; `years` when not given.
    text_years: Option<u32>,
    positions: usize,
    refresh: bool,
    /// `texts`: the list of reports to fetch.
    filings: Option<PathBuf>,
    /// `read-check`: how many reports, and for which specialist alone.
    reports: Option<usize>,
    specialist: Option<String>,
    /// `read-check`: the passages found by search, instead of the sections.
    passages: bool,
    /// `label-sheet`, `label-enter`: the sheet, as the path its two files share.
    sheet: Option<PathBuf>,
    /// `label-sheet`: the number of the sheet's first row.
    first_row: usize,
    /// `label-enter`: the file with the answers, who gave them, and whether an answer may
    /// go against a label there is.
    answers: Option<PathBuf>,
    by: Option<String>,
    revise: bool,
    /// `label-check`: give the labels that name no text the text their record has now.
    pin: bool,
    /// `changes`: the company whose last two annual reports are compared.
    ticker: Option<String>,
}

fn parse_args() -> Result<Args> {
    let mut args = std::env::args().skip(1);
    let env = |name: &str| std::env::var(name).ok();
    let mut parsed = Args {
        command: args.next().ok_or(USAGE)?,
        db: ":memory:".into(),
        as_of: None,
        root: PathBuf::new(),
        addr: "127.0.0.1:8000".into(),
        dev: env("AITRADER_ENABLE_DEV_ENDPOINTS").is_some_and(|v| v == "true"),
        auto_advance: false,
        model_url: env("AITRADER_MODEL_URL"),
        model: env("AITRADER_MODEL"),
        reader_model: None,
        reader_replies: None,
        reader_concurrency: 1,
        approve_as: None,
        out: None,
        tickers: DEFAULT_TICKERS.into(),
        years: 16,
        text_years: None,
        positions: 10,
        refresh: false,
        filings: None,
        reports: None,
        specialist: None,
        passages: false,
        sheet: None,
        first_row: 1,
        answers: None,
        by: None,
        revise: false,
        pin: false,
        ticker: None,
    };
    let mut root = None;
    while let Some(flag) = args.next() {
        if flag == "--dev" {
            parsed.dev = true;
            continue;
        }
        if flag == "--refresh" {
            parsed.refresh = true;
            continue;
        }
        if flag == "--passages" {
            parsed.passages = true;
            continue;
        }
        if flag == "--auto-advance" {
            parsed.auto_advance = true;
            continue;
        }
        if flag == "--revise" {
            parsed.revise = true;
            continue;
        }
        if flag == "--pin" {
            parsed.pin = true;
            continue;
        }
        const FLAGS: [&str; 22] = [
            "--db",
            "--as-of",
            "--root",
            "--addr",
            "--model-url",
            "--model",
            "--reader-model",
            "--reader-replies",
            "--reader-concurrency",
            "--approve-as",
            "--tickers",
            "--years",
            "--text-years",
            "--positions",
            "--filings",
            "--reports",
            "--specialist",
            "--sheet",
            "--first-row",
            "--answers",
            "--by",
            "--ticker",
        ];
        if !FLAGS.contains(&flag.as_str()) {
            return Err(format!("unknown flag {flag:?}; {USAGE}").into());
        }
        let value = args
            .next()
            .ok_or_else(|| format!("{flag} needs a value; {USAGE}"))?;
        match flag.as_str() {
            "--db" => parsed.db = value,
            "--as-of" => parsed.as_of = Some(value),
            "--root" => root = Some(PathBuf::from(value)),
            "--addr" => parsed.addr = value,
            "--model-url" => parsed.model_url = Some(value),
            "--model" => parsed.model = Some(value),
            "--reader-model" => parsed.reader_model = Some(value),
            "--reader-replies" => parsed.reader_replies = Some(PathBuf::from(value)),
            "--reader-concurrency" => {
                let replies = value.parse().ok().filter(|n| (1..=64).contains(n));
                parsed.reader_concurrency =
                    replies.ok_or("--reader-concurrency needs a number from 1 to 64")?
            }
            "--tickers" => parsed.tickers = value,
            "--years" => parsed.years = value.parse().map_err(|_| "--years needs a number")?,
            "--text-years" => {
                parsed.text_years = Some(value.parse().map_err(|_| "--text-years needs a number")?)
            }
            "--positions" => {
                parsed.positions = value.parse().map_err(|_| "--positions needs a number")?
            }
            "--filings" => parsed.filings = Some(PathBuf::from(value)),
            "--reports" => {
                parsed.reports = Some(value.parse().map_err(|_| "--reports needs a number")?)
            }
            "--specialist" => parsed.specialist = Some(value),
            "--sheet" => parsed.sheet = Some(PathBuf::from(value)),
            "--first-row" => {
                parsed.first_row = value.parse().map_err(|_| "--first-row needs a number")?
            }
            "--answers" => parsed.answers = Some(PathBuf::from(value)),
            "--by" => parsed.by = Some(value),
            "--ticker" => parsed.ticker = Some(value),
            _ => parsed.approve_as = Some(value),
        }
    }
    parsed.out = root.clone();
    // The repository root: where config/ and fixtures/ are.
    parsed.root = root.unwrap_or_else(repository);
    Ok(parsed)
}

/// Where the repository's config/ and fixtures/ are.
fn repository() -> PathBuf {
    if Path::new("config/strategy.toml").exists() {
        PathBuf::from(".")
    } else {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }
}

/// Write the run to the data folder's ledger and return which trial it is. Runs on the
/// repository's own demo data are not recorded, so the repository gains no files.
fn ledger(args: &Args, kind: &str, headline: serde_json::Value) -> Result<serde_json::Value> {
    match &args.out {
        Some(root) if !root.join("Cargo.toml").exists() => {
            Ok(json!(record(root, &repository(), kind, headline)?))
        }
        _ => Ok(serde_json::Value::Null),
    }
}

/// What `trade data` builds in `root`, as the command line asks.
fn data_args(args: &Args, root: PathBuf) -> DataArgs {
    let tickers = args.tickers.split(',').map(|t| t.trim().to_uppercase());
    DataArgs {
        root,
        repo: repository(),
        tickers: tickers.filter(|t| !t.is_empty()).collect(),
        years: args.years,
        text_years: args.text_years.unwrap_or(args.years),
        positions: args.positions,
        section_chars: 6_000,
        benchmark: BENCHMARK.into(),
        sec_contact: std::env::var("SEC_CONTACT").ok(),
        refresh: args.refresh,
        until: args.as_of.clone(),
    }
}

/// `trade data`: build a folder of real data from the SEC and Yahoo.
async fn data(args: &Args) -> Result<()> {
    let root = args
        .out
        .clone()
        .ok_or("data needs --root: the folder to write")?;
    let summary = build_root(&data_args(args, root)).await?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}

/// `trade texts`: build a folder with the text of the listed 10-Ks only.
async fn texts(args: &Args) -> Result<()> {
    let summary = build_texts(&TextArgs {
        root: (args.out.clone()).ok_or("texts needs --root: the folder to write")?,
        repo: repository(),
        list: (args.filings.clone()).ok_or("texts needs --filings: the list of reports")?,
        section_chars: 6_000,
        sec_contact: std::env::var("SEC_CONTACT").ok(),
    })
    .await?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}

/// What the model's replies cost, from the environment; unset is free.
fn model_price() -> Result<ModelPrice> {
    let usd = |name: &str| -> Result<f64> {
        let Ok(value) = std::env::var(name) else {
            return Ok(0.0);
        };
        let number = value.trim().parse::<f64>().ok();
        number
            .filter(|usd| usd.is_finite() && *usd >= 0.0)
            .ok_or_else(|| format!("{name} must be a number of dollars, not {value:?}").into())
    };
    Ok(ModelPrice {
        usd_per_mtok_prompt: usd("AITRADER_MODEL_USD_PER_MTOK_IN")?,
        usd_per_mtok_completion: usd("AITRADER_MODEL_USD_PER_MTOK_OUT")?,
        usd_per_hour: usd("AITRADER_MODEL_USD_PER_HOUR")?,
    })
}

/// The database address without its password, for the log.
fn redacted(url: &str) -> String {
    let (Some(scheme), Some(at)) = (url.find("://"), url.rfind('@')) else {
        return url.into();
    };
    match url[scheme + 3..at].find(':') {
        Some(colon) => format!("{}:***{}", &url[..scheme + 3 + colon], &url[at..]),
        None => url.into(),
    }
}

/// The HTTP API, with the deadline sweeper running every 30 seconds and, with
/// `--auto-advance`, running tasks advanced every two.
async fn serve(h: Harness, args: &Args) -> Result<()> {
    let origins: Vec<String> = std::env::var("AITRADER_CORS_ORIGINS")
        .unwrap_or_else(|_| "http://localhost:3000".into())
        .split(',')
        .map(|o| o.trim().to_string())
        .collect();
    let app = App::new(h, args.dev);
    let sweeper = app.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(30));
        loop {
            every.tick().await;
            if let Err(e) = sweeper.sweep().await {
                eprintln!("sweep failed: {e}");
            }
        }
    });
    if args.auto_advance {
        app.advance_on_its_own(std::time::Duration::from_secs(2));
    }
    let listener = tokio::net::TcpListener::bind(&args.addr).await?;
    let on = |yes: bool| if yes { "on" } else { "off" };
    println!(
        "listening on http://{} (database: {}, dev endpoints: {}, auto-advance: {})",
        args.addr,
        redacted(&args.db),
        on(args.dev),
        on(args.auto_advance)
    );
    axum::serve(listener, app.router(&origins)).await?;
    Ok(())
}

/// One task from framing to delivery, run by the model if there is one and by the fixed
/// rules otherwise. With `--approve-as`, that person approves each action as it comes;
/// without it, the run stops at the first approval.
async fn agent(h: &Harness, args: &Args) -> Result<()> {
    let as_of = args.as_of.as_deref().unwrap_or(DEMO_DAY);
    let mut request = h.rebalance_request(as_of);
    request.trigger_key = Some(trade_store::new_id(&format!("agent-{as_of}")));
    let (task, _) = h.start("pm_alice", "cli", &request).await?;
    let id = task.task_id.clone();
    if !matches!(task.state(), TaskState::Running) {
        return Err(format!("task {id} is {}, not ready to run", task.state().code()).into());
    }
    println!("task {id}");
    let mut step = h.advance(&id).await?;
    while let Step::NeedsApproval { approval_id, tool } = &step {
        let Some(person) = &args.approve_as else {
            println!("{tool} waits for approval {approval_id}; decide it through the API.");
            break;
        };
        println!("{person} approves {tool} ({approval_id})");
        let note = Some("approved from the command line");
        h.decide_approval(approval_id, person, true, note).await?;
        step = h.advance(&id).await?;
    }
    for e in h.store.events(&id).await? {
        match e.kind.as_str() {
            REPLY => println!("model> {}", e.detail),
            OBSERVATION => println!("harness> {}\n", e.detail),
            _ => {}
        }
    }
    let done = h.task(&id).await?;
    let outcome = json!({
        "task": id,
        "state": done.state().code(),
        "turns": done.turns_used,
        "step": step_view(&step),
    });
    println!("outcome {outcome}");
    Ok(())
}

/// The harness on the command line's folder, with the models it names.
async fn open(args: &Args) -> Result<Harness> {
    let mut h = Harness::open(&args.root, &args.db).await?;
    let uses_model = matches!(args.command.as_str(), "serve" | "agent");
    if let (true, Some(url), Some(model)) = (uses_model, &args.model_url, &args.model) {
        let key = std::env::var("AITRADER_MODEL_API_KEY").ok();
        let agent = AgentModel::load(&args.root, url, model, key)?.priced(model_price()?);
        h = h.with_agent(agent);
    }
    if let Some(name) = &args.reader_model {
        let reads = ["serve", "research", "read-check", "forward", "label-sheet"];
        if !reads.contains(&args.command.as_str()) {
            let reads = "serve, research, read-check, label-sheet and forward";
            return Err(format!("--reader-model is for {reads}").into());
        }
        // A reader answered from a folder is never called: any address will do.
        let url = match (&args.model_url, &args.reader_replies) {
            (_, Some(_)) => "http://127.0.0.1:9/v1",
            (Some(url), None) => url.as_str(),
            (None, None) => {
                return Err("--reader-model needs --model-url or --reader-replies".into());
            }
        };
        let key = std::env::var("AITRADER_MODEL_API_KEY").ok();
        // Room for a reasoning model's thinking before a list of findings: twice the
        // longest reply seen in 240 readings (2,100 tokens). The one reply in those that ran
        // to 8,192 never ended, and took four minutes to say nothing.
        let model = ChatModel::new(url, name, key)?.with_max_tokens(4_096);
        let cache = match &args.out {
            Some(root) if !root.join("Cargo.toml").exists() => {
                ReadingCache::file(root.join("readings.jsonl"))?
            }
            _ => ReadingCache::memory(),
        };
        let mut reader = ReaderModel::load(&args.root, model, model_price()?, cache)?
            .at_once(args.reader_concurrency);
        if let Some(folder) = &args.reader_replies {
            reader = reader.answered_from(folder.clone());
        }
        h = h.with_reader(reader);
    }
    Ok(h)
}

/// By specialist: who the task type has read for it, and how the reading of each examined
/// company went. A reading the model was to make and did not is counted with its reason.
fn readers(
    decisions: &[CommitteeDecision],
    model: Option<&str>,
    config: &TaskTypeConfig,
) -> BTreeMap<String, serde_json::Value> {
    let mut by: BTreeMap<&str, (usize, usize, BTreeMap<&str, usize>)> = BTreeMap::new();
    for output in decisions.iter().flat_map(|d| &d.worker_outputs) {
        let (by_model, by_keywords, fell_back) = by.entry(&output.agent).or_default();
        let note = (output.assumptions.iter()).find_map(|a| a.strip_prefix("read_by:"));
        match note.map(|who| who.strip_prefix("keywords:")) {
            Some(None) => *by_model += 1,
            Some(Some(why)) => {
                *by_keywords += 1;
                *fell_back.entry(why).or_default() += 1;
            }
            None => *by_keywords += 1,
        }
    }
    let named = |agent: &str| {
        let only = &config.reader_specialists;
        config.reader != ReaderKind::Keywords
            && (only.is_empty() || only.iter().any(|s| s == agent))
    };
    by.into_iter()
        .map(|(agent, (by_model, by_keywords, fell_back))| {
            let reader = model.filter(|_| named(agent)).unwrap_or("keywords");
            let counts = json!({"reader": reader, "by_model": by_model,
                                "by_keywords": by_keywords, "fell_back": fell_back});
            (agent.to_string(), counts)
        })
        .collect()
}

/// `trade research`: one research-only task as of `as_of`, the data's last day when none is
/// given, and its line in the ledger: the forward record. With `fewer_than`, the line is
/// written only if fewer readings than that fell back to the keywords: the day has a line
/// already, and another one that reads no more would only repeat it.
async fn research(
    h: &Harness,
    args: &Args,
    as_of: Option<String>,
    fewer_than: Option<u64>,
) -> Result<serde_json::Value> {
    let config = &h.task_types[RESEARCH];
    if h.reader.is_some() && config.reader == ReaderKind::Keywords {
        return Err(
            "--reader-model: this folder's research task type reads with the keywords; \
             rerun `trade data` to refresh its copy of the task types"
                .into(),
        );
    }
    let started = Instant::now();
    let last = h.market.last_trade_date().map(str::to_string);
    let as_of = (as_of.or_else(|| last.clone())).ok_or("the data has no prices")?;
    let mut request = h.research_request(&as_of);
    request.trigger_key = Some(trade_store::new_id(&format!("research-{as_of}")));
    let (task, _) = h.start("pm_alice", "cli", &request).await?;
    let step = h.advance(&task.task_id).await?;
    let report = match &step {
        Step::Delivered(manifest) => manifest.report.clone(),
        _ => None,
    };
    let mut out = json!({
        "task": task.task_id,
        "as_of_date": as_of,
        "step": step_view(&step),
        "report": report,
    });
    let Some(report) = &report else {
        return Ok(out);
    };
    let weights = |r: &ResearchReport| -> BTreeMap<String, f64> {
        (r.selection.iter())
            .map(|(t, w)| (t.clone(), w.as_ratio()))
            .collect()
    };
    let (s, reader) = (&h.strategy, h.reader.as_ref());
    let gaps = (report.data_gaps.iter())
        .filter(|g| g.starts_with("model_reading") || g.starts_with("no_model"));
    // What the record is set against later: the quant screen alone, and every company it
    // could have chosen, both as they stood on the day.
    let day = AsOfDate::new(as_of.as_str()).map_err(|e| e.0)?;
    let quant = quant_schedule(
        &h.market,
        std::slice::from_ref(&day),
        &s.backtest,
        &s.factors,
    )?;
    let universe: Vec<String> = (h.market.get_pit_snapshot(&day, &s.markets)?.into_iter())
        .map(|security| security.ticker)
        .collect();
    let decisions = h.store.evaluations(&task.task_id).await?;
    let by_specialist = readers(&decisions, reader.map(|r| r.model.name()), config);
    let fell_back: u64 = (by_specialist.values())
        .flat_map(|r| r["fell_back"].as_object().into_iter().flatten())
        .filter_map(|(_, n)| n.as_u64())
        .sum();
    let mut headline = json!({
        "as_of_date": as_of,
        "data_through": last,
        "task_type": format!("{RESEARCH}@{}", config.version),
        "reader": reader.map_or("keywords", |r| r.model.name()),
        "readers": by_specialist,
        "fell_back": fell_back,
        "selection": weights(report),
        "quant_selection": quant.first().map(|q| &q.weights),
        "universe": universe,
        "conclusions": report.conclusions,
        "reading_gaps": gaps.collect::<Vec<_>>(),
        "seconds": (started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
        "cost_usd": h.task(&task.task_id).await?.spend.to_dollars(),
    });
    if let Some(round) = h.reading_round(&task.task_id) {
        headline["reading"] = json!({
            "replies": round.replies, "from_cache": round.cached, "not_read": round.not_read,
            "seconds": round.seconds.iter().sum::<f64>().round().abs(), "usd": round.usd,
        });
    }
    // Side by side: what the keywords' reading would hold on the same day.
    if let (Some(reader), Some(base)) = (reader, &report.baseline) {
        headline["template_sha256"] = json!(reader.template_sha256());
        headline["keyword_selection"] = json!(weights(base));
        headline["keyword_conclusions"] = json!(base.conclusions);
    }
    out["record"] = match fewer_than {
        Some(before) if fell_back >= before => json!("not written: nothing more was read"),
        _ => ledger(args, "research", headline)?,
    };
    Ok(out)
}

/// Where the labels are kept, in the repository.
const LABELS: &str = "fixtures/reading_labels.jsonl";

/// What `read-check` reads, and so what `label-sheet` lists, as the command line asks.
fn scope(args: &Args) -> Scope<'_> {
    Scope {
        reports: args.reports.unwrap_or(Scope::default().reports),
        specialist: args.specialist.as_deref(),
        passages: args.passages,
    }
}

/// `trade label-sheet`, `label-enter` and `label-check`: a sheet of what nobody has judged
/// yet, the answers to one written to the label file, and where the labels stand against
/// the texts of the folder.
async fn label(h: &Harness, args: &Args) -> Result<serde_json::Value> {
    let (labels, s) = (repository().join(LABELS), &h.strategy);
    let official = &s.research.official_sources;
    let reports = h.market.reports(official)?;
    let texts = Texts::of(&reports);
    if args.command == "label-check" {
        return Ok(labels::check(&labels, &texts, args.pin)?);
    }
    let sheet = (args.sheet.as_ref()).ok_or("--sheet is needed: the path of the sheet")?;
    let (page, index) = (sheet.with_extension("md"), sheet.with_extension("json"));
    if args.command == "label-enter" {
        let answers = (args.answers.as_ref()).ok_or("label-enter needs --answers: a file")?;
        let by = (args.by.as_deref()).ok_or("label-enter needs --by: who gave the answers")?;
        let rows: Vec<Row> = serde_json::from_str(&std::fs::read_to_string(&index)?)?;
        let answers = std::fs::read_to_string(answers)?;
        return Ok(labels::enter(
            &labels,
            &texts,
            &rows,
            &answers,
            by,
            args.revise,
        )?);
    }
    // A sheet may hold a person's answers: it is never written over.
    if let Some(there) = [&page, &index].into_iter().find(|path| path.exists()) {
        return Err(format!("{} is there already", there.display()).into());
    }
    let (specialists, reader) = (&s.specialists, h.reader.as_ref());
    let pairs = labels::to_judge(
        &h.market,
        specialists,
        official,
        &labels,
        reader,
        scope(args),
    )
    .await?;
    let names = labels::company_names(&args.root);
    let (text, rows) = labels::sheet(
        &pairs,
        &texts,
        &specialists.meanings,
        &names,
        args.first_row,
    );
    let mut by_item: BTreeMap<&str, usize> = BTreeMap::new();
    for row in &rows {
        *by_item.entry(row.item.as_str()).or_default() += 1;
    }
    std::fs::write(&page, text)?;
    std::fs::write(&index, serde_json::to_string_pretty(&rows)?)?;
    Ok(json!({
        "sheet": page, "index": index, "rows": rows.len(), "by_item": by_item,
        "first_row": rows.first().map(|row| row.n), "last_row": rows.last().map(|row| row.n),
    }))
}

/// `trade forward`: one period of the forward record, start to finish. The data is brought
/// up to the last day that has closed; that day is researched and written to the ledger,
/// once; and every record so far is settled against the prices kept since.
async fn forward(args: &Args) -> Result<()> {
    let root = (args.out.clone()).ok_or("forward needs --root: the data folder to carry on")?;
    let mut wanted = data_args(args, root.clone());
    // The companies the folder was built with, unless others are named.
    let kept = std::fs::read_to_string(root.join("run.json")).ok();
    let kept = kept.and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    if let (true, Some(run)) = (args.tickers == DEFAULT_TICKERS, &kept) {
        let tickers = run["tickers"].as_array().into_iter().flatten();
        let tickers: Vec<String> = tickers
            .filter_map(|t| t.as_str().map(str::to_string))
            .collect();
        if !tickers.is_empty() {
            wanted.tickers = tickers;
        }
    }
    let built = build_root(&wanted).await?;
    let h = open(args).await?;
    let day = (h.market.last_trade_date())
        .ok_or("the data has no prices")?
        .to_string();
    let reader = h.reader.as_ref().map_or("keywords", |r| r.model.name());
    // A day is recorded once. Where the model could not read everything, the day is
    // researched again, and a new line written if it could read more by now.
    let earlier = latest_line(&root, &day, reader)?;
    let researched = match &earlier {
        Some((at, 0)) => json!({"as_of_date": day, "kept": format!("recorded already, at {at}")}),
        _ => research(&h, args, Some(day.clone()), earlier.map(|(_, n)| n)).await?,
    };
    let s = &h.strategy;
    let cost = s.backtest.one_way_cost.as_ratio();
    let tracked = track(&root, &s.track.horizons_days, cost, BENCHMARK)?;
    let out = json!({
        "data": {"to": built["to"], "securities": built["securities"],
                 "annual_reports": built["annual_reports"], "notes": built["notes"]},
        "research": researched,
        "track": tracked,
    });
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

async fn run() -> Result<()> {
    let args = parse_args()?;
    match args.command.as_str() {
        "data" => return data(&args).await,
        "texts" => return texts(&args).await,
        "forward" => return forward(&args).await,
        _ => {}
    }
    let h = open(&args).await?;
    let s = &h.strategy;
    let out = match args.command.as_str() {
        "serve" => return serve(h, &args).await,
        "agent" => return agent(&h, &args).await,
        "backtest" => {
            let schedule = quant_schedule(&h.market, &s.rebalance_dates, &s.backtest, &s.factors)?;
            let bt = settle(&h.market, &schedule, &s.backtest)?;
            let mut out = json!({
                "summary": bt.summary,
                "pitfalls": pitfalls(&bt, &s.backtest, &h.market.assumptions()),
                "periods": bt.periods,
            });
            out["trial"] = ledger(&args, "backtest", json!(bt.summary))?;
            out
        }
        "evaluate" => {
            let mut out = evaluate(&h.market, s)?;
            let headline = json!({
                "committee_vs_quant": out["committee_vs_quant"]["yearly_interval_95"],
                "verdict": out["committee_vs_quant"]["verdict"],
                "dates": out["dates"],
            });
            out["trial"] = ledger(&args, "evaluate", headline)?;
            out
        }
        "research" => research(&h, &args, args.as_of.clone(), None).await?,
        "track" => {
            let root =
                (args.out.as_ref()).ok_or("track needs --root: a data folder with a ledger")?;
            let cost = s.backtest.one_way_cost.as_ratio();
            track(root, &s.track.horizons_days, cost, BENCHMARK)?
        }
        "label-sheet" | "label-enter" | "label-check" => label(&h, &args).await?,
        "changes" => {
            let root = (args.out.as_ref())
                .ok_or("changes needs --root: a data folder that keeps its reports' text")?;
            let ticker = (args.ticker.as_deref()).ok_or("changes needs --ticker: a company")?;
            let official = &s.research.official_sources;
            report_changes(&h.market, official, root, ticker, args.as_of.as_deref())?
        }
        "read-check" => {
            let labels = repository().join(LABELS);
            let official = &s.research.official_sources;
            let (specialists, reader) = (&s.specialists, h.reader.as_ref());
            let scope = scope(&args);
            let mut out =
                read_check(&h.market, specialists, official, &labels, reader, scope).await?;
            let headline = json!({
                "model": out["model"],
                "readers": out["readers"],
                "reports": out["reports"],
                "labels": out["labels"],
                "read": out["read"],
            });
            out["trial"] = ledger(&args, "read-check", headline)?;
            out
        }
        other => return Err(format!("unknown command {other:?}; {USAGE}").into()),
    };
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("error: {e}");
        process::exit(1);
    }
}
