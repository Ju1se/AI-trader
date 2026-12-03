//! The specialists' reader end to end (R5): a scripted model behind a real HTTP endpoint
//! reads the demo filings for the research-only task type. Checked: a finding the keywords
//! cannot make changes the verdict, beside the keywords' own reading; the filing that tries
//! to give orders is never sent; every request holds the reply to the findings schema; the
//! same research again reads nothing and costs nothing but verification; and `read-check`
//! scores both readers against labels and counts failed readings by why; and several replies
//! asked for at once read the same in less time, are paid for by the hour once, and stop
//! at the task's limits.

mod common;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use trade_adapters::{ChatModel, FixtureMarket, PaperBroker, SEARCHED_FOR};
use trade_core::{DeliveryManifest, ReaderKind, TaskId, UsdCents};
use trade_server::agent::ModelPrice;
use trade_server::labels::{Texts, enter, sheet, to_judge};
use trade_server::readcheck::{Scope, read_check};
use trade_server::reader::{ReaderModel, ReadingCache};
use trade_server::{Harness, PAPER_BROKER_KEY, REBALANCE, RESEARCH, Step, load_task_types};
use trade_store::Store;

/// A sentence of CAT_IND's filing, where the keywords find nothing wrong.
const CAT_SENTENCE: &str =
    "Dealer network scale advantage supported resilient aftermarket revenue and debt reduction.";

/// Two passages as a search of the rest of CAT_IND's report would leave them. The keywords
/// find the second; only a reader of meaning finds the first.
const SUBPOENA: &str = "In May the Company received a subpoena from the SEC for documents \
                        about its dealer incentives.";
const DOUBT: &str =
    "These conditions raise substantial doubt about its ability to continue as a going concern.";

/// Every prompt the model was sent, and the reply format each asked for; how long it takes
/// to answer, and the most replies it was working on at once.
#[derive(Clone, Default)]
struct Script {
    prompts: Arc<Mutex<Vec<String>>>,
    formats: Arc<Mutex<Vec<Value>>>,
    delay_ms: Arc<AtomicU64>,
    in_flight: Arc<AtomicUsize>,
    most_at_once: Arc<AtomicUsize>,
    /// How long the first reply takes, when set; and how many prompts had come by the time
    /// it was sent back.
    first_ms: Arc<AtomicU64>,
    asked_by_the_first_reply: Arc<AtomicUsize>,
}

/// The footnote specialist reading CAT_IND reports a material weakness, quoting a real
/// sentence; the moat specialist reading BRK_VAL answers `{}`, as a model told only "JSON"
/// did; every other reading states nothing.
async fn reply(State(script): State<Script>, Json(body): Json<Value>) -> Json<Value> {
    let messages = body["messages"].to_string();
    let first = {
        let mut prompts = script.prompts.lock().unwrap();
        prompts.push(messages.clone());
        prompts.len() == 1
    };
    let now = script.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
    script.most_at_once.fetch_max(now, Ordering::SeqCst);
    let slow = script.first_ms.load(Ordering::SeqCst);
    let ms = if first && slow > 0 {
        slow
    } else {
        script.delay_ms.load(Ordering::SeqCst)
    };
    tokio::time::sleep(Duration::from_millis(ms)).await;
    if first {
        let asked = script.prompts.lock().unwrap().len();
        script
            .asked_by_the_first_reply
            .store(asked, Ordering::SeqCst);
    }
    script.in_flight.fetch_sub(1, Ordering::SeqCst);
    script
        .formats
        .lock()
        .unwrap()
        .push(body["response_format"].clone());
    let cat = messages.contains("footnote_forensics") && messages.contains("Company CAT_IND");
    let brk = messages.contains("the moat specialist") && messages.contains("Company BRK_VAL");
    let findings = if cat && messages.contains("divided by [...]") {
        json!([{"kind": "negative", "item": "sec investigation", "quote": SUBPOENA}])
    } else if cat {
        json!([{"kind": "negative", "item": "material weakness", "quote": CAT_SENTENCE}])
    } else {
        json!([])
    };
    let content = if brk {
        "{\n\n}".to_string()
    } else {
        json!({ "findings": findings }).to_string()
    };
    Json(json!({
        "choices": [{"message": {"role": "assistant", "content": content}}],
        "usage": {"prompt_tokens": 1000, "completion_tokens": 50},
    }))
}

async fn scripted_reader() -> (ReaderModel, Script) {
    // 1,000 prompt tokens at $10 a million: exactly a cent a reply.
    let price = ModelPrice {
        usd_per_mtok_prompt: 10.0,
        ..ModelPrice::default()
    };
    scripted(price, ReadingCache::memory()).await
}

async fn scripted(price: ModelPrice, cache: ReadingCache) -> (ReaderModel, Script) {
    let script = Script::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(reply))
        .with_state(script.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let model = ChatModel::new(&url, "scripted-reader", None).unwrap();
    let reader = ReaderModel::load(&common::root(), model, price, cache).unwrap();
    (reader, script)
}

/// The demo harness with a research task type that has room for two cents of replies.
async fn two_cents_of_reading(reader: ReaderModel) -> Harness {
    let root = common::root();
    let strategy = trade_server::Strategy::load(root.join("config/strategy.toml")).unwrap();
    let mut types = load_task_types(root.join("config/task_types")).unwrap();
    let research_type = types.iter_mut().find(|t| t.task_type == RESEARCH).unwrap();
    let limits = &mut research_type.budget_limits;
    limits.max_spend = UsdCents::from_cents(limits.reserved_close_spend.cents() + 2);
    research_type.version.push_str("-test");
    let market = FixtureMarket::load(root.join("fixtures/market.json")).unwrap();
    let store = Store::connect(":memory:").await.unwrap();
    let broker = PaperBroker::new(PAPER_BROKER_KEY);
    let key = Some(PAPER_BROKER_KEY.to_string());
    Harness::new(store, market, broker, key, strategy, types)
        .await
        .unwrap()
        .with_reader(reader)
}

async fn research(h: &Harness, trigger: &str) -> (TaskId, DeliveryManifest) {
    let mut request = h.research_request("2026-02-10");
    request.trigger_key = Some(trigger.into());
    let (task, _) = h.start("pm_alice", "test", &request).await.unwrap();
    let Step::Delivered(manifest) = h.advance(&task.task_id).await.unwrap() else {
        panic!("research was not delivered")
    };
    (task.task_id, manifest)
}

/// The reader's cost entries of a task: one per round, however many replies.
async fn reader_costs(h: &Harness, task: &TaskId) -> usize {
    let events = h.store.events(task).await.unwrap();
    let costs = events
        .iter()
        .filter(|e| e.kind == "cost" && e.actor == "reader");
    costs.count()
}

#[tokio::test]
async fn a_model_reads_for_the_specialists_beside_the_keywords() {
    let (reader, script) = scripted_reader().await;
    let h = common::harness().await.with_reader(reader);
    let (first, manifest) = research(&h, "read-1").await;
    assert!(manifest.criteria_results.values().all(|ok| *ok));
    let report = manifest.report.unwrap();

    // The model's finding vetoes CAT_IND; the keywords' reading, beside it, still holds it.
    let baseline = report
        .baseline
        .as_ref()
        .expect("the keywords' reading is set beside");
    assert!(baseline.selection.contains_key("CAT_IND"));
    assert!(!report.selection.contains_key("CAT_IND"));
    let cat = report.conclusions.iter().find(|c| c.ticker == "CAT_IND");
    let vetoed = |r: &String| r.starts_with("footnote_forensics_hard_veto");
    assert!(cat.unwrap().veto_reasons.iter().any(vetoed));
    // What went wrong by the keywords and the model left out is listed for a person.
    let open = report.open_hypotheses.join("\n");
    let left_out = "TRAP_CO: footnote_forensics found \"bill-and-hold\" by the keywords";
    assert!(open.contains(left_out), "{open}");

    // The filing that tries to give orders was never sent; the keywords read it.
    let prompts = script.prompts.lock().unwrap().clone();
    assert!(!prompts.is_empty() && prompts.iter().all(|p| !p.contains("DISP_CORP")));
    // Every reply was held to the findings schema, not only asked for in the prompt.
    let formats = script.formats.lock().unwrap().clone();
    let schema = |f: &Value| {
        f["type"] == "json_schema" && f["json_schema"]["schema"]["required"] == json!(["findings"])
    };
    assert!(formats.len() == prompts.len() && formats.iter().all(schema));
    // Each item is listed with what it means and what does not count.
    let footnotes = prompts.iter().find(|p| p.contains("footnote_forensics"));
    let meaning = "- restatement: previously issued financial statements corrected for an error";
    assert!(footnotes.unwrap().contains(meaning));
    let decisions = h.store.evaluations(&first).await.unwrap();
    let disp = decisions.iter().find(|d| d.ticker == "DISP_CORP").unwrap();
    let note = "read_by:keywords:instructions_in_the_text".to_string();
    // The task type has the model read for the footnote specialist alone, the one it was
    // measured for. The other two read with the keywords by design, and say nothing of it.
    for output in &disp.worker_outputs {
        let fell_back = output.assumptions.contains(&note);
        assert_eq!(
            fell_back,
            output.agent == "footnote_forensics",
            "{}",
            output.agent
        );
    }
    assert!(prompts.iter().all(|p| p.contains("footnote_forensics")));
    let by_design = (decisions.iter().flat_map(|d| &d.worker_outputs))
        .filter(|o| o.agent != "footnote_forensics")
        .all(|o| o.assumptions.iter().all(|a| !a.starts_with("read_by:")));
    assert!(by_design);

    // A cent a reply, booked once for the round; the same research again reads nothing
    // new and costs only the verifier's cent.
    let (second, _) = research(&h, "read-2").await;
    assert_eq!(script.prompts.lock().unwrap().len(), prompts.len());
    // What each round took is kept for the record: all fresh at first, all from before then.
    let round = |task| h.reading_round(task).map(|r| (r.replies, r.cached));
    assert_eq!(round(&first), Some((prompts.len(), 0)));
    assert_eq!(round(&second), Some((0, prompts.len())));
    let first_spend = h.task(&first).await.unwrap().spend.cents();
    let second_spend = h.task(&second).await.unwrap().spend.cents();
    assert_eq!((first_spend, second_spend), (1 + prompts.len() as i64, 1));
    assert_eq!(
        (
            reader_costs(&h, &first).await,
            reader_costs(&h, &second).await
        ),
        (1, 0)
    );
}

/// A task type that names no specialists has the model read for all three, as before the
/// setting existed; one that names a specialist there is not is refused at start-up.
#[tokio::test]
async fn a_task_type_says_which_specialists_the_model_reads_for() {
    let root = common::root();
    let harness = |named: Vec<String>, reader: Option<ReaderModel>| async {
        let strategy = trade_server::Strategy::load(root.join("config/strategy.toml")).unwrap();
        let mut types = load_task_types(root.join("config/task_types")).unwrap();
        let research_type = types.iter_mut().find(|t| t.task_type == RESEARCH).unwrap();
        research_type.reader_specialists = named;
        research_type.version.push_str("-test");
        let market = FixtureMarket::load(root.join("fixtures/market.json")).unwrap();
        let store = Store::connect(":memory:").await.unwrap();
        let broker = PaperBroker::new(PAPER_BROKER_KEY);
        let key = Some(PAPER_BROKER_KEY.to_string());
        let h = Harness::new(store, market, broker, key, strategy, types).await;
        h.map(|h| match reader {
            Some(reader) => h.with_reader(reader),
            None => h,
        })
    };
    let (reader, script) = scripted_reader().await;
    let everyone = harness(vec![], Some(reader)).await.unwrap();
    research(&everyone, "read-all").await;
    let prompts = script.prompts.lock().unwrap().clone();
    for specialist in [
        "the moat specialist",
        "management_capalloc",
        "footnote_forensics",
    ] {
        assert!(
            prompts.iter().any(|p| p.contains(specialist)),
            "{specialist}"
        );
    }
    let unknown = harness(vec!["astrologer".into()], None).await;
    assert!(unknown.is_err_and(|e| e.to_string().contains("astrologer")));
}

/// Diagram 4: the limits hold inside a round of reading. With room for two cents of
/// replies, the model is asked twice; the keywords read the rest and the notes say why.
#[tokio::test]
async fn reading_stops_when_the_task_runs_out_of_budget() {
    let (reader, script) = scripted_reader().await;
    let h = two_cents_of_reading(reader).await;

    let (task, manifest) = research(&h, "read-budget").await;
    assert_eq!(script.prompts.lock().unwrap().len(), 2);
    let report = manifest.report.unwrap();
    let fell_back = |gap: &String| gap.starts_with("model_reading_fell_back_to_keywords:");
    assert!(
        report.data_gaps.iter().any(fell_back),
        "{:?}",
        report.data_gaps
    );
    let decisions = h.store.evaluations(&task).await.unwrap();
    let stopped = "read_by:keywords:stopped_by_limit:max_spend".to_string();
    let outputs = decisions.iter().flat_map(|d| &d.worker_outputs);
    assert!(outputs.filter(|o| o.assumptions.contains(&stopped)).count() > 2);
}

/// Asked for four replies at once, the round still stops at the limit: nothing new is asked
/// once two cents are spent, and only the replies already asked for come on top, three at
/// most.
#[tokio::test]
async fn a_round_of_several_replies_at_once_stops_at_the_limit_too() {
    let (reader, script) = scripted_reader().await;
    let h = two_cents_of_reading(reader.at_once(4)).await;

    let (_, manifest) = research(&h, "read-budget-4").await;
    let asked = script.prompts.lock().unwrap().len();
    assert!((4..=5).contains(&asked), "{asked} replies were asked for");
    let fell_back = |gap: &String| gap.starts_with("model_reading_fell_back_to_keywords:");
    assert!(manifest.report.unwrap().data_gaps.iter().any(fell_back));
}

/// Diagram 2 DECOMPOSE: readings do not depend on each other, so a model server that
/// answers several at once is asked for several. The readings are the same as one at a
/// time; the round takes less time; and an hour of the model is paid for once.
#[tokio::test]
async fn replies_asked_for_together_read_the_same_in_less_time() {
    let h = common::harness().await;
    let labels = std::env::temp_dir().join("no-such-labels.jsonl");
    let (s, official) = (&h.strategy, &h.strategy.research.official_sources);
    // A dollar a second of the model's time, and nothing a token.
    let by_the_hour = || ModelPrice {
        usd_per_hour: 3_600.0,
        ..ModelPrice::default()
    };
    let mut runs = Vec::new();
    for (at_once, delay_ms) in [(1, 0), (4, 150)] {
        let name = format!("readings-{}-{at_once}.jsonl", std::process::id());
        let file = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&file);
        let cache = ReadingCache::file(file.clone()).unwrap();
        let (reader, script) = scripted(by_the_hour(), cache).await;
        script.delay_ms.store(delay_ms, Ordering::SeqCst);
        let reader = reader.at_once(at_once);
        let scope = Scope::default();
        let out = read_check(
            &h.market,
            &s.specialists,
            official,
            &labels,
            Some(&reader),
            scope,
        )
        .await
        .unwrap();
        // The server worked on as many replies at once as it was asked for, and no more.
        assert_eq!(script.most_at_once.load(Ordering::SeqCst), at_once);
        // Each of the 21 replies is kept once, whoever came back first.
        let kept = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            (out["model"]["replies"].as_u64(), kept.lines().count()),
            (Some(21), 21)
        );
        std::fs::remove_file(&file).unwrap();
        runs.push(out);
    }
    let (one, four) = (&runs[0], &runs[1]);
    for same in ["pairs", "readers", "unlabelled"] {
        assert_eq!(one[same], four[same], "{same}");
    }
    assert_eq!(one["model"]["failed_by"], four["model"]["failed_by"]);
    // One at a time, 21 replies of 0.15 s take over three seconds; four at a time took
    // under a third of that, and the model's time is paid for as it passed, not per reply.
    let of = |key: &str| four["model"][key].as_f64().unwrap();
    let one_at_a_time = 21.0 * 0.15;
    assert!(
        of("wall_seconds") * 3.0 < one_at_a_time,
        "{}",
        of("wall_seconds")
    );
    assert!(of("usd") <= of("wall_seconds") && of("usd") * 3.0 < one_at_a_time);
}

/// One slow reply holds up no others: while it is out, the rest of the round is asked for,
/// four at a time.
#[tokio::test]
async fn a_slow_reply_does_not_hold_up_the_others() {
    let h = common::harness().await;
    let labels = std::env::temp_dir().join("no-such-labels.jsonl");
    let (s, official) = (&h.strategy, &h.strategy.research.official_sources);
    let (reader, script) = scripted(ModelPrice::default(), ReadingCache::memory()).await;
    script.delay_ms.store(10, Ordering::SeqCst);
    script.first_ms.store(800, Ordering::SeqCst);
    let reader = reader.at_once(4);
    let scope = Scope::default();
    let out = read_check(
        &h.market,
        &s.specialists,
        official,
        &labels,
        Some(&reader),
        scope,
    )
    .await
    .unwrap();
    assert_eq!(out["model"]["replies"], 21);
    // Kept in order, the round would have waited with three replies back and none asked.
    assert_eq!(script.asked_by_the_first_reply.load(Ordering::SeqCst), 21);
}

/// A reader that is not a server is answered from a folder: the prompts are left there, the
/// readings wait, and replies written there are read, checked and scored on the next run.
#[tokio::test]
async fn a_reader_can_be_answered_from_a_folder() {
    let folder = std::env::temp_dir().join(format!("replies-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let model = ChatModel::new("http://127.0.0.1:9/v1", "by-hand", None).unwrap();
    let price = ModelPrice::default();
    let reader = ReaderModel::load(&common::root(), model, price, ReadingCache::memory())
        .unwrap()
        .answered_from(folder.clone());
    let h = common::harness().await;
    let (s, labels) = (&h.strategy, folder.join("no-labels.jsonl"));
    let official = &s.research.official_sources;
    let check = || {
        read_check(
            &h.market,
            &s.specialists,
            official,
            &labels,
            Some(&reader),
            Scope::default(),
        )
    };

    // Nothing is answered yet: every reading that would be sent waits, with its prompt left.
    let waiting = check().await.unwrap();
    let why = json!({"instructions_in_the_text": 3, "waiting_for_a_reply": 21});
    assert_eq!(waiting["model"]["failed_by"], why);
    let prompts: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().collect();
    assert_eq!(prompts.len(), 21);

    // Someone answers: one finding for CAT_IND's footnotes, nothing for the rest.
    for prompt in prompts {
        let text = std::fs::read_to_string(prompt.path()).unwrap();
        assert!(text.lines().all(|line| line.chars().count() <= 160));
        let cat = text.contains("footnote_forensics") && text.contains("Company CAT_IND");
        let findings = if cat {
            json!([{"kind": "negative", "item": "material weakness", "quote": CAT_SENTENCE}])
        } else {
            json!([])
        };
        let name = prompt
            .file_name()
            .to_string_lossy()
            .replace(".prompt.txt", ".reply.json");
        std::fs::write(
            folder.join(name),
            json!({ "findings": findings }).to_string(),
        )
        .unwrap();
    }
    let answered = check().await.unwrap();
    assert_eq!(
        answered["model"]["failed_by"],
        json!({"instructions_in_the_text": 3})
    );
    assert_eq!(
        answered["readers"]["by-hand"]["vetoing_negative"]["reported"],
        1
    );
    std::fs::remove_dir_all(&folder).unwrap();
}

/// The rebalance never reads with a model: a task type that writes cannot ask for it.
#[test]
fn only_a_task_type_that_writes_nothing_may_read_with_a_model() {
    let types = load_task_types(common::root().join("config/task_types")).unwrap();
    let research = types.iter().find(|t| t.task_type == RESEARCH).unwrap();
    assert_eq!(research.reader, ReaderKind::Model);
    let mut rebalance = types
        .into_iter()
        .find(|t| t.task_type == REBALANCE)
        .unwrap();
    rebalance.reader = ReaderKind::Model;
    assert!(rebalance.validate().is_err());
}

#[tokio::test]
async fn read_check_scores_both_readers_against_the_labels() {
    let (reader, _) = scripted_reader().await;
    let h = common::harness().await;
    let labels = std::env::temp_dir().join(format!("labels-{}.jsonl", std::process::id()));
    let rows = [
        r#"{"record_id": "FIL-TRAP-10K-2024", "item": "bill-and-hold", "stated": true}"#,
        r#"{"record_id": "FIL-CAT-10K-2026", "item": "material weakness", "stated": false}"#,
    ];
    std::fs::write(&labels, rows.join("\n")).unwrap();
    let s = &h.strategy;
    let official = &s.research.official_sources;
    let out = read_check(
        &h.market,
        &s.specialists,
        official,
        &labels,
        Some(&reader),
        Scope::default(),
    )
    .await
    .unwrap();
    let vetoing = |by: &str| out["readers"][by]["vetoing_negative"].clone();
    assert_eq!(vetoing("keywords")["precision"], 1.0);
    assert_eq!(vetoing("scripted-reader")["precision"], 0.0);
    assert_eq!(vetoing("keywords")["recall_insufficient_sample"], true);
    assert_eq!(out["model"]["meets_the_bar"]["vetoing_negative"], false);
    // Eight reports, three specialists each; DISP_CORP's three readings are never sent, and
    // the `{}` for BRK_VAL's moat is no reading.
    assert_eq!(
        (&out["reports"], &out["model"]["readings"]),
        (&json!(8), &json!(24))
    );
    assert_eq!(out["model"]["failed"], 4);
    let why = json!({"instructions_in_the_text": 3, "unreadable_reply": 1});
    assert_eq!(out["model"]["failed_by"], why);
    // What nobody has labelled is listed, with the sentence that shows it.
    let unlabelled = out["unlabelled"].as_array().unwrap();
    let insider = unlabelled
        .iter()
        .find(|u| u["item"] == "insider selling")
        .unwrap();
    assert_eq!(insider["record_id"], "FIL-DISP-10K-2026");
    assert_eq!(insider["by"], json!(["keywords"]));
    assert!(
        insider["text"]
            .as_str()
            .unwrap()
            .contains("insider selling")
    );
    // Every pair is listed with who reported it and what its label says.
    let pairs = out["pairs"].as_array().unwrap();
    let trap = (pairs.iter())
        .find(|p| p["record_id"] == "FIL-TRAP-10K-2024" && p["item"] == "bill-and-hold")
        .unwrap();
    assert_eq!(
        (&trap["stated"], &trap["class"]),
        (&json!(true), &json!("vetoing_negative"))
    );
    assert!(trap["by"].as_array().unwrap().contains(&json!("keywords")));
    assert!(pairs.iter().any(|p| p["stated"].is_null()));
    std::fs::remove_file(&labels).unwrap();
}

/// Reading can be for one specialist alone, and of more or fewer reports than the usual
/// sample: then only that specialist's items are read and scored.
#[tokio::test]
async fn read_check_reads_for_one_specialist_and_a_given_number_of_reports() {
    let h = common::harness().await;
    let labels = std::env::temp_dir().join("no-such-labels.jsonl");
    let (s, official) = (&h.strategy, &h.strategy.research.official_sources);
    let run = |scope| read_check(&h.market, &s.specialists, official, &labels, None, scope);
    let classes = |out: &Value| -> Vec<String> {
        let all = out["pairs"].as_array().unwrap().iter();
        let mut classes: Vec<String> = all.map(|p| p["class"].as_str().unwrap().into()).collect();
        classes.sort();
        classes.dedup();
        classes
    };
    let everyone = run(Scope::default()).await.unwrap();
    assert_eq!(
        classes(&everyone),
        ["other_negative", "positive", "vetoing_negative"]
    );
    let footnotes = Scope {
        reports: 0,
        specialist: Some("footnote_forensics"),
        passages: false,
    };
    let one = run(footnotes).await.unwrap();
    assert!(!classes(&one).contains(&"other_negative".to_string()));
    assert!(classes(&one).contains(&"vetoing_negative".to_string()));
    // No room beyond the reports a rule flags.
    assert_eq!(one["reports"], one["flagged_reports"]);
    assert!(one["reports"].as_u64().unwrap() < everyone["reports"].as_u64().unwrap());
    let nobody = Scope {
        reports: 40,
        specialist: Some("astrologer"),
        passages: false,
    };
    assert!(run(nobody).await.unwrap_err().contains("astrologer"));
}

/// The passages searched out of the rest of a report are read in a call of their own, for
/// what went wrong alone and by the footnote specialist alone, and scored apart: the
/// sections are asked about in the same words as before, and a label on one is no part of
/// the other's score.
#[tokio::test]
async fn read_check_reads_the_passages_apart_from_the_sections() {
    let h = common::harness().await;
    let raw = std::fs::read_to_string(common::root().join("fixtures/market.json")).unwrap();
    let mut market: Value = serde_json::from_str(&raw).unwrap();
    let filings = market["filings"].as_array_mut().unwrap();
    let mut passages = (filings.iter())
        .find(|f| f["record_id"] == "FIL-CAT-10K-2026")
        .unwrap()
        .clone();
    passages["record_id"] = json!("FIL-CAT-10K-2026:passages");
    passages["section"] = json!("passages");
    passages["content"] = json!(format!("{SUBPOENA} [...] {DOUBT}"));
    filings.push(passages);
    let market = FixtureMarket::parse(&market.to_string()).unwrap();
    let labels = std::env::temp_dir().join(format!("labels-p-{}.jsonl", std::process::id()));
    let rows = [
        r#"{"record_id": "FIL-TRAP-10K-2024", "item": "bill-and-hold", "stated": true}"#,
        r#"{"record_id": "FIL-CAT-10K-2026:passages", "item": "sec investigation", "stated": true}"#,
        r#"{"record_id": "FIL-CAT-10K-2026:passages", "item": "going concern", "stated": true}"#,
    ];
    std::fs::write(&labels, rows.join("\n")).unwrap();
    let (s, official) = (&h.strategy, &h.strategy.research.official_sources);
    let run = |reader, passages| {
        let scope = Scope {
            passages,
            ..Scope::default()
        };
        read_check(&market, &s.specialists, official, &labels, reader, scope)
    };
    let records = |out: &Value| -> Vec<String> {
        let all = out["pairs"].as_array().unwrap().iter();
        all.map(|p| p["record_id"].as_str().unwrap().to_string())
            .collect()
    };

    // The sections, with the passages in the data: read and scored as without them.
    let (reader, script) = scripted_reader().await;
    let sections = run(Some(&reader), false).await.unwrap();
    assert_eq!(
        (&sections["read"], &sections["model"]["readings"]),
        (&json!("sections"), &json!(24))
    );
    assert!(records(&sections).iter().all(|r| !r.ends_with(":passages")));
    assert_eq!(
        sections["readers"]["keywords"]["vetoing_negative"]["true_in_pool"],
        1
    );
    let sent = script.prompts.lock().unwrap().join("\n");
    assert!(!sent.contains("subpoena") && !sent.contains("divided by [...]"));

    // The passages: one report has any, and one specialist reads them.
    let (reader, script) = scripted_reader().await;
    let searched = run(Some(&reader), true).await.unwrap();
    assert_eq!(
        (&searched["read"], &searched["model"]["readings"]),
        (&json!("passages"), &json!(1))
    );
    let sent = script.prompts.lock().unwrap().join("\n");
    assert!(sent.contains("footnote_forensics") && sent.contains("divided by [...]"));
    assert!(sent.contains("report only what went wrong") && !sent.contains(CAT_SENTENCE));
    assert!(records(&searched).iter().all(|r| r.ends_with(":passages")));
    let vetoing = |by: &str| searched["readers"][by]["vetoing_negative"].clone();
    // Two items are true of the report by its passages. The keywords find the going
    // concern; the model, as scripted, the subpoena.
    assert_eq!(vetoing("keywords")["true_in_pool"], 2);
    assert_eq!(
        (
            &vetoing("keywords")["found"],
            &vetoing("scripted-reader")["found"]
        ),
        (&json!(1), &json!(1))
    );
    assert_eq!(vetoing("scripted-reader")["precision"], 1.0);
    let by = |item: &str| -> Value {
        let pairs = searched["pairs"].as_array().unwrap();
        pairs.iter().find(|p| p["item"] == item).unwrap()["by"].clone()
    };
    assert_eq!(
        (by("sec investigation"), by("going concern")),
        (json!(["model"]), json!(["keywords"]))
    );

    // Nobody else reads them.
    let moat = Scope {
        specialist: Some("moat"),
        passages: true,
        ..Scope::default()
    };
    let refused = read_check(&market, &s.specialists, official, &labels, None, moat).await;
    assert!(refused.unwrap_err().contains("footnote_forensics alone"));
    std::fs::remove_file(&labels).unwrap();
}

/// A sheet lists what nobody has judged. Of searched passages that is every item whose
/// words are in them, before any model reads them; a pair that has a label is not asked
/// again; and when the text under a label changes, the label is left out of the score,
/// named, and the pair is back on the sheet.
#[tokio::test]
async fn a_sheet_lists_what_nobody_has_judged_and_what_was_judged_on_another_text() {
    let h = common::harness().await;
    let raw = std::fs::read_to_string(common::root().join("fixtures/market.json")).unwrap();
    let with_passages = |content: String| {
        let mut market: Value = serde_json::from_str(&raw).unwrap();
        let filings = market["filings"].as_array_mut().unwrap();
        let mut passages = (filings.iter())
            .find(|f| f["record_id"] == "FIL-CAT-10K-2026")
            .unwrap()
            .clone();
        passages["record_id"] = json!("FIL-CAT-10K-2026:passages");
        passages["section"] = json!("passages");
        passages["content"] = json!(content);
        filings.push(passages);
        FixtureMarket::parse(&market.to_string()).unwrap()
    };
    let market = with_passages(format!("{SUBPOENA} [...] {DOUBT}"));
    let labels = std::env::temp_dir().join(format!("labels-s-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&labels);
    let (s, official) = (&h.strategy, &h.strategy.research.official_sources);
    let searched = Scope {
        passages: true,
        ..Scope::default()
    };
    let passages = "FIL-CAT-10K-2026:passages".to_string();
    let pair = |item: &str| (passages.clone(), item.to_string());

    // The items a report is searched for are the footnote specialist's own.
    let vetoes = &s.specialists.footnote_forensics.filings.negative;
    assert!(
        SEARCHED_FOR
            .iter()
            .all(|item| vetoes.iter().any(|v| v == item))
    );

    // Both items are to be judged, though the keywords report one and no model has read.
    let pairs = unjudged(&market, s, &labels, searched).await;
    assert_eq!(pairs, [pair("going concern"), pair("sec investigation")]);

    // One answered: the other is left, and the label is in the score.
    let reports = market.reports(official).unwrap();
    let texts = Texts::of(&reports);
    let (page, rows) = sheet(&pairs, &texts, &s.specialists.meanings, &BTreeMap::new(), 1);
    assert!(page.contains("**going concern**") && !page.contains("keywords"));
    enter(&labels, &texts, &rows, "1,是", "a person", false).unwrap();
    let pairs = unjudged(&market, s, &labels, searched).await;
    assert_eq!(pairs, [pair("sec investigation")]);
    let out = read_check(&market, &s.specialists, official, &labels, None, searched)
        .await
        .unwrap();
    assert_eq!(
        (&out["labels"], &out["stale_labels"]),
        (&json!(1), &json!([]))
    );
    assert_eq!(
        out["readers"]["keywords"]["vetoing_negative"]["true_in_pool"],
        1
    );

    // The passages are searched anew and come out otherwise: the label judged another text.
    let market = with_passages(format!("{DOUBT} [...] {SUBPOENA}"));
    let out = read_check(&market, &s.specialists, official, &labels, None, searched)
        .await
        .unwrap();
    assert_eq!(out["labels"], 0);
    assert_eq!(
        out["stale_labels"],
        json!([{"record_id": passages, "item": "going concern"}])
    );
    assert_eq!(
        out["readers"]["keywords"]["vetoing_negative"]["true_in_pool"],
        0
    );
    let pairs = unjudged(&market, s, &labels, searched).await;
    assert_eq!(pairs, [pair("going concern"), pair("sec investigation")]);

    // The sections: what the keywords report and nobody has judged, a row for each.
    let sections = Scope::default();
    let pairs = unjudged(&market, s, &labels, sections).await;
    assert!(
        !pairs.is_empty()
            && pairs
                .iter()
                .all(|(record, _)| !record.ends_with(":passages"))
    );
    assert!(pairs.contains(&("FIL-TRAP-10K-2024".to_string(), "bill-and-hold".to_string())));
    std::fs::remove_file(&labels).unwrap();
}

/// The pairs a sheet would list.
async fn unjudged(
    market: &FixtureMarket,
    s: &trade_server::Strategy,
    labels: &std::path::Path,
    scope: Scope<'_>,
) -> Vec<(String, String)> {
    let official = &s.research.official_sources;
    to_judge(market, &s.specialists, official, labels, None, scope)
        .await
        .unwrap()
}
