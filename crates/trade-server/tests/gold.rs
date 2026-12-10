//! The gold check end to end (Diagram 7 PREPARE: raise autonomy only on evidence): a scripted
//! model behind a real HTTP endpoint that says which weights it serves, as Ollama does. It is
//! measured on the demo filings with `read-check`, and then read for a research task only as
//! far as the check clears it. Checked: the same weights answer the gold questions once; a
//! model changed under its old name answers anew, and reading worse it reads for nobody,
//! with the reason in the report and the ledger line; one that cannot be reached is used
//! for what it read before and asked nothing; and one nobody measured reads for nobody.

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use trade_adapters::{ChatModel, FixtureMarket};
use trade_server::agent::ModelPrice;
use trade_server::forward;
use trade_server::gold::{Clearance, GoldCheck, gold_check};
use trade_server::readcheck::{Scope, read_check};
use trade_server::reader::{ReaderModel, ReadingCache};

const FOOTNOTES: &str = "footnote_forensics";
const CAT: &str =
    "Dealer network scale advantage supported resilient aftermarket revenue and debt reduction.";

/// What the model says to each prompt, by a phrase of the filing it is about; the weights
/// it says it serves; and how many prompts it was sent.
#[derive(Clone)]
struct Script {
    answers: Arc<Mutex<BTreeMap<&'static str, Value>>>,
    digest: Arc<Mutex<String>>,
    asked: Arc<Mutex<usize>>,
}

fn finding(kind: &str, item: &str, quote: &str) -> Value {
    json!({"kind": kind, "item": item, "quote": quote})
}

/// Every item of the demo filings that the labels below call true, quoted as it is stated.
fn everything() -> BTreeMap<&'static str, Value> {
    let audit = "Unqualified audit opinion with conservative accounting.";
    let cash = "Insider purchase activity continued with conservative accounting and cash \
                conversion.";
    let turnaround = "2025 turnaround completed: high retention platform achieved strong cash \
                      conversion and pricing power.";
    let hold = "Note 4: Revenue included expanded bill-and-hold distributor arrangements.";
    [
        (
            "Unqualified audit opinion",
            json!([
                finding("positive", "unqualified audit", audit),
                finding("positive", "conservative accounting", audit)
            ]),
        ),
        (
            "Insider purchase activity",
            json!([
                finding("positive", "conservative accounting", cash),
                finding("positive", "cash conversion", cash)
            ]),
        ),
        (
            "2025 turnaround completed",
            json!([finding("positive", "cash conversion", turnaround)]),
        ),
        (
            "bill-and-hold",
            json!([finding("negative", "bill-and-hold", hold)]),
        ),
        (
            "Dealer network",
            json!([finding("negative", "material weakness", CAT)]),
        ),
    ]
    .into()
}

const LABELS: [&str; 6] = [
    r#"{"record_id": "FIL-AAPL-10K-2026", "item": "unqualified audit", "stated": true}"#,
    r#"{"record_id": "FIL-AAPL-10K-2026", "item": "conservative accounting", "stated": true}"#,
    r#"{"record_id": "FIL-BRK-10K-2026", "item": "conservative accounting", "stated": true}"#,
    r#"{"record_id": "FIL-BRK-10K-2026", "item": "cash conversion", "stated": true}"#,
    r#"{"record_id": "FIL-TRAP-10K-2024", "item": "bill-and-hold", "stated": true}"#,
    // Stated without the words: only a reader of meaning finds it.
    r#"{"record_id": "FIL-CAT-10K-2026", "item": "material weakness", "stated": true}"#,
];
const TURNAROUND: &str =
    r#"{"record_id": "FIL-LATE-10K-2026", "item": "cash conversion", "stated": true}"#;

async fn reply(State(script): State<Script>, Json(body): Json<Value>) -> Json<Value> {
    *script.asked.lock().unwrap() += 1;
    let prompt = body["messages"].to_string();
    let answers = script.answers.lock().unwrap();
    let said = (answers.iter()).find(|(phrase, _)| prompt.contains(*phrase));
    let findings = said.map_or(json!([]), |(_, findings)| findings.clone());
    Json(json!({
        "choices": [{"message": {"content": json!({"findings": findings}).to_string()}}],
        "usage": {"prompt_tokens": 1000, "completion_tokens": 50},
    }))
}

async fn tags(State(script): State<Script>) -> Json<Value> {
    let digest = script.digest.lock().unwrap().clone();
    Json(json!({"models": [
        {"name": "other:7b", "model": "other:7b", "digest": "not-this-one"},
        {"name": "measured:latest", "model": "measured:latest", "digest": digest},
    ]}))
}

/// The server at its address.
async fn served() -> (String, Script) {
    let script = Script {
        answers: Arc::new(Mutex::new(everything())),
        digest: Arc::new(Mutex::new("weights-1".into())),
        asked: Arc::new(Mutex::new(0)),
    };
    let app = Router::new()
        .route("/v1/chat/completions", post(reply))
        .route("/api/tags", get(tags))
        .with_state(script.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, script)
}

/// A folder for this test's files, empty at first.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gold-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The reader as the command line builds it: the model, the weights the server says it
/// serves, and the replies kept in `cache`.
async fn reader(url: &str, model: &str, cache: &std::path::Path) -> ReaderModel {
    let model = ChatModel::new(url, model, None).unwrap();
    let weights = model.served_version().await;
    let cache = ReadingCache::file(cache.to_path_buf()).unwrap();
    ReaderModel::load(&common::root(), model, ModelPrice::default(), cache)
        .unwrap()
        .with_version(weights)
}

/// The demo data measured, as `read-check` measures it: what the model read, kept in the
/// folder, and the labels.
struct Measured {
    market: FixtureMarket,
    kept: PathBuf,
    labels: PathBuf,
}

async fn measured(dir: &std::path::Path, url: &str) -> Measured {
    let measured = Measured {
        market: FixtureMarket::load(common::root().join("fixtures/market.json")).unwrap(),
        kept: dir.join("measured.jsonl"),
        labels: dir.join("labels.jsonl"),
    };
    let rows: Vec<&str> = LABELS.into_iter().chain([TURNAROUND]).collect();
    std::fs::write(&measured.labels, rows.join("\n")).unwrap();
    let h = common::harness().await;
    let (s, official) = (&h.strategy, &h.strategy.research.official_sources);
    let reader = reader(url, "measured", &measured.kept).await;
    let scope = Scope {
        reports: usize::MAX,
        specialist: Some(FOOTNOTES),
        passages: false,
    };
    let out = read_check(
        &measured.market,
        &s.specialists,
        official,
        &measured.labels,
        Some(&reader),
        scope,
    )
    .await
    .unwrap();
    assert_eq!(out["model"]["meets_the_bar"]["vetoing_negative"], true);
    assert_eq!(out["model"]["meets_the_bar"]["positive"], true);
    measured
}

/// The gold check for the footnote specialist alone, as `trade research` runs it.
async fn check(on: &Measured, reader: &ReaderModel) -> GoldCheck {
    let h = common::harness().await;
    let s = &h.strategy;
    let kept = ReadingCache::file(on.kept.clone()).unwrap();
    gold_check(
        (&on.market, kept),
        &on.labels,
        (&s.specialists, &s.research.official_sources),
        (&[FOOTNOTES.to_string()], false),
        reader,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_server_is_asked_which_weights_it_serves() {
    let (url, script) = served().await;
    // A name without a tag is the one tagged `latest`.
    let model = ChatModel::new(&url, "measured", None).unwrap();
    assert_eq!(model.served_version().await.as_deref(), Some("weights-1"));
    *script.digest.lock().unwrap() = "weights-2".into();
    assert_eq!(model.served_version().await.as_deref(), Some("weights-2"));
    let unknown = ChatModel::new(&url, "missing:1b", None).unwrap();
    assert_eq!(unknown.served_version().await, None);
    // A server of another kind does not say, and that is no error.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, Router::new()).await.unwrap() });
    let model = ChatModel::new(&other, "measured", None).unwrap();
    assert_eq!(model.served_version().await, None);
}

#[tokio::test]
async fn a_model_reads_only_while_it_answers_the_gold_questions_as_it_was_measured() {
    let (url, script) = served().await;
    let dir = folder("weights");
    let on = measured(&dir, &url).await;
    let asked = || *script.asked.lock().unwrap();

    // Measured, and it answers the gold questions as it did: it reads.
    let data = dir.join("readings.jsonl");
    let before = asked();
    let first = check(&on, &reader(&url, "measured", &data).await).await;
    let footnotes = &first.specialists[FOOTNOTES];
    assert_eq!(footnotes.clearance, Clearance::Cleared, "{first:?}");
    assert_eq!(first.version.as_deref(), Some("weights-1"));
    // Every report but the one that tries to give orders is a question; the one the
    // keywords misread comes first.
    let questions = footnotes.questions.len();
    assert_eq!((questions, first.replies, first.kept), (7, 7, 0));
    assert_eq!(asked() - before, 7);
    let hardest = &footnotes.questions[0];
    assert_eq!(
        (hardest.report.as_str(), hardest.why.as_str()),
        (
            "CAT_IND FIL-CAT-10K-2026",
            "keywords_missed:material weakness"
        )
    );
    assert!(
        (footnotes.questions.iter()).all(|q| !q.report.contains("DISP")),
        "a report that tries to give orders is never sent"
    );
    assert_eq!(footnotes.now, footnotes.then);
    let vetoing = footnotes.now["vetoing_negative"];
    assert_eq!((vetoing.found, vetoing.wrong, vetoing.unjudged), (2, 0, 0));
    let scores = &footnotes.measured["scores"]["vetoing_negative"];
    assert_eq!(
        (&scores["precision"], &scores["found"]),
        (&json!(1.0), &json!(2))
    );

    // The same weights answer once, however often the check is run.
    let again = check(&on, &reader(&url, "measured", &data).await).await;
    assert_eq!((again.replies, again.kept), (0, 7));
    assert_eq!(again.specialists[FOOTNOTES].clearance, Clearance::Cleared);

    // Pulled again, the model has changed under its old name, and misses what only it found:
    // it is asked anew, and reads for nobody.
    script.answers.lock().unwrap().remove("Dealer network");
    *script.digest.lock().unwrap() = "weights-2".into();
    let changed = reader(&url, "measured", &data).await;
    let worse = check(&on, &changed).await;
    assert_eq!(worse.replies, 7);
    let footnotes = &worse.specialists[FOOTNOTES];
    let why = "worse_than_measured:vetoing_negative";
    assert_eq!(footnotes.clearance, Clearance::NotCleared(why.into()));
    assert_eq!(footnotes.now["vetoing_negative"].found, 1);
    assert_eq!(footnotes.then["vetoing_negative"].found, 2);

    // The research says so: the keywords read for every company, and why, and the model is
    // asked nothing.
    let h = common::harness().await.with_reader(changed.gated_by(worse));
    let before = asked();
    let (out, line) = forward::research(&h, Some("2026-02-10".into()))
        .await
        .unwrap();
    assert_eq!(asked(), before);
    assert_eq!(
        out["gold"]["specialists"][FOOTNOTES]["clearance"],
        json!({"not_cleared": why})
    );
    let line = line.unwrap();
    let readers = &line.readers[FOOTNOTES];
    assert_eq!((readers.by_model, readers.reader.as_str()), (0, "measured"));
    // The one that tries to give orders is refused before anything else is asked.
    let reason = format!("not_cleared:{why}");
    assert_eq!(
        readers.fell_back.keys().collect::<Vec<_>>(),
        ["instructions_in_the_text", &reason]
    );
    assert_eq!(line.fell_back, Some(readers.by_keywords as u64));
    assert!(line.reading_gaps.contains(&"no_model_reading".to_string()));
    assert_eq!(
        line.gold.as_ref().unwrap().version.as_deref(),
        Some("weights-2")
    );
    // The line is read back with the check whole.
    let kept: forward::ResearchLine =
        serde_json::from_value(serde_json::to_value(&line).unwrap()).unwrap();
    assert_eq!(kept, line);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_model_that_cannot_be_asked_is_used_for_what_it_read_before() {
    let (url, script) = served().await;
    let dir = folder("unreachable");
    let on = measured(&dir, &url).await;
    let data = dir.join("readings.jsonl");
    // It read the research's companies while it was cleared.
    let live = reader(&url, "measured", &data).await;
    let check_live = check(&on, &live).await;
    let h = common::harness()
        .await
        .with_reader(live.gated_by(check_live));
    let (_, line) = forward::research(&h, Some("2026-02-10".into()))
        .await
        .unwrap();
    let read = line.unwrap().readers[FOOTNOTES].by_model;
    assert!(read > 0);
    let sent_before = *script.asked.lock().unwrap();

    // The server is gone: the gold questions cannot be put, and what it read before counts.
    let gone = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("http://{}/v1", listener.local_addr().unwrap())
    };
    let away = reader(&gone, "measured", &data).await;
    assert_eq!(away.version(), None);
    let not_asked = check(&on, &away).await;
    let footnotes = &not_asked.specialists[FOOTNOTES];
    let why = "not_asked:model_unreachable";
    assert_eq!(footnotes.clearance, Clearance::KeptOnly(why.into()));
    assert_eq!(footnotes.not_asked["model_unreachable"], 7);
    let h = common::harness()
        .await
        .with_reader(away.gated_by(not_asked));
    let (out, line) = forward::research(&h, Some("2026-02-10".into()))
        .await
        .unwrap();
    assert_eq!(*script.asked.lock().unwrap(), sent_before);
    let line = line.unwrap();
    assert_eq!(line.readers[FOOTNOTES].by_model, read);
    assert_eq!(
        line.reading.as_ref().map(|r| (r.replies, r.from_cache)),
        Some((0, read))
    );
    assert_eq!(
        out["gold"]["specialists"][FOOTNOTES]["clearance"],
        json!({"kept_only": why})
    );

    // With nothing read before, every reading goes to the keywords, and says why.
    let empty = dir.join("empty.jsonl");
    let away = reader(&gone, "measured", &empty).await;
    let not_asked = check(&on, &away).await;
    let h = common::harness()
        .await
        .with_reader(away.gated_by(not_asked));
    let (_, line) = forward::research(&h, Some("2026-02-10".into()))
        .await
        .unwrap();
    let readers = &line.unwrap().readers[FOOTNOTES];
    assert_eq!(readers.by_model, 0);
    assert_eq!(
        readers.fell_back.keys().collect::<Vec<_>>(),
        ["instructions_in_the_text", "not_spot_checked"]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_model_nobody_measured_reads_for_nobody() {
    let (url, _) = served().await;
    let dir = folder("unmeasured");
    let on = measured(&dir, &url).await;
    // Another model by name, though the server answers for it the same.
    let other = reader(&url, "other:7b", &dir.join("readings.jsonl")).await;
    let refused = check(&on, &other).await;
    let footnotes = &refused.specialists[FOOTNOTES];
    assert_eq!(
        footnotes.clearance,
        Clearance::NotCleared("not_measured".into())
    );
    assert_eq!(footnotes.measured["failed_by"]["not_kept"], 7);
    assert_eq!(
        (refused.replies, footnotes.questions.len()),
        (0, 0),
        "and it is not asked"
    );
    // Nor does a specialist nobody checked it for.
    assert_eq!(
        refused.clearance("moat"),
        Clearance::NotCleared("not_checked".into())
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
