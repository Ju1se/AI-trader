//! SEC EDGAR: a company's annual reports as it filed them.
//!
//! The SEC asks every automated client to say who it is. [`SecClient`] is given that
//! contact, sends it as the User-Agent header and does nothing else with it: it is not
//! printed, cached or written to any file. Without a contact no request is made. Every
//! answer is cached, so a rerun asks the SEC nothing it already has.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::Value;
use trade_core::{PASSAGES, date_of_day, day_number};

/// The `source` of every text taken from a 10-K.
pub const SOURCE_10K: &str = "SEC_EDGAR_10K";
/// Four requests a second, under the SEC's limit of ten.
const PAUSE: Duration = Duration::from_millis(250);
const NO_CONTACT: &str = "SEC_CONTACT is not set. The SEC asks automated clients to identify \
    themselves: set it to a name and an email address, for example\n    \
    export SEC_CONTACT=\"Your Name you@example.com\"\nIt is sent to sec.gov as the User-Agent \
    header and is not stored or printed.";

/// Where the sources are asked: the SEC's two hosts and Yahoo's, and how long to wait
/// before each request to them. The real ones, unless a test stands in for them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hosts {
    pub sec: String,
    pub sec_data: String,
    pub yahoo: String,
    pub sec_pause: Duration,
    pub yahoo_pause: Duration,
}

impl Default for Hosts {
    fn default() -> Self {
        Self {
            sec: "https://www.sec.gov".into(),
            sec_data: "https://data.sec.gov".into(),
            yahoo: "https://query1.finance.yahoo.com".into(),
            sec_pause: PAUSE,
            yahoo_pause: Duration::from_secs(1),
        }
    }
}

impl Hosts {
    /// Every source at one address: a stand-in that answers for all three, and needs no
    /// sparing.
    pub fn all_at(origin: &str) -> Self {
        Self {
            sec: origin.into(),
            sec_data: origin.into(),
            yahoo: origin.into(),
            sec_pause: Duration::ZERO,
            yahoo_pause: Duration::ZERO,
        }
    }
}

/// What to do with an answer kept from before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kept {
    /// Use it: nobody is asked.
    Use,
    /// Ask again. A new answer takes the kept one's place; if asking fails, the kept one
    /// stays and is used.
    AskAgain,
}

/// What is wrong with an answer, if anything: one that is not sound is not kept.
pub(crate) type Sound = fn(&[u8]) -> Result<(), String>;

/// Whether `bytes` are JSON: what an answer must be before it is kept as one.
pub(crate) fn is_json(bytes: &[u8]) -> Result<(), String> {
    (serde_json::from_slice::<serde::de::IgnoredAny>(bytes).map(|_| ()))
        .map_err(|_| "not_json".to_string())
}

/// Keep `bytes` as the file `path`, whole or not at all: they are written beside it first,
/// so a write cut short leaves what was kept before.
pub(crate) fn keep(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let named = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(named)?;
    }
    let mut beside = path.as_os_str().to_owned();
    beside.push(".new");
    let beside = PathBuf::from(beside);
    std::fs::write(&beside, bytes).map_err(named)?;
    std::fs::rename(&beside, path).map_err(named)
}

/// The body at `url`, fetched after `pause`. Errors name the URL and never the headers.
///
/// "Too many requests", a server error or a timeout is tried again after waiting 2, 4 and
/// 8 seconds. A refusal (403) is not: it starts with `refused:`, and the caller stops.
async fn fetched(
    http: &reqwest::Client,
    url: &str,
    user_agent: &str,
    pause: Duration,
) -> Result<Vec<u8>, String> {
    let failed = |what: &str| format!("fetch_failed:{what}:{url}");
    let mut wait = pause;
    let mut attempt = 0;
    loop {
        tokio::time::sleep(wait).await;
        attempt += 1;
        let last = attempt == 4;
        wait = Duration::from_secs(1 << attempt);
        let response = match http
            .get(url)
            .header(reqwest::header::USER_AGENT, user_agent)
            .send()
            .await
        {
            Ok(response) => response,
            Err(e) if e.is_timeout() && !last => continue,
            Err(e) => {
                return Err(failed(if e.is_timeout() {
                    "timeout"
                } else {
                    "unreachable"
                }));
            }
        };
        let status = response.status();
        if status == reqwest::StatusCode::FORBIDDEN {
            return Err(format!("refused:{status}:{url}"));
        }
        if (status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error()) && !last {
            continue;
        }
        if !status.is_success() {
            return Err(failed(status.as_str()));
        }
        return (response.bytes().await)
            .map(|bytes| bytes.to_vec())
            .map_err(|_| failed("body"));
    }
}

/// The body at `url`, kept in the cache file `path`: from the file if it is there, else
/// fetched and kept. With [`Kept::AskAgain`] it is fetched whatever is kept.
///
/// An answer kept before is never deleted to make room: it is replaced only by a new answer
/// that is `sound`, and an answer that is not sound is never kept. When asking again fails,
/// or what comes back is not sound, the kept answer stays and is the one returned, with why
/// as the second value. A refusal still stops the caller, with everything kept as it was.
pub(crate) async fn cached(
    http: &reqwest::Client,
    (url, user_agent): (&str, &str),
    path: PathBuf,
    pause: Duration,
    kept: Kept,
    sound: Sound,
) -> Result<(Vec<u8>, Option<String>), String> {
    let before = std::fs::read(&path).ok();
    if kept == Kept::Use
        && let Some(bytes) = before
    {
        return Ok((bytes, None));
    }
    let asked = (fetched(http, url, user_agent, pause).await).and_then(|bytes| {
        sound(&bytes).map_err(|what| format!("fetch_failed:{what}:{url}"))?;
        Ok(bytes)
    });
    match (asked, before) {
        (Ok(bytes), _) => {
            keep(&path, &bytes)?;
            Ok((bytes, None))
        }
        (Err(why), _) if why.starts_with("refused:") => Err(why),
        (Err(why), Some(bytes)) => Ok((bytes, Some(why))),
        (Err(why), None) => Err(why),
    }
}

pub struct SecClient {
    pub(crate) http: reqwest::Client,
    pub(crate) hosts: Hosts,
    contact: Option<String>,
    cache: PathBuf,
}

impl SecClient {
    /// `contact` is what the SEC should see as the User-Agent; `cache` is a folder.
    pub fn new(cache: impl Into<PathBuf>, contact: Option<String>) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            http,
            hosts: Hosts::default(),
            contact: contact.filter(|c| !c.trim().is_empty()),
            cache: cache.into(),
        })
    }

    /// The body at `url`, kept as `name`, and why it is the one kept from before when the
    /// SEC was asked again in vain. The SEC is asked only when a contact was given.
    async fn answer(
        &self,
        (url, name): (&str, &str),
        kept: Kept,
        sound: Sound,
    ) -> Result<(Vec<u8>, Option<String>), String> {
        let path = self.cache.join(name);
        let asks = kept == Kept::AskAgain || !path.exists();
        if asks && self.contact.is_none() {
            return Err(NO_CONTACT.into());
        }
        let contact = self.contact.as_deref().unwrap_or_default();
        let pause = self.hosts.sec_pause;
        cached(&self.http, (url, contact), path, pause, kept, sound).await
    }

    /// The body at `url`, cached as `name`. Asks the SEC only when the cache has no answer,
    /// and only when a contact was given.
    pub async fn get(&self, url: &str, name: &str) -> Result<Vec<u8>, String> {
        let (body, _) = self.answer((url, name), Kept::Use, |_| Ok(())).await?;
        Ok(body)
    }

    pub async fn json(&self, url: &str, name: &str) -> Result<Value, String> {
        let (body, _) = self.answer((url, name), Kept::Use, is_json).await?;
        serde_json::from_slice(&body).map_err(|e| format!("bad_json:{url}:{e}"))
    }

    /// As [`SecClient::json`], for an answer that changes over time: the SEC is asked again
    /// whatever is kept, and a new answer takes the kept one's place. If asking fails, the
    /// kept answer is the one returned, with why.
    pub async fn json_again(
        &self,
        url: &str,
        name: &str,
    ) -> Result<(Value, Option<String>), String> {
        let (body, stale) = (self.answer((url, name), Kept::AskAgain, is_json)).await?;
        let value = serde_json::from_slice(&body).map_err(|e| format!("bad_json:{url}:{e}"))?;
        Ok((value, stale))
    }

    /// A 10-K as plain text. The text is cached, not the document: the document is several
    /// megabytes of markup, and with the text kept the sections can be cut again under new
    /// rules without asking the SEC for anything.
    ///
    /// The kept text was made by the rules of the day it was fetched. It is read through
    /// `printable`, so the codes 128 to 159 an earlier version left in it come out as the
    /// characters they stand for. The gaps that version left where inline tags and named
    /// references stood cannot be mended from the text: for those, delete the kept `.txt`
    /// and the document is fetched again.
    pub async fn report_text(&self, cik: u64, filing: &PeriodicFiling) -> Result<String, String> {
        let kept = self.cache.join(format!("{}.txt", filing.accession));
        if let Some(text) = kept_text(&self.cache, &filing.accession) {
            return Ok(text);
        }
        let (folder, name) = (
            filing.accession.replace('-', ""),
            format!("{}.htm", filing.accession),
        );
        let url = format!(
            "{}/Archives/edgar/data/{cik}/{folder}/{}",
            self.hosts.sec, filing.document
        );
        let document = self.get(&url, &name).await?;
        let text = plain_text(&String::from_utf8_lossy(&document));
        keep(&kept, text.as_bytes())?;
        std::fs::remove_file(self.cache.join(name)).map_err(|e| e.to_string())?;
        Ok(text)
    }

    /// The text sections of a 10-K, each cut to `limit` characters.
    pub async fn report_sections(
        &self,
        cik: u64,
        filing: &PeriodicFiling,
        limit: usize,
    ) -> Result<BTreeMap<String, String>, String> {
        Ok(sections_of_text(
            &self.report_text(cik, filing).await?,
            limit,
        ))
    }
}

/// One 10-K or 10-Q in the SEC's list of a company's filings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodicFiling {
    /// The SEC's accession number: the filing's identity, and what a citation points at.
    pub accession: String,
    pub filed: String,
    /// When the SEC accepted it, as its list states it (`2021-06-30T20:57:07.000Z`, in
    /// UTC); empty when the list does not say.
    pub accepted: String,
    pub period: String,
    pub document: String,
}

impl PeriodicFiling {
    /// The first day whose close may act on this filing: the day it was accepted if that
    /// was before the 4 p.m. close in New York, else the next day. A 10-K accepted at 4:57
    /// p.m. carries that day as its filing date, but nobody could trade on it at that
    /// day's close. Without an acceptance time, the day after the filing date.
    pub fn public_from(&self) -> String {
        first_close(&self.filed, &self.accepted)
    }
}

/// The first day whose close may act on a filing dated `filed` and accepted at `accepted`
/// (UTC, possibly empty): see [`PeriodicFiling::public_from`].
pub fn first_close(filed: &str, accepted: &str) -> String {
    match eastern(accepted) {
        Some((day, minute)) if minute < 16 * 60 => date_of_day(day),
        Some((day, _)) => date_of_day(day + 1),
        None => date_of_day(day_number(filed) + 1),
    }
}

/// A filing that says something went wrong with the accounts, from the SEC's lists of a
/// company's filings: a notice that a 10-K or 10-Q will be late (form 12b-25, listed as
/// NT 10-K or NT 10-Q), or an 8-K reporting a change of auditor (item 4.01) or that earlier
/// statements should no longer be relied on (item 4.02).
#[derive(Debug, Clone, PartialEq)]
pub struct FilingEvent {
    pub accession: String,
    /// `late_filing`, `auditor_change` or `non_reliance`.
    pub kind: &'static str,
    pub form: String,
    pub filed: String,
    pub public_from: String,
}

/// The events in `pages`, oldest first, each filing once.
pub fn filing_events(pages: &[Value]) -> Vec<FilingEvent> {
    let mut found = Vec::new();
    for page in pages {
        let list = page.pointer("/filings/recent").unwrap_or(page);
        let column = |name: &str| list[name].as_array().cloned().unwrap_or_default();
        let text = |cell: &Value| cell.as_str().unwrap_or_default().to_string();
        let (forms, accessions, filed, accepted, items) = (
            column("form"),
            column("accessionNumber"),
            column("filingDate"),
            column("acceptanceDateTime"),
            column("items"),
        );
        for (k, form) in forms.iter().map(text).enumerate() {
            let cell = |cells: &[Value]| cells.get(k).map(text).unwrap_or_default();
            let listed = cell(&items);
            let item = |code: &str| listed.split(',').any(|i| i.trim() == code);
            let eight_k = form == "8-K" || form == "8-K/A";
            let kinds = [
                (
                    form.starts_with("NT 10-K") || form.starts_with("NT 10-Q"),
                    "late_filing",
                ),
                (eight_k && item("4.01"), "auditor_change"),
                (eight_k && item("4.02"), "non_reliance"),
            ];
            for (_, kind) in kinds.into_iter().filter(|(is, _)| *is) {
                let (date, at) = (cell(&filed), cell(&accepted));
                found.push(FilingEvent {
                    accession: cell(&accessions),
                    kind,
                    form: form.clone(),
                    public_from: first_close(&date, &at),
                    filed: date,
                });
            }
        }
    }
    found.sort_by(|a, b| (&a.filed, &a.accession, a.kind).cmp(&(&b.filed, &b.accession, b.kind)));
    found.dedup_by(|a, b| a.accession == b.accession && a.kind == b.kind);
    found
}

/// A UTC time (`YYYY-MM-DDTHH:MM...`) in New York: the day number and the minute of that
/// day. Daylight time runs from 2 a.m. on the second Sunday of March to 2 a.m. on the first
/// Sunday of November, the rule since 2007.
fn eastern(utc: &str) -> Option<(i64, i64)> {
    let number = |range: std::ops::Range<usize>| utc.get(range)?.parse::<i64>().ok();
    let (hour, minute) = (number(11..13)?, number(14..16)?);
    let year = utc.get(..4)?;
    let at = day_number(utc.get(..10)?) * 1_440 + hour * 60 + minute;
    // The Sunday on or after the first of a month, plus `weeks`, at `hour` UTC.
    let sunday = |month: &str, weeks: i64, hour: i64| {
        let first = day_number(&format!("{year}-{month}-01"));
        let to_sunday = (3 - first).rem_euclid(7); // 1970-01-04 was a Sunday
        (first + to_sunday + 7 * weeks) * 1_440 + hour * 60
    };
    // 2 a.m. standard time is 7 a.m. UTC; 2 a.m. daylight time is 6 a.m. UTC.
    let summer = (sunday("03", 1, 7)..sunday("11", 0, 6)).contains(&at);
    let local = at - if summer { 4 * 60 } else { 5 * 60 };
    Some((local.div_euclid(1_440), local.rem_euclid(1_440)))
}

/// The 10-K filings in the SEC's lists of a company's filings, oldest first. `pages` are the
/// `submissions` answer and any older pages it names. A later report for a period that
/// already has one (an amendment, a repeat) is dropped: the first one filed stands.
pub fn annual_filings(pages: &[Value]) -> Vec<PeriodicFiling> {
    filings_of("10-K", pages)
}

/// The 10-Q filings in the same lists, by the same rules: see [`annual_filings`].
pub fn quarterly_filings(pages: &[Value]) -> Vec<PeriodicFiling> {
    filings_of("10-Q", pages)
}

fn filings_of(wanted: &str, pages: &[Value]) -> Vec<PeriodicFiling> {
    let mut found = Vec::new();
    for page in pages {
        let list = page.pointer("/filings/recent").unwrap_or(page);
        let column = |name: &str| list[name].as_array().cloned().unwrap_or_default();
        let text = |cell: &Value| cell.as_str().unwrap_or_default().to_string();
        let (forms, accessions, filed, accepted, periods, documents) = (
            column("form"),
            column("accessionNumber"),
            column("filingDate"),
            column("acceptanceDateTime"),
            column("reportDate"),
            column("primaryDocument"),
        );
        for (k, form) in forms.iter().enumerate() {
            let cell = |cells: &[Value]| cells.get(k).map(text).unwrap_or_default();
            if form == wanted && !cell(&periods).is_empty() {
                found.push(PeriodicFiling {
                    accession: cell(&accessions),
                    filed: cell(&filed),
                    accepted: cell(&accepted),
                    period: cell(&periods),
                    document: cell(&documents),
                });
            }
        }
    }
    found.sort_by(|a, b| a.filed.cmp(&b.filed));
    let mut seen = BTreeSet::new();
    found.retain(|f| seen.insert(f.period.clone()));
    found
}

/// Statement items by our own names.
pub type Items = BTreeMap<&'static str, f64>;

/// What one 10-K states: this year's figures, last year's as printed next to them, and the
/// share count on its cover, on the share basis of `share_date` (the cover's own date, some
/// weeks after the year ends; see [`read_shares`]). For a
/// 10-Q, the four quarters to its end and its last day stand for the year: see
/// [`trailing`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Statement {
    pub this: Items,
    pub last: Items,
    pub shares: Option<f64>,
    pub share_date: String,
    /// Where a second-choice tag or a sum of parts was used.
    pub notes: Vec<String>,
}

/// Each item and the XBRL tags that may carry it, best first.
#[rustfmt::skip]
const TAGS: &[(&str, &[&str])] = &[
    // The last is a utility's, all that Duke's FY2017 report tags its revenue under.
    ("revenue", &["RevenueFromContractWithCustomerExcludingAssessedTax", "Revenues", "SalesRevenueNet",
                  "RevenueFromContractWithCustomerIncludingAssessedTax", "SalesRevenueGoodsNet",
                  "RegulatedAndUnregulatedOperatingRevenue"]),
    // Target, for one, tags its net earnings only as what is available to common holders.
    ("net_income", &["NetIncomeLoss", "ProfitLoss", "NetIncomeLossAvailableToCommonStockholdersBasic"]),
    ("cost_of_revenue", &["CostOfRevenue", "CostOfGoodsAndServicesSold", "CostOfGoodsSold",
                          "CostOfGoodsAndServiceExcludingDepreciationDepletionAndAmortization"]),
    ("gross_profit", &["GrossProfit"]),
    ("operating_income", &["OperatingIncomeLoss"]),
    // Where operating income is not tagged, it is this plus interest expense.
    ("pretax_income", &[
        "IncomeLossFromContinuingOperationsBeforeIncomeTaxesExtraordinaryItemsNoncontrollingInterest",
        "IncomeLossFromContinuingOperationsBeforeIncomeTaxesMinorityInterestAndIncomeLossFromEquityMethodInvestments",
    ]),
    // The last two are interest paid in cash, close to the expense.
    ("interest_expense", &["InterestExpense", "InterestExpenseNonoperating", "InterestExpenseDebt",
                           "InterestAndDebtExpense", "InterestExpenseLongTermDebt",
                           "InterestPaidNet", "InterestPaid"]),
    ("sga", &["SellingGeneralAndAdministrativeExpense"]),
    ("income_tax", &["IncomeTaxExpenseBenefit"]),
    // The two sides of a balance sheet are equal; Honeywell's 10-Qs of 2011 tag only this one.
    ("total_assets", &["Assets", "LiabilitiesAndStockholdersEquity"]),
    ("equity", &["StockholdersEquity",
                 "StockholdersEquityIncludingPortionAttributableToNoncontrollingInterest"]),
    ("cash", &["CashAndCashEquivalentsAtCarryingValue",
               "CashCashEquivalentsRestrictedCashAndRestrictedCashEquivalents"]),
    ("current_assets", &["AssetsCurrent"]),
    ("current_liabilities", &["LiabilitiesCurrent"]),
    ("total_liabilities", &["Liabilities"]),
    ("retained_earnings", &["RetainedEarningsAccumulatedDeficit"]),
    ("goodwill", &["Goodwill"]),
    ("receivables", &["AccountsReceivableNetCurrent", "ReceivablesNetCurrent"]),
    ("ppe", &["PropertyPlantAndEquipmentNet"]),
    ("total_debt", &["DebtLongtermAndShorttermCombinedAmount"]),
    ("cfo", &["NetCashProvidedByUsedInOperatingActivities",
              "NetCashProvidedByUsedInOperatingActivitiesContinuingOperations"]),
    ("capex", &["PaymentsToAcquirePropertyPlantAndEquipment", "PaymentsToAcquireProductiveAssets",
                "PaymentsToAcquireOilAndGasPropertyAndEquipment", "PaymentsForCapitalImprovements"]),
    ("sbc", &["ShareBasedCompensation", "AllocatedShareBasedCompensationExpense"]),
    // The last is the cash-flow add-back with the accretion of retirement obligations in it,
    // as utilities and, from 2020, Walmart tag it.
    ("depreciation", &["DepreciationDepletionAndAmortization", "DepreciationAndAmortization",
                       "Depreciation", "DepreciationAmortizationAndAccretionNet"]),
];
/// Without one tag for all debt, it is the sum of these, where tagged, or of the first and
/// [`DEBT_CURRENT`]: see [`debt_parts`].
const DEBT_PARTS: &[&[&str]] = &[
    &[
        "LongTermDebtNoncurrent",
        "LongTermDebt",
        "LongTermDebtAndCapitalLeaseObligations",
    ],
    &["LongTermDebtCurrent"],
    &["ShortTermBorrowings"],
    &["CommercialPaper"],
];
/// Everything due within a year: current maturities, short-term borrowings and commercial
/// paper together, as the balance sheets of IBM, Pfizer or Comcast put them.
const DEBT_CURRENT: &[&str] = &["DebtCurrent"];
/// Without any of the parts either: debt together with finance leases, under one tag.
const DEBT_WITH_LEASES: &[&str] = &[
    "DebtAndCapitalLeaseObligations",
    "LongTermDebtAndCapitalLeaseObligationsIncludingCurrentMaturities",
];
/// Shares: the cover page first, then the balance sheet, then the year's average.
const SHARE_TAGS: &[(&str, &str)] = &[
    ("dei", "EntityCommonStockSharesOutstanding"),
    ("us-gaap", "CommonStockSharesOutstanding"),
    ("us-gaap", "WeightedAverageNumberOfSharesOutstandingBasic"),
];

/// The values one filing gives for a tag, by period end: whole years, and balances on a
/// day. Quarters inside an annual report are left out.
fn in_filing(facts: &Value, taxonomy: &str, tag: &str, accession: &str) -> BTreeMap<String, f64> {
    rows_in_filing(facts, taxonomy, tag, accession)
        .into_iter()
        .collect()
}

/// Every (period end, value) one filing gives for a tag, whole years and balances only.
fn rows_in_filing(facts: &Value, taxonomy: &str, tag: &str, accession: &str) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let units = facts.pointer(&format!("/facts/{taxonomy}/{tag}/units"));
    for rows in units.and_then(Value::as_object).into_iter().flatten() {
        for row in rows.1.as_array().into_iter().flatten() {
            let (Some(end), Some(value)) = (row["end"].as_str(), row["val"].as_f64()) else {
                continue;
            };
            let a_year = row["start"]
                .as_str()
                .is_none_or(|start| (350..=380).contains(&(day_number(end) - day_number(start))));
            if row["accn"] == accession && a_year {
                out.push((end.to_string(), value));
            }
        }
    }
    out
}

/// The shares a filing reports under `tag` on the latest date it gives: (date, shares,
/// how many different counts were added up). Different counts on one date are share
/// classes, such as Alphabet's A, B and C, and together they are the company.
fn shares_in_filing(
    facts: &Value,
    taxonomy: &str,
    tag: &str,
    accession: &str,
) -> Option<(String, f64, usize)> {
    let rows = rows_in_filing(facts, taxonomy, tag, accession);
    let date = rows.iter().map(|(end, _)| end).max()?.clone();
    let mut counts: Vec<f64> = rows
        .iter()
        .filter(|(end, _)| *end == date)
        .map(|(_, value)| *value)
        .collect();
    counts.sort_by(f64::total_cmp);
    counts.dedup();
    Some((date, counts.iter().sum(), counts.len()))
}

/// (this year's value, last year's) from one filing's values for a tag. A 52- or 53-week
/// year can end a few days off the stated period.
fn this_and_last(values: &BTreeMap<String, f64>, period: &str) -> (Option<f64>, Option<f64>) {
    let days_before = |end: &str| day_number(period) - day_number(end);
    let this = values.get(period).or_else(|| {
        values
            .iter()
            .next_back()
            .filter(|(end, _)| days_before(end).abs() <= 7)
            .map(|(_, v)| v)
    });
    let last = values
        .iter()
        .rev()
        .find(|(end, _)| days_before(end) > 300)
        .map(|(_, v)| *v);
    (this.copied(), last)
}

/// An item as a report gives it: this value, last year's beside it, the tag it was read
/// from with its place in the item's list, and whether it stands from an earlier report.
struct Found {
    this: f64,
    last: Option<f64>,
    tag: &'static str,
    rank: usize,
    carried: bool,
}

impl Found {
    /// What to say about where `item` came from, if it needs saying.
    fn note(&self, item: &str) -> Option<String> {
        if self.carried {
            Some(format!(
                "{item}: the last annual report's, where a quarterly one does not state it"
            ))
        } else if self.rank > 0 {
            Some(format!("{item}: read from the tag {}", self.tag))
        } else {
            None
        }
    }
}

/// Every item of [`TAGS`] as `read` gives it, and the debt summed from its parts where it
/// has no tag of its own.
fn items(read: impl Fn(&[&'static str]) -> Option<Found>) -> Statement {
    let mut out = Statement::default();
    for (item, tags) in TAGS {
        let Some(found) = read(tags) else {
            continue;
        };
        out.this.insert(item, found.this);
        if let Some(last) = found.last {
            out.last.insert(item, last);
        }
        out.notes.extend(found.note(item));
    }
    if !out.this.contains_key("total_debt") {
        let parts = debt_parts(&read);
        // Long-term debt is most of what a company owes, so parts without it do not add up
        // to the total: Oracle's FY2012 to FY2015 reports tag commercial paper, at zero,
        // beside one tag for all its debt. Then that one tag stands.
        let whole = if parts[0].is_none() {
            read(DEBT_WITH_LEASES)
        } else {
            None
        };
        let parts: Vec<_> = parts.into_iter().flatten().collect();
        if let Some(found) = whole {
            out.this.insert("total_debt", found.this);
            if let Some(last) = found.last {
                out.last.insert("total_debt", last);
            }
            out.notes.push(
                (found.note("total_debt"))
                    .unwrap_or_else(|| format!("total_debt: read from the tag {}", found.tag)),
            );
        } else if !parts.is_empty() {
            out.this
                .insert("total_debt", parts.iter().map(|p| p.this).sum());
            // No comparative is not a zero: it is left out.
            if parts.iter().any(|p| p.last.is_some()) {
                out.last
                    .insert("total_debt", parts.iter().filter_map(|p| p.last).sum());
            }
            out.notes
                .push("total_debt: summed from its tagged parts".into());
            out.notes
                .extend(parts.iter().filter(|p| p.carried).map(|p| {
                    format!(
                        "total_debt: {} is the last annual report's, where a quarterly one \
                         does not state it",
                        p.tag
                    )
                }));
        }
    }
    out
}

/// What a company owes, in the parts its report tags: the long-term debt, then what is due
/// within a year, under one tag where there is one and else under its three. The tag
/// `LongTermDebt` counts current maturities too, so those are taken off it. A 10-K's figure
/// for what is due within a year stands for a 10-Q only where that states none of it.
///
/// Set against the total that 150 of the kept reports tag themselves, the sum is within 5%
/// of it for 77% of them; without the one tag for current debt it was for 38% (8.38).
fn debt_parts(read: &impl Fn(&[&'static str]) -> Option<Found>) -> Vec<Option<Found>> {
    let mut parts: Vec<Option<Found>> = DEBT_PARTS.iter().map(|tags| read(tags)).collect();
    let maturities = parts[1].as_ref().map(|found| (found.this, found.last));
    if let (Some(long), Some((this, last))) = (parts[0].as_mut(), maturities)
        && long.tag == "LongTermDebt"
    {
        long.this -= this;
        long.last = match (long.last, last) {
            (Some(all), Some(current)) => Some(all - current),
            (all, _) => all,
        };
    }
    let own = parts[1..].iter().flatten().any(|part| !part.carried);
    if let Some(due) = read(DEBT_CURRENT).filter(|due| !(due.carried && own)) {
        parts.truncate(1);
        parts.push(Some(due));
    }
    parts
}

/// What `filing`, a 10-K, states, read from the SEC's `companyfacts` answer for the
/// company. Only facts tagged with this filing's accession number count, so a figure is the
/// one first filed and never a later restatement.
pub fn statement(facts: &Value, filing: &PeriodicFiling) -> Statement {
    let mut out = items(|tags| in_year(facts, filing, tags));
    let eps = in_filing(facts, "us-gaap", "EarningsPerShareBasic", &filing.accession);
    let eps = this_and_last(&eps, &filing.period).0;
    let net_income = out.this.get("net_income").copied();
    out.share_date = filing.period.clone();
    read_shares(facts, filing, implied_shares(net_income, eps), &mut out);
    out
}

/// The first of `tags` a 10-K gives a figure for, for its year or its last day.
fn in_year(facts: &Value, filing: &PeriodicFiling, tags: &[&'static str]) -> Option<Found> {
    tags.iter().enumerate().find_map(|(rank, tag)| {
        let values = in_filing(facts, "us-gaap", tag, &filing.accession);
        let (this, last) = this_and_last(&values, &filing.period);
        this.map(|this| Found {
            this,
            last,
            tag,
            rank,
            carried: false,
        })
    })
}

/// Net income over basic earnings per share: the count the filing's own earnings per share
/// rest on, in dollars, so no share tag's scale can mislead it.
fn implied_shares(net_income: Option<f64>, eps: Option<f64>) -> Option<f64> {
    (eps.filter(|eps| eps.abs() >= 0.01))
        .and_then(|eps| Some(net_income? / eps))
        .filter(|count| *count > 0.0)
}

/// The share count of `filing`, with the day whose share basis it is on: the cover page
/// first, then [`SHARE_TAGS`] in order. The cover counts the shares there were on its own
/// date. A count in the statements is restated for every split up to the filing, as the SEC
/// asks, so it is on the filing date's basis: Alphabet's balance sheet of June 2022, filed
/// after the twenty-for-one split of July, already counts twenty for one. So is a cover
/// count dated by the period's last day: the cover counts the shares shortly before the
/// filing, and such a date is only the period's (Nike's 10-Q for November 2012 gives the
/// count after its split of December under 30 November).
///
/// A count more than half again away from `implied` (see [`implied_shares`]) has a misplaced
/// scale or adds up what are not share classes: Qualcomm's FY2011 cover is a thousand times
/// too large, McDonald's and Merck's average counts are in millions. A count that is not
/// positive is not a count. Without `implied`, the first positive count stands.
fn read_shares(facts: &Value, filing: &PeriodicFiling, implied: Option<f64>, out: &mut Statement) {
    for (taxonomy, tag) in SHARE_TAGS {
        let Some((date, shares, classes)) =
            shares_in_filing(facts, taxonomy, tag, &filing.accession)
        else {
            continue;
        };
        let off = implied.is_some_and(|n| !(n / 1.5..=n * 1.5).contains(&shares));
        if shares <= 0.0 || off {
            let why = match implied {
                Some(n) if shares > 0.0 => {
                    format!("far from {n:.0}, net income over earnings per share")
                }
                _ => "not a count".into(),
            };
            out.notes
                .push(format!("shares: {tag} gives {shares:.0}, {why}; not used"));
            continue;
        }
        out.shares = Some(shares);
        let cover = *tag == SHARE_TAGS[0].1;
        out.share_date = match cover && date.as_str() > filing.period.as_str() {
            true => date,
            false => filing.filed.clone(),
        };
        if !cover {
            out.notes
                .push(format!("shares: read from {tag}, not the cover page"));
        }
        if classes > 1 {
            out.notes
                .push(format!("shares: {classes} share classes added up"));
        }
        break;
    }
}

/// The items that run over a stretch of time. The others are balances on a day.
const FLOWS: [&str; 13] = [
    "revenue",
    "net_income",
    "cost_of_revenue",
    "gross_profit",
    "operating_income",
    "pretax_income",
    "interest_expense",
    "sga",
    "income_tax",
    "cfo",
    "capex",
    "sbc",
    "depreciation",
];

/// A company's report and the facts its registrant has filed.
pub type Filed<'a> = (&'a Value, &'a PeriodicFiling);

/// What a company had stated by a 10-Q, over the four quarters to its end and on its last
/// day, and the shares it had a year before.
#[derive(Debug, Clone, PartialEq)]
pub struct Trailing {
    /// `this` holds the four quarters' flows and the last day's balances; `last` holds the
    /// balances a year before, as the 10-Q for that quarter first gave them.
    pub stated: Statement,
    /// The shares a year before and the day they were counted, where that 10-Q gives them.
    pub shares_before: Option<(f64, String)>,
}

/// What the company had stated by the 10-Q `quarter`, given `year`, the 10-K for the fiscal
/// year before it with what that states, and `year_ago`, the 10-Q for the same quarter a
/// year before.
///
/// A flow over the four quarters is the fiscal year's, plus the year to date, less the same
/// months a year before: each as first filed, the last from the 10-Q of then, or as this one
/// prints it where that one does not, or gives it on a misplaced scale. A company sometimes changes the tag of a line between
/// its reports (in 2018, when revenue from contracts got its own): one tag through all three
/// is taken where there is one, else the best tag of the year and the best of the quarter,
/// which the annual reports already take for one item.
///
/// What the 10-Q does not state stands as the last 10-K states it. Revenue, net income,
/// operating cash flow, total assets and equity must be the quarter's own, though: without
/// one of them there is no answer, and the last annual report goes on being the latest.
pub fn trailing(
    quarter: Filed<'_>,
    (year, annual): (Filed<'_>, &Statement),
    year_ago: Filed<'_>,
) -> Option<Trailing> {
    let (facts, filing) = quarter;
    let (ago_facts, ago) = year_ago;
    let starts = date_of_day(day_number(&year.1.period) + 1);
    let (started_before, ended_before) = (a_year_before(&starts), a_year_before(&filing.period));
    let mut stated = items(|tags| {
        let of_the_quarter = tags.iter().enumerate().find_map(|(rank, &tag)| {
            let this = balance_at(facts, tag, &filing.accession, &filing.period)?;
            // One on a misplaced scale is no year before.
            let last = balance_at(ago_facts, tag, &ago.accession, &ago.period)
                .filter(|last| same_scale(*last, this));
            Some(Found {
                this,
                last,
                tag,
                rank,
                carried: false,
            })
        });
        of_the_quarter.or_else(|| {
            let found = in_year(year.0, year.1, tags)?;
            Some(Found {
                carried: true,
                ..found
            })
        })
    });
    // A flow of the fiscal year before is not the year before this quarter's.
    for item in FLOWS {
        stated.last.remove(item);
    }

    // The year to date, and the same months a year before.
    let to_date = |tag: &str| -> Option<(f64, f64)> {
        let now = over(facts, tag, &filing.accession, &starts, &filing.period)?;
        let first = over(ago_facts, tag, &ago.accession, &started_before, &ago.period);
        let printed = over(
            facts,
            tag,
            &filing.accession,
            &started_before,
            &ended_before,
        );
        // Medtronic's 10-Qs of 2010, and Kimberly-Clark's, give millions as dollars: as first
        // filed, next to nothing would come off the year. A restatement moves a figure by
        // far less, though past zero it may pass tenfold (Verizon's net income of 2010).
        let before = match (first, printed) {
            (Some(first), Some(printed)) if !same_scale(first, printed) => printed,
            (first, printed) => first.or(printed)?,
        };
        Some((now, before))
    };
    let mut own: BTreeSet<&str> = BTreeSet::new();
    for (item, tags) in TAGS.iter().filter(|(item, _)| FLOWS.contains(item)) {
        let whole = |tag: &&'static str| in_year(year.0, year.1, &[*tag]).map(|found| found.this);
        let same = tags
            .iter()
            .find(|tag| whole(tag).is_some() && to_date(tag).is_some());
        let trailing = match same {
            Some(tag) => whole(tag).zip(to_date(tag)),
            None => {
                let whole = tags.iter().find_map(whole);
                let found = whole.zip(tags.iter().find_map(|tag| to_date(tag)));
                if found.is_some() {
                    stated.notes.push(format!(
                        "{item}: the quarters are read from another tag than the year"
                    ));
                }
                found
            }
        };
        if let Some((year, (now, before))) = trailing {
            stated.this.insert(item, year + now - before);
            stated.notes.retain(|note| {
                !(note.starts_with(&format!("{item}: the last annual report's"))
                    || note.starts_with(&format!("{item}: read from the tag")))
            });
            own.insert(item);
        }
    }
    let core = ["revenue", "net_income", "cfo"];
    if !core.iter().all(|item| own.contains(item)) {
        return None;
    }
    for item in ["total_assets", "equity"] {
        let stated_here =
            |tag: &&&str| balance_at(facts, tag, &filing.accession, &filing.period).is_some();
        let tags = TAGS.iter().find(|(name, _)| *name == item)?.1;
        tags.iter().find(stated_here)?;
    }
    // What the quarter's own figures give is derived from them, not carried: gross profit
    // as revenue less its cost, and operating income from income before tax.
    for (item, from) in [
        ("gross_profit", "cost_of_revenue"),
        ("operating_income", "pretax_income"),
    ] {
        if !own.contains(item) && own.contains(from) {
            stated.this.remove(item);
            stated
                .notes
                .retain(|note| !note.starts_with(&format!("{item}: the last annual report's")));
        }
    }

    let count = |(facts, filing): Filed<'_>, starts: &str, ends: &str| -> Statement {
        let net_income = TAGS
            .iter()
            .find(|(item, _)| *item == "net_income")
            .and_then(|(_, tags)| {
                tags.iter()
                    .find_map(|tag| over(facts, tag, &filing.accession, starts, ends))
            });
        let eps = over(
            facts,
            "EarningsPerShareBasic",
            &filing.accession,
            starts,
            ends,
        );
        let mut counted = Statement::default();
        read_shares(facts, filing, implied_shares(net_income, eps), &mut counted);
        counted
    };
    let shares = count(quarter, &starts, &filing.period);
    match shares.shares {
        Some(_) => {
            stated.shares = shares.shares;
            stated.share_date = shares.share_date;
            stated.notes.extend(shares.notes);
        }
        None => {
            stated.shares = annual.shares;
            stated.share_date.clone_from(&annual.share_date);
            stated.notes.push(
                "shares: the last annual report's, where a quarterly one does not state them"
                    .into(),
            );
        }
    }
    let before = count(year_ago, &started_before, &ago.period);
    Some(Trailing {
        stated,
        shares_before: before.shares.map(|shares| (shares, before.share_date)),
    })
}

/// The value one filing gives for a tag on the day `on`, a balance; a 52- or 53-week year
/// can put it a few days off.
fn balance_at(facts: &Value, tag: &str, accession: &str, on: &str) -> Option<f64> {
    (facts_of(facts, tag, accession).into_iter())
        .find(|(start, end, _)| start.is_none() && apart(end, on) <= 7)
        .map(|(_, _, value)| value)
}

/// The value one filing gives for a tag over the days from `start` to `end`, a flow. Fiscal
/// years that end on a weekday begin and end a few days off the same days a year on.
fn over(facts: &Value, tag: &str, accession: &str, start: &str, end: &str) -> Option<f64> {
    (facts_of(facts, tag, accession).into_iter())
        .find(|(from, to, _)| {
            from.as_deref().is_some_and(|from| apart(from, start) <= 10) && apart(to, end) <= 7
        })
        .map(|(_, _, value)| value)
}

/// Whether `a` and `b` can be on one scale: under five hundred times apart. A scale that is
/// misplaced is off by a thousand or a million. Zero says nothing of one.
fn same_scale(a: f64, b: f64) -> bool {
    let (a, b) = (a.abs(), b.abs());
    a == 0.0 || b == 0.0 || (a < b * 500.0 && b < a * 500.0)
}

fn apart(a: &str, b: &str) -> i64 {
    (day_number(a) - day_number(b)).abs()
}

/// The same day a year before; 29 February becomes the 28th.
pub fn a_year_before(day: &str) -> String {
    let year: i32 = day.get(..4).and_then(|y| y.parse().ok()).unwrap_or(0);
    let rest = match day.get(4..) {
        Some("-02-29") => "-02-28",
        Some(rest) => rest,
        None => "",
    };
    format!("{:04}{rest}", year - 1)
}

/// Every (start, end, value) one filing gives for a tag; a balance has no start.
fn facts_of(facts: &Value, tag: &str, accession: &str) -> Vec<(Option<String>, String, f64)> {
    let units = facts.pointer(&format!("/facts/us-gaap/{tag}/units"));
    let rows = units.and_then(Value::as_object).into_iter().flatten();
    rows.flat_map(|(_, rows)| rows.as_array().into_iter().flatten())
        .filter(|row| row["accn"] == accession)
        .filter_map(|row| {
            let start = row["start"].as_str().map(str::to_string);
            Some((
                start,
                row["end"].as_str()?.to_string(),
                row["val"].as_f64()?,
            ))
        })
        .collect()
}

/// The parts of a 10-K the specialists read: our name, the item number, the words its title
/// starts with. Controls and procedures (Item 9A) is where a material weakness is disclosed,
/// and legal proceedings (Item 3) where an investigation by the SEC is.
const SECTIONS: [(&str, &str, &str); 5] = [
    ("business", "1", "business"),
    ("risk_factors", "1a", "risk factors"),
    ("legal", "3", "legal proceedings"),
    ("mdna", "7", "management"),
    ("controls", "9a", "controls and procedures"),
];
/// The names of the sections a report is cut into, as the text records name them.
pub fn section_names() -> impl Iterator<Item = &'static str> {
    SECTIONS.iter().map(|(name, _, _)| *name)
}

/// Sections cut to twice the length of the others. Item 9A ends with the auditor's opinion
/// on internal control: at the others' length it stopped inside that opinion ("expressed an
/// unqualified opin"). Item 3 is a list of cases, each as likely as the last to be the one
/// that matters: at twice the length nine in ten of them are whole.
const LONG_SECTIONS: [&str; 2] = ["controls", "legal"];

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("a valid pattern")
}

static HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?is)<script\b.*?</script>|<style\b.*?</style>|<ix:header\b.*?</ix:header>")
});
/// Tags that sit inside a line of text: taking one out leaves no gap, as on the page.
/// "sales volume</font>, the" is "sales volume, the", not "sales volume , the".
static INLINE_TAG: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?is)</?(?:a|abbr|b|big|cite|code|em|font|i|nobr|s|small|span|strike|strong|sub|sup|tt|u|ix:[a-z]+)\b[^>]*>",
    )
});
static TAG: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)<[^>]+>"));
static ENTITY: LazyLock<Regex> = LazyLock::new(|| pattern(r"&(#x?[0-9a-fA-F]+|[a-zA-Z0-9]+);"));
static SPACE: LazyLock<Regex> = LazyLock::new(|| pattern(r"\s+"));
static HEADING: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)item\s*(\d{1,2}\s*[abc]?)(?:\s*[.:\u{2014}\u{2013}-])+"));
/// Item headings as some reports write them: with no mark after the number ("ITEM 1A Risk
/// Factors", General Mills 2011 to 2019) or with the word broken by a stray space ("I tem
/// 1A.", "It em 3.", Union Pacific 2015 to 2020). A number with no mark after it takes its
/// letter only when the letter stands alone: "Item 1 Business" is item 1, not 1B.
static LOOSE_HEADING: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)\bi\s?t\s?e\s?m\s*(\d{1,2}(?:\s*[abc]\b)?)(?:\s*[.:\u{2014}\u{2013}-])*")
});
/// An item heading with the word broken by a stray space and the usual mark after the
/// number: "I tem 1A." in a report whose other headings are whole (Honeywell 2011, Verizon
/// 2015). Only a second reading takes it, for the sections the first did not find.
static SPLIT_HEADING: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)i\s?t\s?e\s?m\s*(\d{1,2}\s*[abc]?)(?:\s*[.:\u{2014}\u{2013}-])+")
});
/// One heading over several items: "Items 1 and 2. Business and Properties" (ConocoPhillips).
/// It is the heading of the first of them, and only a second reading takes it.
static JOINT_HEADING: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)\bitems?\s*(\d{1,2}\s*[abc]?)",
        r"(?:\s*(?:,|and|&)\s*\d{1,2}\s*[abc]?)+(?:\s*[.:\u{2014}\u{2013}-])+",
    ))
});
/// What leads to an item's number when the text only mentions the item: a word ("see Item
/// 1A", "See also \u{201c}Item 1A", "under: \u{201c}Item 7", "required for Item 1A"), an opening
/// quote, or the comma, semicolon or bracket of a list ("Financial Statements and
/// Supplementary Data, Item 8", "\u{201c}Item 1A. Risk Factors,\u{201d} Item 7", "(Item 7"). A
/// straight quote opens when a space stands before it; after a full stop it closed the
/// sentence before a heading ("... Operations." Item 1A. Risk Factors").
static LEAD: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r#"(?i)(?:\b(?:see|also|in|under|within|to|of|and|or|with|at|by|from|for|on|as|per|our"#,
        r#"|this|the|titled|entitled|caption|captioned|heading|section|regarding|including"#,
        r#"|through)\s*:?\s*(?:["\u{201c}]|'{1,2})?"#,
        r#"|\u{201c}|(?:^|\s)(?:"|'')|[,;(]\s*[\u{201d}"']?)\s*$"#,
    ))
});
/// The part an item is in, named before its number: "Part II, ", "Part I: ", "PART I.\u{2014} ".
static PART: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)\bpart\s+[iv]+(?:\s*[.,:;\u{2014}\u{2013}-])*\s*$"));

/// Whether an item's number that follows `before` is mentioned in running text, not the
/// heading of its section. Only the last thirty characters are looked at. A part named
/// first says nothing by itself ("PART I, ITEM 1." heads a section): what leads to the
/// part decides ("in Part II, Item 7", "(Part I, Item 1A").
fn mentioned(before: &str) -> bool {
    let near = before.char_indices().rev().nth(29).map_or(0, |(at, _)| at);
    let near = &before[near..];
    LEAD.is_match(PART.find(near).map_or(near, |part| &near[..part.start()]))
}

/// Whether what follows an item's number is the rest of a quotation: the first quotation
/// mark after it closes one ("Item 1A. Risk Factors,\u{201d} and elsewhere herein"). Such a
/// number is a mention whatever led to it. A straight mark closes when it stands hard
/// against a letter, a comma or a full stop.
fn closes_a_quote(after: &str) -> bool {
    let mut last = ' ';
    let mut marks = after.chars().take(160).peekable();
    while let Some(mark) = marks.next() {
        let against_text = last.is_alphabetic() || matches!(last, ',' | '.');
        match mark {
            '\u{201c}' => return false,
            '\u{201d}' => return true,
            '"' => return against_text,
            '\'' if marks.peek() == Some(&'\'') => return against_text,
            _ => last = mark,
        }
    }
    false
}

/// The characters the named references in 10-Ks stand for: marks, symbols and the accented
/// letters of company and place names. A name not listed becomes a space.
#[rustfmt::skip]
const NAMED: &[(&str, char)] = &[
    ("amp", '&'), ("lt", '<'), ("gt", '>'), ("quot", '"'), ("apos", '\''), ("lsquo", '\''),
    ("rsquo", '\''), ("sbquo", '\u{201A}'), ("ldquo", '\u{201C}'), ("rdquo", '\u{201D}'),
    ("bdquo", '\u{201E}'), ("ndash", '\u{2013}'), ("mdash", '\u{2014}'), ("minus", '\u{2212}'),
    ("hellip", '\u{2026}'), ("bull", '\u{2022}'), ("middot", '\u{B7}'), ("prime", '\u{2032}'),
    ("Prime", '\u{2033}'), ("laquo", '\u{AB}'), ("raquo", '\u{BB}'), ("dagger", '\u{2020}'),
    ("Dagger", '\u{2021}'), ("reg", '\u{AE}'), ("copy", '\u{A9}'), ("trade", '\u{2122}'),
    ("deg", '\u{B0}'), ("sect", '\u{A7}'), ("para", '\u{B6}'), ("cent", '\u{A2}'),
    ("pound", '\u{A3}'), ("euro", '\u{20AC}'), ("yen", '\u{A5}'), ("frac12", '\u{BD}'),
    ("frac14", '\u{BC}'), ("frac34", '\u{BE}'), ("times", '\u{D7}'), ("divide", '\u{F7}'),
    ("plusmn", '\u{B1}'), ("le", '\u{2264}'), ("ge", '\u{2265}'), ("ne", '\u{2260}'),
    ("shy", '\u{AD}'), ("zwnj", '\u{200C}'), ("zwj", '\u{200D}'),
    ("aacute", 'á'), ("agrave", 'à'), ("acirc", 'â'), ("auml", 'ä'), ("atilde", 'ã'),
    ("aring", 'å'), ("ccedil", 'ç'), ("eacute", 'é'), ("egrave", 'è'), ("ecirc", 'ê'),
    ("euml", 'ë'), ("iacute", 'í'), ("icirc", 'î'), ("iuml", 'ï'), ("ntilde", 'ñ'),
    ("oacute", 'ó'), ("ocirc", 'ô'), ("ouml", 'ö'), ("otilde", 'õ'), ("oslash", 'ø'),
    ("uacute", 'ú'), ("ucirc", 'û'), ("uuml", 'ü'), ("szlig", 'ß'), ("Aacute", 'Á'),
    ("Auml", 'Ä'), ("Aring", 'Å'), ("Ccedil", 'Ç'), ("Eacute", 'É'), ("Ntilde", 'Ñ'),
    ("Oacute", 'Ó'), ("Ouml", 'Ö'), ("Oslash", 'Ø'), ("Uuml", 'Ü'),
];

/// Codes 128 to 159 as browsers read them: Windows-1252, not the control characters
/// Unicode has there. Older filings write `&#146;` for an apostrophe and `&#151;` for a
/// dash. The five codes Windows-1252 leaves empty stay as they are.
#[rustfmt::skip]
const WINDOWS_1252: [char; 32] = [
    '\u{20AC}', '\u{81}', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2C6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8D}', '\u{17D}', '\u{8F}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}', '\u{153}', '\u{9D}', '\u{17E}', '\u{178}',
];

/// The character a reference stands for: `#146`, `#x2019` or a name.
fn referenced(name: &str) -> Option<char> {
    let Some(number) = name.strip_prefix('#') else {
        return (NAMED.iter().find(|(known, _)| *known == name)).map(|(_, c)| *c);
    };
    let code = match number.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => number.parse().ok()?,
    };
    char::from_u32(code)
}

/// A 10-K's markup as plain text with single spaces: inline tags leave no gap, other tags
/// and unknown references leave a space, and characters that do not print are dropped.
fn plain_text(document: &str) -> String {
    let text = HIDDEN.replace_all(document, " ");
    let text = INLINE_TAG.replace_all(&text, "");
    let text = TAG.replace_all(&text, " ");
    let text = ENTITY.replace_all(&text, |found: &regex::Captures| {
        referenced(&found[1]).unwrap_or(' ').to_string()
    });
    printable(&text)
}

/// Text with only characters that print, and single spaces. A reference, or a page read
/// in the wrong encoding, can leave a code from 128 to 159: it becomes the Windows-1252
/// character it stands for. Other control characters become spaces, and soft hyphens and
/// zero-width marks go.
fn printable(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| match c as u32 {
            code @ 0x80..=0x9F => WINDOWS_1252[(code - 0x80) as usize],
            _ => c,
        })
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !matches!(c, '\u{AD}' | '\u{200B}'..='\u{200D}' | '\u{FEFF}'))
        .collect();
    SPACE.replace_all(&text, " ").into_owned()
}

/// The business, risk-factor, legal-proceedings, management-discussion and controls sections
/// of a 10-K as plain text, each cut to `limit` characters (controls and legal proceedings
/// to twice that). A section that cannot be found, or that only points elsewhere ("see
/// Note 12"), is left out. With them, under the name `passages`, come the passages from the
/// rest of the report that may state what a report is vetoed for (see [`passages`]); a
/// report with none of the sections has none of those either.
///
/// A section runs from its heading to the next item heading. The table of contents repeats
/// every heading, so of several candidates the longest is the section itself.
pub fn sections(document: &str, limit: usize) -> BTreeMap<String, String> {
    sections_of_text(&plain_text(document), limit)
}

/// Where each section of a report's text lies, by its name. Three ways are tried, the next
/// only when the one before finds no section at all: the usual headings, headings written
/// loosely, and the report's own index of items with the numbers at the feet of its pages.
///
/// A report cut by its headings is read a second time (see [`read_again`]). A section the
/// first reading found keeps its start, so what was read and labelled of it stands, but it
/// ends at the next heading either reading sees: Medtronic's business for 2011 ran on over
/// "I tem 1A. Risk Factors" to the properties. One left with 500 characters or fewer only
/// pointed elsewhere, and is left out as in the first reading. The sections still lacking
/// are looked for under the second reading's headings.
fn spans(text: &str) -> Vec<(&'static str, usize, usize)> {
    let mut read = headings(text, &HEADING);
    let mut spans = under_headings(text, &read, false);
    if spans.is_empty() {
        read = headings(text, &LOOSE_HEADING);
        spans = under_headings(text, &read, false);
    }
    if spans.is_empty() {
        return under_index(text);
    }
    let read = read_again(text, read);
    for span in &mut spans {
        let next = read.iter().find(|heading| heading.0 >= span.1);
        span.2 = next.map_or(span.2, |next| next.0.min(span.2));
    }
    spans.retain(|(_, from, to)| to - from > 500);
    if spans.len() < SECTIONS.len() {
        let again = under_headings(text, &read, true);
        let missing = |again: &(&str, usize, usize)| spans.iter().all(|span| span.0 != again.0);
        let missing: Vec<_> = again.into_iter().filter(missing).collect();
        spans.extend(missing);
    }
    spans
}

/// The headings of a second reading, which ends the sections the first one found and looks
/// for those it did not (see [`spans`]). It keeps the headings the first one found, `read`,
/// and differs in three things, each seen in reports whose other sections are cut well:
///
/// - It takes two more kinds of heading: the word broken by a space ([`SPLIT_HEADING`]),
///   and one heading over several items ([`JOINT_HEADING`]).
/// - A number followed by a word in lower case or by a figure is no heading, whatever led
///   to it. "Discussed immediately following Item 7A. of this Form 10-K" (Schlumberger)
///   ended the risk factors after their first sentence, and "Item 5.02" is an item of
///   another form. A title opens with a capital or a bracket.
/// - The title after a heading may have a stray space in a word (see [`titled`]).
fn read_again(text: &str, mut read: Vec<(usize, usize, String)>) -> Vec<(usize, usize, String)> {
    read.extend(headings(text, &SPLIT_HEADING));
    read.extend(headings(text, &JOINT_HEADING));
    read.sort();
    read.dedup_by_key(|heading| heading.0);
    let no_title = |first: char| first.is_lowercase() || first.is_ascii_digit();
    read.retain(|(_, end, _)| !text[*end..].trim_start().starts_with(no_title));
    read
}

/// What tells that the text after a heading opens with a section's title, by the `words`
/// the title starts with. Read `loosely`, a stray space may stand between two letters of a
/// word: "ITEM 1. B USINESS" and "ITEM 1A. RIS K FACTORS" (Microsoft), "Item 1. Busines s."
/// (3M), "Item 1A. R isk Factors" (Oracle).
fn titled(words: &str, loosely: bool) -> Regex {
    let spell = |word: &str| match loosely {
        true => (word.chars().map(String::from).collect::<Vec<_>>()).join(r"\s?"),
        false => word.to_string(),
    };
    let words: Vec<String> = words.split(' ').map(spell).collect();
    pattern(&format!(r"(?i)^\s*{}", words.join(r"\s+")))
}

/// The sections of a 10-K kept as text, each whole: what one year's report is compared
/// with the year before's by. A specialist is sent the opening of each (see [`sections`]).
pub fn whole_sections(text: &str) -> BTreeMap<String, String> {
    let whole = |(name, from, to): (&str, usize, usize)| {
        (name.to_string(), text[from..to].trim().to_string())
    };
    spans(text).into_iter().map(whole).collect()
}

/// The text of a 10-K as a data folder keeps it under `raw/sec`, by its accession number;
/// none when the folder has not kept it.
pub fn kept_text(cache: &Path, accession: &str) -> Option<String> {
    let kept = std::fs::read_to_string(cache.join(format!("{accession}.txt"))).ok();
    kept.map(|text| printable(&text))
}

/// `sections` on a 10-K already turned into plain text. The headings are looked for as
/// they are usually written; only a report where that finds no section at all is searched
/// for headings written loosely, and only one where those find none either is cut by the
/// index of its items (see [`under_index`]). A report cut by its headings is read a second
/// time, for where its sections end and for the sections it still lacks (see [`spans`]).
fn sections_of_text(text: &str, limit: usize) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    // What the passages are not taken from: the text before the first section, the risk
    // factors, and the part of every other section that is sent as it is.
    let mut read_already = Vec::new();
    let mut risk = None;
    for (name, from, to) in spans(text) {
        let body = &text[from..to];
        let long = LONG_SECTIONS.contains(&name);
        let limit = if long { 2 * limit } else { limit };
        let cut = cut_to(body.trim(), limit);
        let sent = from + (body.len() - body.trim_start().len()) + cut.len();
        if name == "risk_factors" {
            risk = Some((from, to));
        }
        read_already.push((from, if name == "risk_factors" { to } else { sent }));
        found.insert(name.to_string(), cut);
    }
    // A report none of whose sections is found has no passages either: nothing tells its
    // cover page from its body, and a report of passages alone would pass for the latest.
    if let Some(first) = read_already.iter().map(|(from, _)| *from).min() {
        read_already.push((0, first));
        if let Some(passages) = passages(text, &read_already, risk, limit / 2) {
            found.insert(PASSAGES.to_string(), passages);
        }
    }
    found
}

/// The item headings in `text` that `pattern` finds, without the mentions in running text:
/// where each starts and ends, and its item number. A number with no mark after it is a
/// heading only before a title, which opens with a capital or a bracket ("Item 4
/// [Reserved]"): "Item 8 of this report" is not one.
fn headings(text: &str, pattern: &Regex) -> Vec<(usize, usize, String)> {
    pattern
        .captures_iter(text)
        .filter_map(|found| {
            let (whole, item) = (found.get(0)?, found.get(1)?);
            let title = text[whole.end()..].trim_start().chars().next();
            let bare = whole.end() == item.end()
                && !title.is_some_and(|first| first.is_uppercase() || first == '[');
            let named = mentioned(&text[..whole.start()]) || closes_a_quote(&text[whole.end()..]);
            (!bare && !named).then(|| {
                let item: String = item.as_str().split_whitespace().collect();
                (whole.start(), whole.end(), item.to_ascii_lowercase())
            })
        })
        .collect()
}

/// Where each section stands under `headings`: its name, and where its body starts and
/// ends. A section runs to the next heading, the longest of several candidates is the
/// section, and one of 500 characters or fewer is left out. Titles are read `loosely` or
/// not (see [`titled`]).
fn under_headings(
    text: &str,
    headings: &[(usize, usize, String)],
    loosely: bool,
) -> Vec<(&'static str, usize, usize)> {
    let mut spans = Vec::new();
    for (name, item, title) in SECTIONS {
        let title = titled(title, loosely);
        let (from, to) = headings
            .iter()
            .enumerate()
            .filter(|(_, (_, end, which))| which == item && title.is_match(&text[*end..]))
            .map(|(k, (_, end, _))| (*end, headings.get(k + 1).map_or(text.len(), |next| next.0)))
            .max_by_key(|(from, to)| to - from)
            .unwrap_or_default();
        if to - from > 500 {
            spans.push((name, from, to));
        }
    }
    spans
}

/// An item's number in an index of items: "Item 1A.", "ITEM 7". "Item 601(a)" is not one.
static INDEX_ITEM: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)\bitem\s*(\d{1,2}(?:\s*[abc])?)\b(?:\s*[.:])?"));
/// A page or a run of pages as an index lists them: "27", "27-32", "9 - 24".
static PAGES: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(\d{1,3})(?:\s*[\u{2013}\u{2014}-]\s*(\d{1,3}))?"));
/// What ends an item's title in an index, when no page number does.
static TITLE_END: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)\bpages?\b|\bnot\s+applicable\b|\bnone\b|\bpart\s+[iv]+\b|:"));
/// What may stand between the pages listed before an item and the item: nothing, or the
/// part that starts with it ("PART II. 51 ITEM 5").
static BEFORE_ITEM: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)^[\s,]*(?:part\s+[iv]+\.?)?[\s,]*$"));
static NUMBER: LazyLock<Regex> = LazyLock::new(|| pattern(r"\d+"));

/// A number where it stands in the text: its start, its end and its value.
type Mark = (usize, usize, u32);

/// An item in a report's index of its items: its number, its title, the pages listed.
struct Listed {
    item: String,
    title: String,
    pages: Vec<(u32, u32)>,
}

impl Listed {
    /// The pages the item itself is on: the longest run of pages listed (the first of
    /// those as long), or the first page where no run is listed. The others point to
    /// where the item is touched on ("Pages 4 - 5, 18 - 42, 45 - 47").
    fn pages(&self) -> Option<(u32, u32)> {
        let longest = (self.pages.iter().rev())
            .filter(|(first, last)| last > first)
            .max_by_key(|(first, last)| last - first);
        longest.or(self.pages.first()).copied()
    }
}

/// The pages listed in a stretch of an index, and where each stands in it. A number is a
/// page when it stands alone: "13(r)", "10-K" and "601(a)" are not pages.
fn listed_pages(part: &str) -> Vec<(Range<usize>, (u32, u32))> {
    PAGES
        .captures_iter(part)
        .filter_map(|found| {
            let whole = found.get(0)?;
            let alone = (part[..whole.start()].chars().next_back()).is_none_or(char::is_whitespace)
                && (part[whole.end()..].chars().next())
                    .is_none_or(|next| next.is_whitespace() || next == ',');
            let first: u32 = found[1].parse().ok()?;
            let last = found.get(2).and_then(|last| last.as_str().parse().ok());
            alone.then(|| (whole.range(), (first, last.unwrap_or(first).max(first))))
        })
        .collect()
}

/// A report's index of its items, where it has one: where the index stands, and the items
/// it lists. An index is twelve item numbers or more with no more than 600 characters from
/// one to the next; of several, the last. It lists each item's pages after the item
/// ("Item 1A. Risk Factors Pages 53 - 67") or before it ("29 ITEM 1A. Risk Factors").
fn index(text: &str) -> Option<(Range<usize>, Vec<Listed>)> {
    let items: Vec<(Range<usize>, String)> = INDEX_ITEM
        .captures_iter(text)
        .filter_map(|found| {
            let item: String = found.get(1)?.as_str().split_whitespace().collect();
            Some((found.get(0)?.range(), item.to_ascii_lowercase()))
        })
        .collect();
    let run = (items.chunk_by(|one, next| next.0.start - one.0.start <= 600))
        .rfind(|run| run.len() >= 12)?;
    // The last item's entry is read for a hundred characters: what follows the index is
    // not told from it, and may hold numbers that are no pages ("December 31, 2023").
    let last = run[run.len() - 1].0.end;
    let end = (text[last..].char_indices().nth(100)).map_or(text.len(), |c| last + c.0);
    let pages_first = (text[..run[0].0.start].trim_end()).ends_with(|c: char| c.is_ascii_digit());
    let mut listed = Vec::new();
    for (k, (at, item)) in run.iter().enumerate() {
        let entry = &text[at.end..run.get(k + 1).map_or(end, |next| next.0.start)];
        let found = listed_pages(entry);
        let title_end = (found.first().map(|(page, _)| page.start).into_iter())
            .chain(TITLE_END.find(entry).map(|end| end.start()))
            .min()
            .unwrap_or(entry.len());
        let pages = if pages_first {
            // Only the pages that stand right before the item are its own.
            let before = match k.checked_sub(1) {
                Some(last) => &text[run[last].0.end..at.start],
                None => {
                    let near = text[..at.start].char_indices().rev().nth(39);
                    &text[near.map_or(0, |c| c.0)..at.start]
                }
            };
            let mut edge = before.len();
            let mut own = Vec::new();
            for (page, pages) in listed_pages(before).into_iter().rev() {
                if !BEFORE_ITEM.is_match(&before[page.end..edge]) {
                    break;
                }
                own.insert(0, pages);
                edge = page.start;
            }
            own
        } else {
            found.into_iter().map(|(_, pages)| pages).collect()
        };
        listed.push(Listed {
            item: item.clone(),
            title: entry[..title_end].trim().to_string(),
            pages,
        });
    }
    Some((run[0].0.start..end, listed))
}

/// The marks that rise through the text in the heaviest chain: each number greater than
/// the one before by no more than `most`, and standing after it. `marks` are in the order
/// of the text, each with its weight. Of two chains as heavy, the tighter one is kept.
fn rising(marks: &[(Mark, usize)], most: u32) -> Vec<Mark> {
    let mut by_number: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (k, ((_, _, number), _)) in marks.iter().enumerate() {
        by_number.entry(*number).or_default().push(k);
    }
    // The weight of the heaviest chain that ends with each mark, and the mark before it.
    let mut best: Vec<(usize, Option<usize>)> = marks.iter().map(|m| (m.1, None)).collect();
    for (number, here) in &by_number {
        for &k in here {
            let ((start, _, _), weight) = marks[k];
            let before = (by_number.range(number.saturating_sub(most)..*number))
                .flat_map(|(_, earlier)| earlier)
                .filter(|&&j| marks[j].0.1 <= start)
                .max_by_key(|&&j| (best[j].0, j));
            if let Some(&j) = before {
                best[k] = (best[j].0 + weight, Some(j));
            }
        }
    }
    let mut at = (0..marks.len()).max_by_key(|&k| (best[k].0, k));
    let mut chain = Vec::new();
    while let Some(k) = at {
        chain.push(marks[k].0);
        at = best[k].1;
    }
    chain.reverse();
    chain
}

/// The page numbers at the feet of a report's pages, outside its index. A page number
/// stands alone, and next to it the same word page after page: "Annual Report 26", "26
/// Honeywell International Inc.", "Risk Factors 37". So the numbers that stand alone are
/// sorted by the word before and by the word after, and a word marks pages when its
/// numbers count up through the text (by one, or by two where left and right pages
/// differ), five or more of them and six in ten of all it has. "$" and "Note" stand
/// before many numbers too, but those do not count up. The marks of all such words are
/// then put in one chain, and a mark weighs as much as its word's chain is long, so a page
/// number is not put aside for a stray number.
fn page_marks(text: &str, index: &Range<usize>) -> Vec<Mark> {
    let mut beside: HashMap<(bool, &str), Vec<(Mark, usize)>> = HashMap::new();
    for number in NUMBER.find_iter(text).filter(|n| n.len() <= 3) {
        let (before, after) = (&text[..number.start()], &text[number.end()..]);
        let alone = before.chars().next_back().is_none_or(char::is_whitespace)
            && after.chars().next().is_none_or(char::is_whitespace);
        let Ok(value) = number.as_str().parse() else {
            continue;
        };
        if !alone || index.contains(&number.start()) {
            continue;
        }
        let mark = ((number.start(), number.end(), value), 1);
        if let Some(word) = before.split_whitespace().next_back() {
            beside.entry((false, word)).or_default().push(mark);
        }
        if let Some(word) = after.split_whitespace().next() {
            beside.entry((true, word)).or_default().push(mark);
        }
    }
    let mut weights: BTreeMap<Mark, usize> = BTreeMap::new();
    for numbers in beside.values() {
        let chain = rising(numbers, 2);
        if chain.len() >= 5 && chain.len() * 10 >= numbers.len() * 6 {
            for mark in &chain {
                let weight = weights.entry(*mark).or_default();
                *weight = (*weight).max(chain.len());
            }
        }
    }
    rising(&weights.into_iter().collect::<Vec<_>>(), u32::MAX)
}

/// Where an item's title heads its section on a page of the text. The title is the first
/// two words the index gives it. It heads a section where it opens with a capital and is
/// not a mention in running text, by the rules for item numbers; the last 80 characters of
/// a page are its foot, which may name the section the page is in. A title in capitals is
/// taken first. One not in capitals counts only on a page whose start is `known`: the
/// first page with a number is not told from the cover and the table of contents before
/// it, and the contents list every title.
fn heading(text: &str, page: Range<usize>, title: &str, known: bool) -> Option<usize> {
    let words: Vec<String> = title
        .split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|word| !word.is_empty())
        .take(2)
        .map(|word| regex::escape(word).replace(['\'', '\u{2019}'], "['\u{2019}]"))
        .collect();
    if words.is_empty() {
        return None;
    }
    let title = Regex::new(&format!(r"(?i)\b{}\b", words.join(r"\s+"))).ok()?;
    let hits: Vec<Range<usize>> = title
        .find_iter(&text[page.clone()])
        .map(|hit| page.start + hit.start()..page.start + hit.end())
        .filter(|hit| hit.start + 80 <= page.end)
        .filter(|hit| text[hit.start..].starts_with(char::is_uppercase))
        .filter(|hit| !mentioned(&text[..hit.start]) && !closes_a_quote(&text[hit.end..]))
        .collect();
    let capitals = |hit: &&Range<usize>| !text[hit.start..hit.end].contains(char::is_lowercase);
    let first = hits
        .iter()
        .find(capitals)
        .or(hits.first().filter(|_| known));
    first.map(|hit| hit.start)
}

/// Where the sections stand in a report that has an index of its items in place of
/// headings over them ("Form 10-K Cross-Reference Index": Intel since 2017, McDonald's
/// since 2019, Honeywell since 2020). The index names the pages of each item, the pages are
/// found by the numbers at their feet, and a section starts where its title heads it on
/// the item's first page. A section whose first page is not found, or whose title does not
/// head it there, is left out: the pages of several items overlap, and a page holds the
/// end of one item before the start of the next.
///
/// A section ends at the next heading found this way, of any item in the index, and no
/// later than the end of its last page. An item with one page listed runs to the page
/// before the next page the index lists for any item, or to the end of its own page when
/// it lists none.
fn under_index(text: &str) -> Vec<(&'static str, usize, usize)> {
    let Some((index, listed)) = index(text) else {
        return Vec::new();
    };
    let marks = page_marks(text, &index);
    if marks.len() < 20 {
        return Vec::new();
    }
    let foot = |page: u32| marks.iter().find(|mark| mark.2 == page);
    // Where a page starts and ends, and whether its start is known: a page starts where
    // the number of the page before ends, and the first number has none before it.
    let page = |number: u32| -> Option<(Range<usize>, bool)> {
        let end = foot(number)?.0;
        match number == marks[0].2 {
            true => Some((0..end, false)),
            false => Some((foot(number.checked_sub(1)?)?.1..end, true)),
        }
    };
    let headed: Vec<Option<(usize, u32, u32)>> = listed
        .iter()
        .map(|entry| {
            let (first, last) = entry.pages()?;
            let (on, known) = page(first)?;
            Some((heading(text, on, &entry.title, known)?, first, last))
        })
        .collect();
    let mut spans = Vec::new();
    for (name, item, _) in SECTIONS {
        let found = listed.iter().position(|entry| entry.item == item);
        let Some((from, first, last)) = found.and_then(|k| headed[k]) else {
            continue;
        };
        let last = if last > first {
            last
        } else {
            let starts = listed
                .iter()
                .flat_map(|entry| &entry.pages)
                .map(|pages| pages.0);
            starts
                .filter(|page| *page > first)
                .min()
                .map_or(first, |next| next - 1)
        };
        let page_end =
            (marks.iter().find(|mark| mark.2 >= last)).map_or(index.start, |mark| mark.0);
        let next = headed
            .iter()
            .flatten()
            .map(|heading| heading.0)
            .filter(|at| *at > from);
        let to = next.min().map_or(page_end, |next| next.min(page_end));
        if to > from + 500 {
            spans.push((name, from, to));
        }
    }
    spans
}

/// The words a 10-K states these in, wherever it does: doubt about going on as a going
/// concern, an investigation by the SEC, a material weakness, a restatement, revenue billed
/// and held. The rules that require such a statement use these words, so the statement
/// does too: of 78 labelled statements in the validation reports, 75 hold one of the first
/// list, and the three that did not ("correction of errors", "correction of an immaterial
/// misstatement", "settlements with the SEC") are why the list is as wide as it is.
const TRIGGERS: [&str; 5] = [
    r"(?i)substantial\s+doubt|going\s+concern",
    r"\bSEC\b|(?i:securities\s+and\s+exchange\s+commission|division\s+of\s+enforcement)",
    r"(?i)material\s+weakness",
    r"(?i)\brestat(?:e|ed|ing|ement)s?\b|correction\s+of\s+(?:an?\s+|the\s+)?(?:immaterial\s+)?(?:errors?|misstatements?)",
    r"(?i)bill[\s-]+and[\s-]+hold",
];
/// What each of [`TRIGGERS`] is searched for, by the name the footnote specialist's rules
/// give the item.
pub const SEARCHED_FOR: [&str; 5] = [
    "going concern",
    "sec investigation",
    "material weakness",
    "restatement",
    "bill-and-hold",
];
const SEC: usize = 1;
const WEAKNESS: usize = 2;
const RESTATED: usize = 3;
static TRIGGER: LazyLock<Vec<Regex>> =
    LazyLock::new(|| TRIGGERS.iter().map(|words| pattern(words)).collect());

/// Where the words `item` is searched by stand in `text`, for showing a person what to
/// look at. None for an item that is not searched for.
pub fn trigger_words(item: &str, text: &str) -> Vec<Range<usize>> {
    let kind = SEARCHED_FOR.iter().position(|name| *name == item);
    kind.map_or(Vec::new(), |kind| {
        (TRIGGER[kind].find_iter(text).map(|found| found.range())).collect()
    })
}
/// What the SEC is named for when it acts on a company. Every 10-K names the SEC as the
/// place it is filed with.
static SEC_ACTS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)investigat|subpoena|inquir|wells\s+notice|formal\s+order|enforcement|settle",
        r"|charges|violation|injunction|penalt|cease[\s-]+and[\s-]+desist",
    ))
});
/// What the SEC has done to a company already, in the words its risk factors would use.
/// Risk factors are otherwise about what might happen, and nobody reads them for a veto.
static SEC_ACTED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)formal\s+order\s+of\s+(?:private\s+)?investigation|wells\s+notice",
        r"|received\s+an?\s+(?:\w+\s+){0,2}subpoena",
    ))
});
/// How the SEC closed a matter with a company, in the words a report uses once it has: a
/// cease-and-desist order agreed to or issued, a settlement reached with the SEC or a matter
/// settled, a penalty or disgorgement paid, findings neither admitted nor denied, a judgment
/// consented to. Each is said as done; "could become subject to injunctions, an
/// administrative cease and desist order" and "settlement costs" are what might happen. The
/// words between are a few, and none ends a sentence.
static SEC_SETTLED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)(?:agreed|consented|entered|issued|institut(?:ed|ing))\s+(?:\S*[^\s.]\s+){0,6}?",
        r"cease[\s-]+and[\s-]+desist",
        r"|(?:(?:reached|entered\s+into)\s+(?:\S*[^\s.]\s+){0,3}?settlements?",
        r"|settlements?\s+reached|settled)\s+(?:\S*[^\s.]\s+){0,4}?with\s+the\s+",
        r"(?:(?-i:SEC)|securities\s+and\s+exchange\s+commission)",
        r"|settled\s+(?:\S*[^\s.]\s+){0,3}?(?:investigation|inquiry|enforcement\s+action|charges)",
        r"|(?:paid|agreed\s+to\s+pay|required\s+(?:us|it|the\s+company)\s+to\s+pay)\s+",
        r"(?:\S*[^\s.]\s+){0,6}?(?:(?:civil|monetary)\s+(?:money\s+)?penalt|disgorgement)",
        r"|without\s+admitting\s+or\s+denying|neither\s+admit(?:s|ted|ting)?\s+nor\s+den(?:y|ies|ied|ying)",
        r"|did\s+not\s+admit\s+or\s+deny",
        r"|consented\s+to\s+(?:\S*[^\s.]\s+){0,6}?(?:judgment|injunction|order)",
    ))
});
/// "Amended and Restated Credit Agreement", "amends and restates the agreement", "Restated
/// Certificate of Incorporation", a plan "restated effective January 1, 2010" or "restated
/// November 6, 2020": a document written out again, not accounts corrected.
static REWRITTEN: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)(?:amend(?:s|ed|ing|ment)?|revis(?:es|ed|ing))\s+(?:and|&)\s+$")
});
static CHARTER: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)^\s*(?:certificate|articles|by-?laws|charter|declaration|and\s+amended",
        r"|(?:generally\s+)?effective|(?:january|february|march|april|may|june|july|august",
        r"|september|october|november|december)\s+\d{1,2},\s+\d{4})\b",
    ))
});
/// A document called by its name: the "Restated Receivables Purchase Agreement", the
/// "Restated Lowe's Companies, Inc. 401(k) Plan", "the Restated Agreement".
static BY_NAME: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"^(?:\s+(?:[A-Z0-9]\S*|and|of|the|to|for|&)){0,10}?",
        r"\s+(?:Plan|Agreement|Program|Lease|Indenture|Trust)\b",
    ))
});
/// An entry in the list of exhibits: the document it names is "incorporated by reference to
/// Exhibit 10.4" or "to the 1996 Form 10-K", "filed as Exhibit (10)A", or designated "as
/// Exhibit 10(gg)".
static EXHIBIT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)incorporate[sd]?\s+(?:herein\s+)?by\s+reference(?:\s+herein)?\s+(?:to|from)\b",
        r"|filed\s+as\s+(?:an\s+)?exhibit|as\s+exhibit\s+\(?\d",
    ))
});
/// The boxes on the cover page: "Indicate by check mark whether the financial statements
/// ... reflect the correction of an error". The question is printed whatever the answer.
static CHECK_BOX: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)indicate\s+by\s+check\s+mark"));

/// `at`, moved back to where a character starts.
fn floor(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Whether the trigger words of `kind` found at `found` say nothing: they stand in a table
/// of figures (a column headed "As Restated"), or in words that are in every report.
fn idle(kind: usize, text: &str, found: std::ops::Range<usize>) -> bool {
    let before = |reach: usize| &text[floor(text, found.start.saturating_sub(reach))..found.start];
    let after = |reach: usize| &text[found.end..floor(text, found.end + reach)];
    let around = (before(100).chars().chain(after(100).chars())).filter(|c| !c.is_whitespace());
    let (figures, all) = around.fold((0, 0), |(figures, all), c| {
        let figure = c.is_ascii_digit() || "$(),%".contains(c);
        (figures + usize::from(figure), all + 1)
    });
    if figures * 10 > all * 3 || CHECK_BOX.is_match(before(250)) {
        return true;
    }
    match kind {
        SEC => !SEC_ACTS.is_match(before(300)) && !SEC_ACTS.is_match(after(300)),
        // The auditor's account of what an audit is: "assessing the risk that a material
        // weakness exists".
        WEAKNESS => before(20).to_ascii_lowercase().ends_with("risk that a "),
        RESTATED
            if text[found.clone()]
                .to_ascii_lowercase()
                .starts_with("restat") =>
        {
            // The head of a column of last year's figures: "2014 (Restated)".
            let opened = before(4).to_ascii_lowercase();
            let head =
                (opened.ends_with('(') || opened.ends_with("(as ")) && after(1).starts_with(')');
            head || REWRITTEN.is_match(before(20))
                || CHARTER.is_match(after(30))
                || EXHIBIT.is_match(after(250))
                || (&text[found.clone()] == "Restated" && BY_NAME.is_match(after(140)))
        }
        _ => false,
    }
}

/// Passages of a 10-K that may state what a report is vetoed for, from the parts no
/// specialist is sent: the notes to the accounts, the auditor's report, and what lies in a
/// section beyond its cut. Evidence is searched for, as Diagram 5 has it, not hoped to be
/// in the opening pages: an SEC subpoena disclosed 37,000 characters into the note on
/// contingencies is found by its words. The risk factors are searched for one thing alone:
/// what the SEC has done already (see [`SEC_ACTED`]), and how it closed a matter when no
/// other passage is about the SEC (see [`SEC_SETTLED`]).
///
/// A passage is the 500 characters either side of a trigger (see [`TRIGGERS`]), widened to
/// whole sentences. Each kind of item gets `budget` characters: its passages are taken in
/// the order of the report, and one too long for what is left of the share is cut to it,
/// or passed over if the cut would lose the words it was found by. Passages that overlap
/// are joined, and the whole is in the order of the report too, with `[...]` where text is
/// left out. `None` when the rest of the report has none.
fn passages(
    text: &str,
    read_already: &[(usize, usize)],
    risk: Option<(usize, usize)>,
    budget: usize,
) -> Option<String> {
    const HALF: usize = 500;
    const SENTENCE: usize = 300;
    let mut taken: Vec<(usize, usize)> = Vec::new();
    for (kind, trigger) in TRIGGER.iter().enumerate() {
        let read = |at: usize| {
            read_already
                .iter()
                .any(|(from, to)| (*from..*to).contains(&at))
        };
        let mut triggers: Vec<std::ops::Range<usize>> = (trigger.find_iter(text))
            .map(|found| found.range())
            .filter(|found| !read(found.start) && !idle(kind, text, found.clone()))
            .collect();
        if let (SEC, Some((from, to))) = (kind, risk) {
            // In the risk factors, only what the SEC has done, and only where it is named.
            let named = |found: &std::ops::Range<usize>| {
                let near =
                    floor(text, found.start.saturating_sub(300))..floor(text, found.end + 300);
                trigger.is_match(&text[near])
            };
            let said = |words: &Regex| -> Vec<std::ops::Range<usize>> {
                (words.find_iter(&text[from..to]))
                    .map(|found| from + found.start()..from + found.end())
                    .filter(named)
                    .collect()
            };
            triggers.extend(said(&SEC_ACTED));
            // How a matter was closed is taken from them only when no other passage is
            // about the SEC. A report that settled tells it in its notes or legal
            // proceedings, with the sums; the risk factors' summary comes first in the
            // report, and would take the share and leave those out.
            if triggers.is_empty() {
                triggers.extend(said(&SEC_SETTLED));
            }
            triggers.sort_unstable_by_key(|found| found.start);
        }
        // Each with where its first trigger ends.
        let mut windows: Vec<(usize, usize, usize)> = Vec::new();
        for found in triggers {
            let (from, to) = (
                floor(text, found.start.saturating_sub(HALF)),
                floor(text, found.end + HALF),
            );
            let back = &text[floor(text, from.saturating_sub(SENTENCE))..from];
            let from = back
                .rfind(". ")
                .map_or(from, |stop| from - back.len() + stop + 2);
            let on = &text[to..floor(text, to + SENTENCE)];
            let to = on.find(". ").map_or(to, |stop| to + stop + 1);
            match windows.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(to),
                _ => windows.push((from, to, found.end)),
            }
        }
        let mut left = budget;
        for (from, whole, found) in windows {
            let mut to = whole.min(floor(text, from + left));
            if to < whole {
                // Cut at the end of a sentence, when one ends after the trigger.
                let stop = text[from..to].rfind(". ").map(|stop| from + stop + 1);
                to = stop.filter(|stop| *stop >= found).unwrap_or(to);
            }
            if to < found {
                continue;
            }
            left -= to - from;
            taken.push((from, to));
        }
    }
    taken.sort_unstable();
    let mut joined: Vec<(usize, usize)> = Vec::new();
    for (from, to) in taken {
        match joined.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => joined.push((from, to)),
        }
    }
    let parts: Vec<&str> = (joined.iter().map(|(from, to)| text[*from..*to].trim())).collect();
    (!parts.is_empty()).then(|| parts.join(" [...] "))
}

/// `text` within `limit` characters. A longer text stops at the end of the last sentence
/// that fits, when one ends in the final fifth, and not in the middle of a word.
fn cut_to(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let cut: String = text.chars().take(limit).collect();
    match cut.rfind(". ") {
        Some(end) if end * 5 >= cut.len() * 4 => cut[..=end].to_string(),
        _ => cut,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A stand-in for a source, on this machine: it answers every request with the status
    /// and body `answer` gives for the request's path, and counts the requests. Returns
    /// where it listens.
    pub(crate) fn stand_in(
        answer: impl Fn(&str) -> (u16, String) + Send + 'static,
    ) -> (String, Arc<AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let (mut request, mut part) = (Vec::new(), [0_u8; 1024]);
                while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                    match stream.read(&mut part) {
                        Ok(read) if read > 0 => request.extend_from_slice(&part[..read]),
                        _ => break,
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                count.fetch_add(1, Ordering::SeqCst);
                let (status, body) = answer(path);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} -\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (origin, asked)
    }

    /// An answer kept before is used as it is, and nobody is asked. Asked for again, it is
    /// replaced by a new answer and by nothing else: where the source cannot be reached, has
    /// nothing, or sends something that is no answer, the kept one stays and is the one
    /// used, with why. A refusal stops the caller and changes nothing.
    #[tokio::test]
    async fn a_kept_answer_is_replaced_only_by_a_new_one() {
        let folder = std::env::temp_dir().join(format!("sec-again-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("answer.json");
        let (old, new) = (br#"{"n": 1}"#.to_vec(), br#"{"n": 2}"#.to_vec());
        std::fs::write(&path, &old).unwrap();
        let (origin, asked) = stand_in(|path| match path {
            "/new" => (200, r#"{"n": 2}"#.into()),
            "/busy" => (200, "<html>Please try again later</html>".into()),
            "/refused" => (403, String::new()),
            _ => (404, String::new()),
        });
        // No proxy between the test and this machine, whatever the environment says.
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        // A port nothing listens on: taken, and given back.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let nobody = format!("http://{}/x", closed.local_addr().unwrap());
        drop(closed);
        let ask = async |url: String, kept: Kept| {
            let asked = (url.as_str(), "test");
            cached(&http, asked, path.clone(), Duration::ZERO, kept, is_json).await
        };
        let at = |what: &str| format!("{origin}/{what}");

        assert_eq!(
            ask(at("new"), Kept::Use).await.unwrap(),
            (old.clone(), None)
        );
        assert_eq!(
            asked.load(Ordering::SeqCst),
            0,
            "what is kept is not asked for"
        );

        for (what, why) in [("gone", "404"), ("busy", "not_json")] {
            let (body, stale) = ask(at(what), Kept::AskAgain).await.unwrap();
            let why = format!("fetch_failed:{why}:{origin}/{what}");
            assert_eq!((body, stale), (old.clone(), Some(why)));
        }
        // The source cannot be reached at all.
        let (body, stale) = (ask(nobody.clone(), Kept::AskAgain).await).unwrap();
        assert_eq!(body, old);
        assert_eq!(stale.unwrap(), format!("fetch_failed:unreachable:{nobody}"));
        let refused = ask(at("refused"), Kept::AskAgain).await.unwrap_err();
        assert!(refused.starts_with("refused:403"), "{refused}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            old,
            "the kept answer is still there"
        );

        assert_eq!(
            ask(at("new"), Kept::AskAgain).await.unwrap(),
            (new.clone(), None)
        );
        assert_eq!(std::fs::read(&path).unwrap(), new);
        assert!(
            !folder.join("answer.json.new").exists(),
            "nothing is left beside it"
        );

        // With nothing kept, what is no answer is an error, and is not kept as one.
        let fresh = folder.join("fresh.json");
        let asked = (&*at("busy"), "test");
        let none = cached(
            &http,
            asked,
            fresh.clone(),
            Duration::ZERO,
            Kept::Use,
            is_json,
        )
        .await;
        assert_eq!(
            none.unwrap_err(),
            format!("fetch_failed:not_json:{origin}/busy")
        );
        assert!(!fresh.exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    fn fact(end: &str, value: f64, accession: &str, start: Option<&str>) -> Value {
        let mut row = json!({"end": end, "val": value, "accn": accession, "form": "10-K"});
        if let Some(start) = start {
            row["start"] = json!(start);
        }
        row
    }

    fn year(end: &str, value: f64, accession: &str) -> Value {
        let start = format!("{}{}", end[..4].parse::<i32>().unwrap() - 1, &end[4..]);
        fact(end, value, accession, Some(&start))
    }

    /// FY2022 was filed as A22. A23 reports FY2023 and restates FY2022 next to it.
    pub(crate) fn facts() -> Value {
        let usd = |rows: Vec<Value>| json!({"units": {"USD": rows}});
        json!({"facts": {
            "us-gaap": {
                "Revenues": usd(vec![
                    year("2022-12-31", 100.0, "A22"), year("2021-12-31", 90.0, "A22"),
                    year("2023-12-31", 120.0, "A23"), year("2022-12-31", 95.0, "A23"),
                    // A quarter inside the annual report is not a year.
                    fact("2023-12-31", 33.0, "A23", Some("2023-10-01")),
                ]),
                "NetIncomeLoss": usd(vec![year("2022-12-31", 10.0, "A22"), year("2023-12-31", 12.0, "A23")]),
                "Assets": usd(vec![
                    fact("2022-12-31", 200.0, "A22", None), fact("2021-12-31", 180.0, "A22", None),
                    fact("2023-12-31", 220.0, "A23", None), fact("2022-12-31", 205.0, "A23", None),
                ]),
                "StockholdersEquity": usd(vec![
                    fact("2022-12-31", 80.0, "A22", None), fact("2023-12-31", 90.0, "A23", None),
                ]),
                "NetCashProvidedByUsedInOperatingActivities": usd(vec![
                    year("2022-12-31", 15.0, "A22"), year("2023-12-31", 18.0, "A23"),
                ]),
                "LongTermDebtNoncurrent": usd(vec![
                    fact("2022-12-31", 30.0, "A22", None), fact("2023-12-31", 28.0, "A23", None),
                    fact("2022-12-31", 31.0, "A23", None),
                ]),
                "ShortTermBorrowings": usd(vec![
                    fact("2022-12-31", 5.0, "A22", None), fact("2023-12-31", 4.0, "A23", None),
                ]),
            },
            "dei": {"EntityCommonStockSharesOutstanding": {"units": {"shares": [
                fact("2023-02-10", 1000.0, "A22", None), fact("2024-02-09", 3000.0, "A23", None),
            ]}}},
        }})
    }

    pub(crate) fn submissions() -> Value {
        json!({"filings": {"recent": {
            "form": ["10-K", "10-Q", "10-K"],
            "accessionNumber": ["A23", "Q3", "A22"],
            "filingDate": ["2024-02-20", "2023-11-01", "2023-02-21"],
            "reportDate": ["2023-12-31", "2023-09-30", "2022-12-31"],
            "primaryDocument": ["a23.htm", "q3.htm", "a22.htm"],
        }}})
    }

    /// The 10-Q for the quarter to March 2024 (Q24), the one for March 2023 (Q23), and the
    /// 10-K for 2023 (A23), as the SEC's facts give them, with `change` applied to the rows.
    pub(crate) fn quarterly_facts(
        change: impl FnOnce(&mut BTreeMap<&'static str, Vec<Value>>),
    ) -> Value {
        let (this, before) = (Some("2024-01-01"), Some("2023-01-01"));
        let mut tags: BTreeMap<&'static str, Vec<Value>> = [
            (
                "Revenues",
                vec![
                    year("2023-12-31", 120.0, "A23"),
                    fact("2023-03-31", 25.0, "Q23", before),
                    fact("2024-03-31", 40.0, "Q24", this),
                    // This 10-Q prints last year's quarter as restated since.
                    fact("2023-03-31", 27.0, "Q24", before),
                ],
            ),
            (
                "NetIncomeLoss",
                vec![
                    year("2023-12-31", 12.0, "A23"),
                    fact("2023-03-31", 2.0, "Q23", before),
                    fact("2024-03-31", 4.0, "Q24", this),
                ],
            ),
            (
                "NetCashProvidedByUsedInOperatingActivities",
                vec![
                    year("2023-12-31", 18.0, "A23"),
                    // The 10-Q of then does not give it: this one does.
                    fact("2023-03-31", 3.0, "Q24", before),
                    fact("2024-03-31", 5.0, "Q24", this),
                ],
            ),
            // Cost of revenue goes on; gross profit and interest are in the 10-K alone.
            (
                "CostOfRevenue",
                vec![
                    year("2023-12-31", 70.0, "A23"),
                    fact("2023-03-31", 15.0, "Q23", before),
                    fact("2024-03-31", 22.0, "Q24", this),
                ],
            ),
            ("GrossProfit", vec![year("2023-12-31", 50.0, "A23")]),
            ("InterestExpense", vec![year("2023-12-31", 1.5, "A23")]),
            (
                "Assets",
                vec![
                    fact("2023-12-31", 220.0, "A23", None),
                    fact("2023-03-31", 208.0, "Q23", None),
                    fact("2024-03-31", 230.0, "Q24", None),
                    fact("2023-12-31", 220.0, "Q24", None),
                ],
            ),
            (
                "StockholdersEquity",
                vec![
                    fact("2023-12-31", 90.0, "A23", None),
                    fact("2023-03-31", 83.0, "Q23", None),
                    fact("2024-03-31", 93.0, "Q24", None),
                ],
            ),
            // Long-term debt goes on; what is due within a year is in the 10-K alone.
            (
                "LongTermDebtNoncurrent",
                vec![
                    fact("2023-12-31", 28.0, "A23", None),
                    fact("2022-12-31", 30.0, "A23", None),
                    fact("2023-03-31", 29.0, "Q23", None),
                    fact("2024-03-31", 26.0, "Q24", None),
                ],
            ),
            (
                "LongTermDebtCurrent",
                vec![
                    fact("2023-12-31", 4.0, "A23", None),
                    fact("2022-12-31", 3.0, "A23", None),
                ],
            ),
        ]
        .into();
        change(&mut tags);
        let usd: BTreeMap<&str, Value> = (tags.into_iter())
            .map(|(tag, rows)| (tag, json!({"units": {"USD": rows}})))
            .collect();
        json!({"facts": {
            "us-gaap": usd,
            "dei": {"EntityCommonStockSharesOutstanding": {"units": {"shares": [
                fact("2024-02-10", 52.0, "A23", None), fact("2024-04-20", 51.0, "Q24", None),
                fact("2023-04-21", 54.0, "Q23", None),
            ]}}},
        }})
    }

    pub(crate) fn periodic(accession: &str, period: &str) -> PeriodicFiling {
        PeriodicFiling {
            accession: accession.into(),
            filed: period.into(),
            accepted: String::new(),
            period: period.into(),
            document: String::new(),
        }
    }

    fn to_march(facts: &Value) -> Option<Trailing> {
        let (year, ago) = (periodic("A23", "2023-12-31"), periodic("Q23", "2023-03-31"));
        let quarter = PeriodicFiling {
            filed: "2024-05-02".into(),
            ..periodic("Q24", "2024-03-31")
        };
        let annual = statement(facts, &year);
        trailing((facts, &quarter), ((facts, &year), &annual), (facts, &ago))
    }

    #[test]
    fn a_10_q_carries_the_figures_on_for_four_quarters() {
        let facts = quarterly_facts(|_| ());
        let Trailing {
            stated,
            shares_before,
        } = to_march(&facts).unwrap();
        // 2023, and the first quarter of 2024 less that of 2023 as first filed: 25, not the
        // 27 printed a year on. Cash flow takes last year's from this 10-Q, the only one
        // that gives it.
        assert_eq!(stated.this["revenue"], 120.0 + 40.0 - 25.0);
        assert_eq!(stated.this["net_income"], 12.0 + 4.0 - 2.0);
        assert_eq!(stated.this["cfo"], 18.0 + 5.0 - 3.0);
        assert_eq!(stated.this["cost_of_revenue"], 70.0 + 22.0 - 15.0);
        // Gross profit follows from the quarters' own revenue and cost, not from the
        // 10-K's; interest stands as the 10-K states it, and says so.
        assert!(!stated.this.contains_key("gross_profit"), "{stated:?}");
        assert_eq!(stated.this["interest_expense"], 1.5);
        let noted = |note: &str| stated.notes.iter().any(|n| n.starts_with(note));
        assert!(noted("interest_expense: the last annual report's"));
        assert!(
            !noted("revenue:") && !noted("gross_profit:"),
            "{:?}",
            stated.notes
        );

        // Balances on the quarter's last day, beside the same quarter's a year before, not
        // the year-end printed next to them. The debt due within a year stands from the
        // 10-K, with its own year before.
        assert_eq!(stated.this["total_assets"], 230.0);
        assert_eq!(stated.last["total_assets"], 208.0);
        assert_eq!((stated.this["equity"], stated.last["equity"]), (93.0, 83.0));
        assert_eq!(stated.this["total_debt"], 26.0 + 4.0);
        assert_eq!(stated.last["total_debt"], 29.0 + 3.0);
        assert!(noted(
            "total_debt: LongTermDebtCurrent is the last annual report's"
        ));
        assert!(
            !stated.last.contains_key("revenue"),
            "a fiscal year, not a year before"
        );

        // Shares from the cover, and a year before from the 10-Q of then.
        assert_eq!(stated.shares, Some(51.0));
        assert_eq!(stated.share_date, "2024-04-20");
        assert_eq!(shares_before, Some((54.0, "2023-04-21".into())));
    }

    /// In 2018 companies moved revenue from `Revenues` to a tag of its own for contracts. A
    /// 10-Q that changes the tag first is read across the change, and says so.
    #[test]
    fn a_line_whose_tag_changed_is_read_across_the_change() {
        let facts = quarterly_facts(|tags| {
            let quarter: Vec<Value> = (tags.get_mut("Revenues").unwrap())
                .extract_if(.., |row| row["accn"] == "Q24")
                .collect();
            tags.insert(
                "RevenueFromContractWithCustomerExcludingAssessedTax",
                quarter,
            );
        });
        let Trailing { stated, .. } = to_march(&facts).unwrap();
        // Last year's quarter under the new tag is the one this 10-Q prints.
        assert_eq!(stated.this["revenue"], 120.0 + 40.0 - 27.0);
        let note = "revenue: the quarters are read from another tag than the year";
        assert!(stated.notes.iter().any(|n| n == note), "{:?}", stated.notes);
        // Where one tag runs through all three, it is taken over a better-ranked one.
        let facts = quarterly_facts(|tags| {
            let odd = vec![fact("2024-03-31", 41.0, "Q24", Some("2024-01-01"))];
            tags.insert("RevenueFromContractWithCustomerExcludingAssessedTax", odd);
        });
        let Trailing { stated, .. } = to_march(&facts).unwrap();
        assert_eq!(stated.this["revenue"], 120.0 + 40.0 - 25.0);
    }

    /// A 10-Q without a count on its cover gives the balance sheet's, which is restated for
    /// a split that came after the quarter and before the filing: it is on the filing
    /// date's share basis, not the quarter end's, or that split would count twice.
    #[test]
    fn a_count_from_the_statements_is_on_the_filing_dates_share_basis() {
        let mut facts = quarterly_facts(|_| ());
        let dei = &mut facts["facts"]["dei"]["EntityCommonStockSharesOutstanding"]["units"];
        dei["shares"]
            .as_array_mut()
            .unwrap()
            .retain(|row| row["accn"] != "Q24");
        facts["facts"]["us-gaap"]["CommonStockSharesOutstanding"] =
            json!({"units": {"shares": [fact("2024-03-31", 1020.0, "Q24", None)]}});
        let Trailing { stated, .. } = to_march(&facts).unwrap();
        assert_eq!(
            (stated.shares, stated.share_date.as_str()),
            (Some(1020.0), "2024-05-02")
        );
    }

    /// A cover counts the shares shortly before the filing. Dated by the quarter's last day,
    /// as Nike's was after its split of December 2012, it is on the filing date's basis.
    #[test]
    fn a_cover_count_dated_by_the_period_is_on_the_filing_dates_share_basis() {
        let mut facts = quarterly_facts(|_| ());
        let dei = &mut facts["facts"]["dei"]["EntityCommonStockSharesOutstanding"]["units"];
        for row in dei["shares"].as_array_mut().unwrap() {
            if row["accn"] == "Q24" {
                row["end"] = json!("2024-03-31");
            }
        }
        let Trailing { stated, .. } = to_march(&facts).unwrap();
        assert_eq!(stated.shares, Some(51.0));
        assert_eq!(stated.share_date, "2024-05-02");
    }

    /// The 10-Q of then gave millions as dollars: what this one prints for those months is
    /// taken off the year instead, and a balance that far off is no year before.
    #[test]
    fn a_figure_on_a_misplaced_scale_is_not_used() {
        let facts = quarterly_facts(|tags| {
            for (tag, small) in [("Revenues", 25e-6), ("Assets", 208e-6)] {
                let rows = tags.get_mut(tag).unwrap();
                rows.iter_mut().find(|row| row["accn"] == "Q23").unwrap()["val"] = json!(small);
            }
        });
        let Trailing { stated, .. } = to_march(&facts).unwrap();
        assert_eq!(stated.this["revenue"], 120.0 + 40.0 - 27.0);
        assert_eq!(stated.this["total_assets"], 230.0);
        assert!(!stated.last.contains_key("total_assets"));
        // A figure restated past zero, as Verizon's net income of 2010 was, stays as filed.
        assert!(same_scale(1_092e6, -90e6) && !same_scale(4_835.0, 4_835e6));
        assert!(same_scale(0.0, 5e9), "nothing says nothing of a scale");
    }

    /// Without the quarter's own revenue, net income, operating cash flow, assets or equity
    /// there is no answer: the last annual report goes on being the latest.
    #[test]
    fn a_10_q_without_the_core_figures_does_not_count() {
        for tag in [
            "Revenues",
            "NetIncomeLoss",
            "NetCashProvidedByUsedInOperatingActivities",
            "Assets",
            "StockholdersEquity",
        ] {
            let facts = quarterly_facts(|tags| {
                tags.get_mut(tag)
                    .unwrap()
                    .retain(|row| row["accn"] != "Q24");
            });
            assert!(to_march(&facts).is_none(), "{tag}");
        }
    }

    #[test]
    fn a_year_before_a_leap_day_is_the_28th() {
        assert_eq!(a_year_before("2024-02-29"), "2023-02-28");
        assert_eq!(a_year_before("2023-03-31"), "2022-03-31");
    }

    /// Late-filing notices and 8-Ks about the auditor or restated accounts are found in the
    /// lists, each once; other forms and items are not events.
    #[test]
    fn the_lists_say_when_accounts_went_wrong() {
        let listed = json!({"filings": {"recent": {
            "form": ["8-K", "NT 10-K", "8-K", "10-K", "8-K/A", "NT 11-K"],
            "accessionNumber": ["E1", "E2", "E3", "A1", "E1", "E4"],
            "filingDate": ["2006-08-04", "2006-12-15", "2014-07-30", "2007-01-01", "2006-08-04", "2008-06-30"],
            "acceptanceDateTime": ["2006-08-04T21:00:00.000Z", "", "2014-07-30T12:00:00.000Z",
                                   "", "2006-08-04T21:00:00.000Z", ""],
            "items": ["2.02,4.02,9.01", "", "4.01,9.01", "", "2.02,4.02,9.01", ""],
            "reportDate": ["", "", "", "2006-09-30", "", ""],
            "primaryDocument": ["", "", "", "a.htm", "", ""],
        }}});
        let events = filing_events(&[listed]);
        let seen: Vec<(&str, &str, &str)> = (events.iter())
            .map(|e| (e.kind, e.filed.as_str(), e.public_from.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                // Accepted at 5 p.m. New York time: public from the next day.
                ("non_reliance", "2006-08-04", "2006-08-05"),
                // No acceptance time: the day after the filing date.
                ("late_filing", "2006-12-15", "2006-12-16"),
                ("auditor_change", "2014-07-30", "2014-07-30"),
            ]
        );
    }

    /// A filing counts from the first close after the SEC accepted it, in New York time.
    /// General Mills' 10-Ks are the cases: one accepted at 4:57 p.m. carries that day as its
    /// filing date but could not be traded on until the next day.
    #[test]
    fn a_filing_counts_from_the_first_close_after_it_was_accepted() {
        let from = |filed: &str, accepted: &str| {
            let filing = PeriodicFiling {
                accession: "A".into(),
                filed: filed.into(),
                accepted: accepted.into(),
                period: "2021-05-30".into(),
                document: "a.htm".into(),
            };
            filing.public_from()
        };
        // Summer: New York is four hours behind UTC.
        assert_eq!(from("2021-06-30", "2021-06-30T20:57:07.000Z"), "2021-07-01");
        assert_eq!(from("2024-06-26", "2024-06-26T18:50:47.000Z"), "2024-06-26");
        // Accepted the evening before: dated the next day, public before it opened.
        assert_eq!(from("2019-06-28", "2019-06-28T00:12:37.000Z"), "2019-06-28");
        // Winter: five hours behind. 4:30 p.m. is after the close, 3:59 p.m. before it.
        assert_eq!(from("2020-02-13", "2020-02-13T21:30:00.000Z"), "2020-02-14");
        assert_eq!(from("2020-02-13", "2020-02-13T20:59:00.000Z"), "2020-02-13");
        // The clocks went forward on 14 March 2021: 8:30 p.m. UTC is 3:30 p.m. the Friday
        // before and 4:30 p.m. the Monday after.
        assert_eq!(from("2021-03-12", "2021-03-12T20:30:00.000Z"), "2021-03-12");
        assert_eq!(from("2021-03-15", "2021-03-15T20:30:00.000Z"), "2021-03-16");
        // And back on 7 November 2021.
        assert_eq!(from("2021-11-05", "2021-11-05T20:30:00.000Z"), "2021-11-06");
        assert_eq!(from("2021-11-08", "2021-11-08T20:30:00.000Z"), "2021-11-08");
        // Without an acceptance time: the day after the filing date.
        assert_eq!(from("2021-06-30", ""), "2021-07-01");
        // The list states it, and it is kept.
        let listed = json!({"filings": {"recent": {
            "form": ["10-K"], "accessionNumber": ["A"], "filingDate": ["2021-06-30"],
            "acceptanceDateTime": ["2021-06-30T20:57:07.000Z"], "reportDate": ["2021-05-30"],
            "primaryDocument": ["a.htm"],
        }}});
        let filings = annual_filings(&[listed]);
        assert_eq!(filings[0].public_from(), "2021-07-01");
    }

    #[test]
    fn a_report_holds_what_its_own_filing_said() {
        let filings = annual_filings(&[submissions()]);
        assert_eq!(
            filings
                .iter()
                .map(|f| f.accession.as_str())
                .collect::<Vec<_>>(),
            ["A22", "A23"]
        );
        let first = statement(&facts(), &filings[0]);
        // 100 as first filed, not the 95 it was restated to a year later.
        assert_eq!(
            (first.this["revenue"], first.last["revenue"]),
            (100.0, 90.0)
        );
        assert_eq!(
            (first.this["total_assets"], first.last["total_assets"]),
            (200.0, 180.0)
        );
        assert_eq!(
            (first.shares, first.share_date.as_str()),
            (Some(1000.0), "2023-02-10")
        );
        // A22 states no debt for the year before, so none is claimed (not a zero).
        assert_eq!(first.this["total_debt"], 35.0);
        assert!(!first.last.contains_key("total_debt"));

        let second = statement(&facts(), &filings[1]);
        // The comparative is the one printed next to it; the quarter is not taken for a year.
        assert_eq!(
            (second.this["revenue"], second.last["revenue"]),
            (120.0, 95.0)
        );
        assert_eq!(second.last["total_assets"], 205.0);
        assert_eq!(
            (second.this["total_debt"], second.last["total_debt"]),
            (32.0, 31.0)
        );
        // A second-choice tag and a sum of parts are both said.
        assert!(
            second
                .notes
                .contains(&"revenue: read from the tag Revenues".to_string())
        );
        assert!(
            second
                .notes
                .contains(&"total_debt: summed from its tagged parts".to_string())
        );
    }

    /// Parts that leave out long-term debt are not the total. With one tag for all debt
    /// beside them that tag stands; without one the parts are all there is.
    #[test]
    fn debt_without_its_long_term_part_is_read_from_the_whole() {
        let mut facts = facts();
        let tags = facts
            .pointer_mut("/facts/us-gaap")
            .and_then(Value::as_object_mut)
            .unwrap();
        tags.remove("LongTermDebtNoncurrent");
        let usd = |rows: Vec<Value>| json!({"units": {"USD": rows}});
        tags.insert(
            "CommercialPaper".into(),
            usd(vec![fact("2023-12-31", 0.0, "A23", None)]),
        );
        let filings = annual_filings(&[submissions()]);
        // Short-term borrowings and an empty commercial-paper line: 4, as before.
        assert_eq!(statement(&facts, &filings[1]).this["total_debt"], 4.0);

        let tags = facts
            .pointer_mut("/facts/us-gaap")
            .and_then(Value::as_object_mut)
            .unwrap();
        tags.insert(
            "DebtAndCapitalLeaseObligations".into(),
            usd(vec![fact("2023-12-31", 40.0, "A23", None)]),
        );
        let whole = statement(&facts, &filings[1]);
        assert_eq!(whole.this["total_debt"], 40.0);
        assert!(
            whole
                .notes
                .contains(&"total_debt: read from the tag DebtAndCapitalLeaseObligations".into())
        );
        // The year the whole tag says nothing about still adds up its parts.
        assert_eq!(statement(&facts, &filings[0]).this["total_debt"], 5.0);
    }

    /// A balance sheet that tags only its other side gives the same total; a utility may tag
    /// its revenue as a utility's alone. Neither is taken over a better tag.
    #[test]
    fn assets_and_revenue_have_a_last_resort() {
        let mut facts = facts();
        let tags = facts
            .pointer_mut("/facts/us-gaap")
            .and_then(Value::as_object_mut)
            .unwrap();
        let usd = |rows: Vec<Value>| json!({"units": {"USD": rows}});
        tags.insert(
            "LiabilitiesAndStockholdersEquity".into(),
            usd(vec![fact("2023-12-31", 221.0, "A23", None)]),
        );
        tags.insert(
            "RegulatedAndUnregulatedOperatingRevenue".into(),
            usd(vec![year("2023-12-31", 119.0, "A23")]),
        );
        let filings = annual_filings(&[submissions()]);
        let stated = statement(&facts, &filings[1]);
        assert_eq!(
            (stated.this["total_assets"], stated.this["revenue"]),
            (220.0, 120.0)
        );
        let tags = facts
            .pointer_mut("/facts/us-gaap")
            .and_then(Value::as_object_mut)
            .unwrap();
        tags.remove("Assets");
        tags.remove("Revenues");
        let stated = statement(&facts, &filings[1]);
        assert_eq!(
            (stated.this["total_assets"], stated.this["revenue"]),
            (221.0, 119.0)
        );
    }

    /// Debt due within a year may have one tag for all of it, and `LongTermDebt` counts its
    /// current maturities. IBM's 10-K for 2010, in billions: 25.86 of long-term debt with
    /// 4.02 due within the year in it, and 6.78 due within the year in all, make the 28.62
    /// of its balance sheet. Adding up every tag made 29.88.
    #[test]
    fn debt_due_within_a_year_may_have_one_tag() {
        let mut facts = facts();
        let tags = facts
            .pointer_mut("/facts/us-gaap")
            .and_then(Value::as_object_mut)
            .unwrap();
        tags.remove("LongTermDebtNoncurrent");
        let mut add = |tag: &str, this: f64, last: f64| {
            let rows = [("2023-12-31", this), ("2022-12-31", last)]
                .map(|(end, value)| fact(end, value, "A23", None));
            tags.insert(tag.into(), json!({"units": {"USD": rows}}));
        };
        add("LongTermDebt", 25.86, 26.10);
        add("LongTermDebtCurrent", 4.02, 2.50);
        add("ShortTermBorrowings", 2.76, 1.50);
        add("DebtCurrent", 6.78, 4.17);
        let filings = annual_filings(&[submissions()]);
        let stated = statement(&facts, &filings[1]);
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(close(stated.this["total_debt"], 25.86 - 4.02 + 6.78));
        assert!(close(stated.last["total_debt"], 26.10 - 2.50 + 4.17));

        // Without the one tag, the maturities come off the long-term debt that counts them
        // and are added once.
        facts["facts"]["us-gaap"]
            .as_object_mut()
            .unwrap()
            .remove("DebtCurrent");
        let stated = statement(&facts, &filings[1]);
        assert!(close(stated.this["total_debt"], 25.86 + 2.76));
    }

    /// A 10-K's figure for what is due within a year does not stand for a 10-Q that states
    /// its own maturities and borrowings.
    #[test]
    fn a_10_qs_own_current_debt_is_not_overruled_by_the_10_ks() {
        let facts = quarterly_facts(|tags| {
            tags.insert("DebtCurrent", vec![fact("2023-12-31", 5.0, "A23", None)]);
            tags.get_mut("LongTermDebtCurrent")
                .unwrap()
                .push(fact("2024-03-31", 2.0, "Q24", None));
        });
        let year = periodic("A23", "2023-12-31");
        assert_eq!(statement(&facts, &year).this["total_debt"], 28.0 + 5.0);
        let Trailing { stated, .. } = to_march(&facts).unwrap();
        assert_eq!(stated.this["total_debt"], 26.0 + 2.0);
        // Where the 10-Q states none of it, the 10-K's stands, and is said to.
        let facts = quarterly_facts(|tags| {
            tags.insert("DebtCurrent", vec![fact("2023-12-31", 5.0, "A23", None)]);
            tags.remove("LongTermDebtCurrent");
        });
        let Trailing { stated, .. } = to_march(&facts).unwrap();
        assert_eq!(stated.this["total_debt"], 26.0 + 5.0);
        let carried = "total_debt: DebtCurrent is the last annual report's";
        assert!(
            stated.notes.iter().any(|n| n.starts_with(carried)),
            "{:?}",
            stated.notes
        );
    }

    /// Several share counts on the cover's date are share classes: together they are the
    /// company. The same count given twice is one count.
    #[test]
    fn share_classes_are_added_up() {
        let mut facts = facts();
        let cover = facts
            .pointer_mut("/facts/dei/EntityCommonStockSharesOutstanding/units/shares")
            .and_then(Value::as_array_mut)
            .unwrap();
        cover.push(fact("2024-02-09", 500.0, "A23", None)); // a second class
        cover.push(fact("2024-02-09", 500.0, "A23", None)); // the same count again
        let filings = annual_filings(&[submissions()]);
        let (first, second) = (
            statement(&facts, &filings[0]),
            statement(&facts, &filings[1]),
        );
        assert_eq!(first.shares, Some(1000.0));
        assert!(first.notes.iter().all(|n| !n.contains("share classes")));
        assert_eq!(second.shares, Some(3500.0));
        assert!(
            second
                .notes
                .contains(&"shares: 2 share classes added up".to_string())
        );
    }

    /// Errors seen in real filings: a cover count a thousand times too large (Qualcomm,
    /// FY2011), a cover count of zero (AT&T, FY2010) and an average count in thousands
    /// (ConocoPhillips). Net income over earnings per share decides which count stands.
    #[test]
    fn share_counts_that_cannot_be_right_are_not_used() {
        let mut facts = facts();
        let by_year = |unit: &str, a: f64, b: f64| {
            let rows = [year("2022-12-31", a, "A22"), year("2023-12-31", b, "A23")];
            json!({"units": {unit: rows}})
        };
        let gaap = &mut facts["facts"]["us-gaap"];
        gaap["NetIncomeLoss"] = by_year("USD", 1_100.0, 2_900.0);
        gaap["EarningsPerShareBasic"] = by_year("USD/shares", 1.0, 1.0);
        gaap["WeightedAverageNumberOfSharesOutstandingBasic"] = by_year("shares", 1.1, 2.9);
        let at_year_end = [
            fact("2022-12-31", 1_050.0, "A22", None),
            fact("2023-12-31", 2_800.0, "A23", None),
        ];
        gaap["CommonStockSharesOutstanding"] = json!({"units": {"shares": at_year_end}});
        let cover = facts
            .pointer_mut("/facts/dei/EntityCommonStockSharesOutstanding/units/shares")
            .and_then(Value::as_array_mut)
            .unwrap();
        cover[0]["val"] = json!(1_000_000.0); // A22: a thousand times its real count
        cover[1]["val"] = json!(0.0); // A23: no count at all
        let filings = annual_filings(&[submissions()]);
        let (first, second) = (
            statement(&facts, &filings[0]),
            statement(&facts, &filings[1]),
        );
        // The balance sheet's count stands; the average in thousands never would.
        assert_eq!(
            (first.shares, second.shares),
            (Some(1_050.0), Some(2_800.0))
        );
        let said = format!("{:?} {:?}", first.notes, second.notes);
        let scale = "EntityCommonStockSharesOutstanding gives 1000000, far from 1100, net income \
                     over earnings per share; not used";
        assert!(said.contains(scale), "{said}");
        let zero = "EntityCommonStockSharesOutstanding gives 0, not a count; not used";
        assert!(said.contains(zero), "{said}");
        // A right cover stands, whatever the average count says.
        let mut fine = facts.clone();
        fine["facts"]["dei"]["EntityCommonStockSharesOutstanding"]["units"]["shares"][1]["val"] =
            json!(3_000.0);
        assert_eq!(statement(&fine, &filings[1]).shares, Some(3_000.0));
    }

    #[test]
    fn net_income_may_be_what_is_available_to_common_holders() {
        let mut facts = facts();
        let gaap = facts["facts"]["us-gaap"].as_object_mut().unwrap();
        let income = gaap.remove("NetIncomeLoss").unwrap();
        gaap.insert(
            "NetIncomeLossAvailableToCommonStockholdersBasic".into(),
            income,
        );
        let filings = annual_filings(&[submissions()]);
        let stated = statement(&facts, &filings[1]);
        assert_eq!(stated.this.get("net_income"), Some(&12.0));
        let fallback =
            "net_income: read from the tag NetIncomeLossAvailableToCommonStockholdersBasic";
        assert!(stated.notes.contains(&fallback.to_string()));
    }

    #[test]
    fn an_amended_report_does_not_replace_the_first() {
        let older = json!({
            "form": ["10-K", "10-K"], "accessionNumber": ["A22B", "A21"],
            "filingDate": ["2023-09-01", "2022-02-20"], "reportDate": ["2022-12-31", "2021-12-31"],
            "primaryDocument": ["b.htm", "a21.htm"],
        });
        let filings = annual_filings(&[submissions(), older]);
        // An older page is read too, and A22B (a second report for 2022) is dropped.
        assert_eq!(
            filings
                .iter()
                .map(|f| f.accession.as_str())
                .collect::<Vec<_>>(),
            ["A21", "A22", "A23"]
        );
    }

    #[test]
    fn sections_are_the_long_ones_not_the_table_of_contents() {
        let contents: String = [
            "Item 1. Business 3",
            "Item 1A. Risk Factors 9",
            "Item 1B. Unresolved Staff Comments 20",
            "Item 2. Properties 21",
            "Item 7. Management&#8217;s Discussion and Analysis 30",
            "Item 7A. Market Risk 48",
            "Item 8. Financial Statements 50",
            "Item 9A. Controls and Procedures 90",
        ]
        .iter()
        .map(|line| format!("<p>{line}</p>"))
        .collect();
        let body = format!(
            "<h2>PART I</h2><h2>Item&nbsp;1. Business</h2><p>{}{}{}</p>\
             <h2>Item 1A. Risk Factors</h2><p>{}</p>\
             <h2>Item 1B. Unresolved Staff Comments</h2><p>None.</p>\
             <h2>Item 7. Management&#8217;s Discussion and Analysis</h2><p>{}{}{}</p>\
             <h2>Item 7A. Market Risk</h2><p>Little.</p><script>var x = 'Item 1. Business';</script>\
             <h2>Item 9A. Controls and Procedures</h2><p>{}</p><h2>Item 9B. Other Information</h2>",
            "We make widgets and sell them. ".repeat(40),
            // A mention inside a sentence is not where the next section starts.
            "Competition is described in Item 1A. Risk Factors below. ",
            "We also repair them. ".repeat(30),
            "Demand may fall. ".repeat(60),
            "Sales rose. ".repeat(80),
            "For risks see Part I, Item 1A. Risk Factors. ",
            "Margins held. ".repeat(50),
            "No material weakness was identified. ".repeat(20),
        );
        let document = format!("<html><body>{contents}{body}</body></html>");
        let found = sections(&document, 3000);
        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            ["business", "controls", "mdna", "risk_factors"]
        );
        assert!(found["controls"].starts_with("Controls and Procedures No material weakness"));
        assert!(found["business"].starts_with("Business We make widgets"));
        assert!(found["business"].contains("We also repair them."));
        assert!(!found["business"].contains("Demand may fall"));
        assert!(found["risk_factors"].starts_with("Risk Factors Demand may fall"));
        assert!(found["mdna"].starts_with("Management\u{2019}s Discussion"));
        assert!(found["mdna"].contains("Sales rose.") && found["mdna"].contains("Margins held."));
        // A cut ends with a whole sentence; the controls section gets twice the length.
        let short = sections(&document, 200);
        assert!(short["mdna"].ends_with("Sales rose.") && short["mdna"].chars().count() > 160);
        assert!(short["controls"].chars().count() > 360);
        assert!(short["controls"].ends_with("No material weakness was identified."));
        // A document without the headings yields nothing rather than a guess.
        assert!(sections("<p>Annual report. See exhibit 13.</p>", 200).is_empty());
    }

    /// Legal proceedings (Item 3) are read at twice the length, so a case far down the list
    /// is still there. An item that only points to a note is not a section.
    #[test]
    fn legal_proceedings_are_a_section_unless_they_only_point_elsewhere() {
        let report = |legal: &str| {
            format!(
                "<p>Item 3. Legal Proceedings 21</p><h2>Item 2. Properties</h2><p>One plant.</p>\
                 <h2>Item 3. Legal Proceedings</h2><p>{legal}</p>\
                 <h2>Item 4. Mine Safety Disclosures</h2><p>Not applicable.</p>\
                 <h2>Item 7. Management's Discussion and Analysis</h2><p>{}</p>\
                 <h2>Item 7A. Market Risk</h2><p>Little.</p>",
                "Sales rose. ".repeat(80),
            )
        };
        let cases = format!(
            "{}In May the staff of the SEC issued a subpoena to the company. {}",
            "A customer sued over a late delivery. ".repeat(30),
            "A supplier sued over a bill. ".repeat(40),
        );
        let found = sections(&report(&cases), 700);
        assert_eq!(found.keys().collect::<Vec<_>>(), ["legal", "mdna"]);
        assert!(found["legal"].starts_with("Legal Proceedings A customer sued"));
        assert!(found["legal"].contains("issued a subpoena to the company."));
        assert!(found["legal"].chars().count() > 1_200 && found["mdna"].chars().count() <= 700);
        assert!(!found["legal"].contains("Mine Safety"));

        let pointer = "For our legal proceedings see Note 12 to the financial statements.";
        assert_eq!(
            sections(&report(pointer), 700).keys().collect::<Vec<_>>(),
            ["mdna"]
        );
    }

    /// A 10-K with a short business section, risk factors, a management discussion longer
    /// than its cut, and `notes` as its financial statements.
    fn report_with_notes(discussion_goes_on: &str, notes: &str) -> String {
        format!(
            "<h2>Item 1. Business</h2><p>{}</p>\
             <h2>Item 1A. Risk Factors</h2><p>{}There may be substantial doubt about our \
             ability to continue as a going concern if demand falls. {}</p>\
             <h2>Item 7. Management's Discussion and Analysis</h2><p>{}{discussion_goes_on}</p>\
             <h2>Item 7A. Market Risk</h2><p>Little.</p>\
             <h2>Item 8. Financial Statements</h2><p>{notes}</p>\
             <h2>Item 9. Changes in Accountants</h2><p>None.</p>",
            "We make widgets and sell them. ".repeat(40),
            "Demand may fall. ".repeat(40),
            "Costs may rise. ".repeat(40),
            "Sales rose in the year. ".repeat(150),
        )
    }

    /// Diagram 5, evidence searches: what a report is vetoed for is looked for in the parts
    /// no specialist is sent, by the words such a statement is made in.
    #[test]
    fn the_rest_of_a_report_is_searched_for_what_it_is_vetoed_for() {
        let filler = |sentence: &str| sentence.repeat(60);
        let doubt = "These conditions raise substantial doubt about our ability to continue \
                     as a going concern. ";
        let subpoena = "On January 20 the Company received a subpoena from the Securities and \
                        Exchange Commission. ";
        let notes = [
            filler("Inventories are stated at cost. "),
            // Words that are in every report, and words that are not about the accounts.
            "The Company files its reports with the SEC. ".into(),
            filler("Leases run for ten years. "),
            "We entered into the Amended and Restated Credit Agreement in May. ".into(),
            "Our audit included assessing the risk that a material weakness exists. ".into(),
            filler("Goodwill is tested each year. "),
            "2015 2014 (Restated) $ 5,481,292 $ 958,664 272,703 343,807 201,394 148,828 ".into(),
            filler("Pensions are funded each year. "),
            subpoena.into(),
            filler("Taxes are paid where they are due. "),
        ]
        .concat();
        let document = report_with_notes(&format!("{doubt}{}", filler("Margins held. ")), &notes);
        let found = sections(&document, 3000);
        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            ["business", "mdna", "passages", "risk_factors"]
        );
        // The statement lies beyond the cut of its section, and the subpoena deep in a note.
        assert!(!found["mdna"].contains("substantial doubt"));
        let passages = &found["passages"];
        assert!(passages.contains(doubt.trim()) && passages.contains(subpoena.trim()));
        // Two passages, in the order of the report, whole sentences at both ends.
        let parts: Vec<&str> = passages.split(" [...] ").collect();
        assert_eq!(parts.len(), 2, "{passages}");
        assert!(parts[0].contains("going concern") && parts[1].contains("subpoena"));
        assert!(parts[0].starts_with("Sales rose in the year.") && parts[0].ends_with("held."));
        assert!(parts[1].starts_with("Pensions are funded") && parts[1].ends_with("are due."));
        // What might happen (risk factors) is not a passage, and nor are the words that say
        // nothing: the SEC as the place of filing, a contract written out again, the
        // auditor's account of an audit, the heading of a column of figures.
        for idle in [
            "if demand falls",
            "files its reports",
            "Credit Agreement",
            "risk that",
            "958,664",
        ] {
            assert!(!passages.contains(idle), "{idle}: {passages}");
        }

        // What a section is sent with is not sent twice.
        let early = report_with_notes("", &filler("Inventories are stated at cost. "));
        let early = early.replacen("Sales rose in the year. ", doubt, 1);
        let found = sections(&early, 3000);
        assert!(found["mdna"].contains("substantial doubt") && !found.contains_key("passages"));
    }

    /// A kind's share is spent on passages that hold the words they were found by. One too
    /// long for what is left is cut to it, after its statement; and the head of a column of
    /// restated figures takes nothing from the note that says what was restated.
    #[test]
    fn a_share_is_spent_on_passages_that_hold_their_words() {
        let far = "Inventories are stated at cost. ".repeat(60);
        let doubt = "Management has substantial doubt about the going concern assumption. ";
        let notes = format!("{far}{doubt}{far}{doubt}{far}{doubt}{far}{doubt}{far}");
        let found = sections(&report_with_notes("", &notes), 6000);
        let passages = &found["passages"];
        // 3,000 characters: two passages whole, the third cut, and no room for a fourth.
        let parts: Vec<&str> = passages.split(" [...] ").collect();
        assert_eq!(parts.len(), 3, "{passages}");
        assert!(parts.iter().all(|part| part.contains(doubt.trim())));
        assert!(parts[2].len() < parts[0].len() && parts[2].ends_with('.'));
        assert!(passages.len() <= 3_000 + 2 * " [...] ".len());

        let head = "CONSOLIDATED BALANCE SHEETS December 31, 2015 2014 (Restated) ASSETS \
                    Current assets Cash and cash equivalents Accounts receivable. ";
        let note = "3. RESTATEMENT OF PREVIOUSLY ISSUED FINANCIAL STATEMENTS. The Company \
                    found errors in depreciation, and the statements for 2014 have been \
                    restated. ";
        let notes = format!("{far}{head}{far}{head}{far}{head}{far}{note}{far}");
        let found = sections(&report_with_notes("", &notes), 3000);
        let passages = &found["passages"];
        assert!(passages.contains("have been restated"), "{passages}");
        assert!(!passages.contains("Current assets"), "{passages}");
    }

    /// Each kind of item has its own share of the passages: a report that says "going
    /// concern" forty times still shows its restatement.
    #[test]
    fn each_kind_of_item_has_its_share_of_the_passages() {
        let far = "Inventories are stated at cost. ".repeat(60);
        let doubt = "Management has substantial doubt about the going concern assumption. ";
        let restated = "The Company has restated its previously issued financial statements \
                        to correct an error in revenue. ";
        let notes = format!("{}{far}{restated}{far}", format!("{doubt}{far}").repeat(40));
        let found = sections(&report_with_notes("", &notes), 3000);
        let passages = &found["passages"];
        // Half a section's length for each kind. One passage of the doubt fits whole and a
        // second would not; the restatement, forty passages later, is there all the same.
        assert_eq!(
            passages.matches("substantial doubt").count(),
            1,
            "{passages}"
        );
        assert!(passages.contains(restated.trim()));
        assert!(passages.len() < 2_400, "{}", passages.len());
        // "Correction of an error" is a restatement in other words.
        let corrected = restated.replace("has restated", "made a correction of an error in");
        let found = sections(
            &report_with_notes("", &format!("{far}{corrected}{far}")),
            3000,
        );
        assert!(found["passages"].contains("made a correction of an error in"));
    }

    /// A report none of whose sections is found has no passages: with nothing to tell its
    /// cover from its body, what it would show is the boxes on the cover page.
    #[test]
    fn a_report_whose_sections_are_not_found_has_no_passages() {
        let far = "Inventories are stated at cost. ".repeat(60);
        let report = format!(
            "<p>Indicate by check mark whether the financial statements of the registrant \
             reflect the correction of an error to previously issued financial statements.</p>\
             <p>Fundamentals of our business. {far}</p><p>These conditions raise substantial \
             doubt about our ability to continue as a going concern. {far}</p>"
        );
        assert!(sections(&report, 3000).is_empty());
    }

    /// Words that say nothing of the accounts: the question printed on every cover page, an
    /// entry in the list of exhibits, and an agreement or a plan written out again.
    #[test]
    fn a_question_on_the_cover_and_a_document_written_again_are_not_a_restatement() {
        let idle = |sentence: &str| {
            let found = TRIGGER[RESTATED].find(sentence).expect(sentence).range();
            idle(RESTATED, sentence, found)
        };
        for says_nothing in [
            "Indicate by check mark whether the financial statements of the registrant \
             included in the filing reflect the correction of an error to previously issued \
             financial statements.",
            "Indicate by check mark whether any of those error corrections are restatements \
             that required a recovery analysis of incentive-based compensation.",
            "10.7 Restated Stock Option Plan of the Company, incorporated by reference to \
             Exhibit 10.4 to the Form 10-K for 2009.",
            "(c) 4 Restated Transmission System Agreement between Georgia Power and others. \
             (Designated in Form 10-K for the year ended December 31, 2012 as Exhibit 10(gg).)",
            "The Third Amendment amends and restates the Credit Agreement in its entirety.",
            "Our Board approved amending and restating the 2013 Stock Incentive Plan.",
            "Revised and Restated Integrated Transmission System Agreement dated 1990.",
            "Restated and Amended Supplemental Executive Retirement Plan.",
            "The Savings Plan, as restated effective January 1, 2010, covers all employees.",
            "Deferred Compensation Plan for Directors (restated November 6, 2020).",
            "Restated Certificate of Incorporation of the Company.",
            "10(a) Third Amendment to the 1993 Incentive Shares Plan, as restated, \
             incorporated by reference to Emerson Electric Co. 1996 Form 10-K, Exhibit 10(g).",
            "10q. Amendment No. 5 to the Restated Development and Commercialization \
             Collaboration Agreement between Otsuka and the Company effective as of April 4, \
             2009 (incorporated by reference herein to Exhibit 10.14 to the Form 8-K).",
            "Fees for the termination of the Restated Receivables Purchase Agreement dated \
             September 26, 2008.",
            "99.1 Restated Lowe's Companies, Inc. 401(k) Plan. 101.INS XBRL Instance Document.",
            "The Restated Agreement provided for a revolving credit facility of $35 million.",
        ] {
            assert!(idle(says_nothing), "{says_nothing}");
        }
        for says_it in [
            "The Company has restated its consolidated financial statements for 2014.",
            "The restatement corrects errors in the accounting for leases, and was filed \
             with our amended report.",
            "We identified a correction of an immaterial error in the prior period.",
            "Restated Consolidated Balance Sheet. The Company adopted its Stock Option Plan \
             in 2012.",
            "The accounts were restated, and the bonus plan was changed under the agreement.",
        ] {
            assert!(!idle(says_it), "{says_it}");
        }
    }

    /// Risk factors are about what might happen, and no passage is taken from them, but for
    /// one thing: what the SEC has done to the company already, where the SEC is named.
    #[test]
    fn the_risk_factors_are_searched_for_what_the_sec_has_done_already() {
        let far = "Inventories are stated at cost. ".repeat(60);
        let might = "We may become the subject of an investigation by the SEC, and we have \
                     identified a material weakness that we may fail to remediate. ";
        let done = "In May 2013 we received a subpoena from the SEC for documents about our \
                    points program. ";
        let other = "In June 2013 we received a subpoena from a grand jury in Ohio. ";
        let risks = |said: &str| {
            let filler = "Demand may fall. ".repeat(40);
            report_with_notes("", &far).replacen(&filler, &format!("{filler}{said}{filler}"), 1)
        };
        let found = sections(&risks(&format!("{might}{done}")), 3000);
        let passages = &found["passages"];
        assert!(passages.contains(done.trim()), "{passages}");
        assert!(passages.starts_with("Demand may fall.") && passages.ends_with("may fall."));
        // What might happen is in the passage only as far as it stands next to what did.
        assert!(!sections(&risks(might), 3000).contains_key("passages"));
        // A subpoena from somebody else is not the SEC's.
        let apart = format!("{might}{}{other}", "Demand may fall. ".repeat(40));
        assert!(!sections(&risks(&apart), 3000).contains_key("passages"));
        for (order, said) in [
            (
                "formal order",
                "The SEC issued a formal order of private investigation. ",
            ),
            (
                "Wells notice",
                "We received a Wells Notice from the staff of the SEC. ",
            ),
        ] {
            let found = sections(&risks(said), 3000);
            assert!(found["passages"].contains(said.trim()), "{order}");
        }
    }

    /// How the SEC closed a matter is taken from the risk factors when no other passage is
    /// about the SEC, as Microsoft told its cease-and-desist order. A report whose notes
    /// tell of the SEC keeps their account, and what might happen is no matter closed.
    #[test]
    fn how_the_sec_closed_a_matter_is_taken_from_the_risk_factors_when_nothing_else_tells() {
        let far = "Inventories are stated at cost. ".repeat(60);
        let risks = |said: &str, notes: &str| {
            let filler = "Demand may fall. ".repeat(40);
            let notes = format!("{far}{notes}{far}");
            report_with_notes("", &notes).replacen(&filler, &format!("{filler}{said}{filler}"), 1)
        };
        let ordered = "On July 22, 2019, our subsidiary entered into a non-prosecution agreement \
                       with the Department of Justice and we agreed to the terms of a cease and \
                       desist order with the Securities and Exchange Commission. ";
        for (how, said) in [
            ("cease and desist", ordered),
            (
                "settlement",
                "On November 22, 2024, we entered into a settlement with the SEC, resolving \
                 the investigation. ",
            ),
            (
                "reached",
                "In October 2015 the Company reached a civil settlement with the SEC of \
                 alleged violations. ",
            ),
            (
                "settled",
                "We settled civil charges with the SEC, agreeing to an injunction against \
                 further violations. ",
            ),
            (
                "penalty",
                "Under the terms of the settlement, we agreed to pay a civil penalty to the \
                 SEC. ",
            ),
            (
                "neither",
                "Under the order, the Company neither admits nor denies the SEC's findings. ",
            ),
            (
                "judgment",
                "The Company consented to the issuance of a final judgment in the action the \
                 SEC filed. ",
            ),
        ] {
            let found = sections(&risks(said, ""), 3000);
            assert!(found["passages"].contains(said.trim()), "{how}");
        }
        for might in [
            "If the SEC were to commence legal action, we could become subject to \
             injunctions, an administrative cease and desist order, and other remedies. ",
            "Any settlement with the SEC could require us to pay civil penalties and \
             disgorgement. ",
            // The words between do not run over the end of a sentence.
            "We entered the market in 2019. The SEC could issue a cease and desist order. ",
            // An order of another regulator, with no SEC near it.
            "In 2019 we agreed to a cease and desist order with the state banking regulator. ",
        ] {
            let found = sections(&risks(might, ""), 3000);
            assert!(!found.contains_key("passages"), "{might}");
        }
        let notes = "In May 2013 we received a subpoena from the SEC for documents about our \
                     points program. ";
        let found = sections(&risks(ordered, notes), 3000);
        let passages = &found["passages"];
        assert!(passages.contains(notes.trim()), "{passages}");
        assert!(!passages.contains("cease and desist"), "{passages}");
    }

    /// The text reads as the page does: a tag inside a line leaves no gap, a block does,
    /// and references become the characters they stand for, the Windows-1252 codes of older
    /// filings included.
    #[test]
    fn markup_becomes_the_text_a_reader_sees() {
        let page = "<p>The decline was due to lower <font style=\"x\">sales volume</font>, \
                    mostly in <b>Construction Industries</b>.</p>\
                    <p>ConocoPhillips is the world&#146;s largest E&amp;P company &#151; by \
                    reserves &#150; (&#147;the Company&#148;). Nestl&eacute; and \
                    LISTERINE<sup>&reg;</sup> grew&nbsp;5%&mdash;&ldquo;strong&rdquo;.</p>\
                    <table><tr><td>Goodwill</td><td>$</td><td>&#8212;</td><td>925</td></tr></table>\
                    <p>inter<span>&shy;</span>company and <ix:nonFraction name=\"a\">952</ix:nonFraction> \
                    million &bogus; end</p>";
        assert_eq!(
            plain_text(page),
            " The decline was due to lower sales volume, mostly in Construction Industries. \
             ConocoPhillips is the world\u{2019}s largest E&P company \u{2014} by reserves \
             \u{2013} (\u{201c}the Company\u{201d}). Nestl\u{e9} and LISTERINE\u{ae} grew \
             5%\u{2014}\u{201c}strong\u{201d}. Goodwill $ \u{2014} 925 intercompany and 952 \
             million end "
        );
    }

    /// A report kept by an earlier version holds the codes that version left for curly
    /// quotes and dashes. Read again, they are the characters, with nothing fetched.
    #[tokio::test]
    async fn a_kept_report_is_read_with_the_characters_it_stands_for() {
        let folder = std::env::temp_dir().join(format!("sec-kept-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("0000000000-11-000001.txt"),
            "(collectively \u{93}Apple\u{94}). The Company\u{92}s year \u{96}  52 weeks \u{97} ends.",
        )
        .unwrap();
        let filing = PeriodicFiling {
            accession: "0000000000-11-000001".into(),
            filed: "2011-10-26".into(),
            accepted: String::new(),
            period: "2011-09-24".into(),
            document: "a.htm".into(),
        };
        let text = SecClient::new(&folder, None)
            .unwrap()
            .report_text(1, &filing)
            .await
            .unwrap();
        assert_eq!(
            text,
            "(collectively \u{201c}Apple\u{201d}). The Company\u{2019}s year \u{2013} 52 weeks \u{2014} ends."
        );
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[tokio::test]
    async fn the_sec_is_not_asked_without_a_contact() {
        let folder = std::env::temp_dir().join(format!("sec-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let silent = SecClient::new(&folder, Some("  ".into())).unwrap();
        let err = silent
            .get("http://127.0.0.1:9/x", "answer.json")
            .await
            .unwrap_err();
        assert!(err.starts_with("SEC_CONTACT is not set"), "{err}");
        // What is cached is answered without a contact, and without the network.
        std::fs::write(folder.join("answer.json"), br#"{"ok": true}"#).unwrap();
        let answer = silent
            .json("http://127.0.0.1:9/x", "answer.json")
            .await
            .unwrap();
        assert_eq!(answer, json!({"ok": true}));
        // Asking again is asking: without a contact it is not done, whatever is kept.
        let again = silent.json_again("http://127.0.0.1:9/x", "answer.json");
        assert!(
            again
                .await
                .unwrap_err()
                .starts_with("SEC_CONTACT is not set")
        );
        assert!(folder.join("answer.json").exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// An item's number in running text is a mention, however the text leads up to it. After
    /// the end of a sentence, a page number or a part's own line, it heads a section.
    #[test]
    fn an_item_named_in_running_text_is_not_a_heading() {
        for before in [
            "difficult to predict, including those under \u{201c}Part I, ",
            "long-term sustainable growth. See also \u{201c}",
            "statements are presented within \"",
            "financial condition and operating results under: ",
            "Financial Statements and Supplementary Data, ",
            "See Item 1A - \"Risk Factors,\u{201d} ",
            "discussed in this section titled ",
            "As described in \u{201c}Part II. ",
            "discussed below under the caption \" ",
            "(see Note 12) and (",
            "Notes to Financial Statements (Part II, ",
            "Forward-Looking Statements,\u{201d} Part I, ",
            "see Note 12; Part II, ",
            "as discussed in Part I: ",
            "as discussed under Part I.\u{2014} ",
            "the disclosure required for ",
            "See also ''",
        ] {
            assert!(mentioned(before), "{before:?}");
        }
        for before in [
            "of Financial Condition and Results of Operations.\" ",
            "which we refer to as \u{201c}the Plan.\u{201d} ",
            "Item 2. Properties 21 ",
            "PART I, ",
            "PART I; ",
            "TABLE OF CONTENTS PART II ",
            "TABLE OF CONTENTS PART I, ",
            "",
        ] {
            assert!(!mentioned(before), "{before:?}");
        }
        // Whatever led to it, a number followed by the rest of a quotation is a mention.
        for after in [
            " Risk Factors,\u{201d} and elsewhere herein.",
            " Risk Factors\u{201d} included in this report",
            " Risk Factors\" in Part I of this report",
            " Risk Factors'' in Part I of this report",
        ] {
            assert!(closes_a_quote(after), "{after:?}");
        }
        for after in [
            " Risk Factors You should consider the \u{201c}Risk Factors\u{201d} below.",
            " Business \"Acme\" means Acme Corp. and its subsidiaries.",
            " Risk Factors; Cautionary Statement. The company\u{2019}s results may differ.",
            " Market for Registrant\u{2019}s Common Equity a) Market information.",
        ] {
            assert!(!closes_a_quote(after), "{after:?}");
        }
    }

    /// A section neither ends nor begins where its text names an item. Found on real
    /// filings: a tenth of the stored sections stopped at such a mention or began at one.
    #[test]
    fn a_section_runs_past_the_items_its_text_names() {
        let page = format!(
            "<h2>Item 1. Business</h2><p>{} We call it \"the Plan.\"</p>\
             <h2>Item 1A. Risk Factors</h2><p>{}</p>\
             <h2>Item 7. Management's Discussion and Analysis</h2><p>{} {} {}</p>\
             <h2>Item 7A. Market Risk</h2><p>Little.</p>\
             <h2>ITEM 9A.&#8212; CONTROLS AND PROCEDURES</h2><p>{}</p>\
             <h2>Item 9B. Other Information</h2>",
            "We make widgets. ".repeat(40),
            "Demand may fall. ".repeat(40),
            "Results may differ from those under &#8220;Part I, Item 1A. Risk Factors,&#8221; \
             and elsewhere herein.",
            "Our statements are presented within \"Item 8. Financial Statements and \
             Supplementary Data\" in this report.",
            "Sales rose. ".repeat(60),
            "No material weakness was identified. ".repeat(20),
        );
        let found = sections(&page, 6_000);
        // The two mentions in the discussion do not end it, and start no section of their own.
        assert!(found["mdna"].contains("and elsewhere herein."));
        assert!(
            found["mdna"].contains("in this report.") && found["mdna"].ends_with("Sales rose.")
        );
        assert!(found["risk_factors"].starts_with("Risk Factors Demand may fall."));
        // A quote that closes a sentence does not hide the heading after it.
        assert!(found["business"].ends_with("We call it \"the Plan.\""));
        // A heading may have two marks after its number.
        assert!(found["controls"].starts_with("CONTROLS AND PROCEDURES No material weakness"));
    }

    /// Headings as General Mills wrote them from 2011 to 2019: no mark after the number.
    /// "Item 1 Business" is item 1 and not 1B, and "Item 8 of this report" is no heading.
    #[test]
    fn a_heading_may_have_no_mark_after_its_number() {
        let contents = "<p>Item 1 Business 3 Item 1A Risk Factors 8 Item 1B Unresolved Staff \
                        Comments 12 Item 7 Management's Discussion 16 Item 8 Financial \
                        Statements 40</p>";
        let page = format!(
            "{contents}<p>ITEM 1 Business</p><p>{}Terms are defined in Item 8 of this report. \
             {}</p><p>ITEM 1A Risk Factors</p><p>{}</p><p>ITEM 1B Unresolved Staff Comments</p>\
             <p>None.</p><p>ITEM 7 Management's Discussion and Analysis</p><p>{}</p>\
             <p>ITEM 8 Financial Statements and Supplementary Data</p><p>{}</p>",
            "We make cereal. ".repeat(40),
            "We also make yogurt. ".repeat(30),
            "Demand may fall. ".repeat(40),
            "Sales rose. ".repeat(60),
            "Inventories are stated at cost. ".repeat(40),
        );
        let found = sections(&page, 6_000);
        assert!(found["business"].starts_with("Business We make cereal."));
        assert!(found["business"].ends_with("We also make yogurt."));
        assert!(found["risk_factors"].starts_with("Risk Factors Demand may fall."));
        assert!(found["risk_factors"].ends_with("Demand may fall."));
        assert!(found["mdna"].ends_with("Sales rose."));
    }

    /// Headings as Union Pacific's reports of 2015 to 2020 have them: the table of contents
    /// is whole, and in the body a stray space breaks the word ("I tem", "It em").
    #[test]
    fn a_heading_may_have_its_word_broken_by_a_space() {
        let page = format!(
            "<p>Item 1. Business 5 Item 1A. Risk Factors 10 Item 3. Legal Proceedings 16 \
             Item 4. Mine Safety Disclosures 19</p><p>PA RT I It em 1. Business</p><p>{}</p><p>I tem 1A. Risk Factors</p><p>The \
             information set forth in this It em 1A should be read with the rest. {}</p>\
             <p>It em 3. Legal Proceedings</p><p>{}</p><p>It em 4. Mine Safety Disclosures</p>",
            "We run a railroad. ".repeat(40),
            "Demand may fall. ".repeat(40),
            "We are involved in claims. ".repeat(30),
        );
        let found = sections(&page, 6_000);
        assert!(found["business"].starts_with("Business We run a railroad."));
        assert!(found["business"].ends_with("We run a railroad."));
        assert!(found["risk_factors"].starts_with("Risk Factors The information set forth"));
        assert!(found["risk_factors"].ends_with("Demand may fall."));
        assert!(found["legal"].ends_with("We are involved in claims."));
    }

    /// The loose headings are looked for only when the usual ones give no section at all: a
    /// report that was cut before is cut the same way, and what was read of it stands.
    #[test]
    fn loose_headings_are_not_looked_for_where_the_usual_ones_are_found() {
        let page = format!(
            "<h2>Item 1. Business</h2><p>{}</p><p>ITEM 7 Management's Discussion</p><p>{}</p>",
            "We make widgets. ".repeat(40),
            "Sales rose. ".repeat(60),
        );
        let found = sections(&page, 6_000);
        assert_eq!(found.keys().collect::<Vec<_>>(), ["business"]);
        assert!(found["business"].ends_with("Sales rose."));
    }

    /// Titles as the kept texts of Microsoft, 3M and Oracle have them: the heading is whole
    /// and a stray space breaks a word of the title ("B USINESS", "RIS K FACTORS", "Control
    /// s and Procedures"). The first reading finds the discussion alone; the second finds
    /// the others by their titles read loosely. The running head of a page ("PART I Item
    /// 1A") has no mark after its number and is no heading in either reading.
    #[test]
    fn a_title_may_have_a_word_broken_by_a_space() {
        let page = format!(
            "<p>Item 1. Business 3 Item 1A. Risk Factors 9 Item 7. Management's Discussion 20 \
             Item 9A. Controls and Procedures 60</p>\
             <p>PART I ITEM 1. B USINESS GENERAL</p><p>{}</p>\
             <p>ITEM 1A. RIS K FACTORS</p><p>{}13 PART I Item 1A {}</p>\
             <p>ITEM 1B. UNRESOLVE D STAFF COMMENTS None.</p>\
             <h2>ITEM 7. MANAGEMENT'S DISCUSSION AND ANALYSIS</h2><p>{}</p>\
             <h2>ITEM 7A. MARKET RISK</h2><p>Little.</p>\
             <p>Item 9A. Control s and Procedures</p><p>{}</p>\
             <p>Item 9B. Othe r Information None.</p>",
            "We make software. ".repeat(40),
            "Demand may fall. ".repeat(20),
            "Costs may rise. ".repeat(20),
            "Sales rose. ".repeat(60),
            "No material weakness was identified. ".repeat(20),
        );
        let text = plain_text(&page);
        let first = under_headings(&text, &headings(&text, &HEADING), false);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].0, "mdna");

        let found = sections(&page, 6_000);
        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            ["business", "controls", "mdna", "risk_factors"]
        );
        assert!(found["business"].starts_with("B USINESS GENERAL We make software."));
        assert!(found["business"].ends_with("We make software."));
        assert!(found["risk_factors"].starts_with("RIS K FACTORS Demand may fall."));
        assert!(found["risk_factors"].contains("13 PART I Item 1A Costs may rise."));
        assert!(found["risk_factors"].ends_with("Costs may rise."));
        assert!(found["controls"].starts_with("Control s and Procedures No material"));
        assert!(found["controls"].ends_with("No material weakness was identified."));
        // What the first reading found is cut as it was.
        assert_eq!(found["mdna"], text[first[0].1..first[0].2].trim());
        assert!(found["mdna"].ends_with("Sales rose."));
    }

    /// Schlumberger's risk factors open by naming another item: "discussed immediately
    /// following Item 7A. of this Form 10-K". No word of `LEAD` leads to it, and it ended
    /// the section after its first sentence. In the second reading a number followed by a
    /// word in lower case is no heading, and neither is one followed by a figure ("Item
    /// 5.02", an item of Form 8-K).
    #[test]
    fn a_number_before_a_word_in_lower_case_or_a_figure_is_no_heading() {
        let page = format!(
            "<p>Item 1. Business.</p><p>{}</p>\
             <p>Item 1A. Risk Factors.</p><p>The following discussion contains statements \
             which are discussed immediately following Item 7A. of this Form 10-K and \
             elsewhere. Our chief retired, as reported on Form 8-K: Item 5.02. Departure of \
             Directors. {}</p>\
             <p>Item 1B. Unresolved Staff Comments. None.</p>\
             <p>Item 7. Management's Discussion and Analysis.</p><p>{}</p>\
             <p>Item 7A. Market Risk. Little.</p>",
            "We drill wells. ".repeat(40),
            "Demand may fall. ".repeat(40),
            "Sales rose. ".repeat(60),
        );
        let found = sections(&page, 6_000);
        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            ["business", "mdna", "risk_factors"]
        );
        assert!(found["risk_factors"].starts_with("Risk Factors. The following discussion"));
        assert!(found["risk_factors"].contains("of this Form 10-K and elsewhere."));
        assert!(found["risk_factors"].contains("Departure of Directors."));
        assert!(found["risk_factors"].ends_with("Demand may fall."));
        assert!(found["business"].ends_with("We drill wells."));
        assert!(found["mdna"].ends_with("Sales rose."));
    }

    /// ConocoPhillips puts the business and the properties under one heading, "Items 1 and
    /// 2. Business and Properties", and names that heading in the note before it. The
    /// second reading takes it as the heading of Item 1, and of the two candidates the
    /// longer is the section. An item that only points elsewhere, as Johnson & Johnson's
    /// risk factors did until 2013, is left out in the second reading as in the first.
    #[test]
    fn one_heading_may_stand_over_two_items() {
        let page = format!(
            "<p>Items 1 and 2. Business and Properties 1 Item 1A. Risk Factors 20 Item 3. \
             Legal Proceedings 30 Item 4. Mine Safety Disclosures 31</p>\
             <p>Items 1 and 2\u{2014}Business and Properties, contain forward-looking \
             statements. {}</p>\
             <p>Items 1 and 2. BUSINESS AND PROPERTIES</p><p>{}{}</p>\
             <p>Item 1A. RISK FACTORS</p><p>Some important factors are set forth in Exhibit 99 \
             to this report.</p><p>Item 1B. UNRESOLVED STAFF COMMENTS None.</p>\
             <p>Item 3. LEGAL PROCEEDINGS</p><p>{}</p>\
             <p>Item 4. MINE SAFETY DISCLOSURES None.</p>",
            "Such statements are no guarantee. ".repeat(20),
            "We explore for oil. ".repeat(40),
            "We hold leases in Alaska. ".repeat(30),
            "We are a party to claims. ".repeat(30),
        );
        let found = sections(&page, 6_000);
        assert_eq!(found.keys().collect::<Vec<_>>(), ["business", "legal"]);
        assert!(found["business"].starts_with("BUSINESS AND PROPERTIES We explore for oil."));
        assert!(found["business"].ends_with("We hold leases in Alaska."));
        assert!(found["legal"].ends_with("We are a party to claims."));
    }

    /// Verizon's report for 2015 and Honeywell's for 2011: some headings are whole and in
    /// others a stray space breaks the word ("I tem 1A."). The first reading cuts by the
    /// whole ones, and the business it found ran on over the risk factors to the next whole
    /// heading. It keeps its start and ends at the broken heading after it. A section that,
    /// so ended, only points elsewhere is left out. The second reading finds the sections
    /// under the broken headings, and each ends at the next heading of either kind.
    #[test]
    fn a_broken_item_word_is_read_where_other_headings_are_whole() {
        let page = format!(
            "<p>PART I Item 1. Business</p><p>{}</p>\
             <p>I tem 1A. Risk Factors</p><p>{}</p>\
             <p>It em 1B. Unresolved Staff Comments None.</p>\
             <p>Item 3. Legal Proceedings</p><p>See Note 12 to the financial statements.</p>\
             <p>Ite m 4. Mine Safety Disclosures None.</p>\
             <p>Executive Officers of the Registrant</p><p>{}</p>\
             <p>PART II Item 5. Market for Common Equity</p><p>Our stock is listed.</p>\
             <p>I tem 7. Management's Discussion and Analysis</p><p>{}</p>\
             <p>I tem 7A. Market Risk Little.</p>",
            "We run a network. ".repeat(40),
            "Demand may fall. ".repeat(40),
            "Jane Roe has been our chief executive since 2012. ".repeat(20),
            "Sales rose. ".repeat(60),
        );
        let text = plain_text(&page);
        let first = under_headings(&text, &headings(&text, &HEADING), false);
        let first: Vec<&str> = first.iter().map(|span| span.0).collect();
        assert_eq!(first, ["business", "legal"]);

        let found = sections(&page, 6_000);
        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            ["business", "mdna", "risk_factors"]
        );
        assert!(found["business"].starts_with("Business We run a network."));
        assert!(found["business"].ends_with("We run a network."));
        assert!(found["risk_factors"].starts_with("Risk Factors Demand may fall."));
        assert!(found["risk_factors"].ends_with("Demand may fall."));
        assert!(found["mdna"].ends_with("Sales rose."));
    }

    /// Microsoft's report for 2016 and Texas Instruments' for 2015 write "I TEM 9B. OTHER
    /// INFORMATION" after their controls, which ran on over it to Part III. A found section
    /// ends at such a heading in every report cut by its headings, also in one that lacks
    /// no section.
    #[test]
    fn a_found_section_ends_at_a_broken_heading_after_it() {
        let page = format!(
            "<p>Item 1. Business</p><p>{}</p><p>Item 1A. Risk Factors</p><p>{}</p>\
             <p>Item 3. Legal Proceedings</p><p>{}</p>\
             <p>Item 7. Management's Discussion and Analysis</p><p>{}</p>\
             <p>Item 9A. Controls and Procedures</p><p>{}</p>\
             <p>I TEM 9B. OTHER INFORMATION Not applicable.</p>\
             <p>PART III Item 10. Directors</p><p>{}</p>",
            "We make chips. ".repeat(40),
            "Demand may fall. ".repeat(40),
            "We are a party to claims. ".repeat(30),
            "Sales rose. ".repeat(60),
            "No material weakness was identified. ".repeat(20),
            "Our directors are elected every year. ".repeat(20),
        );
        let found = sections(&page, 6_000);
        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            ["business", "controls", "legal", "mdna", "risk_factors"]
        );
        assert!(found["controls"].starts_with("Controls and Procedures No material"));
        assert!(found["controls"].ends_with("No material weakness was identified."));
    }

    /// Honeywell's report for 2010 is read by its loose headings, and its business was left
    /// out for its title, "B usiness". Such a report is read again too, with the headings
    /// the loose reading found.
    #[test]
    fn a_report_read_by_loose_headings_is_read_again_too() {
        let page = format!(
            "<p>P ART I. Item 1. B usiness</p><p>{}</p><p>I tem 1A. Risk Factors</p><p>{}</p>\
             <p>I tem 1B. Unresolved Staff Comments</p><p>None.</p>",
            "We make thermostats. ".repeat(40),
            "Demand may fall. ".repeat(40),
        );
        let text = plain_text(&page);
        assert!(under_headings(&text, &headings(&text, &HEADING), false).is_empty());
        let found = sections(&page, 6_000);
        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            ["business", "risk_factors"]
        );
        assert!(found["business"].starts_with("B usiness We make thermostats."));
        assert!(found["business"].ends_with("We make thermostats."));
        assert!(found["risk_factors"].ends_with("Demand may fall."));
    }

    /// A report with a number at the foot of each page and an index of its items on the
    /// last one: the pages as plain text, and the foot of each.
    fn paged(pages: &[String], foot: impl Fn(usize) -> String) -> String {
        let pages = pages.iter().enumerate();
        let pages: Vec<String> = pages
            .map(|(k, page)| format!("{page} {}", foot(k + 1)))
            .collect();
        pages.join(" ")
    }

    /// Twenty-four pages as McDonald's lays them out: no item heads a section, each title
    /// does, and the index on the last page lists the pages after each item.
    fn indexed_report(discussion: &str) -> String {
        let fill = |words: &str, times: usize| format!("{words} ").repeat(times);
        let mut pages: Vec<String> = (1..=24)
            .map(|_| fill("Amounts are in millions.", 25))
            .collect();
        pages[0] = "ACME CORPORATION Annual Report on Form 10-K".to_string();
        pages[1] =
            "Contents Business 3 Risk Factors 5 Legal Proceedings 9 Management's Discussion \
                    and Analysis 10 Controls and Procedures 22"
                .to_string();
        pages[2] = format!("BUSINESS SUMMARY {}", fill("We make widgets.", 40));
        pages[3] = fill("We also repair them.", 40);
        pages[4] = format!("RISK FACTORS {}", fill("Demand may fall.", 40));
        for page in &mut pages[5..8] {
            *page = fill("Costs may rise, as in Note 7 and in $ 7 of fees.", 20);
        }
        pages[8] = format!(
            "PROPERTIES We own a plant. LEGAL PROCEEDINGS {} MINE SAFETY DISCLOSURES Not \
             applicable. {}",
            fill("We are a party to claims.", 30),
            fill("Our officers are listed here.", 20)
        );
        pages[9] = format!("{discussion} {}", fill("Sales rose.", 60));
        pages[21] = format!(
            "Controls and Procedures {} OTHER MATTERS {}",
            fill("An evaluation was conducted.", 30),
            fill("Nothing else is reported.", 10)
        );
        pages[22] = fill("Exhibit: Amended and Restated Credit Agreement.", 20);
        pages[23] = "Form 10-K Cross-Reference Index Page reference Part I Item 1 Business Pages \
                     3-4 Item 1A Risk Factors Pages 5-8 Item 1B Unresolved Staff Comments Not \
                     applicable Item 2 Properties Page 9 Item 3 Legal Proceedings Page 9 Item 4 \
                     Mine Safety Disclosures Page 9 Part II Item 5 Market for Common Equity Page \
                     15 Item 6 [Reserved] Not applicable Item 7 Management\u{2019}s Discussion and \
                     Analysis Pages 3, 10-15 Item 7A Market Risk Page 14 Item 8 Financial \
                     Statements Pages 16-21 Item 9 Changes in Accountants Not applicable Item 9A \
                     Controls and Procedures Page 22 Item 9B Other Information Not applicable Item \
                     15 Exhibits and Schedules Pages 16-21, 23 Item 16 Summary Not applicable \
                     Signatures Page 25 (a) Filed no later than 120 days after December 31, 2025."
            .to_string();
        paged(&pages, |page| {
            format!("Acme Corporation 2025 Annual Report {page}")
        })
    }

    /// A report with a cross-reference index in place of item headings, as McDonald's has
    /// filed since 2019 and Intel since 2017: the sections are those on the pages the index
    /// names, from the title that heads each.
    #[test]
    fn a_report_with_an_index_of_its_items_is_cut_by_its_pages() {
        let report = indexed_report("MANAGEMENT'S DISCUSSION AND ANALYSIS");
        let found = sections(&report, 6_000);
        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            ["business", "controls", "legal", "mdna", "risk_factors"]
        );
        // The first numbered page comes after the cover and the contents, which name every
        // title: the section starts at the title in capitals, and ends with its last page.
        assert!(found["business"].starts_with("BUSINESS SUMMARY We make widgets."));
        assert!(
            found["business"].ends_with("We also repair them. Acme Corporation 2025 Annual Report")
        );
        // The numbers in the text ("Note 7", "$ 7") are not taken for page numbers.
        assert!(found["risk_factors"].starts_with("RISK FACTORS Demand may fall."));
        assert!(found["risk_factors"].ends_with("Acme Corporation 2025 Annual Report"));
        assert!(!found["risk_factors"].contains("PROPERTIES"));
        // A page shared by several items: the section runs from its title to the next.
        assert!(found["legal"].starts_with("LEGAL PROCEEDINGS We are a party to claims."));
        assert!(found["legal"].ends_with("We are a party to claims."));
        // Of the pages listed for an item, the longest run is where it stands.
        assert!(found["mdna"].starts_with("MANAGEMENT'S DISCUSSION AND ANALYSIS Sales rose."));
        // An item with one page listed ends before the next page the index lists for any
        // item: the exhibits on the page after are not part of it.
        assert!(found["controls"].starts_with("Controls and Procedures An evaluation"));
        assert!(found["controls"].contains("Nothing else is reported."));
        assert!(!found["controls"].contains("Restated"));
    }

    /// The index names a page, not the place on it: where the item's title does not head a
    /// section there, the section is left out. The others are found as before.
    #[test]
    fn an_item_whose_title_does_not_head_its_page_is_left_out() {
        let named = "Results are discussed here; see \u{201c}Management's Discussion and \
                     Analysis\u{201d} in our proxy statement and in Management's Discussion and \
                     Analysis elsewhere.";
        let found = sections(&indexed_report(named), 6_000);
        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            ["business", "controls", "legal", "risk_factors"]
        );
    }

    /// The index as Honeywell has laid it out since 2021: each item's pages stand before
    /// it, the number of a page is on the left of one foot and the right of the next, and
    /// Item 1 is called by the company's name.
    #[test]
    fn an_index_may_list_the_pages_before_each_item() {
        let fill = |words: &str, times: usize| format!("{words} ").repeat(times);
        let mut pages: Vec<String> = (1..=24)
            .map(|_| fill("Amounts are in millions.", 25))
            .collect();
        pages[1] = format!(
            "TABLE OF CONTENTS ABOUT ACME {}",
            fill("We make widgets.", 40)
        );
        pages[4] = format!(
            "TABLE OF CONTENTS RISK FACTORS {}",
            fill("Demand may fall.", 40)
        );
        pages[8] = format!(
            "UNRESOLVED STAFF COMMENTS None. LEGAL PROCEEDINGS {} MINE SAFETY DISCLOSURES None. {}",
            fill("We are a party to claims.", 30),
            fill("Our officers are listed here.", 20)
        );
        pages[9] = format!(
            "MANAGEMENT'S DISCUSSION AND ANALYSIS {}",
            fill("Sales rose.", 60)
        );
        pages[21] = format!(
            "CONTROLS AND PROCEDURES {}",
            fill("We evaluated our controls.", 30)
        );
        pages[23] = "FORM 10-K CROSS-REFERENCE INDEX Page(s) PART I 2 ITEM 1 About Acme 9 \
                     Information About our Executive Officers 5 ITEM 1A. Risk Factors 9 ITEM 1B. \
                     Unresolved Staff Comments 9 ITEM 2 Properties 9 ITEM 3 Legal Proceedings 9 \
                     ITEM 4 Mine Safety Disclosures PART II. 16 ITEM 5 Market for Common Equity \
                     ITEM 6 [Reserved] 10 - 15 , 17 - 18 ITEM 7 Management\u{2019}s Discussion and \
                     Analysis 16 ITEM 7A. Market Risks 19 ITEM 8 Financial Statements 22 ITEM 9 \
                     Changes in Accountants 22 ITEM 9A. Controls and Procedures 23 ITEM 9B. Other \
                     Information 23 ITEM 15 Exhibits ITEM 16 Summary"
            .to_string();
        let report = paged(&pages, |page| match page % 2 {
            0 => format!("{page} Acme International Inc."),
            _ => format!("Acme International Inc. {page}"),
        });
        let found = sections(&report, 6_000);
        assert!(found["business"].starts_with("ABOUT ACME We make widgets."));
        // One page is listed for the risk factors: they run to the page before the next
        // page the index lists, which is where the legal proceedings are.
        assert!(found["risk_factors"].starts_with("RISK FACTORS Demand may fall."));
        assert!(found["risk_factors"].ends_with("Amounts are in millions."));
        assert!(!found["risk_factors"].contains("UNRESOLVED"));
        assert!(found["legal"].starts_with("LEGAL PROCEEDINGS We are a party to claims."));
        assert!(found["legal"].ends_with("We are a party to claims."));
        assert!(found["mdna"].starts_with("MANAGEMENT'S DISCUSSION AND ANALYSIS Sales rose."));
        assert!(found["controls"].starts_with("CONTROLS AND PROCEDURES We evaluated"));
    }

    /// What an index lists, in both layouts, and what it does not: a rule of Regulation
    /// S-K is no item, and a date after the last item is no page.
    #[test]
    fn an_index_lists_each_item_with_its_title_and_pages() {
        let items = "Item 1. Business: General development of business Pages 3 - 9 , 20 \
                     Description of business Pages 3 - 36 , 63 - 64 Item 1A. Risk Factors Pages \
                     48 - 62 Item 1B. Unresolved Staff Comments None Item 2. Properties Pages 14 , \
                     66 Item 3. Legal Proceedings Pages 108 - 111 Item 4. Mine Safety Disclosures \
                     None Item 5. Market Pages 11 , 66 - 67 Item 6. [Reserved] Item 7. \
                     Management's Discussion and Analysis: Liquidity Pages 5 - 6 , 42 - 44 Results \
                     of operations Pages 5 - 6 , 21 - 42 Item 7A. Market Risk Pages 64 - 65 Item \
                     8. Financial Statements Pages 70 - 114 Item 9A. Controls and Procedures Page \
                     115 Item 9B. Other Information Disclosure pursuant to Section 13(r) Page 69 \
                     Item 15. Exhibits Pages 70 - 114 , 116 - 120 Item 16. Form 10-K Summary None";
        let text = format!(
            "Portions are omitted pursuant to Item 601(a)(5) of Regulation S-K. Form 10-K \
             Cross-Reference Index {items} Signatures Page 122 (a) Incorporated by reference to \
             the proxy statement, to be filed within 120 days of December 30, 2023."
        );
        let (place, listed) = index(&text).unwrap();
        assert!(text[place].starts_with("Item 1. Business"));
        let entry = |item: &str| listed.iter().find(|entry| entry.item == item).unwrap();
        assert_eq!(listed.len(), 15);
        assert_eq!(
            (entry("1").title.as_str(), entry("1").pages()),
            ("Business", Some((3, 36)))
        );
        assert_eq!(entry("1a").pages, [(48, 62)]);
        assert_eq!(entry("2").pages(), Some((14, 14)));
        assert_eq!(entry("7").pages(), Some((21, 42)));
        assert_eq!(entry("9b").pages, [(69, 69)]);
        assert_eq!(entry("16").pages, [(122, 122)]);
        assert!(index("Item 1. Business. Item 1A. Risk Factors. Item 7. Discussion.").is_none());
    }

    /// A sheet for a person marks the words an item is searched by, where they stand.
    #[test]
    fn the_words_an_item_is_searched_by_are_found_where_they_stand() {
        let text = "The SEC issued a formal order. Our sec filings are current. \
                    Prior periods were restated.";
        let found = |item: &str| -> Vec<&str> {
            let words = trigger_words(item, text);
            words.into_iter().map(|at| &text[at]).collect()
        };
        assert_eq!(found("sec investigation"), ["SEC"]);
        assert_eq!(found("restatement"), ["restated"]);
        assert!(found("going concern").is_empty() && found("pricing power").is_empty());
        assert_eq!(SEARCHED_FOR.len(), TRIGGERS.len());
    }
}
