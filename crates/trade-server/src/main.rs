#![forbid(unsafe_code)]
//! Command line: `trade <command> [flags]`; `USAGE` below lists the commands and the flags
//! each takes, and a flag given to a command that does not take it is an error.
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
//! `serve --web DIR` also serves the workbench that `web/` builds (`npm run build` writes
//! it to `web/dist`) at the same address: the pages and the API share one origin.
//!
//! `--reader-model NAME` (at `--model-url`) reads the filings for the specialists of a task
//! type that asks for it, the research-only one: `serve`, `research`, `forward`,
//! `read-check` and `label-sheet` take it. Its replies are kept in the data folder's `readings.jsonl`, so a filing is read once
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
//! `--gold DIR` names the folder that model's reading was measured on with `read-check`.
//! `serve`, `research` and `forward` need it with `--reader-model`, because a model reads for
//! a specialist only on evidence: once it was measured there and cleared the bar, and while
//! it answers the gold questions, a few of that folder's reports, no worse than it did then
//! (see `trade_server::gold`). New weights are asked them once, a reply each; the same
//! weights are not asked again. What it is not cleared for, the keywords read, and the
//! line says why.
//!
//! `backtest` settles the quant screen on the strategy's dates and, beside it, tests every
//! factor, bucket and the composite on its own (rank IC, fifths, the vetoes), as the
//! research blueprint's single-signal layer asks.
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
//! folder's cache whether or not the model can be reached, once it was measured on the
//! `--gold` folder; a report it has not read and cannot read now goes to the keywords and
//! is counted in the line.
//!
//! `read-check --reports N` reads that many reports instead of 40, and `--specialist NAME`
//! reads and scores for that specialist alone. `--passages` checks the reading of the
//! passages found by search in the rest of each report, apart from the sections: they are
//! read in a call of their own, for the items a report is vetoed for, and count for nothing
//! in `research` until they pass here.
//!
//! `data` builds a folder of real market data for `--root`: annual and quarterly reports
//! from SEC EDGAR and prices from Yahoo. Between annual reports a company's figures come
//! from its latest 10-Q, over the four quarters to its end. The SEC asks who is calling, so `SEC_CONTACT` must be set to a name
//! and an email address; it is sent to sec.gov and kept nowhere. The data ends with the last
//! day whose trading is over, or on `--as-of` when that is earlier. Prices are kept under
//! the dates asked for, so they are asked for again only once another day has closed.
//!
//! A folder keeps what it was built with (`--tickers`, `--years`, `--text-years`,
//! `--positions`) in its `run.json`. `data` and `forward` on a folder that is there build it
//! with the same again, unless the command line names something else; only a new folder
//! starts from the defaults. `--refresh` asks again for what changes over time: the SEC's
//! list of tickers, each company's facts and filings, and the prices of the days asked
//! for. Nothing kept is deleted for it. A new answer takes the old one's place, and an
//! answer that could not be had again is used as it was and named under `not_refreshed`.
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

use serde_json::json;
use trade_adapters::{ChatModel, FixtureMarket, Hosts};
use trade_core::{ReaderKind, TaskState};
use trade_quant::{pitfalls, quant_schedule, settle, test_signals};
use trade_server::agent::{ModelPrice, OBSERVATION, REPLY};
use trade_server::api::step_view;
use trade_server::changes::report_changes;
use trade_server::data::{
    BENCHMARK, DataArgs, Named, TextArgs, build_root, build_texts, carried_on,
};
use trade_server::evaluate::{evaluate, ledger_reads, record};
use trade_server::forward::{self, latest_line, reads_more};
use trade_server::gold::gold_check;
use trade_server::labels::{self, Row, Texts};
use trade_server::readcheck::{Scope, read_check};
use trade_server::reader::{ReaderModel, ReadingCache};
use trade_server::track::track;
use trade_server::{AgentModel, App, Harness, RESEARCH, Step};

/// The demo data's day, for `agent` without `--as-of`.
const DEMO_DAY: &str = "2026-02-10";

const USAGE: &str = "usage: trade serve [--db URL] [--root DIR] [--addr HOST:PORT] [--dev] \
    [--auto-advance] [--web DIR] [--model-url URL --model NAME] [READER --gold DIR]\n       \
    trade agent [--db URL] [--root DIR] [--as-of DATE] [--model-url URL --model NAME] \
    [--approve-as NAME]\n       \
    trade backtest [--root DIR]\n       \
    trade evaluate [--root DIR]\n       \
    trade research [--db URL] [--root DIR] [--as-of DATE] [READER --gold DIR]\n       \
    trade track --root DIR\n       \
    trade read-check [--root DIR] [READER] [--reports N] [--specialist NAME] [--passages]\n       \
    trade data --root DIR [--as-of DATE] [--tickers A,B,C] [--years N] [--text-years N] \
    [--positions N] [--refresh]\n       \
    trade forward --root DIR [the flags of data] [--db URL] [READER --gold DIR]\n       \
    trade texts --root DIR --filings FILE\n       \
    trade label-sheet --root DIR --sheet PATH [--first-row N] [the flags of read-check]\n       \
    trade label-enter --root DIR --sheet PATH --answers FILE --by NAME [--revise]\n       \
    trade label-check --root DIR [--pin]\n       \
    trade changes --root DIR --ticker T [--as-of DATE]\n\
    READER: --model-url URL --reader-model NAME [--reader-replies DIR] [--reader-concurrency N]";

/// Every command.
const COMMANDS: [&str; 14] = [
    "serve",
    "agent",
    "backtest",
    "evaluate",
    "research",
    "track",
    "read-check",
    "data",
    "forward",
    "texts",
    "label-sheet",
    "label-enter",
    "label-check",
    "changes",
];

/// The flags `command` takes; none for a command there is not. A flag given to a command
/// that does not take it is an error: ignored, it would leave the command doing other than
/// what was asked (`trade track --as-of` settling to today). Only the commands that run a
/// task take a database: the others read the data and have no task to keep.
fn takes(command: &str) -> Option<Vec<&'static str>> {
    const READER: &[&str] = &[
        "--model-url",
        "--reader-model",
        "--reader-replies",
        "--reader-concurrency",
    ];
    const GOLD: &[&str] = &["--gold"];
    const SAMPLE: &[&str] = &["--reports", "--specialist", "--passages"];
    const DATA: &[&str] = &[
        "--root",
        "--as-of",
        "--tickers",
        "--years",
        "--text-years",
        "--positions",
        "--refresh",
    ];
    let lists: &[&[&str]] = match command {
        "serve" => &[
            &[
                "--db",
                "--root",
                "--addr",
                "--dev",
                "--auto-advance",
                "--web",
                "--model",
            ],
            READER,
            GOLD,
        ],
        "agent" => &[&[
            "--db",
            "--root",
            "--as-of",
            "--model-url",
            "--model",
            "--approve-as",
        ]],
        "backtest" | "evaluate" | "track" => &[&["--root"]],
        "research" => &[&["--db", "--root", "--as-of"], READER, GOLD],
        "read-check" => &[&["--root"], READER, SAMPLE],
        "label-sheet" => &[&["--root", "--sheet", "--first-row"], READER, SAMPLE],
        "label-enter" => &[&["--root", "--sheet", "--answers", "--by", "--revise"]],
        "label-check" => &[&["--root", "--pin"]],
        "changes" => &[&["--root", "--ticker", "--as-of"]],
        "data" => &[DATA],
        "forward" => &[DATA, &["--db"], READER, GOLD],
        "texts" => &[&["--root", "--filings"]],
        _ => return None,
    };
    Some(lists.concat())
}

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
    /// `serve`: the built workbench to serve beside the API.
    web: Option<PathBuf>,
    model_url: Option<String>,
    model: Option<String>,
    /// The model that reads for the specialists, at `model_url`.
    reader_model: Option<String>,
    /// Where that reader's prompts are left and its replies found, when it is not a server.
    reader_replies: Option<PathBuf>,
    /// How many replies the reader is asked for at once.
    reader_concurrency: usize,
    /// The folder that reader was measured on, for the commands it reads a task for.
    gold: Option<PathBuf>,
    approve_as: Option<String>,
    /// `--root` as given; `data` writes there and nowhere by default.
    out: Option<PathBuf>,
    /// `data`, `forward`: what the folder is built with, where the command line names it;
    /// what it does not name is as the folder was built before.
    tickers: Option<String>,
    years: Option<u32>,
    text_years: Option<u32>,
    positions: Option<usize>,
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
    parse(std::env::args().skip(1), |name| std::env::var(name).ok())
}

/// The command line `argv` (without the program's name), with `env` for the defaults the
/// environment sets.
fn parse(
    mut argv: impl Iterator<Item = String>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Args> {
    let command = argv.next().ok_or(USAGE)?;
    let taken = takes(&command).ok_or_else(|| format!("unknown command {command:?}; {USAGE}"))?;
    let mut parsed = Args {
        command,
        db: ":memory:".into(),
        as_of: None,
        root: PathBuf::new(),
        addr: "127.0.0.1:8000".into(),
        dev: env("AITRADER_ENABLE_DEV_ENDPOINTS").is_some_and(|v| v == "true"),
        auto_advance: false,
        web: None,
        model_url: env("AITRADER_MODEL_URL"),
        model: env("AITRADER_MODEL"),
        reader_model: None,
        reader_replies: None,
        reader_concurrency: 1,
        gold: None,
        approve_as: None,
        out: None,
        tickers: None,
        years: None,
        text_years: None,
        positions: None,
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
    while let Some(flag) = argv.next() {
        if !taken.contains(&flag.as_str()) {
            let known = (COMMANDS.into_iter().filter_map(takes))
                .any(|flags| flags.contains(&flag.as_str()));
            return Err(match known {
                true => format!("{} does not take {flag}; {USAGE}", parsed.command),
                false => format!("unknown flag {flag:?}; {USAGE}"),
            }
            .into());
        }
        match flag.as_str() {
            "--dev" => parsed.dev = true,
            "--auto-advance" => parsed.auto_advance = true,
            "--refresh" => parsed.refresh = true,
            "--passages" => parsed.passages = true,
            "--revise" => parsed.revise = true,
            "--pin" => parsed.pin = true,
            _ => {
                let value =
                    (argv.next()).ok_or_else(|| format!("{flag} needs a value; {USAGE}"))?;
                let number = |what: &str| -> Result<usize> {
                    value
                        .parse()
                        .map_err(|_| format!("{what} needs a number").into())
                };
                match flag.as_str() {
                    "--db" => parsed.db = value,
                    "--as-of" => parsed.as_of = Some(value),
                    "--root" => root = Some(PathBuf::from(value)),
                    "--addr" => parsed.addr = value,
                    "--web" => parsed.web = Some(PathBuf::from(value)),
                    "--model-url" => parsed.model_url = Some(value),
                    "--model" => parsed.model = Some(value),
                    "--approve-as" => parsed.approve_as = Some(value),
                    "--reader-model" => parsed.reader_model = Some(value),
                    "--reader-replies" => parsed.reader_replies = Some(PathBuf::from(value)),
                    "--reader-concurrency" => {
                        let replies = value.parse().ok().filter(|n| (1..=64).contains(n));
                        parsed.reader_concurrency =
                            replies.ok_or("--reader-concurrency needs a number from 1 to 64")?
                    }
                    "--gold" => parsed.gold = Some(PathBuf::from(value)),
                    "--tickers" => parsed.tickers = Some(value),
                    "--years" => parsed.years = Some(u32::try_from(number("--years")?)?),
                    "--text-years" => {
                        parsed.text_years = Some(u32::try_from(number("--text-years")?)?)
                    }
                    "--positions" => parsed.positions = Some(number("--positions")?),
                    "--filings" => parsed.filings = Some(PathBuf::from(value)),
                    "--reports" => parsed.reports = Some(number("--reports")?),
                    "--specialist" => parsed.specialist = Some(value),
                    "--sheet" => parsed.sheet = Some(PathBuf::from(value)),
                    "--first-row" => parsed.first_row = number("--first-row")?,
                    "--answers" => parsed.answers = Some(PathBuf::from(value)),
                    "--by" => parsed.by = Some(value),
                    "--ticker" => parsed.ticker = Some(value),
                    other => return Err(format!("{other} is taken but not read").into()),
                }
            }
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
/// How far the mean excess return can be trusted once every backtest run on this data is
/// counted as a try (the trial number the ledger gave this run): the more tries, the more
/// one of them beats the benchmark by luck. Each run counts, reruns of one strategy too, so
/// the correction errs on the strict side. Without a ledger there is nothing to count.
fn overfitting(summary: &trade_quant::Summary, trials: Option<u64>) -> serde_json::Value {
    let t = (summary.excess_std_error)
        .filter(|se| *se > 0.0)
        .map(|se| summary.mean_excess_return / se);
    let df = summary.periods.saturating_sub(1).max(1) as f64;
    let p = t.map(|t| trade_quant::signals::t_two_sided_p(t, df));
    let adjusted = p.zip(trials).map(|(p, n)| (p * n as f64).min(1.0));
    let round = |x: f64| (x * 10_000.0).round() / 10_000.0;
    let verdict = match (p, adjusted) {
        (Some(p), _) if p >= 0.05 => "the excess return is within chance even as a first try",
        (Some(_), Some(a)) if a < 0.05 => {
            "the excess return stays beyond chance after every run is counted"
        }
        (Some(_), Some(_)) => {
            "beyond chance as a first try, but not once every run on this data is counted"
        }
        _ => "no verdict: no error, or no ledger to count the runs",
    };
    json!({
        "backtests_on_this_data": trials,
        "excess_t": t.map(|t| (t * 100.0).round() / 100.0),
        "excess_p_value": p.map(round),
        "excess_p_adjusted": adjusted.map(round),
        "verdict": verdict,
    })
}

fn ledger(args: &Args, kind: &str, headline: serde_json::Value) -> Result<serde_json::Value> {
    match &args.out {
        Some(root) if !root.join("Cargo.toml").exists() => {
            Ok(json!(record(root, &repository(), kind, headline)?))
        }
        _ => Ok(serde_json::Value::Null),
    }
}

/// What `trade data` builds in `root`, as the command line asks: with what the folder was
/// built with before, where the command line does not name it.
fn data_args(args: &Args, root: PathBuf) -> Result<DataArgs> {
    let tickers = |list: &String| -> Vec<String> {
        let tickers = list.split(',').map(|t| t.trim().to_uppercase());
        tickers.filter(|t| !t.is_empty()).collect()
    };
    let named = Named {
        tickers: args.tickers.as_ref().map(tickers),
        years: args.years,
        text_years: args.text_years,
        positions: args.positions,
    };
    let with = carried_on(&root, &named)?;
    Ok(DataArgs {
        root,
        repo: repository(),
        tickers: with.tickers,
        years: with.years,
        text_years: with.text_years,
        positions: with.positions,
        section_chars: 6_000,
        benchmark: BENCHMARK.into(),
        sec_contact: std::env::var("SEC_CONTACT").ok(),
        refresh: args.refresh,
        until: args.as_of.clone(),
        hosts: Hosts::default(),
    })
}

/// `trade data`: build a folder of real data from the SEC and Yahoo.
async fn data(args: &Args) -> Result<()> {
    let root = args
        .out
        .clone()
        .ok_or("data needs --root: the folder to write")?;
    let summary = build_root(&data_args(args, root)?).await?;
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
    let mut router = app.router(&origins);
    if let Some(dir) = &args.web {
        if !dir.join("index.html").is_file() {
            let built = format!(
                "{} has no index.html: run `npm run build` in web/",
                dir.display()
            );
            return Err(built.into());
        }
        router = trade_server::web::with_files(router, dir.clone());
    }
    let listener = tokio::net::TcpListener::bind(&args.addr).await?;
    let on = |yes: bool| if yes { "on" } else { "off" };
    println!(
        "listening on http://{} (database: {}, dev endpoints: {}, auto-advance: {}, \
         workbench: {})",
        args.addr,
        redacted(&args.db),
        on(args.dev),
        on(args.auto_advance),
        on(args.web.is_some())
    );
    axum::serve(listener, router).await?;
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

/// The folder the reader was measured on, for a command that has it read for a task. A
/// model reads for the specialists only on evidence (Diagram 7 PREPARE), so a reader
/// without one is refused there; a folder without a reader would be ignored, and is refused
/// too.
fn measured_on(args: &Args) -> Result<Option<&Path>> {
    let reads = matches!(args.command.as_str(), "research" | "forward" | "serve");
    match (&args.reader_model, &args.gold) {
        (Some(_), None) if reads => Err("--reader-model needs --gold DIR: the data folder \
             the model's reading was measured on with `trade read-check`"
            .into()),
        (None, Some(_)) => Err(
            "--gold says where a --reader-model was measured, and none is \
             given"
                .into(),
        ),
        (_, gold) => Ok(gold.as_deref()),
    }
}

/// `reader`, cleared for each specialist the research task type has a model read for by the
/// gold check on the folder `measured_on`.
async fn cleared(h: &Harness, measured_on: &Path, reader: ReaderModel) -> Result<ReaderModel> {
    let (config, s) = (&h.task_types[RESEARCH], &h.strategy);
    // Keywords alone read for such a task type: there is nobody to clear.
    if config.reader == ReaderKind::Keywords {
        return Ok(reader);
    }
    let market = FixtureMarket::load(measured_on.join("fixtures/market.json"))?;
    let kept = ReadingCache::file(measured_on.join("readings.jsonl"))?;
    // Weights not asked before take a reply a question, some minutes in all.
    eprintln!(
        "gold check of {}: asking what these weights have not answered before",
        reader.model.name()
    );
    let check = gold_check(
        (&market, kept),
        &repository().join(LABELS),
        (&s.specialists, &s.research.official_sources),
        (
            &config.reader_specialists,
            config.reader == ReaderKind::ModelNegatives,
        ),
        &reader,
    )
    .await?;
    eprintln!("{}", check.summary());
    Ok(reader.gated_by(check))
}

/// The harness on the command line's folder, with the models it names.
async fn open(args: &Args) -> Result<Harness> {
    let measured_on = measured_on(args)?;
    let mut h = Harness::open(&args.root, &args.db).await?;
    let uses_model = matches!(args.command.as_str(), "serve" | "agent");
    if let (true, Some(url), Some(model)) = (uses_model, &args.model_url, &args.model) {
        let key = std::env::var("AITRADER_MODEL_API_KEY").ok();
        let agent = AgentModel::load(&args.root, url, model, key)?.priced(model_price()?);
        h = h.with_agent(agent);
    }
    if let Some(name) = &args.reader_model {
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
        match &args.reader_replies {
            Some(folder) => reader = reader.answered_from(folder.clone()),
            None => {
                let weights = reader.model.served_version().await;
                reader = reader.with_version(weights);
            }
        }
        if let Some(folder) = measured_on {
            reader = cleared(&h, folder, reader).await?;
        }
        h = h.with_reader(reader);
    }
    Ok(h)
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
    // The line goes to the folder's ledger: one that cannot be read stops the run here.
    if let Some(root) = (args.out.as_ref()).filter(|root| !root.join("Cargo.toml").exists()) {
        ledger_reads(root)?;
    }
    let (mut out, line) = forward::research(h, as_of).await?;
    let Some(line) = line else {
        return Ok(out);
    };
    out["record"] = match fewer_than {
        Some(before) if !reads_more(&line, before) => json!("not written: nothing more was read"),
        _ => ledger(args, "research", serde_json::to_value(&line)?)?,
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
    let built = build_root(&data_args(args, root.clone())?).await?;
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
                 "annual_reports": built["annual_reports"],
                 "quarterly_reports": built["quarterly_reports"], "built_with": built["built_with"],
                 "failed": built["failed"], "not_refreshed": built["not_refreshed"],
                 "edited_strategy_kept_as": built["edited_strategy_kept_as"],
                 "notes": built["notes"]},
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
            // The blueprint's single-signal layer: each factor, bucket and the composite on
            // its own, on the same dates.
            let markets = &s.backtest.markets;
            let signals = test_signals(&h.market, &s.rebalance_dates, markets, &s.factors)?;
            let mut headline = json!(bt.summary);
            headline["signals"] = json!({
                "tested": signals.tested,
                "beyond_chance": (signals.signals.iter())
                    .filter(|t| t.beyond_chance)
                    .map(|t| (t.signal.clone(), t.mean_ic))
                    .collect::<std::collections::BTreeMap<_, _>>(),
                "suggestive": (signals.signals.iter())
                    .filter(|t| t.suggestive)
                    .map(|t| (t.signal.clone(), t.mean_ic))
                    .collect::<std::collections::BTreeMap<_, _>>(),
                "adds_to_size_value_momentum": (signals.signals.iter())
                    .filter(|t| t.fama_macbeth.as_ref().is_some_and(|f| f.adds))
                    .map(|t| t.signal.clone())
                    .collect::<Vec<_>>(),
                "holdout": signals.holdout.verdict,
                "vetoes": signals.vetoes.verdict,
            });
            let mut out = json!({
                "summary": bt.summary,
                "signals": signals,
                "pitfalls": pitfalls(&bt, &s.backtest, &h.market.assumptions()),
                "periods": bt.periods,
            });
            out["trial"] = ledger(&args, "backtest", headline)?;
            out["overfitting"] = overfitting(&bt.summary, out["trial"].as_u64());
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str) -> Result<Args> {
        parse(line.split_whitespace().map(str::to_string), |_| None)
    }

    const SWITCHES: [&str; 6] = [
        "--dev",
        "--auto-advance",
        "--refresh",
        "--passages",
        "--revise",
        "--pin",
    ];

    #[test]
    fn every_flag_a_command_takes_is_read() {
        for command in COMMANDS {
            for flag in takes(command).unwrap() {
                let value = match flag {
                    _ if SWITCHES.contains(&flag) => "",
                    "--reader-concurrency"
                    | "--years"
                    | "--text-years"
                    | "--positions"
                    | "--reports"
                    | "--first-row" => "2",
                    _ => "x",
                };
                let line = format!("{command} {flag} {value}");
                assert!(parsed(&line).is_ok(), "{line}: {:?}", parsed(&line).err());
            }
        }
    }

    #[test]
    fn a_flag_for_another_command_is_refused_not_ignored() {
        let error = |line: &str| {
            parsed(line)
                .err()
                .map(|e| e.to_string())
                .unwrap_or_default()
        };
        assert!(
            error("track --root x --as-of 2026-01-02").starts_with("track does not take --as-of")
        );
        assert!(error("research --ticker AAPL").starts_with("research does not take --ticker"));
        assert!(error("backtest --db trade.db").starts_with("backtest does not take --db"));
        assert!(error("agent --reader-model m").starts_with("agent does not take --reader-model"));
        assert!(error("track --as-of").starts_with("track does not take"));
        assert!(error("research --nonsense 1").starts_with("unknown flag \"--nonsense\""));
        assert!(error("trace --root x").starts_with("unknown command \"trace\""));
    }

    /// Diagram 7 PREPARE: a model reads for a task's specialists only on evidence, so a
    /// command that has it read for one must say where it was measured.
    #[test]
    fn a_reader_for_research_says_where_it_was_measured() {
        let on = |line: &str| measured_on(&parsed(line).unwrap()).map(|dir| dir.map(PathBuf::from));
        let reader = "--model-url u --reader-model m";
        for command in ["research", "forward", "serve"] {
            let missing = on(&format!("{command} {reader}")).unwrap_err().to_string();
            assert!(
                missing.starts_with("--reader-model needs --gold DIR"),
                "{missing}"
            );
            let given = on(&format!("{command} {reader} --gold g")).unwrap();
            assert_eq!(given, Some(PathBuf::from("g")));
            let alone = on(&format!("{command} --gold g")).unwrap_err().to_string();
            assert!(alone.starts_with("--gold says where"), "{alone}");
            assert_eq!(on(command).unwrap(), None);
        }
        // Measuring needs no evidence: that is what it is for.
        assert_eq!(on(&format!("read-check {reader}")).unwrap(), None);
        assert!(parsed("read-check --gold g").is_err());
    }

    #[test]
    fn each_value_lands_in_its_own_field() {
        let args = parsed("agent --as-of 2026-02-10 --approve-as bob --model m").unwrap();
        assert_eq!(args.approve_as.as_deref(), Some("bob"));
        assert_eq!(args.as_of.as_deref(), Some("2026-02-10"));
        assert_eq!(args.model.as_deref(), Some("m"));
        let args =
            parsed("label-enter --root r --sheet s --answers a --by alice --revise").unwrap();
        assert_eq!((args.by.as_deref(), args.approve_as), (Some("alice"), None));
        assert!(args.revise);
        assert_eq!(args.out, Some(PathBuf::from("r")));
    }
}
