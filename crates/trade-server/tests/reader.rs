//! The specialists' reader end to end (R5): a scripted model behind a real HTTP endpoint
//! reads the demo filings for the research-only task type. Checked: a finding the keywords
//! cannot make changes the verdict, beside the keywords' own reading; the filing that tries
//! to give orders is never sent; every request holds the reply to the findings schema; the
//! same research again reads nothing and costs nothing but verification; and `read-check`
//! scores both readers against labels and counts failed readings by why.

mod common;

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use trade_adapters::{ChatModel, FixtureMarket, PaperBroker};
use trade_core::{DeliveryManifest, ReaderKind, TaskId, UsdCents};
use trade_server::agent::ModelPrice;
use trade_server::readcheck::{Scope, read_check};
use trade_server::reader::{ReaderModel, ReadingCache};
use trade_server::{Harness, PAPER_BROKER_KEY, REBALANCE, RESEARCH, Step, load_task_types};
use trade_store::Store;

/// A sentence of CAT_IND's filing, where the keywords find nothing wrong.
const CAT_SENTENCE: &str =
    "Dealer network scale advantage supported resilient aftermarket revenue and debt reduction.";

/// Every prompt the model was sent, and the reply format each asked for.
#[derive(Clone, Default)]
struct Script {
    prompts: Arc<Mutex<Vec<String>>>,
    formats: Arc<Mutex<Vec<Value>>>,
}

/// The footnote specialist reading CAT_IND reports a material weakness, quoting a real
/// sentence; the moat specialist reading BRK_VAL answers `{}`, as a model told only "JSON"
/// did; every other reading states nothing.
async fn reply(State(script): State<Script>, Json(body): Json<Value>) -> Json<Value> {
    let messages = body["messages"].to_string();
    script.prompts.lock().unwrap().push(messages.clone());
    script
        .formats
        .lock()
        .unwrap()
        .push(body["response_format"].clone());
    let cat = messages.contains("footnote_forensics") && messages.contains("Company CAT_IND");
    let brk = messages.contains("the moat specialist") && messages.contains("Company BRK_VAL");
    let findings = if cat {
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
    let script = Script::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(reply))
        .with_state(script.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let model = ChatModel::new(&url, "scripted-reader", None).unwrap();
    // 1,000 prompt tokens at $10 a million: exactly a cent a reply.
    let price = ModelPrice {
        usd_per_mtok_prompt: 10.0,
        ..ModelPrice::default()
    };
    let reader = ReaderModel::load(&common::root(), model, price, ReadingCache::memory()).unwrap();
    (reader, script)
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
    assert!(
        disp.worker_outputs
            .iter()
            .all(|o| o.assumptions.contains(&note))
    );

    // A cent a reply, booked once for the round; the same research again reads nothing
    // new and costs only the verifier's cent.
    let (second, _) = research(&h, "read-2").await;
    assert_eq!(script.prompts.lock().unwrap().len(), prompts.len());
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

/// Diagram 4: the limits hold inside a round of reading. With room for two cents of
/// replies, the model is asked twice; the keywords read the rest and the notes say why.
#[tokio::test]
async fn reading_stops_when_the_task_runs_out_of_budget() {
    let (reader, script) = scripted_reader().await;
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
    let h = Harness::new(store, market, broker, key, strategy, types)
        .await
        .unwrap()
        .with_reader(reader);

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
    };
    assert!(run(nobody).await.unwrap_err().contains("astrologer"));
}
