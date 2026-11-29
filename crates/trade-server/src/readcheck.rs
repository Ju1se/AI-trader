//! `trade read-check`: how well each reader reads, measured before a model reads for the
//! specialists (R5; Diagram 2 ROUTE, Diagram 6 FALSIFY).
//!
//! The unit is one record and one item: does this section state that about the company?
//! Labels are pooled: whatever any reader reports is labelled once, by a person, in
//! `fixtures/reading_labels.jsonl` (record, item, true or false; no text from the filing).
//! Precision is over the labelled pairs a reader reports; recall is over the labelled true
//! pairs in the reports read, whichever reader found them. A model's failed reading counts
//! as a miss.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};
use trade_adapters::FixtureMarket;
use trade_core::{UntrustedFiling, sha256_hex};
use trade_research::{FootnoteForensicsWorker, Reading, Specialists};

use crate::reader::{Ask, ReadStats, ReaderModel};

/// How many reports are read: every one a rule flags, then a fixed sample up to this.
const REPORTS: usize = 40;
/// Below this many labelled true pairs in a class, its recall is not reported.
const ENOUGH: usize = 10;
/// The bar a model must clear, fixed before any model was measured.
const BAR: f64 = 0.8;

#[derive(Debug, Deserialize)]
struct Label {
    record_id: String,
    item: String,
    stated: bool,
}

/// The labels so far, by (record, item). No file yet means none.
fn labels(path: &Path) -> Result<BTreeMap<(String, String), bool>, String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(BTreeMap::new());
    };
    let rows = text.lines().filter(|l| !l.trim().is_empty());
    rows.map(|line| {
        let label: Label =
            serde_json::from_str(line).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(((label.record_id, label.item), label.stated))
    })
    .collect()
}

/// What to read. By default the sample every reader so far was measured on.
#[derive(Debug, Clone, Copy)]
pub struct Scope<'a> {
    /// How many reports: every one a rule flags, then a fixed sample up to this.
    pub reports: usize,
    /// Read for this specialist alone, and score its items alone; all three when none.
    pub specialist: Option<&'a str>,
}

impl Default for Scope<'_> {
    fn default() -> Self {
        Self {
            reports: REPORTS,
            specialist: None,
        }
    }
}

/// The reports to read: those whose sections state anything that went wrong by the
/// keywords, or say internal control was "not effective", then others in a fixed order
/// until there are `limit`.
fn choose<'a>(
    reports: &'a [Vec<UntrustedFiling>],
    specialists: &Specialists,
    limit: usize,
) -> (Vec<&'a Vec<UntrustedFiling>>, usize) {
    let flagged = |report: &Vec<UntrustedFiling>| {
        let negative = specialists.readers().into_iter().any(|(_, rules)| {
            let read = rules.counted(report);
            read.iter()
                .any(|f| rules.negative.iter().any(|t| f.states_term_ci(t)))
        });
        // As written, not by letters alone as quotes are compared: the reports this picks
        // must stay the ones already read.
        let ineffective = report
            .iter()
            .any(|f| f.section == "controls" && f.says("not effective"));
        negative || ineffective
    };
    let (mut chosen, others): (Vec<_>, Vec<_>) = reports.iter().partition(|r| flagged(r));
    let flagged_count = chosen.len();
    let mut others: Vec<_> = others
        .into_iter()
        .filter(|r| !r.is_empty())
        .map(|r| (sha256_hex(format!("r5:{}", r[0].record_id).as_bytes()), r))
        .collect();
    others.sort_by(|a, b| a.0.cmp(&b.0));
    let room = limit.saturating_sub(chosen.len());
    chosen.extend(others.into_iter().take(room).map(|(_, r)| r));
    (chosen, flagged_count)
}

/// Each item's class: what went wrong by the footnotes (it vetoes), anything else that went
/// wrong, and good signs. Only the items of the specialists `wanted`.
fn classes(
    specialists: &Specialists,
    wanted: impl Fn(&str) -> bool,
) -> BTreeMap<String, &'static str> {
    let mut out = BTreeMap::new();
    for (name, rules) in specialists.readers() {
        if !wanted(name) {
            continue;
        }
        for item in &rules.negative {
            let vetoes = name == FootnoteForensicsWorker::NAME;
            let class = if vetoes {
                "vetoing_negative"
            } else {
                "other_negative"
            };
            out.insert(item.clone(), class);
        }
        for item in &rules.positive {
            out.insert(item.clone(), "positive");
        }
    }
    out
}

/// A 95% Wilson interval for `k` of `n`.
fn wilson(k: usize, n: usize) -> [f64; 2] {
    let (n, z) = (n as f64, 1.96_f64);
    let p = k as f64 / n;
    let centre = (p + z * z / (2.0 * n)) / (1.0 + z * z / n);
    let half = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt() / (1.0 + z * z / n);
    [(centre - half).max(0.0), (centre + half).min(1.0)]
}

type Pairs = BTreeMap<(String, String), String>;

/// Precision and recall of one reader's pairs, class by class.
fn score(
    reported: &Pairs,
    labelled: &BTreeMap<(String, String), bool>,
    truth: &BTreeMap<&'static str, BTreeSet<(String, String)>>,
    class_of: &BTreeMap<String, &'static str>,
) -> BTreeMap<&'static str, Value> {
    let mut out = BTreeMap::new();
    for class in ["vetoing_negative", "other_negative", "positive"] {
        let mine: Vec<&(String, String)> = (reported.keys())
            .filter(|(_, item)| class_of.get(item) == Some(&class))
            .collect();
        let judged: Vec<bool> = mine
            .iter()
            .filter_map(|p| labelled.get(*p).copied())
            .collect();
        let right = judged.iter().filter(|t| **t).count();
        let pool = &truth[class];
        let found = pool.iter().filter(|p| reported.contains_key(*p)).count();
        let precision = (!judged.is_empty()).then(|| right as f64 / judged.len() as f64);
        let recall = (pool.len() >= ENOUGH).then(|| found as f64 / pool.len() as f64);
        out.insert(
            class,
            json!({
                "reported": mine.len(),
                "labelled": judged.len(),
                "precision": precision,
                "precision_interval_95": (!judged.is_empty()).then(|| wilson(right, judged.len())),
                "true_in_pool": pool.len(),
                "found": found,
                "recall": recall,
                "recall_interval_95": (pool.len() >= ENOUGH).then(|| wilson(found, pool.len())),
                "recall_insufficient_sample": pool.len() < ENOUGH,
            }),
        );
    }
    out
}

/// Read the chosen reports with the keywords and, given one, the model; score both against
/// the labels in `labels_path`; and list every pair with who reported it, and what nobody
/// has labelled yet.
pub async fn read_check(
    market: &FixtureMarket,
    specialists: &Specialists,
    official: &[String],
    labels_path: &Path,
    reader: Option<&ReaderModel>,
    scope: Scope<'_>,
) -> Result<Value, String> {
    let wanted = |name: &str| scope.specialist.is_none_or(|only| only == name);
    if !specialists.readers().iter().any(|(name, _)| wanted(name)) {
        return Err(format!("no specialist is called {:?}", scope.specialist));
    }
    let reports = market.reports(official)?;
    let (chosen, flagged) = choose(&reports, specialists, scope.reports);
    let labelled = labels(labels_path)?;
    let class_of = classes(specialists, wanted);
    let (mut keywords, mut model) = (Pairs::new(), Pairs::new());
    let (mut stats, mut readings) = (ReadStats::default(), 0);
    let mut failed_by: BTreeMap<String, usize> = BTreeMap::new();
    for report in &chosen {
        for (name, rules) in specialists.readers() {
            let read = rules.counted(report);
            if read.is_empty() || !wanted(name) {
                continue;
            }
            for f in &read {
                for term in rules.positive.iter().chain(&rules.negative) {
                    if let Some(sentence) = f.sentence_stating(term) {
                        let key = (f.record_id.clone(), term.clone());
                        keywords.insert(key, sentence.to_string());
                    }
                }
            }
            let Some(reader) = reader else {
                continue;
            };
            readings += 1;
            // A section that tries to give orders is never sent: a miss, like a failure.
            if read.iter().any(|f| f.injection_flagged) {
                *failed_by
                    .entry("instructions_in_the_text".into())
                    .or_default() += 1;
                continue;
            }
            let ask = Ask {
                specialist: name,
                rules,
                meanings: &specialists.meanings,
                negatives_only: false,
            };
            match reader.read_one(ask, &read, None, &mut stats).await {
                Reading::Read {
                    positive, negative, ..
                } => {
                    for q in positive.into_iter().chain(negative) {
                        model.insert((q.record_id, q.term), q.quote);
                    }
                }
                Reading::NotRead(why) => *failed_by.entry(why).or_default() += 1,
            }
        }
    }

    // The labelled true pairs in the reports read, by class: the pool recall is over.
    let read_records: BTreeSet<&str> = (chosen.iter())
        .flat_map(|r| r.iter().map(|f| f.record_id.as_str()))
        .collect();
    let mut truth: BTreeMap<&'static str, BTreeSet<(String, String)>> = BTreeMap::new();
    for class in ["vetoing_negative", "other_negative", "positive"] {
        truth.insert(class, BTreeSet::new());
    }
    for ((record, item), stated) in &labelled {
        if let (true, true, Some(class)) = (
            *stated,
            read_records.contains(record.as_str()),
            class_of.get(item),
        ) {
            truth
                .entry(class)
                .or_default()
                .insert((record.clone(), item.clone()));
        }
    }

    let mut unlabelled: BTreeMap<(String, String), Value> = BTreeMap::new();
    for (by, pairs) in [("keywords", &keywords), ("model", &model)] {
        for (key, text) in pairs.iter().filter(|(k, _)| !labelled.contains_key(*k)) {
            let entry = unlabelled.entry(key.clone()).or_insert_with(|| {
                json!({"record_id": key.0, "item": key.1, "class": class_of.get(&key.1),
                       "by": [], "text": text})
            });
            entry["by"]
                .as_array_mut()
                .into_iter()
                .for_each(|b| b.push(json!(by)));
        }
    }

    // Every pair a reader reported or a label calls true: who reported it, and the label.
    let known = truth.values().flatten();
    let all: BTreeSet<&(String, String)> =
        (keywords.keys().chain(model.keys())).chain(known).collect();
    let pairs: Vec<Value> = (all.into_iter())
        .map(|key| {
            let by: Vec<&str> = [("keywords", &keywords), ("model", &model)]
                .into_iter()
                .filter_map(|(who, pairs)| pairs.contains_key(key).then_some(who))
                .collect();
            json!({"record_id": key.0, "item": key.1, "class": class_of.get(&key.1),
                   "stated": labelled.get(key), "by": by})
        })
        .collect();

    let mut readers = json!({"keywords": score(&keywords, &labelled, &truth, &class_of)});
    let mut out = json!({
        "reports": chosen.len(),
        "flagged_reports": flagged,
        "labels": labelled.len(),
        "pairs": pairs,
        "unlabelled": unlabelled.into_values().collect::<Vec<_>>(),
    });
    if let Some(reader) = reader {
        let name = reader.model.name().to_string();
        let scores = score(&model, &labelled, &truth, &class_of);
        let ours = &readers["keywords"];
        let precision = |class: &str| scores[class]["precision"].as_f64();
        let clears = |class: &str| precision(class).is_some_and(|p| p >= BAR);
        let vetoing = &scores["vetoing_negative"];
        let recall_ok = match (
            vetoing["recall"].as_f64(),
            ours["vetoing_negative"]["recall"].as_f64(),
        ) {
            (Some(theirs), Some(keywords)) => theirs >= keywords,
            _ => true, // too few true cases to compare: precision decides, and says so
        };
        // The first reply is a warm-up: the model was being loaded.
        let mut seconds: Vec<f64> = stats.seconds.iter().skip(1).copied().collect();
        seconds.sort_by(f64::total_cmp);
        out["model"] = json!({
            "name": name,
            "template_sha256": reader.template_sha256(),
            "readings": readings,
            "failed": failed_by.values().sum::<usize>(),
            "failed_by": failed_by,
            "replies": stats.replies,
            "kept_from_before": stats.cached,
            "median_seconds": seconds.get(seconds.len() / 2),
            "meets_the_bar": {
                "vetoing_negative": clears("vetoing_negative") && recall_ok,
                "other_negative": clears("other_negative"),
                "positive": clears("positive"),
                "recall_compared": vetoing["recall"].is_number(),
            },
        });
        readers[name] = json!(scores);
    }
    out["readers"] = readers;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wilson_intervals_by_hand() {
        let [low, high] = wilson(8, 10);
        assert!((low - 0.4902).abs() < 1e-3 && (high - 0.9433).abs() < 1e-3);
        assert_eq!(wilson(0, 5)[0], 0.0);
        assert!(wilson(5, 5)[1] > 0.999);
    }
}
