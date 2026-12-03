//! The labels a reader's reading is measured against, and what keeps them: a sheet of what
//! is to be judged (`trade label-sheet`), the answers written back (`trade label-enter`),
//! and a check that every label still judges the text its record has (`trade label-check`).
//! Diagram 6 FALSIFY measures against these; who approved what is kept, as Diagram 3 asks.
//!
//! A label is for one record and one item: does this text state that about the company? It
//! is a line of `fixtures/reading_labels.jsonl`: record, item, true or false and, since
//! these tools, who judged it, when, and the SHA-256 of the text judged. No text from a
//! filing is kept. The file is only added to: a judgement changed is a new line, and the
//! last line for a pair is the one that counts.
//!
//! A label holds for the text it was made on. When its record has another text now (a
//! section cut anew), the label is stale: it counts for nothing, it is listed, and its pair
//! is on the next sheet once a reader reports it again.
//!
//! A sheet shows the text and what the item means, and nothing anyone concluded: not who
//! reported a pair, nor what a label said before.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use trade_adapters::{FixtureMarket, SEARCHED_FOR, trigger_words};
use trade_core::{PASSAGES, UntrustedFiling, sha256_hex};
use trade_research::Specialists;

use crate::evaluate::now_utc;
use crate::readcheck::{Scope, choose, read_check};
use crate::reader::ReaderModel;

/// One record and one item.
pub type Pair = (String, String);

/// A line of the label file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Label {
    record_id: String,
    item: String,
    stated: bool,
    /// Who judged it, and when. Labels older than these tools say neither.
    #[serde(default)]
    by: Option<String>,
    #[serde(default)]
    at: Option<String>,
    /// The SHA-256 of the text judged.
    #[serde(default)]
    text_sha256: Option<String>,
}

impl Label {
    /// The line, spaced as the file's lines have always been.
    fn line(&self) -> String {
        let mut line = format!(
            "{{\"record_id\": {}, \"item\": {}, \"stated\": {}",
            json!(self.record_id),
            json!(self.item),
            self.stated
        );
        let more = [
            ("by", &self.by),
            ("at", &self.at),
            ("text_sha256", &self.text_sha256),
        ];
        for (name, value) in more {
            if let Some(value) = value {
                line.push_str(&format!(", \"{name}\": {}", json!(value)));
            }
        }
        line + "}"
    }

    fn pair(&self) -> Pair {
        (self.record_id.clone(), self.item.clone())
    }
}

/// Every line of the file with what it says, in order. No file yet means none.
fn lines(path: &Path) -> Result<Vec<(String, Label)>, String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(Vec::new());
    };
    let rows = text.lines().filter(|l| !l.trim().is_empty());
    rows.map(|line| {
        let label = serde_json::from_str(line).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok((line.to_string(), label))
    })
    .collect()
}

/// The last line for each pair.
fn latest(path: &Path) -> Result<BTreeMap<Pair, Label>, String> {
    let labels = lines(path)?.into_iter().map(|(_, label)| label);
    Ok(labels.map(|label| (label.pair(), label)).collect())
}

/// The records of a data folder, by their id.
pub struct Texts<'a>(BTreeMap<&'a str, &'a UntrustedFiling>);

impl<'a> Texts<'a> {
    pub fn of(reports: &'a [Vec<UntrustedFiling>]) -> Self {
        let records = reports.iter().flatten();
        Self(records.map(|f| (f.record_id.as_str(), f)).collect())
    }

    /// The SHA-256 of the text a record has now; none for a record not in the folder.
    fn sha256(&self, record: &str) -> Option<String> {
        let found = self.0.get(record);
        found.map(|f| sha256_hex(f.as_written().as_bytes()))
    }
}

/// Whether the text a label judged is not the text its record has now. A label that names
/// no text, or whose record is in another folder, is taken as it stands.
fn stale(label: &Label, texts: &Texts) -> bool {
    match (&label.text_sha256, texts.sha256(&label.record_id)) {
        (Some(judged), Some(now)) => *judged != now,
        _ => false,
    }
}

/// The labels that count against a folder's texts, and the pairs whose label is stale.
pub fn held(path: &Path, texts: &Texts) -> Result<(BTreeMap<Pair, bool>, Vec<Pair>), String> {
    let (mut held, mut changed) = (BTreeMap::new(), Vec::new());
    for (pair, label) in latest(path)? {
        match stale(&label, texts) {
            true => changed.push(pair),
            false => drop(held.insert(pair, label.stated)),
        }
    }
    Ok((held, changed))
}

/// A row of a sheet: its number, the pair to judge, and the text it showed. Sheets older
/// than these tools do not say which text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub n: usize,
    pub record_id: String,
    pub item: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_sha256: Option<String>,
}

/// The pairs nobody has judged, in the order of a sheet: what a reader reports with no
/// label that counts and, of the passages, every item whose words are in them. Those are
/// judged before a model reads them, so that nothing it says can lean on a label.
pub async fn to_judge(
    market: &FixtureMarket,
    specialists: &Specialists,
    official: &[String],
    labels_path: &Path,
    reader: Option<&ReaderModel>,
    scope: Scope<'_>,
) -> Result<Vec<Pair>, String> {
    let checked = read_check(market, specialists, official, labels_path, reader, scope).await?;
    let reported = checked["unlabelled"].as_array().into_iter().flatten();
    let mut pairs: BTreeSet<Pair> = reported
        .filter_map(|p| Some((p["record_id"].as_str()?.into(), p["item"].as_str()?.into())))
        .collect();
    if scope.passages {
        let reports = market.reports(official)?;
        let (labelled, _) = held(labels_path, &Texts::of(&reports))?;
        let (chosen, _) = choose(&reports, specialists, scope.reports);
        let searched = chosen.into_iter().flatten();
        for f in searched.filter(|f| f.section == PASSAGES) {
            for item in SEARCHED_FOR {
                let pair = (f.record_id.clone(), item.to_string());
                let worded = !trigger_words(item, f.as_written()).is_empty();
                if worded && !labelled.contains_key(&pair) {
                    pairs.insert(pair);
                }
            }
        }
    }
    let mut pairs: Vec<Pair> = pairs.into_iter().collect();
    pairs.sort_by_cached_key(|(record, item)| (record.clone(), place(item), item.clone()));
    Ok(pairs)
}

/// Where an item stands among those a report is searched for; the others come after.
fn place(item: &str) -> usize {
    let searched = SEARCHED_FOR.iter().position(|name| *name == item);
    searched.unwrap_or(SEARCHED_FOR.len())
}

/// What stands between two passages that are apart in the report.
const GAP: &str = " [...] ";
/// The line of a row the answer is written on. A sheet is written for the people who
/// label, in their language.
const ANSWER: &str = "- 标注";

/// Where a person should look for `item` in `text`: the words it is searched by, or its name.
fn marks(item: &str, text: &str) -> Vec<Range<usize>> {
    let words = trigger_words(item, text);
    if !words.is_empty() {
        return words;
    }
    // Lower-casing ASCII keeps every byte where it was, so positions carry over.
    let (lower, name) = (text.to_ascii_lowercase(), item.to_ascii_lowercase());
    let found = lower.match_indices(&name);
    found.map(|(at, name)| at..at + name.len()).collect()
}

/// `text` with each of `marks` in bold.
fn bold(text: &str, marks: &[Range<usize>]) -> String {
    let (mut out, mut at) = (String::new(), 0);
    for mark in marks {
        out.push_str(&text[at..mark.start]);
        out.push_str("**");
        out.push_str(&text[mark.clone()]);
        out.push_str("**");
        at = mark.end;
    }
    out + &text[at..]
}

/// `n` with a comma every three digits.
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (k, digit) in digits.chars().enumerate() {
        if k > 0 && (digits.len() - k).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// What a row shows of its record: of searched passages those that hold the item's words
/// (all of them when none does), of a section the whole. With what it is called, and how
/// many characters it is.
fn shown(f: &UntrustedFiling, item: &str) -> (&'static str, usize, String) {
    let (text, searched) = (f.as_written(), f.section == PASSAGES);
    let worded = |part: &&str| !searched || !trigger_words(item, part).is_empty();
    let mut parts: Vec<&str> = text.split(GAP).filter(worded).collect();
    if !searched {
        parts = vec![text];
    } else if parts.is_empty() {
        parts = text.split(GAP).collect();
    }
    let called = if searched { "段落" } else { "整节" };
    let chars = parts.iter().map(|part| part.chars().count()).sum();
    let parts: Vec<String> = (parts.iter().map(|part| bold(part, &marks(item, part)))).collect();
    (called, chars, parts.join(GAP))
}

/// The sheet for `pairs`, numbered from `first`, and its rows. `meanings` says what each
/// item means and `names` whose report an accession number is; a pair whose record is not
/// in `texts` is left out.
pub fn sheet(
    pairs: &[Pair],
    texts: &Texts,
    meanings: &BTreeMap<String, String>,
    names: &BTreeMap<String, String>,
    first: usize,
) -> (String, Vec<Row>) {
    let (mut rows, mut body) = (Vec::new(), String::new());
    for (record, item) in pairs {
        let Some(f) = texts.0.get(record.as_str()) else {
            continue;
        };
        let n = first + rows.len();
        let accession = record.split(':').next().unwrap_or(record);
        let name = names.get(accession).unwrap_or(&f.ticker);
        let year = f.period_end.as_str().get(..4).unwrap_or("");
        let (called, chars, text) = shown(f, item);
        body.push_str(&format!(
            "### {n}. {item} | {name} FY{year} | {record}\n- {called}({} 字符):{text}\n{ANSWER}:\n\n",
            grouped(chars)
        ));
        rows.push(Row {
            n,
            record_id: record.clone(),
            item: item.clone(),
            text_sha256: texts.sha256(record),
        });
    }
    let mut items: Vec<&str> = rows.iter().map(|row| row.item.as_str()).collect();
    items.sort_by_key(|item| (place(item), *item));
    items.dedup();
    let meant = |item: &&str| {
        let meaning = meanings.get(*item).map_or("", String::as_str);
        format!("- **{item}**: {meaning}\n")
    };
    let last = (first + rows.len()).saturating_sub(1);
    let text = format!(
        "# 标注表:第 {first} 到 {last} 行\n\n\
         每一行是一段年报原文和一个事项。请判断:这段原文有没有把这个事项当作公司的事实来陈述,而且发生在这份年报所属的财年里。\n\
         只描述风险或可能、讲会计政策、说没有发生、说的是往年的事,都算「否」。拿不准的请标「?」。\n\
         记录号以 :{PASSAGES} 结尾的行,原文是年报里没有发给模型的部分(审计报告、财务报表附注、各节截断之后的正文)按词搜出来的段落:只列出含有相关词的段落,段落之间用 [...] 隔开,是原文里不相邻的几处。其余的行给出整节。相关的词加粗。\n\
         答案写在每行的「标注:」后面;也可以另写一个文件,一行一个答案:「行号,是」「行号,否」「行号,?」。\n\n\
         ## 事项的定义\n\n{}\n## 待标的行\n\n{body}",
        items.iter().map(meant).collect::<String>()
    );
    (text, rows)
}

/// Each report's company, by the report's accession number, as `trade texts` wrote them to
/// the folder's `run.json`. None where the folder says none: a row then shows the ticker.
pub fn company_names(root: &Path) -> BTreeMap<String, String> {
    let run = std::fs::read_to_string(root.join("run.json")).ok();
    let run: Value = run
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let mut names = BTreeMap::new();
    for company in run["companies"].as_array().into_iter().flatten() {
        for report in company["reports"].as_array().into_iter().flatten() {
            if let (Some(accession), Some(name)) =
                (report["accession"].as_str(), company["name"].as_str())
            {
                names.insert(accession.to_string(), name.to_string());
            }
        }
    }
    names
}

/// What may stand between a row's number and its answer, and after `标注`: the marks of
/// either keyboard.
const BREAKS: [char; 6] = [',', '\u{ff0c}', ':', '\u{ff1a}', '\t', ' '];
const COLONS: [char; 2] = [':', '\u{ff1a}'];

/// What a person answered for a row: stated or not, or that they cannot say.
fn answer(word: &str) -> Option<Option<bool>> {
    match word.trim().to_lowercase().as_str() {
        "是" | "yes" | "y" | "true" => Some(Some(true)),
        "否" | "no" | "n" | "false" => Some(Some(false)),
        "?" | "\u{ff1f}" => Some(None),
        _ => None,
    }
}

/// The answers in `text`, by row: a sheet filled in, each row's answer after its `标注:`,
/// or a list with a row a line, `144,是`. On a sheet a row left empty has no answer; in a
/// list every line must be one. A row answered twice is an error either way.
fn answers(text: &str) -> Result<BTreeMap<usize, Option<bool>>, String> {
    let filled = text.lines().any(|line| line.starts_with("### "));
    let (mut out, mut row) = (BTreeMap::new(), None);
    for (k, line) in text.lines().map(str::trim).enumerate() {
        let unread = || format!("line {}: {line:?} is not a row and an answer", k + 1);
        let (n, word) = match filled {
            true => {
                if let Some(head) = line.strip_prefix("### ") {
                    row = head.split('.').next().and_then(|n| n.trim().parse().ok());
                }
                let word = line
                    .strip_prefix(ANSWER)
                    .map(|w| w.trim_start_matches(COLONS));
                match (row, word.map(str::trim)) {
                    (Some(n), Some(word)) if !word.is_empty() => (n, word),
                    _ => continue,
                }
            }
            false if line.is_empty() => continue,
            false => {
                let (n, word) = line.split_once(BREAKS).ok_or_else(unread)?;
                let n = n.trim().parse::<usize>().map_err(|_| unread())?;
                (n, word.trim_start_matches(BREAKS))
            }
        };
        let answered = answer(word).ok_or_else(unread)?;
        if out.insert(n, answered).is_some() {
            return Err(format!("row {n} is answered twice"));
        }
    }
    Ok(out)
}

/// Write the answers a person (`by`) gave to the rows of a sheet into the label file, each
/// with the text it judged. Nothing is written when an answer is for no row of the sheet,
/// when a record's text is no longer the text the sheet showed, or when an answer goes
/// against a label that counts and `revise` is not set; with it, the new line counts.
pub fn enter(
    path: &Path,
    texts: &Texts,
    rows: &[Row],
    answered: &str,
    by: &str,
    revise: bool,
) -> Result<Value, String> {
    let given = answers(answered)?;
    let on_sheet: BTreeMap<usize, &Row> = rows.iter().map(|row| (row.n, row)).collect();
    let before = latest(path)?;
    let at = now_utc()?;
    let (mut new, mut unsure, mut already) = (Vec::new(), Vec::new(), Vec::new());
    let (mut moved, mut against, mut revised) = (Vec::new(), Vec::new(), 0);
    for (n, answered) in &given {
        let row = on_sheet
            .get(n)
            .ok_or(format!("row {n} is not on the sheet"))?;
        let Some(stated) = *answered else {
            unsure.push(*n);
            continue;
        };
        let now = texts.sha256(&row.record_id);
        let now = now.ok_or(format!("row {n}: {} is not in this folder", row.record_id))?;
        if row.text_sha256.as_ref().is_some_and(|shown| *shown != now) {
            moved.push(*n);
            continue;
        }
        let pair = (row.record_id.clone(), row.item.clone());
        let counts = before.get(&pair).filter(|label| !stale(label, texts));
        match counts {
            Some(label) if label.stated == stated => already.push(*n),
            Some(_) if !revise => against.push(*n),
            earlier => {
                revised += usize::from(earlier.is_some());
                new.push(Label {
                    record_id: pair.0,
                    item: pair.1,
                    stated,
                    by: Some(by.to_string()),
                    at: Some(at.clone()),
                    text_sha256: Some(now),
                });
            }
        }
    }
    if !moved.is_empty() {
        return Err(format!(
            "rows {moved:?}: the record's text is not the text the sheet showed; make the sheet again"
        ));
    }
    if !against.is_empty() {
        return Err(format!(
            "rows {against:?} have a label that says otherwise; --revise writes these after it"
        ));
    }
    let mut file = std::fs::read_to_string(path).unwrap_or_default();
    if !file.is_empty() && !file.ends_with('\n') {
        file.push('\n');
    }
    for label in &new {
        file.push_str(&label.line());
        file.push('\n');
    }
    std::fs::write(path, file).map_err(|e| format!("{}: {e}", path.display()))?;
    let unanswered: Vec<usize> = (rows.iter().map(|row| row.n))
        .filter(|n| !given.contains_key(n))
        .collect();
    Ok(json!({
        "entered": new.len(),
        "stated": new.iter().filter(|label| label.stated).count(),
        "not_stated": new.iter().filter(|label| !label.stated).count(),
        "revised": revised,
        "already_labelled": already,
        "unsure": unsure,
        "unanswered": unanswered,
        "by": by,
        "labels": latest(path)?.len(),
    }))
}

/// Where every label stands against the texts of a folder: how many are on its records,
/// and of those how many judged the text the record has now, which judged another, and how
/// many name no text. With `pin`, the last are given the text their record has now: said of
/// labels made before these tools, on texts they are known to have been measured on.
pub fn check(path: &Path, texts: &Texts, pin: bool) -> Result<Value, String> {
    let mut pinned = 0;
    if pin {
        let all = lines(path)?;
        let last: BTreeMap<Pair, usize> = (all.iter().enumerate())
            .map(|(k, (_, label))| (label.pair(), k))
            .collect();
        let mut file = String::new();
        for (k, (line, label)) in all.iter().enumerate() {
            let now = texts.sha256(&label.record_id);
            match (now, last[&label.pair()] == k && label.text_sha256.is_none()) {
                (Some(now), true) => {
                    pinned += 1;
                    let named = Label {
                        text_sha256: Some(now),
                        ..label.clone()
                    };
                    file.push_str(&named.line());
                }
                _ => file.push_str(line),
            }
            file.push('\n');
        }
        std::fs::write(path, file).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let labels = latest(path)?;
    let here: Vec<&Label> = (labels.values())
        .filter(|label| texts.0.contains_key(label.record_id.as_str()))
        .collect();
    let changed: Vec<Value> = (here.iter().filter(|label| stale(label, texts)))
        .map(|label| json!({"record_id": label.record_id, "item": label.item}))
        .collect();
    let unnamed = here
        .iter()
        .filter(|label| label.text_sha256.is_none())
        .count();
    Ok(json!({
        "labels": labels.len(),
        "in_this_folder": here.len(),
        "text_same": here.len() - changed.len() - unnamed,
        "text_changed": changed,
        "text_not_recorded": unnamed,
        "pinned": pinned,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use trade_core::{FilingDate, PeriodEndDate};

    const DOUBT: &str =
        "There is substantial doubt about our ability to continue as a going concern.";
    const SUBPOENA: &str = "In May we received a subpoena from the SEC.";

    fn filing(record: &str, section: &str, content: &str) -> UntrustedFiling {
        let period = PeriodEndDate::new("2025-12-31").unwrap();
        let filed = FilingDate::new("2026-02-10").unwrap();
        let filing = UntrustedFiling::new(record, "AAA", "SEC_EDGAR_10K", period, filed, content);
        filing.unwrap().in_section(section)
    }

    /// One report: its searched passages, and two sections.
    fn report(passages: &str) -> Vec<Vec<UntrustedFiling>> {
        vec![vec![
            filing("R1:passages", PASSAGES, passages),
            filing(
                "R1:controls",
                "controls",
                "We identified a Material Weakness in 2025.",
            ),
            filing("R1:business", "business", "Our Pricing Power held."),
        ]]
    }

    fn label_file(name: &str, lines: &[&str]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("{name}-{}.jsonl", std::process::id()));
        std::fs::write(&path, lines.join("\n")).unwrap();
        path
    }

    fn pair(record: &str, item: &str) -> Pair {
        (record.to_string(), item.to_string())
    }

    #[test]
    fn answers_come_as_a_list_or_on_the_sheet_itself() {
        let list =
            answers("144,是\n145\u{ff0c}否\n\n146: \u{ff1f}\n147 Yes\n148\tn\n149 , 否\n").unwrap();
        let expected = [
            (144, Some(true)),
            (145, Some(false)),
            (146, None),
            (147, Some(true)),
            (148, Some(false)),
            (149, Some(false)),
        ];
        assert_eq!(list, expected.into());
        assert!(answers("144,是\n145,maybe").unwrap_err().contains("line 2"));
        assert!(
            answers("144,是\nrow 145 否")
                .unwrap_err()
                .contains("line 2")
        );
        assert!(
            answers("144,是\n144,否")
                .unwrap_err()
                .contains("row 144 is answered twice")
        );

        // On a sheet only the line after `标注` is an answer, whatever the text says, and a
        // row left empty has none.
        let filled = "# 标注表\n\n### 144. restatement | A FY2025 | R1:passages\n\
                      - 段落(9 字符):text 145,否\n- 标注:是\n\n\
                      ### 145. going concern | A FY2025 | R1:passages\n- 段落(4 字符):text\n- 标注:\n\n\
                      ### 146. restatement | A FY2025 | R1:mdna\n- 整节(4 字符):text\n- 标注\u{ff1a} 否\n";
        assert_eq!(
            answers(filled).unwrap(),
            [(144, Some(true)), (146, Some(false))].into()
        );
        let unread = filled.replace("- 标注:是", "- 标注:probably");
        assert!(answers(&unread).unwrap_err().contains("probably"));
    }

    #[test]
    fn numbers_are_grouped_by_thousands() {
        let grouped: Vec<String> = [0, 999, 1_000, 12_345, 1_234_567].map(grouped).into();
        assert_eq!(grouped, ["0", "999", "1,000", "12,345", "1,234,567"]);
    }

    /// A row of searched passages shows those that hold the item's words, a row of a
    /// section the whole of it, with the words to look at in bold. Nothing says who
    /// reported the pair or what a label said.
    #[test]
    fn a_sheet_shows_the_text_to_judge_and_what_the_item_means() {
        let reports = report(&format!("{SUBPOENA}{GAP}{DOUBT}"));
        let texts = Texts::of(&reports);
        let pairs = [
            pair("R1:passages", "going concern"),
            pair("R1:controls", "material weakness"),
            pair("R1:business", "pricing power"),
            pair("R9:mdna", "restatement"),
        ];
        let meanings = [(
            "going concern".to_string(),
            "doubt that it can go on".to_string(),
        )];
        let names = [("R1".to_string(), "Acme Corp".to_string())];
        let (text, rows) = sheet(&pairs, &texts, &meanings.into(), &names.into(), 7);

        let numbered: Vec<(usize, &str)> =
            (rows.iter().map(|r| (r.n, r.record_id.as_str()))).collect();
        assert_eq!(
            numbered,
            [(7, "R1:passages"), (8, "R1:controls"), (9, "R1:business")]
        );
        assert_eq!(rows[0].text_sha256, texts.sha256("R1:passages"));
        assert!(text.starts_with("# 标注表:第 7 到 9 行\n"));
        assert!(text.contains(&format!(
            "### 7. going concern | Acme Corp FY2025 | R1:passages\n- 段落({} 字符):There is \
             **substantial doubt** about our ability to continue as a **going concern**.\n- 标注:\n",
            DOUBT.chars().count()
        )));
        assert!(!text.contains("subpoena"));
        assert!(text.contains(
            "### 8. material weakness | Acme Corp FY2025 | R1:controls\n- 整节(42 字符):We \
             identified a **Material Weakness** in 2025.\n- 标注:\n"
        ));
        // An item that is not searched for is shown by its name.
        assert!(text.contains("- 整节(23 字符):Our **Pricing Power** held.\n"));
        assert!(text.contains("- **going concern**: doubt that it can go on\n"));
        assert!(text.contains("- **pricing power**: \n"));
        // A sheet filled in is read back by its own rows.
        let filled = text.replacen("- 标注:\n", "- 标注:否\n", 1);
        assert_eq!(answers(&filled).unwrap(), [(7, Some(false))].into());

        // Without the company's name a row shows the ticker.
        let (text, _) = sheet(&pairs[..1], &texts, &BTreeMap::new(), &BTreeMap::new(), 1);
        assert!(text.contains("### 1. going concern | AAA FY2025 | R1:passages\n"));
    }

    /// Answers become lines that say who gave them, when, and which text was judged. A
    /// pair is entered once; an answer against a label is refused until `revise` says to
    /// write it, and then the later line is the one that counts.
    #[test]
    fn answers_are_entered_once_with_who_when_and_which_text() {
        let reports = report(&format!("{SUBPOENA}{GAP}{DOUBT}"));
        let texts = Texts::of(&reports);
        let old = r#"{"record_id": "R0:mdna", "item": "restatement", "stated": true}"#;
        let path = label_file("labels-enter", &[old]);
        let pairs = [
            pair("R1:passages", "going concern"),
            pair("R1:passages", "sec investigation"),
            pair("R1:controls", "material weakness"),
        ];
        let (_, rows) = sheet(&pairs, &texts, &BTreeMap::new(), &BTreeMap::new(), 7);

        let out = enter(&path, &texts, &rows, "7,是\n8,?", "a person", false).unwrap();
        assert_eq!((&out["entered"], &out["stated"]), (&json!(1), &json!(1)));
        assert_eq!(
            (&out["unsure"], &out["unanswered"]),
            (&json!([8]), &json!([9]))
        );
        assert_eq!(out["labels"], 2);
        let file = std::fs::read_to_string(&path).unwrap();
        let written: Vec<&str> = file.lines().collect();
        assert_eq!(written[0], old);
        let hash = texts.sha256("R1:passages").unwrap();
        assert!(written[1].starts_with(
            r#"{"record_id": "R1:passages", "item": "going concern", "stated": true, "by": "a person", "at": "20"#
        ));
        assert!(written[1].ends_with(&format!(r#"Z", "text_sha256": "{hash}"}}"#)));
        assert_eq!((written.len(), file.ends_with('\n')), (2, true));

        // The same answer again writes nothing; the opposite is refused, then revised.
        let again = enter(&path, &texts, &rows, "7,是\n9,否", "a person", false).unwrap();
        assert_eq!(
            (&again["entered"], &again["already_labelled"]),
            (&json!(1), &json!([7]))
        );
        let against = enter(&path, &texts, &rows, "7,否\n8,是", "another", false);
        assert!(
            against
                .unwrap_err()
                .contains("rows [7] have a label that says otherwise")
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 3);
        let revised = enter(&path, &texts, &rows, "7,否", "another", true).unwrap();
        assert_eq!(
            (&revised["entered"], &revised["revised"]),
            (&json!(1), &json!(1))
        );
        let (held, stale) = held(&path, &texts).unwrap();
        assert!(!held[&pair("R1:passages", "going concern")]);
        assert_eq!((held.len(), stale.len()), (3, 0));

        // An answer for a row the sheet does not have.
        let unknown = enter(&path, &texts, &rows, "77,是", "a person", false);
        assert!(unknown.unwrap_err().contains("row 77 is not on the sheet"));
        std::fs::remove_file(&path).unwrap();
    }

    /// A label judged one text. When its record has another, the label counts for nothing
    /// and is listed, an answer to the sheet that showed the old text is refused, and an
    /// answer to a new sheet takes the label's place.
    #[test]
    fn a_label_made_on_another_text_counts_for_nothing() {
        let before = report(&format!("{SUBPOENA}{GAP}{DOUBT}"));
        let pairs = [pair("R1:passages", "going concern")];
        let (_, old_rows) = sheet(
            &pairs,
            &Texts::of(&before),
            &BTreeMap::new(),
            &BTreeMap::new(),
            1,
        );
        let path = label_file("labels-stale", &[]);
        enter(
            &path,
            &Texts::of(&before),
            &old_rows,
            "1,是",
            "a person",
            false,
        )
        .unwrap();

        let after = report("Management concluded there is no substantial doubt.");
        let texts = Texts::of(&after);
        let (held_now, stale) = held(&path, &texts).unwrap();
        assert_eq!((held_now.len(), stale), (0, pairs.to_vec()));
        let checked = check(&path, &texts, false).unwrap();
        assert_eq!(
            checked["text_changed"],
            json!([{"record_id": "R1:passages", "item": "going concern"}])
        );
        assert_eq!(
            (&checked["in_this_folder"], &checked["text_same"]),
            (&json!(1), &json!(0))
        );
        // Against the folder it was made on it still counts.
        assert_eq!(held(&path, &Texts::of(&before)).unwrap().0.len(), 1);

        let late = enter(&path, &texts, &old_rows, "1,是", "a person", false);
        assert!(
            late.unwrap_err()
                .contains("rows [1]: the record's text is not the text the sheet")
        );
        let (_, rows) = sheet(&pairs, &texts, &BTreeMap::new(), &BTreeMap::new(), 2);
        let out = enter(&path, &texts, &rows, "2,否", "a person", false).unwrap();
        assert_eq!((&out["entered"], &out["revised"]), (&json!(1), &json!(0)));
        let (held_now, stale) = held(&path, &texts).unwrap();
        assert_eq!((held_now[&pairs[0]], stale.len()), (false, 0));
        std::fs::remove_file(&path).unwrap();
    }

    /// Labels older than these tools name no text. Pinning gives each the text its record
    /// has in the folder, changes no judgement, and leaves the lines of other folders'
    /// records, and lines a later one replaced, as they were.
    #[test]
    fn pinning_names_the_text_and_changes_no_judgement() {
        let reports = report(DOUBT);
        let texts = Texts::of(&reports);
        let lines = [
            r#"{"record_id": "R1:controls", "item": "material weakness", "stated": false}"#,
            r#"{"record_id": "R0:mdna", "item": "restatement", "stated": true}"#,
            r#"{"record_id": "R1:controls", "item": "material weakness", "stated": true}"#,
            r#"{"record_id": "R1:business", "item": "pricing power", "stated": false}"#,
        ];
        let path = label_file("labels-pin", &lines);
        let judged = |path: &Path| -> Vec<(Pair, bool)> {
            let all = super::lines(path).unwrap();
            all.into_iter().map(|(_, l)| (l.pair(), l.stated)).collect()
        };
        let before = judged(&path);

        let unpinned = check(&path, &texts, false).unwrap();
        assert_eq!(
            (&unpinned["text_not_recorded"], &unpinned["pinned"]),
            (&json!(2), &json!(0))
        );
        let pinned = check(&path, &texts, true).unwrap();
        assert_eq!(
            (&pinned["pinned"], &pinned["text_same"]),
            (&json!(2), &json!(2))
        );
        assert_eq!(
            (&pinned["labels"], &pinned["in_this_folder"]),
            (&json!(3), &json!(2))
        );
        assert_eq!(judged(&path), before);
        let file = std::fs::read_to_string(&path).unwrap();
        let written: Vec<&str> = file.lines().collect();
        assert_eq!((written[0], written[1]), (lines[0], lines[1]));
        let hash = texts.sha256("R1:controls").unwrap();
        assert_eq!(
            written[2],
            format!(
                r#"{{"record_id": "R1:controls", "item": "material weakness", "stated": true, "text_sha256": "{hash}"}}"#
            )
        );
        // Nothing is left to pin, and a text that changes afterwards is noticed.
        assert_eq!(check(&path, &texts, true).unwrap()["pinned"], 0);
        let other = vec![vec![filing(
            "R1:controls",
            "controls",
            "No weakness was found.",
        )]];
        let changed = check(&path, &Texts::of(&other), false).unwrap();
        assert_eq!(changed["text_changed"].as_array().unwrap().len(), 1);
        std::fs::remove_file(&path).unwrap();
    }
}
