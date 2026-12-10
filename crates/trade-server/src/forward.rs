//! The forward record: a line in a data folder's ledger (`experiments.jsonl`) for each day
//! researched, written before anyone knows what comes next, and settled later by
//! [`crate::track`]. This module owns what such a line holds, [`ResearchLine`]: `trade
//! research` and `trade forward` write it and `trade track` reads it, through the one type,
//! so that a field cannot be renamed on one side only.

use std::collections::BTreeMap;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use trade_core::{AsOfDate, CommitteeDecision, PitMarketSource, ReaderKind, TaskTypeConfig};
use trade_quant::quant_schedule;
use trade_research::{FELL_BACK_TO_KEYWORDS, NO_MODEL_READING, ReadBy};

use crate::api::step_view;
use crate::gold::GoldCheck;
use crate::jsonl;
use crate::workflow::{Harness, RESEARCH, Step};

/// Weights by ticker.
pub type Weights = BTreeMap<String, f64>;

/// Who read for one specialist on a day: the reader the task type names for it, and how
/// many companies the model read and how many the keywords read, those by why.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReaderCounts {
    pub reader: String,
    pub by_model: usize,
    pub by_keywords: usize,
    pub fell_back: BTreeMap<String, usize>,
}

/// What the reading model did on a day: replies asked for, readings the cache had, readings
/// it could not make, and the seconds and dollars of the replies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub replies: usize,
    pub from_cache: usize,
    pub not_read: usize,
    pub seconds: f64,
    pub usd: f64,
}

/// The headline of a `research` line in the ledger. A field kept only since some day is
/// missing from older lines, and reads as empty there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResearchLine {
    /// The day researched.
    pub as_of_date: String,
    /// The last day of the data.
    #[serde(default)]
    pub data_through: Option<String>,
    /// The task type and its version, as `name@version`.
    #[serde(default)]
    pub task_type: Option<String>,
    /// Who was to read for the specialists the task type has a model read for: the model's
    /// name, or `keywords`.
    #[serde(default = "keywords")]
    pub reader: String,
    /// By specialist, who read for it.
    #[serde(default)]
    pub readers: BTreeMap<String, ReaderCounts>,
    /// Readings the model was to make that the keywords made instead.
    #[serde(default)]
    pub fell_back: Option<u64>,
    /// What the report would hold: read by `reader`, or by the keywords where the model
    /// read nothing (see [`ResearchLine::selections`]).
    #[serde(default)]
    pub selection: Option<Weights>,
    /// What the quant screen alone would hold on the day.
    #[serde(default)]
    pub quant_selection: Option<Weights>,
    /// Every company the screen could choose from on the day.
    #[serde(default)]
    pub universe: Vec<String>,
    /// The report's conclusions, company by company.
    #[serde(default)]
    pub conclusions: Value,
    /// The report's gaps that say how the reading went.
    #[serde(default)]
    pub reading_gaps: Vec<String>,
    /// What the run took, in seconds and in dollars.
    #[serde(default)]
    pub seconds: Option<f64>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    /// With a reading model: what it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<Reading>,
    /// With a reading model: the SHA-256 of its prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_sha256: Option<String>,
    /// With a reading model: what the keywords' reading would hold on the same day, and its
    /// conclusions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyword_selection: Option<Weights>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyword_conclusions: Option<Value>,
    /// With a reading model: how far it was cleared to read for each specialist, and on
    /// what (see [`crate::gold`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gold: Option<GoldCheck>,
}

fn keywords() -> String {
    "keywords".into()
}

impl ResearchLine {
    /// The selections the line holds, each by who chose it: the reading model, `keywords`,
    /// or `quant`. With no reading by the model, what is held is the keywords' choice,
    /// whatever model was named.
    pub fn selections(&self) -> Result<Vec<(String, &Weights)>, String> {
        let unread = self.reading_gaps.iter().any(|gap| gap == NO_MODEL_READING);
        let reader = self.reader.as_str();
        let mut held = Vec::new();
        match (&self.selection, &self.keyword_selection) {
            (Some(model), Some(keywords)) => {
                held.extend([(reader.to_string(), model), ("keywords".into(), keywords)]);
            }
            (Some(only), None) if reader == "keywords" || unread => {
                held.push(("keywords".into(), only));
            }
            (Some(only), None) => held.push((reader.to_string(), only)),
            (None, _) => {
                return Err(format!(
                    "the research line of {} holds no selection",
                    self.as_of_date
                ));
            }
        }
        held.extend((self.quant_selection.iter()).map(|quant| ("quant".into(), quant)));
        Ok(held)
    }

    /// How many readings the model was to make and the keywords made instead. Lines written
    /// before that count was kept say only whether there were any, in their gaps: then the
    /// count is unknown, and taken as more than any.
    fn fell_back(&self) -> u64 {
        match self.fell_back {
            _ if self.reader == "keywords" => 0,
            Some(fell_back) => fell_back,
            None if self.reading_gaps.is_empty() => 0,
            None => u64::MAX,
        }
    }
}

/// By specialist: who the task type has read for it, and how the reading of each examined
/// company went. A reading the model was to make and did not is counted with its reason.
fn readers(
    decisions: &[CommitteeDecision],
    model: Option<&str>,
    config: &TaskTypeConfig,
) -> BTreeMap<String, ReaderCounts> {
    let mut by: BTreeMap<&str, (usize, usize, BTreeMap<String, usize>)> = BTreeMap::new();
    for output in decisions.iter().flat_map(|d| &d.worker_outputs) {
        let (by_model, by_keywords, fell_back) = by.entry(&output.agent).or_default();
        match ReadBy::of(output) {
            Some(ReadBy::Model(_)) => *by_model += 1,
            Some(ReadBy::Keywords(why)) => {
                *by_keywords += 1;
                *fell_back.entry(why.to_string()).or_default() += 1;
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
            let counts = ReaderCounts {
                reader: reader.to_string(),
                by_model,
                by_keywords,
                fell_back,
            };
            (agent.to_string(), counts)
        })
        .collect()
}

/// One research-only task as of `as_of`, the data's last day when none is given: what it
/// did, and the line the ledger is to keep for it when it delivered a report. Nothing is
/// written here.
pub async fn research(
    h: &Harness,
    as_of: Option<String>,
) -> Result<(Value, Option<ResearchLine>), String> {
    let config = &h.task_types[RESEARCH];
    if h.reader.is_some() && config.reader == ReaderKind::Keywords {
        return Err(
            "--reader-model: this folder's research task type reads with the keywords; \
                    rerun `trade data` to refresh its copy of the task types"
                .into(),
        );
    }
    let failed = |e: trade_core::GateError| e.to_string();
    let started = Instant::now();
    let last = h.market.last_trade_date().map(str::to_string);
    let as_of = (as_of.or_else(|| last.clone())).ok_or("the data has no prices")?;
    let mut request = h.research_request(&as_of);
    request.trigger_key = Some(trade_store::new_id(&format!("research-{as_of}")));
    let (task, _) = h.start("pm_alice", "cli", &request).await.map_err(failed)?;
    let step = h.advance(&task.task_id).await.map_err(failed)?;
    let report = match &step {
        Step::Delivered(manifest) => manifest.report.clone(),
        _ => None,
    };
    let gold = h.reader.as_ref().and_then(|reader| reader.gold());
    let mut out = json!({
        "task": task.task_id,
        "as_of_date": as_of,
        "step": step_view(&step),
        "report": report,
    });
    if let Some(check) = gold {
        out["gold"] = json!(check);
    }
    let Some(report) = &report else {
        return Ok((out, None));
    };
    let weights = |selection: &BTreeMap<String, trade_core::WeightBps>| -> Weights {
        (selection.iter())
            .map(|(ticker, weight)| (ticker.clone(), weight.as_ratio()))
            .collect()
    };
    let (s, reader) = (&h.strategy, h.reader.as_ref());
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
    let decisions = h.store.evaluations(&task.task_id).await.map_err(failed)?;
    let readers = readers(&decisions, reader.map(|r| r.model.name()), config);
    let fell_back = (readers.values())
        .flat_map(|counts| counts.fell_back.values())
        .sum::<usize>() as u64;
    let gaps = (report.data_gaps.iter())
        .filter(|gap| gap.starts_with(FELL_BACK_TO_KEYWORDS) || *gap == NO_MODEL_READING);
    let cost_usd = h
        .task(&task.task_id)
        .await
        .map_err(failed)?
        .spend
        .to_dollars();
    let mut line = ResearchLine {
        as_of_date: as_of.clone(),
        data_through: last,
        task_type: Some(format!("{RESEARCH}@{}", config.version)),
        reader: reader.map_or("keywords", |r| r.model.name()).to_string(),
        readers,
        fell_back: Some(fell_back),
        selection: Some(weights(&report.selection)),
        quant_selection: quant.into_iter().next().map(|q| q.weights),
        universe,
        conclusions: json!(report.conclusions),
        reading_gaps: gaps.cloned().collect(),
        seconds: Some((started.elapsed().as_secs_f64() * 10.0).round() / 10.0),
        cost_usd: Some(cost_usd),
        reading: None,
        template_sha256: None,
        keyword_selection: None,
        keyword_conclusions: None,
        gold: gold.cloned(),
    };
    if let Some(round) = h.reading_round(&task.task_id) {
        line.reading = Some(Reading {
            replies: round.replies,
            from_cache: round.cached,
            not_read: round.not_read,
            seconds: round.seconds.iter().sum::<f64>().round().abs(),
            usd: round.usd,
        });
    }
    // Side by side: what the keywords' reading would hold on the same day.
    if let (Some(reader), Some(base)) = (reader, &report.baseline) {
        line.template_sha256 = Some(reader.template_sha256());
        line.keyword_selection = Some(weights(&base.selection));
        line.keyword_conclusions = Some(json!(base.conclusions));
    }
    Ok((out, Some(line)))
}

/// Whether `line` is worth writing for a day that has a line by the same reader already,
/// in which `before` readings fell back to the keywords: only if it read more.
pub fn reads_more(line: &ResearchLine, before: u64) -> bool {
    line.fell_back.unwrap_or(0) < before
}

/// The research lines of a ledger, in order, each with when it was written. A line that
/// cannot be read is an error: the ledger is the record.
pub fn research_lines(ledger: &std::path::Path) -> Result<Vec<(Value, ResearchLine)>, String> {
    let lines: Vec<Value> = jsonl::values(ledger)?;
    (lines.into_iter())
        .filter(|line| line["kind"] == "research")
        .map(|line| {
            let research = serde_json::from_value::<ResearchLine>(line["headline"].clone())
                .map_err(|e| format!("the research line of {} cannot be read: {e}", line["at"]))?;
            Ok((line, research))
        })
        .collect()
}

/// The ledger's latest research line for `as_of` by `reader`, if it has one: when it was
/// written, and how many readings fell back to the keywords in it. A ledger that cannot be
/// read is an error, so that a day is not recorded twice.
pub fn latest_line(
    root: &std::path::Path,
    as_of: &str,
    reader: &str,
) -> Result<Option<(String, u64)>, String> {
    let lines = research_lines(&root.join("experiments.jsonl"))?;
    let latest = (lines.into_iter())
        .rfind(|(_, research)| research.as_of_date == as_of && research.reader == reader);
    Ok(latest.and_then(|(line, research)| {
        let at = line["at"].as_str()?.to_string();
        Some((at, research.fell_back()))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line() -> ResearchLine {
        let held =
            |names: &[&str]| -> Weights { names.iter().map(|n| (n.to_string(), 0.1)).collect() };
        ResearchLine {
            as_of_date: "2026-12-02".into(),
            data_through: Some("2026-12-02".into()),
            task_type: Some("equity_research@1.2.0".into()),
            reader: "qwen3.8:27b".into(),
            readers: BTreeMap::new(),
            fell_back: Some(0),
            selection: Some(held(&["ADBE", "CL"])),
            quant_selection: None,
            universe: vec!["ADBE".into(), "CL".into(), "KO".into()],
            conclusions: json!([]),
            reading_gaps: vec![],
            seconds: Some(1.7),
            cost_usd: Some(0.01),
            reading: None,
            template_sha256: Some("8ff5".into()),
            keyword_selection: Some(held(&["ADBE", "KO"])),
            keyword_conclusions: Some(json!([])),
            gold: None,
        }
    }

    #[test]
    fn a_line_is_written_with_every_field_it_always_had_and_read_back_whole() {
        let written = serde_json::to_value(line()).unwrap();
        let keys: Vec<&str> = written
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "as_of_date",
                "conclusions",
                "cost_usd",
                "data_through",
                "fell_back",
                "keyword_conclusions",
                "keyword_selection",
                "quant_selection",
                "reader",
                "readers",
                "reading_gaps",
                "seconds",
                "selection",
                "task_type",
                "template_sha256",
                "universe",
            ],
            "in the order the ledger has always kept them; `quant_selection` even when null, \
             and no `reading` without a reading round"
        );
        let read: ResearchLine = serde_json::from_value(written).unwrap();
        assert_eq!(read, line());
        let held = read.selections().unwrap();
        let by: Vec<&str> = held.iter().map(|(who, _)| who.as_str()).collect();
        assert_eq!(by, ["qwen3.8:27b", "keywords"]);
    }

    #[test]
    fn the_oldest_lines_read_as_the_keywords_choice() {
        // A line from before the reader, the gaps and the counts were kept (edgar-v1).
        let old: ResearchLine = serde_json::from_value(json!({
            "as_of_date": "2026-11-27", "conclusions": [], "selection": {"ADBE": 0.1},
        }))
        .unwrap();
        assert_eq!((old.reader.as_str(), old.fell_back()), ("keywords", 0));
        let by: Vec<String> = old
            .selections()
            .unwrap()
            .into_iter()
            .map(|(who, _)| who)
            .collect();
        assert_eq!(by, ["keywords"]);
        // A model was named but read nothing: what is held is the keywords' choice.
        let unread = ResearchLine {
            keyword_selection: None,
            reading_gaps: vec![NO_MODEL_READING.into()],
            fell_back: None,
            ..line()
        };
        let by: Vec<String> = unread
            .selections()
            .unwrap()
            .into_iter()
            .map(|(who, _)| who)
            .collect();
        assert_eq!(by, ["keywords"]);
        assert_eq!(
            unread.fell_back(),
            u64::MAX,
            "gaps but no count: more than any"
        );
        let empty = ResearchLine {
            selection: None,
            ..line()
        };
        assert_eq!(
            empty.selections().unwrap_err(),
            "the research line of 2026-12-02 holds no selection"
        );
    }

    #[test]
    fn a_day_is_written_again_only_when_it_read_more() {
        let read_all = ResearchLine {
            fell_back: Some(0),
            ..line()
        };
        assert!(reads_more(&read_all, 2));
        let read_as_much = ResearchLine {
            fell_back: Some(2),
            ..line()
        };
        assert!(!reads_more(&read_as_much, 2));
    }
}
