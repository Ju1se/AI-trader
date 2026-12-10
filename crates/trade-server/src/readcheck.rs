//! `trade read-check`: how well each reader reads, measured before a model reads for the
//! specialists (R5; Diagram 2 ROUTE, Diagram 6 FALSIFY).
//!
//! A label is for one record and one item: does this section state that about the company?
//! Labels are pooled: whatever any reader reports is labelled once, by a person, in
//! `fixtures/reading_labels.jsonl` (see [`crate::labels`]). A label made on another text
//! than its record has now counts for nothing and is listed.
//! Precision is over the labelled pairs a reader reports. Recall is counted by report: a
//! report has an item when a section of it is labelled as stating it, whichever reader
//! found it, and a reader found it by reporting the item in such a section. A reader is
//! told to report an item once, so it cannot report it in two sections, and a veto is
//! decided for a report. A model's failed reading counts as a miss.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Instant;

use serde::Serialize;
use serde_json::{Value, json};
use trade_adapters::FixtureMarket;
use trade_core::{PASSAGES, UntrustedFiling, sha256_hex};
use trade_research::{FootnoteForensicsWorker, Reading, Specialists};

use crate::labels::{Texts, held};
use crate::reader::{Ask, ReadStats, ReaderModel};

/// How many reports are read: every one a rule flags, then a fixed sample up to this.
const REPORTS: usize = 40;
/// Below this many reports' items labelled true in a class, its recall is not reported.
const ENOUGH: usize = 10;
/// The bar a model must clear, fixed before any model was measured.
const BAR: f64 = 0.8;

/// What to read. By default the sample every reader so far was measured on.
#[derive(Debug, Clone, Copy)]
pub struct Scope<'a> {
    /// How many reports: every one a rule flags, then a fixed sample up to this.
    pub reports: usize,
    /// Read for this specialist alone, and score its items alone; all three when none.
    pub specialist: Option<&'a str>,
    /// Read the passages searched out of the rest of each report, not its sections, and
    /// only for what went wrong. The two are measured apart: a label on a passage is no
    /// part of the sections' score, nor one on a section of the passages'.
    pub passages: bool,
}

impl Default for Scope<'_> {
    fn default() -> Self {
        Self {
            reports: REPORTS,
            specialist: None,
            passages: false,
        }
    }
}

/// The reports to read: those whose sections state anything that went wrong by the
/// keywords, or say internal control was "not effective", then others in a fixed order
/// until there are `limit`.
pub(crate) fn choose<'a>(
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
pub(crate) fn classes(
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
/// One report read and one item: what recall is counted over.
type Unit = (usize, String);

/// How one reader read one class of items: its pairs and how many were labelled, how many
/// of those were right, and how many of the reports' true items it found.
#[derive(Debug, Clone, PartialEq, Serialize)]
struct ClassScore {
    reported: usize,
    labelled: usize,
    precision: Option<f64>,
    precision_interval_95: Option<[f64; 2]>,
    true_in_pool: usize,
    found: usize,
    /// None with fewer than `ENOUGH` true items to count over.
    recall: Option<f64>,
    recall_interval_95: Option<[f64; 2]>,
    recall_insufficient_sample: bool,
}

type Scores = BTreeMap<&'static str, ClassScore>;

/// Whether a model's reading clears the bar, class by class.
#[derive(Debug, Clone, PartialEq, Serialize)]
struct Bar {
    /// Precision of at least `BAR`, and a recall no lower than the keywords' where there are
    /// enough true items to compare the two; with too few, precision decides.
    vetoing_negative: bool,
    other_negative: bool,
    positive: bool,
    /// Whether the recalls were compared.
    recall_compared: bool,
}

impl Bar {
    fn of(model: &Scores, keywords: &Scores) -> Self {
        let clears = |class: &str| model[class].precision.is_some_and(|p| p >= BAR);
        let (theirs, ours) = (
            model["vetoing_negative"].recall,
            keywords["vetoing_negative"].recall,
        );
        let recall_ok = match (theirs, ours) {
            (Some(theirs), Some(keywords)) => theirs >= keywords,
            _ => true, // too few true cases to compare: precision decides, and says so
        };
        Self {
            vetoing_negative: clears("vetoing_negative") && recall_ok,
            other_negative: clears("other_negative"),
            positive: clears("positive"),
            recall_compared: theirs.is_some(),
        }
    }
}

/// Precision of one reader's pairs and its recall of the reports' items, class by class.
/// `report_of` says which report a record belongs to.
fn score(
    reported: &Pairs,
    labelled: &BTreeMap<(String, String), bool>,
    truth: &BTreeMap<&'static str, BTreeSet<Unit>>,
    class_of: &BTreeMap<String, &'static str>,
    report_of: &BTreeMap<&str, usize>,
) -> Scores {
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
        // Found by a pair reported where the label says it is stated: a wrong quote from
        // a report that states the item elsewhere finds nothing.
        let hits: BTreeSet<Unit> = (mine.iter())
            .filter(|pair| labelled.get(**pair) == Some(&true))
            .filter_map(|(record, item)| Some((*report_of.get(record.as_str())?, item.clone())))
            .collect();
        let found = pool.intersection(&hits).count();
        let precision = (!judged.is_empty()).then(|| right as f64 / judged.len() as f64);
        let recall = (pool.len() >= ENOUGH).then(|| found as f64 / pool.len() as f64);
        out.insert(
            class,
            ClassScore {
                reported: mine.len(),
                labelled: judged.len(),
                precision,
                precision_interval_95: (!judged.is_empty()).then(|| wilson(right, judged.len())),
                true_in_pool: pool.len(),
                found,
                recall,
                recall_interval_95: (pool.len() >= ENOUGH).then(|| wilson(found, pool.len())),
                recall_insufficient_sample: pool.len() < ENOUGH,
            },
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
    // The passages are searched for what a report is vetoed for, which only the footnote
    // specialist reads for.
    let searched_for = |name: &str| !scope.passages || name == FootnoteForensicsWorker::NAME;
    let wanted =
        |name: &str| scope.specialist.is_none_or(|only| only == name) && searched_for(name);
    if !specialists.readers().iter().any(|(name, _)| wanted(name)) {
        return Err(match scope.specialist {
            Some(only) if scope.passages && !searched_for(only) => format!(
                "the passages are read for {} alone, not for {only:?}",
                FootnoteForensicsWorker::NAME
            ),
            _ => format!("no specialist is called {:?}", scope.specialist),
        });
    }
    let reports = market.reports(official)?;
    let (chosen, flagged) = choose(&reports, specialists, scope.reports);
    let (labelled, stale) = held(labels_path, &Texts::of(&reports))?;
    let class_of = classes(specialists, wanted);
    let (mut keywords, mut model) = (Pairs::new(), Pairs::new());
    let mut asked = Vec::new();
    for report in &chosen {
        for (name, rules) in specialists.readers() {
            let (read, good) = match scope.passages {
                true => (rules.searched(report), &[][..]),
                false => (rules.counted(report), &rules.positive[..]),
            };
            if read.is_empty() || !wanted(name) {
                continue;
            }
            for f in &read {
                for term in good.iter().chain(&rules.negative) {
                    if let Some(sentence) = f.sentence_stating(term) {
                        let key = (f.record_id.clone(), term.clone());
                        keywords.insert(key, sentence.to_string());
                    }
                }
            }
            let ask = Ask {
                specialist: name,
                rules,
                meanings: &specialists.meanings,
                negatives_only: scope.passages,
            };
            asked.push((ask, read));
        }
    }
    // A reading the model did not make is a miss, whatever the reason: a section that tries
    // to give orders is never sent, and a reply may fail.
    let (mut stats, mut readings, mut wall_seconds) = (ReadStats::default(), 0, 0.0);
    let mut failed_by: BTreeMap<String, usize> = BTreeMap::new();
    if let Some(reader) = reader {
        let started = Instant::now();
        let (read, taken) = reader.read_many(&asked, &|_| None).await;
        (stats, readings) = (taken, asked.len());
        wall_seconds = started.elapsed().as_secs_f64();
        for reading in read {
            match reading {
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

    // Which report each record read belongs to; the labelled true pairs among them; and,
    // by class, the reports' items those make true: the pool recall is over.
    let report_of: BTreeMap<&str, usize> = (chosen.iter().enumerate())
        .flat_map(|(k, report)| report.iter().map(move |f| (f, k)))
        .filter(|(f, _)| (f.section == PASSAGES) == scope.passages)
        .map(|(f, k)| (f.record_id.as_str(), k))
        .collect();
    let known: Vec<&(String, String)> = (labelled.iter())
        .filter(|((record, item), stated)| {
            **stated && report_of.contains_key(record.as_str()) && class_of.contains_key(item)
        })
        .map(|(pair, _)| pair)
        .collect();
    let mut truth: BTreeMap<&'static str, BTreeSet<Unit>> = BTreeMap::new();
    for class in ["vetoing_negative", "other_negative", "positive"] {
        truth.insert(class, BTreeSet::new());
    }
    for (record, item) in known.iter().copied() {
        let unit = (report_of[record.as_str()], item.clone());
        truth.entry(class_of[item]).or_default().insert(unit);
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
    let all: BTreeSet<&(String, String)> = (keywords.keys().chain(model.keys()))
        .chain(known.iter().copied())
        .collect();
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

    let scored = |pairs: &Pairs| score(pairs, &labelled, &truth, &class_of, &report_of);
    let keyword_scores = scored(&keywords);
    let mut readers = json!({"keywords": keyword_scores});
    let mut out = json!({
        "reports": chosen.len(),
        "flagged_reports": flagged,
        "labels": labelled.len(),
        "stale_labels": stale.iter().map(|(r, i)| json!({"record_id": r, "item": i})).collect::<Vec<_>>(),
        "recall_counted_by": "report",
        "read": if scope.passages { "passages" } else { "sections" },
        "pairs": pairs,
        "unlabelled": unlabelled.into_values().collect::<Vec<_>>(),
    });
    if let Some(reader) = reader {
        let name = reader.model.name().to_string();
        let scores = scored(&model);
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
            // With several replies asked for at once, each takes longer and all take less.
            "wall_seconds": wall_seconds,
            "usd": stats.usd,
            "meets_the_bar": Bar::of(&scores, &keyword_scores),
        });
        readers[name] = json!(scores);
    }
    out["readers"] = readers;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scores(precision: f64, recall: Option<f64>) -> Scores {
        let class = ClassScore {
            reported: 12,
            labelled: 12,
            precision: Some(precision),
            precision_interval_95: None,
            true_in_pool: if recall.is_some() { 12 } else { 4 },
            found: 10,
            recall,
            recall_interval_95: None,
            recall_insufficient_sample: recall.is_none(),
        };
        (["vetoing_negative", "other_negative", "positive"].into_iter())
            .map(|name| (name, class.clone()))
            .collect()
    }

    /// The bar a model is measured against: precision of at least 0.8 in each class, and in
    /// the vetoing class a recall no lower than the keywords', compared only when there are
    /// enough true items to.
    #[test]
    fn the_bar_takes_precision_and_in_the_vetoing_class_recall_against_the_keywords() {
        let keywords = scores(0.6, Some(0.84));
        let close = Bar::of(&scores(0.97, Some(0.83)), &keywords);
        assert_eq!(
            close,
            Bar {
                vetoing_negative: false,
                other_negative: true,
                positive: true,
                recall_compared: true
            },
            "a recall one point below the keywords' does not clear it"
        );
        assert!(Bar::of(&scores(0.97, Some(0.84)), &keywords).vetoing_negative);
        assert!(!Bar::of(&scores(0.79, Some(0.95)), &keywords).vetoing_negative);
        let few = Bar::of(&scores(0.9, None), &scores(0.6, None));
        assert!(
            few.vetoing_negative && !few.recall_compared,
            "too few: precision decides"
        );
    }

    #[test]
    fn wilson_intervals_by_hand() {
        let [low, high] = wilson(8, 10);
        assert!((low - 0.4902).abs() < 1e-3 && (high - 0.9433).abs() < 1e-3);
        assert_eq!(wilson(0, 5)[0], 0.0);
        assert!(wilson(5, 5)[1] > 0.999);
    }

    /// Ten reports state a weakness in two sections each. A reader that reports it once a
    /// report found all it could; one whose only quote is from a section that does not
    /// state it found nothing there.
    #[test]
    fn recall_counts_a_report_once_and_only_by_a_right_quote() {
        let item = "material weakness".to_string();
        let ids: Vec<[String; 3]> = (0..10)
            .map(|k| ["controls", "mdna", "business"].map(|section| format!("R{k}:{section}")))
            .collect();
        let (mut labelled, mut report_of, mut units) =
            (BTreeMap::new(), BTreeMap::new(), BTreeSet::new());
        for (k, [controls, discussion, business]) in ids.iter().enumerate() {
            for (record, stated) in [(controls, true), (discussion, true), (business, false)] {
                labelled.insert((record.clone(), item.clone()), stated);
                report_of.insert(record.as_str(), k);
            }
            units.insert((k, item.clone()));
        }
        let class_of: BTreeMap<String, &'static str> = [(item.clone(), "vetoing_negative")].into();
        let truth: BTreeMap<&'static str, BTreeSet<Unit>> = [
            ("vetoing_negative", units),
            ("other_negative", BTreeSet::new()),
            ("positive", BTreeSet::new()),
        ]
        .into();
        let reading = |which: &dyn Fn(usize) -> usize| -> Value {
            let reported: Pairs = (ids.iter().enumerate())
                .map(|(k, sections)| ((sections[which(k)].clone(), item.clone()), String::new()))
                .collect();
            json!(score(&reported, &labelled, &truth, &class_of, &report_of))["vetoing_negative"]
                .clone()
        };
        // One section a report, the first or the second: every report's weakness is found.
        let once = reading(&|k| k % 2);
        assert_eq!(
            (&once["true_in_pool"], &once["found"]),
            (&json!(10), &json!(10))
        );
        assert_eq!(
            (&once["recall"], &once["precision"]),
            (&json!(1.0), &json!(1.0))
        );
        // In the last report only the section that does not state it is quoted.
        let slip = reading(&|k| if k == 9 { 2 } else { 0 });
        assert_eq!((&slip["found"], &slip["recall"]), (&json!(9), &json!(0.9)));
        assert_eq!(slip["precision"], json!(0.9));
    }
}
