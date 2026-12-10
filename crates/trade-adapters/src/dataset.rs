//! A point-in-time market file (what `FixtureMarket` reads) built from annual and quarterly
//! reports as they were filed and from daily prices.
//!
//! The rules that keep anything from reaching a date before it was public:
//! - a report counts from the first close after the SEC accepted it (`public_from`), and
//!   holds what that filing said: this year's figures and last year's side by side, never
//!   a later restatement. Between annual reports, a 10-Q carries the figures on: the four
//!   quarters to its end and its last day, beside the same quarter a year before;
//! - market value is on every price row: that day's close times the shares in the latest
//!   report filed by then, both on today's share basis, so valuation moves with the price;
//! - returns and momentum use the dividend-adjusted close, and nothing else does, because
//!   that adjustment lowers old prices by dividends paid later;
//! - a text counts from its report's first close, as its figures do.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};
use trade_core::day_number;

use crate::sec::{
    FilingEvent, Hosts, Items, Kept, PeriodicFiling, SOURCE_10K, SecClient, Statement, Trailing,
    a_year_before, annual_filings, filing_events, quarterly_filings, statement, trailing,
};
use crate::yahoo::{PriceHistory, fetch_prices};

const MONTH: usize = 21; // trading days
const YEAR: usize = 252;
const TAX_RATE: f64 = 0.21;

/// Registrants a company filed its annual reports under before it reorganized under a new
/// one, by ticker. The SEC's ticker list names only the newest registrant, so without these
/// the earlier years would be missing, or all of them for a registrant that has not filed a
/// 10-K yet. Written by hand; a report taken from one is noted with the registrant's name.
pub const PREDECESSORS: [(&str, u64); 4] = [
    ("DIS", 1_001_039),   // The Walt Disney Company before the 2019 Fox deal
    ("GOOGL", 1_288_776), // Google Inc. before Alphabet (2015)
    ("MDT", 64_670),      // Medtronic, Inc. before Medtronic plc (2015)
    ("XOM", 34_088),      // Exxon Mobil Corporation before ExxonMobil Holdings (2026)
];

/// One 10-Q: when it was filed, what the company had stated by then (see [`trailing`]), the
/// shares it had a year before, and the last 10-K before it with what that states.
#[derive(Debug, Clone)]
pub struct Quarter {
    pub filing: PeriodicFiling,
    pub stated: Statement,
    pub shares_before: Option<(f64, String)>,
    pub annual: (PeriodicFiling, Statement),
}

/// One 10-K: when it was filed, what it states, and the sections the specialists read.
#[derive(Debug, Clone)]
pub struct Report {
    pub filing: PeriodicFiling,
    pub stated: Statement,
    pub texts: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct Company {
    pub ticker: String,
    pub name: String,
    /// The sector the factors are compared within; see [`sector`].
    pub industry: String,
    /// The SEC's four-digit industry code and its description, kept for the record.
    pub sic: u32,
    pub sic_description: String,
    pub prices: PriceHistory,
    /// Oldest first.
    pub reports: Vec<Report>,
    /// The 10-Qs that carry the figures on between them, oldest first.
    pub quarters: Vec<Quarter>,
    /// What could not be fetched, such as a report's text.
    pub notes: Vec<String>,
    /// Late-filing notices and 8-Ks about the auditor or restated accounts, oldest first.
    pub events: Vec<FilingEvent>,
}

/// `market` is the market file; `run` says which dates to rebalance on and what every
/// number rests on.
pub struct Dataset {
    pub market: Value,
    pub run: Value,
}

/// Where the data comes from: the SEC for annual reports and Yahoo for prices. Every answer
/// is cached under `raw`, so a rerun fetches only what is new.
///
/// Some answers change over time: the SEC's list of tickers, a company's facts and its
/// latest filings, and prices. Sources that are [asking again](Sources::asking_again) ask
/// for those whatever is kept. An answer kept before is never deleted first: a new answer
/// takes its place, and where asking fails the kept one is used and
/// [said](Sources::not_refreshed). The text of a 10-K never changes and is not asked for
/// again.
pub struct Sources {
    sec: SecClient,
    raw: PathBuf,
    again: bool,
    /// By the name of the kept answer: why it was not refreshed.
    stale: Mutex<BTreeMap<String, String>>,
}

impl Sources {
    /// `sec_contact` is what the SEC should see as the User-Agent; see [`SecClient`].
    pub fn new(raw: impl Into<PathBuf>, sec_contact: Option<String>) -> Result<Self, String> {
        let raw = raw.into();
        Ok(Self {
            sec: SecClient::new(raw.join("sec"), sec_contact)?,
            raw,
            again: false,
            stale: Mutex::new(BTreeMap::new()),
        })
    }

    /// Ask again for what changes over time, or not.
    pub fn asking_again(mut self, again: bool) -> Self {
        self.again = again;
        self
    }

    /// Ask `hosts` in place of the SEC and Yahoo.
    pub fn at(mut self, hosts: Hosts) -> Self {
        self.sec.hosts = hosts;
        self
    }

    /// The kept answers that were asked for again in vain and used as they were, by name,
    /// each with why.
    pub fn not_refreshed(&self) -> BTreeMap<String, String> {
        let stale = self.stale.lock().unwrap_or_else(PoisonError::into_inner);
        stale.clone()
    }

    fn note(&self, name: &str, stale: Option<String>) {
        if let Some(why) = stale {
            let mut all = self.stale.lock().unwrap_or_else(PoisonError::into_inner);
            all.insert(name.to_string(), why);
        }
    }

    /// An answer of the SEC that changes over time, kept as `name`.
    async fn changing(&self, url: &str, name: &str) -> Result<Value, String> {
        if !self.again {
            return self.sec.json(url, name).await;
        }
        let (value, stale) = self.sec.json_again(url, name).await?;
        self.note(name, stale);
        Ok(value)
    }

    /// The SEC's number for every ticker it lists.
    pub async fn listed(&self) -> Result<BTreeMap<String, u64>, String> {
        let url = format!("{}/files/company_tickers.json", self.sec.hosts.sec);
        let rows = self.changing(&url, "company_tickers.json").await?;
        let rows = rows.as_object().ok_or("bad_json:company_tickers")?;
        Ok(rows
            .values()
            .filter_map(|row| {
                Some((
                    row["ticker"].as_str()?.to_uppercase(),
                    row["cik_str"].as_u64()?,
                ))
            })
            .collect())
    }

    pub async fn prices(
        &self,
        ticker: &str,
        since: &str,
        until: &str,
    ) -> Result<PriceHistory, String> {
        let asked = (&self.sec.http, &self.sec.hosts);
        let kept = if self.again {
            Kept::AskAgain
        } else {
            Kept::Use
        };
        let (prices, stale) = fetch_prices(asked, &self.raw, ticker, (since, until), kept).await?;
        self.note(&format!("{ticker}-prices-{since}-{until}.json"), stale);
        Ok(prices)
    }

    /// One registrant's XBRL facts and its pages of filings back to `since`, cached under
    /// `name`.
    async fn registrant(
        &self,
        name: &str,
        cik: u64,
        since: &str,
    ) -> Result<(Value, Vec<Value>), String> {
        let api = &self.sec.hosts.sec_data;
        let facts_url = format!("{api}/api/xbrl/companyfacts/CIK{cik:010}.json");
        let facts = (self.changing(&facts_url, &format!("{name}-facts.json"))).await?;
        Ok((facts, self.filing_pages(name, cik, since).await?))
    }

    /// The pages of one registrant's filings back to `since`, cached under `name`.
    async fn filing_pages(&self, name: &str, cik: u64, since: &str) -> Result<Vec<Value>, String> {
        let (sec, api) = (&self.sec, &self.sec.hosts.sec_data);
        let submissions_url = format!("{api}/submissions/CIK{cik:010}.json");
        let newest = (self.changing(&submissions_url, &format!("{name}-submissions.json"))).await?;
        // The first page holds the latest thousand filings; older ones are on pages it names,
        // which do not change.
        let mut pages = vec![newest.clone()];
        for older in newest
            .pointer("/filings/files")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let (Some(name), Some(to)) = (older["name"].as_str(), older["filingTo"].as_str())
                && to >= since
            {
                pages.push(sec.json(&format!("{api}/submissions/{name}"), name).await?);
            }
        }
        Ok(pages)
    }

    /// The text of the 10-K `accession` and of the same company's 10-K some years away to
    /// hold against it (see [`control_for`]), as rows of the market file's `filings`, with
    /// what was read. Nothing else is fetched: no prices and no figures. This is for
    /// measuring how a reader reads reports of companies the strategy does not trade.
    pub async fn texts(
        &self,
        cik: u64,
        accession: &str,
        section_chars: usize,
    ) -> Result<(Value, Vec<Value>), String> {
        let pages = (self.filing_pages(&format!("filer-{cik}"), cik, TEXTS_SINCE)).await?;
        let filings = annual_filings(&pages);
        let event = (filings.iter().find(|f| f.accession == accession))
            .ok_or_else(|| format!("not_an_annual_report_of_this_company:{accession}"))?;
        // A company no longer listed has no ticker: its SEC number names it.
        let ticker = (pages[0].pointer("/tickers/0").and_then(Value::as_str))
            .map_or_else(|| format!("CIK{cik}"), str::to_string);
        let (mut read, mut rows) = (Vec::new(), Vec::new());
        for (role, filing) in [
            ("event", Some(event)),
            ("control", control_for(&filings, event)),
        ] {
            let Some(filing) = filing else { continue };
            let texts = (self.sec.report_sections(cik, filing, section_chars)).await?;
            read.push(json!({
                "role": role, "accession": filing.accession, "period": filing.period,
                "filed": filing.filed, "sections": texts.keys().collect::<Vec<_>>(),
            }));
            rows.extend(
                texts
                    .iter()
                    .map(|(section, content)| text_row(&ticker, filing, section, content)),
            );
        }
        let about =
            json!({"cik": cik, "name": pages[0]["name"], "ticker": ticker, "reports": read});
        Ok((about, rows))
    }

    /// A company's prices and its 10-Ks from `since` to `until`, with the text of the 10-Ks
    /// for periods from `text_since`. `section_chars` is the length each text section is
    /// cut to. Years before the company's present registrant filed its first 10-K come from
    /// the registrants it succeeded ([`PREDECESSORS`]).
    pub async fn company(
        &self,
        ticker: &str,
        cik: u64,
        (since, text_since, until): (&str, &str, &str),
        section_chars: usize,
    ) -> Result<Company, String> {
        let prices = self.prices(ticker, since, until).await?;
        let (facts, pages) = self.registrant(ticker, cik, since).await?;
        let mut earlier = Vec::new();
        for &(_, old) in PREDECESSORS.iter().filter(|(t, _)| *t == ticker) {
            let name = format!("{ticker}-{old}");
            earlier.push((old, self.registrant(&name, old, since).await?));
        }
        let code = |page: &Value| page["sic"].as_str().and_then(|code| code.parse().ok());
        let newest = &pages[0];
        let sic = (code(newest))
            .or_else(|| earlier.iter().find_map(|(_, (_, pages))| code(&pages[0])))
            .unwrap_or(0);
        let mut company = Company {
            ticker: ticker.into(),
            name: newest["name"].as_str().unwrap_or(ticker).into(),
            industry: sector(sic).into(),
            sic,
            sic_description: newest["sicDescription"].as_str().unwrap_or("").into(),
            prices,
            reports: Vec::new(),
            quarters: Vec::new(),
            notes: Vec::new(),
            // Nothing filed after the last day of data, as for the reports.
            events: (filing_events(&pages).into_iter())
                .chain(earlier.iter().flat_map(|(_, (_, old))| filing_events(old)))
                .filter(|e| e.filed.as_str() <= until)
                .collect(),
        };
        // A predecessor's reports count only for years before this registrant's first: after
        // a reorganization the old company may go on filing as a subsidiary, with other
        // figures.
        let mut filed: Vec<(u64, &Value, PeriodicFiling)> = annual_filings(&pages)
            .into_iter()
            .map(|filing| (cik, &facts, filing))
            .collect();
        let first = filed.first().map(|(_, _, filing)| filing.period.clone());
        for (old, (old_facts, old_pages)) in &earlier {
            let before = |f: &PeriodicFiling| first.as_ref().is_none_or(|p| f.period < *p);
            let kept: Vec<PeriodicFiling> = annual_filings(old_pages)
                .into_iter()
                .filter(before)
                .collect();
            // Those that end before the data does are read for the quarters after them, and
            // left out of the reports below.
            let used: Vec<&PeriodicFiling> =
                kept.iter().filter(|f| f.period.as_str() >= since).collect();
            if let (Some(from), Some(to)) = (used.first(), used.last()) {
                company.notes.push(format!(
                    "FY{} to FY{}: reports of the predecessor {} (CIK {old})",
                    &from.period[..4],
                    &to.period[..4],
                    old_pages[0]["name"].as_str().unwrap_or("?"),
                ));
            }
            filed.extend(kept.into_iter().map(|filing| (*old, old_facts, filing)));
        }
        filed.sort_by(|a, b| a.2.filed.cmp(&b.2.filed));
        let mut quarterly: Vec<(&Value, PeriodicFiling)> = (quarterly_filings(&pages).into_iter())
            .map(|filing| (&facts, filing))
            .collect();
        let first = quarterly.first().map(|(_, filing)| filing.period.clone());
        for (_, (old_facts, old_pages)) in &earlier {
            let before = |f: &PeriodicFiling| first.as_ref().is_none_or(|p| f.period < *p);
            let kept = quarterly_filings(old_pages).into_iter().filter(before);
            quarterly.extend(kept.map(|filing| (old_facts, filing)));
        }
        quarterly.sort_by(|a, b| a.1.filed.cmp(&b.1.filed));
        company.quarters = quarters(&filed, &quarterly, (since, until), &mut company.notes);
        // Nothing filed after the last day of data: what the SEC answered today lists later
        // reports too, and with `--as-of` in the past those are the future.
        for (filer, facts, filing) in filed {
            if filing.period.as_str() < since || filing.filed.as_str() > until {
                continue;
            }
            let texts = if filing.period.as_str() < text_since {
                Ok(BTreeMap::new())
            } else {
                self.sec
                    .report_sections(filer, &filing, section_chars)
                    .await
            };
            let texts = match texts {
                Ok(texts) => texts,
                // The SEC refusing us is not one report's problem: stop.
                Err(why) if why.starts_with("refused:") => return Err(why),
                Err(why) => {
                    let year = &filing.period[..4];
                    company
                        .notes
                        .push(format!("FY{year}: text not read ({why})"));
                    BTreeMap::new()
                }
            };
            company.reports.push(Report {
                stated: statement(facts, &filing),
                filing,
                texts,
            });
        }
        Ok(company)
    }
}

/// The 10-Qs of `quarterly` that can carry the figures on: ended from `since` and filed by
/// `until`, each with the fiscal year before it among the 10-Ks of `annual` and the 10-Q for
/// the same quarter a year before. How many could not, and why, is said in `notes`.
fn quarters(
    annual: &[(u64, &Value, PeriodicFiling)],
    quarterly: &[(&Value, PeriodicFiling)],
    (since, until): (&str, &str),
    notes: &mut Vec<String>,
) -> Vec<Quarter> {
    let (mut out, mut alone, mut short) = (Vec::new(), 0, 0);
    for (facts, filing) in quarterly {
        if filing.period.as_str() < since || filing.filed.as_str() > until {
            continue;
        }
        let ended = day_number(&filing.period);
        let year = (annual.iter())
            .filter(|(_, _, y)| (80..=290).contains(&(ended - day_number(&y.period))))
            .max_by(|a, b| a.2.period.cmp(&b.2.period));
        let before = day_number(&a_year_before(&filing.period));
        let ago = (quarterly.iter()).find(|(_, f)| (day_number(&f.period) - before).abs() <= 15);
        let (Some((_, year_facts, year)), Some((ago_facts, ago))) = (year, ago) else {
            alone += 1;
            continue;
        };
        let stated_then = statement(year_facts, year);
        let found = trailing(
            (facts, filing),
            ((year_facts, year), &stated_then),
            (ago_facts, ago),
        );
        match found {
            Some(Trailing {
                stated,
                shares_before,
            }) => out.push(Quarter {
                filing: filing.clone(),
                stated,
                shares_before,
                annual: (year.clone(), stated_then),
            }),
            None => short += 1,
        }
    }
    let reports = |n: usize| format!("{n} quarterly report{}", if n == 1 { "" } else { "s" });
    if alone > 0 {
        notes.push(format!(
            "{} not used: no 10-K just before, or no 10-Q for the same quarter a year before",
            reports(alone)
        ));
    }
    if short > 0 {
        notes.push(format!(
            "{} not used: revenue, net income, operating cash flow, assets or equity are not \
             tagged",
            reports(short)
        ));
    }
    out
}

/// Fama and French's five industries, by four-digit SIC code; a code in no range is
/// "Other". Transcribed from the industry definitions of Kenneth French's data library
/// (Siccodes5). The factors are standardized within these groups: with about 50 companies
/// each holds about ten, while the SEC's own descriptions would split them into dozens of
/// groups of one or two.
#[rustfmt::skip]
const FAMA_FRENCH_5: [(&str, &[(u32, u32)]); 4] = [
    ("Consumer", &[(100, 999), (2000, 2399), (2700, 2749), (2770, 2799), (3100, 3199),
                   (3940, 3989), (2500, 2519), (2590, 2599), (3630, 3659), (3710, 3711),
                   (3714, 3714), (3716, 3716), (3750, 3751), (3792, 3792), (3900, 3939),
                   (3990, 3999), (5000, 5999), (7200, 7299), (7600, 7699)]),
    ("Manufacturing", &[(2520, 2589), (2600, 2699), (2750, 2769), (2800, 2829), (2840, 2899),
                        (3000, 3099), (3200, 3569), (3580, 3621), (3623, 3629), (3700, 3709),
                        (3712, 3713), (3715, 3715), (3717, 3749), (3752, 3791), (3793, 3799),
                        (3860, 3899), (1200, 1399), (2900, 2999), (4900, 4949)]),
    ("HighTech", &[(3570, 3579), (3622, 3622), (3660, 3692), (3694, 3699), (3810, 3839),
                   (7370, 7379), (7391, 7391), (8730, 8734), (4800, 4899)]),
    ("Health", &[(2830, 2839), (3693, 3693), (3840, 3859), (8000, 8099)]),
];

/// The Fama-French five-industry group of a SIC code.
pub fn sector(sic: u32) -> &'static str {
    FAMA_FRENCH_5
        .iter()
        .find(|(_, ranges)| {
            ranges
                .iter()
                .any(|(low, high)| (*low..=*high).contains(&sic))
        })
        .map_or("Other", |(name, _)| *name)
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / (values.len() as f64)
}

/// `a / b`, or 1 (no change) when either side is missing or `b` is zero.
fn ratio(a: Option<f64>, b: Option<f64>) -> f64 {
    match (a, b) {
        (Some(a), Some(b)) if b != 0.0 => a / b,
        _ => 1.0,
    }
}

/// How the stock moved with the benchmark over the three years before `date`, from monthly
/// returns; 1 with under a year of them.
fn beta(stock: &PriceHistory, benchmark: &PriceHistory, date: &str) -> f64 {
    // The last close of each month up to the date.
    let monthly = |history: &PriceHistory| -> BTreeMap<String, f64> {
        let known = history.days.iter().filter(|d| d.date.as_str() <= date);
        known
            .map(|d| (d.date[..7].to_string(), d.adj_close))
            .collect()
    };
    let (stock, benchmark) = (monthly(stock), monthly(benchmark));
    let months: Vec<&String> = stock
        .keys()
        .filter(|m| benchmark.contains_key(*m))
        .collect();
    let moves: Vec<(f64, f64)> = months[months.len().saturating_sub(37)..]
        .windows(2)
        .map(|w| {
            let change = |prices: &BTreeMap<String, f64>| prices[w[1]] / prices[w[0]] - 1.0;
            (change(&stock), change(&benchmark))
        })
        .collect();
    if moves.len() < 12 {
        return 1.0;
    }
    let (own, market): (Vec<f64>, Vec<f64>) = moves.iter().copied().unzip();
    let (own_mean, market_mean) = (mean(&own), mean(&market));
    let together: f64 = moves
        .iter()
        .map(|(s, b)| (s - own_mean) * (b - market_mean))
        .sum();
    let spread: f64 = market.iter().map(|b| (b - market_mean).powi(2)).sum();
    if spread > 0.0 { together / spread } else { 1.0 }
}

/// One annual record, and what the price rows need from it.
struct Record {
    row: Value,
    /// The first day whose close may use it: see [`PeriodicFiling::public_from`].
    public: String,
    period: String,
    shares: f64,
    debt: f64,
    cash: f64,
}

/// The Beneish M-score of a 10-K, or `None` when net income, operating cash flow or
/// assets are not stated: eight ratios, each of this year to last year as the same report
/// prints them, and 1 (no change) when either year does not state what it needs. A
/// placeholder is never put in, so a gross profit taken as all of revenue, or current
/// assets taken as 40% of the total, moves no ratio.
fn m_score(stated: &Statement) -> Option<f64> {
    let this = |item: &str| stated.this.get(item).copied();
    let last = |item: &str| stated.last.get(item).copied();
    let (net_income, cfo) = (this("net_income")?, this("cfo")?);
    let total_assets = this("total_assets")?;
    let year_of = |items: &'_ Items| {
        let get = |item: &str| items.get(item).copied();
        let per_sale = move |item: &str| Some(get(item)? / get("revenue").filter(|r| *r != 0.0)?);
        let gross = get("gross_profit").or_else(|| Some(get("revenue")? - get("cost_of_revenue")?));
        let margin = gross
            .zip(get("revenue").filter(|r| *r != 0.0))
            .map(|(g, r)| g / r);
        // The share of assets that is neither current nor plant: what may be capitalised.
        let soft = match (get("current_assets"), get("ppe"), get("total_assets")) {
            (Some(current), Some(plant), Some(all)) if all != 0.0 => {
                Some(1.0 - (current + plant) / all)
            }
            _ => None,
        };
        let wear = match (get("depreciation"), get("ppe")) {
            (Some(dep), Some(plant)) if dep + plant != 0.0 => Some(dep / (dep + plant)),
            _ => None,
        };
        let owed = match (get("total_liabilities"), get("total_assets")) {
            (Some(owed), Some(all)) if all != 0.0 => Some(owed / all),
            _ => None,
        };
        (
            per_sale("receivables"),
            margin,
            soft,
            get("revenue"),
            wear,
            per_sale("sga"),
            owed,
        )
    };
    // Liabilities derived from assets less equity are a figure, not a placeholder, and are
    // derived the same way for both years.
    let mut this_year = stated.this.clone();
    if let (None, Some(equity)) = (this("total_liabilities"), this("equity")) {
        this_year.insert("total_liabilities", total_assets - equity);
    }
    let mut last_year = stated.last.clone();
    if let (None, Some(all), Some(equity)) = (
        last("total_liabilities"),
        last("total_assets"),
        last("equity"),
    ) {
        last_year.insert("total_liabilities", all - equity);
    }
    let (dsr, gm, aq, sales, dep, sga, lev) = year_of(&this_year);
    let (dsr0, gm0, aq0, sales0, dep0, sga0, lev0) = year_of(&last_year);
    Some(
        -4.84
            + 0.92 * ratio(dsr, dsr0)
            + 0.528 * ratio(gm0, gm)
            + 0.404 * ratio(aq, aq0)
            + 0.892 * ratio(sales, sales0)
            + 0.115 * ratio(dep0, dep)
            - 0.172 * ratio(sga, sga0)
            + 4.679 * (net_income - cfo) / total_assets
            - 0.327 * ratio(lev, lev0),
    )
}

/// What a report's figures are set beside, beyond what it states itself.
struct Beside {
    /// The shares a year before, on today's share basis.
    shares: Option<f64>,
    /// Revenue three years before.
    revenue: Option<f64>,
    /// The M-score of the last fiscal year, and the 10-K it is worked out from.
    m_score: f64,
    m_score_from: String,
}

/// The financial record of `company.reports[k]`; see [`record`].
fn annual_record(
    company: &Company,
    k: usize,
    benchmark: &PriceHistory,
    notes: &mut BTreeSet<String>,
) -> Option<Record> {
    let (report, prices) = (&company.reports[k], &company.prices);
    let shares = k.checked_sub(1).and_then(|p| {
        let previous = &company.reports[p].stated;
        Some(previous.shares? * prices.split_factor(&previous.share_date))
    });
    let three_back = (report.filing.period[..4].parse::<i32>().unwrap_or(0) - 3).to_string();
    let beside = Beside {
        shares,
        revenue: (company.reports.iter())
            .find(|r| r.filing.period.starts_with(&three_back))
            .and_then(|r| r.stated.this.get("revenue").copied()),
        m_score: m_score(&report.stated).unwrap_or_default(),
        m_score_from: report.filing.accession.clone(),
    };
    let label = format!("FY{}", &report.filing.period[..4]);
    let report = ("10-K", &report.filing, &report.stated, label.as_str());
    record(company, report, beside, benchmark, notes)
}

/// The financial record of a 10-Q of `company`; see [`record`]. The M-score is the last
/// fiscal year's: it was estimated on whole years set beside each other.
fn quarterly_record(
    company: &Company,
    quarter: &Quarter,
    benchmark: &PriceHistory,
    notes: &mut BTreeSet<String>,
) -> Option<Record> {
    let (filing, prices) = (&quarter.filing, &company.prices);
    let (year, annual) = &quarter.annual;
    let revenue = |stated: &Statement| stated.this.get("revenue").copied();
    let three_back = day_number(&a_year_before(&a_year_before(&a_year_before(
        &filing.period,
    ))));
    let away = |period: &str| (day_number(period) - three_back).abs();
    // Four quarters three years before, from that quarter's 10-Q; without one, the fiscal
    // year that ended nearest.
    let revenue_before = (company.quarters.iter())
        .find(|q| away(&q.filing.period) <= 15)
        .and_then(|q| revenue(&q.stated))
        .or_else(|| {
            (company.reports.iter())
                .filter(|r| away(&r.filing.period) <= 200)
                .min_by_key(|r| away(&r.filing.period))
                .and_then(|r| revenue(&r.stated))
        });
    let beside = Beside {
        shares: (quarter.shares_before.as_ref())
            .map(|(shares, counted)| shares * prices.split_factor(counted)),
        revenue: revenue_before,
        m_score: m_score(annual)?,
        m_score_from: year.accession.clone(),
    };
    let label = format!("the quarter to {}", filing.period);
    let report = ("10-Q", filing, &quarter.stated, label.as_str());
    record(company, report, beside, benchmark, notes)
}

/// One report of `company` (its form, its filing, what it states, and what notes call it) as
/// a row, or `None` (with a note) when a core item is not tagged.
fn record(
    company: &Company,
    (form, filing, stated, label): (&str, &PeriodicFiling, &Statement, &str),
    beside: Beside,
    benchmark: &PriceHistory,
    notes: &mut BTreeSet<String>,
) -> Option<Record> {
    let this = |item: &str| stated.this.get(item).copied();
    let last = |item: &str| stated.last.get(item).copied();
    let (
        Some(revenue),
        Some(net_income),
        Some(total_assets),
        Some(equity),
        Some(cfo),
        Some(shares_reported),
    ) = (
        this("revenue"),
        this("net_income"),
        this("total_assets"),
        this("equity"),
        this("cfo"),
        stated.shares,
    )
    else {
        notes.insert(format!(
            "{label}: left out; revenue, net income, assets, equity, operating cash flow or \
             shares are not tagged in {}",
            filing.accession
        ));
        return None;
    };
    notes.extend(stated.notes.iter().cloned());
    // An item the report does not tag gets a placeholder so the row is complete, and is
    // listed in `not_stated`: whatever rests on it is then unknown for this company, ranked
    // in the middle and never vetoed on. A placeholder ranked as a figure once put companies
    // without a tagged gross profit (taken as all of revenue) or interest (taken as none)
    // first on quality and on financial health.
    let mut not_stated: Vec<&'static str> = Vec::new();
    let mut or = |item: &'static str, placeholder: f64| {
        this(item).unwrap_or_else(|| {
            not_stated.push(item);
            placeholder
        })
    };
    let gross_profit = this("gross_profit")
        .or_else(|| this("cost_of_revenue").map(|cost| revenue - cost))
        .unwrap_or_else(|| or("gross_profit", revenue));
    let interest = this("interest_expense").map(f64::abs);
    // Operating income, or what it comes to from the line below it: income before taxes
    // with the interest paid out of it added back.
    let from_pretax = this("pretax_income").map(|pretax| pretax + interest.unwrap_or(0.0));
    if this("operating_income").is_none() && from_pretax.is_some() {
        notes.insert("operating_income: income before taxes plus interest expense".into());
    }
    let ebit = this("operating_income")
        .or(from_pretax)
        .unwrap_or_else(|| or("operating_income", net_income));
    let debt_stated = this("total_debt").is_some();
    let (total_debt, cash) = (or("total_debt", 0.0), or("cash", 0.0));
    // No debt, no interest: only with debt, or without knowing, is untagged interest a gap.
    let interest_expense = match interest {
        Some(interest) => interest,
        None if debt_stated && total_debt == 0.0 => 0.0,
        None => or("interest_expense", 0.0),
    };
    let capex = this("capex").map_or_else(|| or("capex", 0.0), f64::abs);
    let depreciation = this("depreciation").map_or_else(|| or("depreciation", 0.0), f64::abs);
    let current_assets = or("current_assets", total_assets * 0.4);
    let current_liabilities = or("current_liabilities", total_assets * 0.3);
    let retained_earnings = or("retained_earnings", 0.0);
    let total_liabilities = this("total_liabilities").unwrap_or(total_assets - equity);
    notes.extend(
        not_stated.iter().map(|item| {
            format!("{item}: not tagged in some years; what rests on it is left neutral")
        }),
    );

    // Shares on today's basis, so they can be multiplied by Yahoo's close and compared.
    let prices = &company.prices;
    let shares = shares_reported * prices.split_factor(&stated.share_date);
    let prev_shares = beside.shares.unwrap_or(shares);
    // A count that jumps with no split to explain it is more likely misread than real.
    if !(0.67..=1.5).contains(&(shares / prev_shares)) {
        notes.insert(format!(
            "{label}: shares went from {prev_shares:.0} to {shares:.0} with no split"
        ));
    }
    let market_cap = prices.close_on(&filing.filed) * shares;
    // The tax on operating profit: the rate the report shows (tax over income before it),
    // else the federal rate of its year, 35% until 2017 and 21% after.
    let tax_rate = match (this("income_tax"), this("pretax_income")) {
        (Some(tax), Some(pretax)) if pretax > 0.0 => (tax / pretax).clamp(0.0, 0.5),
        _ if filing.period.as_str() < "2018-01-01" => 0.35,
        _ => TAX_RATE,
    };
    // Return on the capital invested over the year: the mean of its two ends, where the
    // report states last year's.
    let invested = equity + total_debt - cash;
    let invested_before = match (last("equity"), last("total_debt"), last("cash")) {
        (Some(e), Some(d), Some(c)) if e + d - c > 0.0 => Some(e + d - c),
        _ => None,
    };
    let capital = match (invested > 0.0, invested_before) {
        (true, Some(before)) => 0.5 * (invested + before),
        (true, None) => invested,
        _ => total_assets,
    };
    let roic = ebit * (1.0 - tax_rate) / capital;
    // The cost of capital: equity at its CAPM cost and debt at its interest after tax,
    // weighted by market value and debt.
    let cost_of_equity = (0.04 + 0.055 * beta(prices, benchmark, &filing.filed)).clamp(0.06, 0.12);
    let cost_of_debt = interest
        .filter(|_| total_debt > 0.0)
        .map(|paid| (paid / total_debt).clamp(0.01, 0.12));
    let wacc = match cost_of_debt {
        Some(kd) if market_cap + total_debt > 0.0 => {
            (market_cap * cost_of_equity + total_debt * kd * (1.0 - tax_rate))
                / (market_cap + total_debt)
        }
        _ => cost_of_equity,
    };

    let prev_assets = last("total_assets");

    let revenue_3y_ago = beside.revenue.unwrap_or_else(|| {
        notes.insert(
            "growth for the earliest years uses the oldest revenue read (nothing three years \
             back)"
                .into(),
        );
        let oldest = company.reports.first().map(|r| &r.stated.this);
        oldest
            .and_then(|items| items.get("revenue").copied())
            .unwrap_or(revenue)
    });

    let mut row = json!({
        "record_id": filing.accession,
        "form": form,
        "ticker": company.ticker,
        "market": "US",
        "industry": company.industry,
        "period_end": filing.period,
        "filing_date": filing.filed,
        "public_from": filing.public_from(),
        "book_value": equity,
        "market_cap": market_cap,
        "enterprise_value": market_cap + total_debt - cash,
        "revenue": revenue,
        "revenue_3y_ago": revenue_3y_ago,
        "gross_profit": gross_profit,
        "ebit": ebit,
        "depreciation": depreciation,
        "net_income": net_income,
        "interest_expense": interest_expense,
        "cfo": cfo,
        "capex": capex,
        "total_assets": total_assets,
        "prev_total_assets": prev_assets.unwrap_or(total_assets),
        "current_assets": current_assets,
        "current_liabilities": current_liabilities,
        "total_debt": total_debt,
        "cash": cash,
        "retained_earnings": retained_earnings,
        "total_liabilities": total_liabilities,
        "shares_out": shares,
        "prev_shares_out": prev_shares,
        "goodwill": this("goodwill").unwrap_or(0.0),
        "prev_goodwill": last("goodwill").unwrap_or(0.0),
        "sbc_expense": this("sbc").unwrap_or(0.0),
        "insider_net_buy_usd": 0.0,
        "beneish_m": beside.m_score.clamp(-10.0, 10.0),
        "roic": roic.clamp(-1.0, 2.0),
        "tax_rate": tax_rate,
        "cost_of_equity": cost_of_equity,
        "wacc": wacc,
        "not_stated": not_stated,
    });
    if beside.m_score_from != filing.accession {
        row["beneish_m_from"] = json!(beside.m_score_from);
    }
    Some(Record {
        row,
        public: filing.public_from(),
        period: filing.period.clone(),
        shares,
        debt: total_debt,
        cash,
    })
}

/// How far back the lists of a company's filings are read for [`Sources::texts`]: reports
/// carry sections in this form from about then.
const TEXTS_SINCE: &str = "2008-01-01";

/// One section of a 10-K as a row of the market file's `filings`.
fn text_row(ticker: &str, filing: &PeriodicFiling, section: &str, content: &str) -> Value {
    json!({
        "record_id": format!("{}:{section}", filing.accession),
        "ticker": ticker, "market": "US", "source": SOURCE_10K,
        "section": section, "period_end": filing.period,
        "filing_date": filing.filed, "public_from": filing.public_from(), "content": content,
    })
}

/// The report to hold against `event`: the same company's 10-K for the fiscal year three
/// years earlier, and failing that three later, two earlier, two later. That is far enough
/// for what went wrong in one year not to be in the other's text, and near enough to be
/// the same business.
pub fn control_for<'a>(
    filings: &'a [PeriodicFiling],
    event: &PeriodicFiling,
) -> Option<&'a PeriodicFiling> {
    let year = |f: &PeriodicFiling| f.period.get(..4)?.parse::<i32>().ok();
    let of = year(event)?;
    [-3, 3, -2, 2]
        .iter()
        .find_map(|gap| filings.iter().find(|f| year(f) == Some(of + gap)))
}

/// The market file for `companies`. `benchmark` is a broad index's prices, for each
/// company's cost of capital. `quarters` is how many quarter ends to rebalance on, counted
/// back from the latest; the latest day closes the last period.
pub fn build(
    companies: &[Company],
    benchmark: &PriceHistory,
    calibration: &Value,
    quarters: usize,
) -> Dataset {
    let (mut securities, mut financials, mut prices, mut filings, mut events) =
        (vec![], vec![], vec![], vec![], vec![]);
    let mut notes_of: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    // For each quarter end, the companies with a year of prices and a report on file, by
    // industry group.
    let mut ready: BTreeMap<String, BTreeMap<&str, usize>> = BTreeMap::new();
    let mut latest = String::new();

    for company in companies {
        let notes = notes_of.entry(&company.ticker).or_default();
        notes.extend(company.notes.iter().cloned());
        let days = &company.prices.days;
        let mut records: Vec<Record> = (0..company.reports.len())
            .filter_map(|k| annual_record(company, k, benchmark, notes))
            .collect();
        if days.len() < YEAR + MONTH || records.is_empty() {
            notes.insert("left out: under a year of prices, or no usable annual report".into());
            continue;
        }
        let quarters = company.quarters.iter();
        records.extend(quarters.filter_map(|q| quarterly_record(company, q, benchmark, notes)));
        let mut security = json!({
            "ticker": company.ticker, "name": company.name, "market": "US",
            "industry": company.industry, "list_date": days[0].date,
        });
        if company.sic > 0 {
            security["sic"] = json!(company.sic);
        }
        securities.push(security);
        let traded: Vec<f64> = days.iter().map(|d| d.close * d.volume).collect();
        for (i, day) in days.iter().enumerate() {
            if days
                .get(i + 1)
                .is_some_and(|next| next.date[..7] == day.date[..7])
            {
                continue; // not the month's last trading day, nor the last day fetched
            }
            let window = || (i.saturating_sub(19).max(1)..=i).filter(|j| traded[*j] > 0.0);
            let moves: Vec<f64> = window()
                .map(|j| (days[j].adj_close / days[j - 1].adj_close - 1.0).abs() / traded[j])
                .collect();
            let mut row = json!({
                "ticker": company.ticker,
                "trade_date": day.date,
                "close_price": day.close,
                "adj_close": day.adj_close,
                "adv_usd": mean(&window().map(|j| traded[j]).collect::<Vec<_>>()),
                "amihud_illiq": 1e6 * mean(&moves),
                "momentum_12_1": if i >= YEAR {
                    days[i - MONTH].adj_close / days[i - YEAR].adj_close - 1.0
                } else {
                    0.0
                },
                "is_halted": false,
                "is_st": false,
            });
            // A decision at this close trades at the next one.
            if let Some(next) = days.get(i + 1) {
                row["next_trade_date"] = json!(next.date);
                row["next_adj_close"] = json!(next.adj_close);
            }
            // The latest period reported by then: a late 10-K does not put an older year
            // before a quarter already reported.
            let on_file = records
                .iter()
                .filter(|r| r.public <= day.date)
                .max_by(|a, b| (&a.period, &a.public).cmp(&(&b.period, &b.public)));
            if let Some(on_file) = on_file {
                let market_cap = day.close * on_file.shares;
                row["market_cap"] = json!(market_cap);
                row["enterprise_value"] = json!(market_cap + on_file.debt - on_file.cash);
                if i >= YEAR && ["03", "06", "09", "12"].contains(&&day.date[5..7]) {
                    let groups = ready.entry(day.date.clone()).or_default();
                    *groups.entry(company.industry.as_str()).or_default() += 1;
                }
            }
            prices.push(row);
        }
        latest = latest.max(days[days.len() - 1].date.clone());
        for report in &company.reports {
            for (section, content) in &report.texts {
                filings.push(text_row(&company.ticker, &report.filing, section, content));
            }
        }
        events.extend(company.events.iter().map(|e| {
            json!({
                "ticker": company.ticker, "kind": e.kind, "form": e.form,
                "accession": e.accession, "filing_date": e.filed, "public_from": e.public_from,
            })
        }));
        financials.extend(records.into_iter().map(|r| r.row));
    }

    // A rebalance date needs most of the universe on file, so the universe it ranks is
    // about the same from the first date to the last.
    let needed = ((securities.len() as f64) * 0.8).ceil().max(3.0) as usize;
    let mut dates: Vec<String> = ready
        .iter()
        .filter(|(_, groups)| groups.values().sum::<usize>() >= needed)
        .map(|(date, _)| date.clone())
        .collect();
    dates.drain(..dates.len().saturating_sub(quarters));
    // How many companies each industry group holds on each date: a group of one or two
    // is ranked together with the other small groups, not on its own.
    let group_sizes: BTreeMap<String, BTreeMap<&str, usize>> = dates
        .iter()
        .filter_map(|d| Some((d.clone(), ready.get(d)?.clone())))
        .collect();
    let industries: BTreeMap<&str, Value> = companies
        .iter()
        .map(|c| {
            let about =
                json!({"sic": c.sic, "description": c.sic_description, "group": c.industry});
            (c.ticker.as_str(), about)
        })
        .collect();
    if dates.last().is_some_and(|last| *last < latest) {
        dates.push(latest.clone());
    }
    let tickers: Vec<&Value> = securities.iter().map(|s| &s["ticker"]).collect();
    let run = json!({
        "latest_as_of": latest,
        "rebalance_dates": dates,
        "tickers": tickers,
        "industries": industries,
        "group_sizes": group_sizes,
        "notes": notes_of,
        "assumptions": {
            "statements": "each 10-K and 10-Q as first filed. A 10-K's year before is the one printed in it. A 10-Q's flows are the four quarters to its end (the last fiscal year, plus this year to date, less the same months a year before as the 10-Q of then first gave them), its balances are its last day's, and its year before is the same quarter's 10-Q; what it does not state stands as the last 10-K states it",
            "beneish_m": "worked out from the last 10-K, whole years set beside each other; a 10-Q's row says which (beneish_m_from)",
            "public_from": "the first day whose close may use a 10-K: the day the SEC accepted it if before 4 p.m. New York time, else the next day; the day after the filing date when no acceptance time is listed",
            "market_cap": "each day's close times the shares in the latest report filed by then, both on today's share basis",
            "shares": "the count on the report's cover, multiplied by later stock splits",
            "insider_net_buy_usd": "not in the reports; 0",
            "not_stated": "an item a report does not tag gets a placeholder and is listed in the row's not_stated; the factors that need it rank in the middle for that company and no veto is taken from them",
            "operating_income": "as tagged, or income before taxes plus interest expense",
            "trading": "a rebalance decided at a month-end close buys and sells at the next trading day's close (next_adj_close on each price row); the last day fetched has no next day and trades at its own close",
            "index": "the benchmark's month-end prices, traded the same way, for comparing with the market",
            "events": "late-filing notices (NT 10-K, NT 10-Q) and 8-Ks reporting a change of auditor (item 4.01) or that earlier statements should not be relied on (item 4.02), from the SEC's lists of filings, each counting from the first close after it was accepted",
            "sic": "each security's SEC industry code: Altman's Z is ranked, penalised and vetoed on for manufacturing (SIC 2000-3999) only, the firms it was estimated on, and left neutral elsewhere",
            "wacc": "equity at 4% plus 5.5% times the stock's three-year monthly beta to the benchmark before the filing (kept between 6% and 12%), and debt at its interest over its amount (between 1% and 12%) after tax, weighted by market value and debt; the cost of equity alone without debt or interest",
            "roic": format!("EBIT after tax, over the mean of this year's and last year's equity plus debt minus cash (this year's alone when last year's is not stated); the tax rate is the report's own (income tax over income before it, between 0 and 50%), else 35% for years before 2018 and {:.0}% after", TAX_RATE * 100.0),
            "texts": "the business, risk-factor, legal-proceedings, management-discussion and controls sections of each 10-K, cut to a fixed length; and as section `passages`, what a search of the rest of the report (the auditor's report, the notes, what lies beyond a section's cut) finds around the words a vetoing item is stated in",
        },
    });
    // The market index as month-end rows, traded like the securities: for the backtest's
    // comparison with the market, which a universe of today's companies flatters.
    let index_days = &benchmark.days;
    let index: Vec<Value> = (0..index_days.len())
        .filter(|&i| {
            (index_days.get(i + 1)).is_none_or(|next| next.date[..7] != index_days[i].date[..7])
        })
        .map(|i| {
            let mut row =
                json!({"trade_date": index_days[i].date, "adj_close": index_days[i].adj_close});
            if let Some(next) = index_days.get(i + 1) {
                row["next_adj_close"] = json!(next.adj_close);
            }
            row
        })
        .collect();
    let mut market = json!({
        "securities": securities,
        "financials": financials,
        "prices": prices,
        "filings": filings,
        "events": events,
        "agent_calibration": calibration,
        // Stated to whoever reads a result made from this data: these go into every task
        // contract, delivery and backtest.
        "assumptions": [
            "look_ahead:financials_count_from_the_first_close_after_the_sec_accepted_them_and_are_as_first_filed",
            "look_ahead:market_value_is_each_days_close_times_the_shares_on_file",
            "survivorship:universe_is_stocks_listed_today",
            "costs:prices_are_daily_closes_without_spreads",
            "liquidity:adv_is_the_20_day_average_dollar_volume",
            "data:items_a_report_does_not_tag_are_left_neutral_not_guessed",
            "data:between_annual_reports_flows_are_the_four_quarters_to_the_latest_10_q",
            "look_ahead:trades_are_at_the_close_of_the_trading_day_after_the_decision",
        ],
    });
    if !index.is_empty() {
        market["index"] = json!({ "prices": index });
    }
    Dataset { market, run }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FixtureMarket;
    use crate::sec::statement;
    use crate::sec::tests::{facts, periodic, quarterly_facts, stand_in, submissions};
    use crate::yahoo::Day;
    use std::sync::atomic::Ordering;
    use trade_core::{AsOfDate, PitMarketSource, ReadOnlyPitView, date_of_day, day_number};

    /// Sources that ask again replace what changes over time by what they are answered, and
    /// keep and use what they are not answered, saying so. Answers for other days' prices
    /// are not touched, and sources that do not ask again ask nobody.
    #[tokio::test]
    async fn asking_again_replaces_what_is_answered_and_keeps_the_rest() {
        let raw = std::env::temp_dir().join(format!("sources-again-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raw);
        std::fs::create_dir_all(raw.join("sec")).unwrap();
        let listed = |tickers: &[&str]| {
            let rows: BTreeMap<String, Value> = (tickers.iter().enumerate())
                .map(|(k, ticker)| (k.to_string(), json!({"cik_str": k + 1, "ticker": ticker})))
                .collect();
            json!(rows).to_string()
        };
        let chart = |close: f64| {
            let day = day_number("2024-12-30") * 86_400 + 52_200;
            json!({"chart": {"error": null, "result": [{
                "timestamp": [day, day + 86_400],
                "indicators": {"quote": [{"close": [close, close], "volume": [1.0e6, 1.0e6]}]},
            }]}})
            .to_string()
        };
        let (tickers, today, earlier) = (
            raw.join("sec/company_tickers.json"),
            raw.join("AAA-prices-2019-01-01-2024-12-31.json"),
            raw.join("AAA-prices-2018-12-31-2024-12-30.json"),
        );
        std::fs::write(&tickers, listed(&["AAA"])).unwrap();
        std::fs::write(&today, chart(40.0)).unwrap();
        std::fs::write(&earlier, chart(39.0)).unwrap();
        // The SEC lists a second company by now; Yahoo has nothing to say today.
        let newer = listed(&["AAA", "BBB"]);
        let (origin, asked) = stand_in(move |path| match path {
            "/files/company_tickers.json" => (200, newer.clone()),
            _ => (404, String::new()),
        });
        let sources = |again: bool| {
            (Sources::new(&raw, Some("test".into())).unwrap())
                .asking_again(again)
                .at(Hosts::all_at(&origin))
        };

        let kept = sources(false);
        assert_eq!(kept.listed().await.unwrap().len(), 1);
        let range = ("2019-01-01", "2024-12-31");
        assert_eq!(
            kept.prices("AAA", range.0, range.1)
                .await
                .unwrap()
                .days
                .len(),
            2
        );
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        assert!(kept.not_refreshed().is_empty());

        let again = sources(true);
        assert_eq!(
            again.listed().await.unwrap().len(),
            2,
            "the new list is used"
        );
        assert_eq!(
            std::fs::read_to_string(&tickers).unwrap(),
            listed(&["AAA", "BBB"])
        );
        let prices = again.prices("AAA", range.0, range.1).await.unwrap();
        assert_eq!(prices.days[0].close, 40.0, "the kept prices are used");
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        let not_refreshed = again.not_refreshed();
        let names: Vec<&String> = not_refreshed.keys().collect();
        assert_eq!(names, ["AAA-prices-2019-01-01-2024-12-31.json"]);
        assert!(not_refreshed[names[0]].starts_with("fetch_failed:404:"));
        assert_eq!(std::fs::read_to_string(&today).unwrap(), chart(40.0));
        assert_eq!(std::fs::read_to_string(&earlier).unwrap(), chart(39.0));
        std::fs::remove_dir_all(&raw).unwrap();
    }

    /// The report held against one is three fiscal years earlier; failing that three years
    /// later, then two earlier, then two later. With nothing that near there is none.
    #[test]
    fn the_report_held_against_one_is_some_years_away() {
        let of = |years: &[&str]| -> Vec<PeriodicFiling> {
            (years.iter())
                .map(|year| PeriodicFiling {
                    accession: format!("A{year}"),
                    filed: format!("{}-02-20", year.parse::<i32>().unwrap() + 1),
                    accepted: String::new(),
                    period: format!("{year}-12-31"),
                    document: "a.htm".into(),
                })
                .collect()
        };
        let held = |years: &[&str]| -> Option<String> {
            let filings = of(years);
            let event = filings.iter().find(|f| f.accession == "A2018").unwrap();
            control_for(&filings, event).map(|f| f.accession.clone())
        };
        assert_eq!(held(&["2015", "2016", "2018", "2021"]).unwrap(), "A2015");
        assert_eq!(held(&["2016", "2018", "2020", "2021"]).unwrap(), "A2021");
        assert_eq!(held(&["2016", "2017", "2018", "2020"]).unwrap(), "A2016");
        assert_eq!(held(&["2017", "2018", "2019", "2020"]).unwrap(), "A2020");
        assert_eq!(held(&["2017", "2018", "2019"]), None);
    }
    /// Weekdays from 2020 to 2024 at a flat price.
    fn flat_prices(close: f64, splits: &[(&str, f64)]) -> PriceHistory {
        let days = (day_number("2020-01-01")..=day_number("2024-12-31"))
            .filter(|n| (n + 3).rem_euclid(7) < 5) // 1970-01-01 was a Thursday
            .map(|n| Day {
                date: date_of_day(n),
                close,
                adj_close: close,
                volume: 1e6,
            })
            .collect();
        PriceHistory {
            days,
            splits: splits.iter().map(|(d, r)| (d.to_string(), *r)).collect(),
        }
    }

    fn acme(prices: PriceHistory) -> Company {
        let texts: BTreeMap<String, String> =
            [("mdna".to_string(), "Sales rose. ".repeat(60))].into();
        let reports = annual_filings(&[submissions()])
            .into_iter()
            .map(|filing| Report {
                stated: statement(&facts(), &filing),
                texts: if filing.accession == "A23" {
                    texts.clone()
                } else {
                    BTreeMap::new()
                },
                filing,
            })
            .collect();
        Company {
            ticker: "ACME".into(),
            name: "Acme Inc".into(),
            industry: "Widgets".into(),
            sic: 0,
            sic_description: String::new(),
            prices,
            reports,
            quarters: vec![],
            notes: vec![],
            events: vec![],
        }
    }

    /// The 10-Q to March 2024, filed on 2 May after the close, of a company whose last
    /// 10-K is for 2023.
    fn to_march(facts: &Value) -> Quarter {
        let (year, ago) = (periodic("A23", "2023-12-31"), periodic("Q23", "2023-03-31"));
        let filing = PeriodicFiling {
            filed: "2024-05-02".into(),
            accepted: "2024-05-02T20:31:00.000Z".into(),
            ..periodic("Q24", "2024-03-31")
        };
        let annual = statement(facts, &year);
        let Trailing {
            stated,
            shares_before,
        } = trailing((facts, &filing), ((facts, &year), &annual), (facts, &ago)).unwrap();
        Quarter {
            filing,
            stated,
            shares_before,
            annual: (year, annual),
        }
    }

    /// Between annual reports the figures come from the latest 10-Q, from its first close
    /// after the SEC accepted it, and nothing before that day changes. The M-score stays
    /// the 10-K's, and the annual report is still the text to read. A 10-K that comes late
    /// for an older year does not take the quarter's place.
    #[test]
    fn between_annual_reports_the_latest_10_q_is_on_file() {
        let facts = quarterly_facts(|_| ());
        let mut company = acme(flat_prices(10.0, &[]));
        let year = PeriodicFiling {
            filed: "2024-02-20".into(),
            ..periodic("A23", "2023-12-31")
        };
        company.reports = vec![Report {
            stated: statement(&facts, &year),
            filing: year,
            texts: [("mdna".to_string(), "Sales rose. ".repeat(60))].into(),
        }];
        let before = build(
            std::slice::from_ref(&company),
            &PriceHistory::default(),
            &json!({}),
            4,
        );
        company.quarters.push(to_march(&facts));
        let mut built = build(&[company], &PriceHistory::default(), &json!({}), 4);

        let rows = built.market["financials"].as_array().unwrap().clone();
        assert_eq!(rows.len(), 2);
        let (annual, quarter) = (&rows[0], &rows[1]);
        assert_eq!(
            (&annual["form"], &quarter["form"]),
            (&json!("10-K"), &json!("10-Q"))
        );
        assert_eq!(
            annual, &before.market["financials"][0],
            "the 10-K's row is unchanged"
        );
        assert_eq!(
            quarter["public_from"], "2024-05-03",
            "accepted after the close"
        );
        let figures = |row: &Value| {
            let keys = ["revenue", "total_assets", "prev_total_assets", "shares_out"];
            keys.map(|key| row[key].as_f64().unwrap())
        };
        assert_eq!(figures(annual), [120.0, 220.0, 220.0, 52.0]);
        assert_eq!(figures(quarter), [135.0, 230.0, 208.0, 51.0]);
        assert_eq!(quarter["prev_shares_out"], 54.0);
        assert_eq!(
            (&quarter["beneish_m"], &quarter["beneish_m_from"]),
            (&annual["beneish_m"], &json!("A23"))
        );
        let cap_on = |date: &str| {
            let rows = built.market["prices"].as_array().unwrap();
            rows.iter().find(|p| p["trade_date"] == date).unwrap()["market_cap"].clone()
        };
        assert_eq!(
            (cap_on("2024-04-30"), cap_on("2024-05-31")),
            (json!(520.0), json!(510.0))
        );
        // Nothing before the quarter was public knows of it.
        let until = |dataset: &Dataset| -> Vec<Value> {
            let rows = dataset.market["prices"].as_array().unwrap().iter();
            let known = |p: &&Value| p["trade_date"].as_str().unwrap() < "2024-05-03";
            rows.filter(known).cloned().collect()
        };
        assert_eq!(until(&built), until(&before));

        // A 10-K for an older year, filed late, after the quarter was reported.
        let mut late = annual.clone();
        late["record_id"] = json!("LATE");
        late["period_end"] = json!("2022-12-31");
        late["filing_date"] = json!("2024-06-14");
        late["public_from"] = json!("2024-06-17");
        built.market["financials"]
            .as_array_mut()
            .unwrap()
            .push(late);
        let market = FixtureMarket::parse(&built.market.to_string()).unwrap();
        let us = ["US".to_string()];
        let on_file = |day: &str| {
            let day = AsOfDate::new(day).unwrap();
            let rows = market.get_pit_snapshot(&day, &us).unwrap();
            (rows[0].fin_record_id.clone(), rows[0].revenue)
        };
        assert_eq!(on_file("2024-05-02"), ("A23".into(), 120.0));
        assert_eq!(on_file("2024-05-03"), ("Q24".into(), 135.0));
        assert_eq!(on_file("2024-06-28"), ("Q24".into(), 135.0));
        // What the specialists read is still the latest annual report.
        let official = market
            .view(us.to_vec(), BTreeMap::new())
            .official(&[SOURCE_10K.to_string()]);
        let texts = official
            .get_pit_filings("ACME", &AsOfDate::new("2024-05-31").unwrap())
            .unwrap();
        assert_eq!(
            texts.len(),
            1,
            "a 10-Q since then does not put the text out of date"
        );
        assert_eq!(texts[0].record_id, "A23:mdna");
    }

    /// Each 10-Q is paired with the fiscal year before it and the same quarter a year
    /// before. One without either, or without its own core figures, is not used, and how
    /// many is said; nothing filed after the last day of data is looked at.
    #[test]
    fn a_10_q_needs_the_year_before_it_and_the_same_quarter_then() {
        let facts = quarterly_facts(|_| ());
        let annual = [(1, &facts, periodic("A23", "2023-12-31"))];
        let quarterly: Vec<(&Value, PeriodicFiling)> = [
            ("Q23", "2023-03-31"), // no 10-K for 2022
            ("Q23-2", "2023-06-30"),
            ("Q24", "2024-03-31"),
            ("Q24-2", "2024-06-30"), // paired, but states nothing here
            ("Q24-3", "2024-09-30"), // filed after the data ends
        ]
        .map(|(accession, period)| (&facts, periodic(accession, period)))
        .into();
        let mut notes = Vec::new();
        let used = quarters(
            &annual,
            &quarterly,
            ("2023-01-01", "2024-06-30"),
            &mut notes,
        );
        let accessions: Vec<&str> = used.iter().map(|q| q.filing.accession.as_str()).collect();
        assert_eq!(accessions, ["Q24"]);
        assert_eq!(used[0].annual.0.accession, "A23");
        assert!(
            notes[0].starts_with("2 quarterly reports not used: no 10-K"),
            "{notes:?}"
        );
        assert!(
            notes[1].starts_with("1 quarterly report not used: revenue"),
            "{notes:?}"
        );
        // A quarter that ended before the data starts is not read for its own sake.
        notes.clear();
        assert!(
            quarters(
                &annual,
                &quarterly,
                ("2024-04-01", "2024-03-30"),
                &mut notes
            )
            .is_empty()
        );
        assert!(notes.is_empty());
    }

    /// The M-score is made of what the report states. This year states no gross profit and
    /// no current assets, last year both: the margin and asset-quality ratios stay at 1,
    /// where the placeholders (gross profit as all of revenue, current assets as 40% of the
    /// total) once made the margin look 60% higher and assets softer.
    #[test]
    fn the_m_score_is_made_of_stated_figures() {
        let items = |pairs: &[(&'static str, f64)]| -> Items { pairs.iter().copied().collect() };
        let mut company = acme(flat_prices(10.0, &[]));
        company.reports.truncate(1);
        company.reports[0].stated = Statement {
            this: items(&[
                ("revenue", 100.0),
                ("net_income", 10.0),
                ("total_assets", 200.0),
                ("equity", 100.0),
                ("cfo", 12.0),
            ]),
            last: items(&[
                ("revenue", 100.0),
                ("total_assets", 200.0),
                ("gross_profit", 40.0),
                ("current_assets", 80.0),
                ("ppe", 50.0),
            ]),
            shares: Some(10.0),
            share_date: "2023-01-31".into(),
            ..Default::default()
        };
        let built = build(&[company], &PriceHistory::default(), &json!({}), 4);
        let m = built.market["financials"][0]["beneish_m"].as_f64().unwrap();
        // Every ratio is 1 but accruals, (10 - 12) / 200, and leverage, which this year
        // derives as assets less equity and last year cannot state: 1 as well.
        let expected = -4.84 + 0.92 + 0.528 + 0.404 + 0.892 + 0.115 - 0.172 - 0.327
            + 4.679 * (10.0 - 12.0) / 200.0;
        assert!((m - expected).abs() < 1e-9, "{m} against {expected}");
    }

    /// Return on capital uses the report's own tax rate and the mean capital of the year;
    /// the cost of capital weighs equity at its CAPM cost and debt at its interest after tax.
    #[test]
    fn return_and_cost_of_capital_are_the_reports_own() {
        let items = |pairs: &[(&'static str, f64)]| -> Items { pairs.iter().copied().collect() };
        let mut company = acme(flat_prices(10.0, &[]));
        company.reports.truncate(1);
        company.reports[0].stated = Statement {
            this: items(&[
                ("revenue", 100.0),
                ("net_income", 10.0),
                ("total_assets", 200.0),
                ("equity", 100.0),
                ("cfo", 12.0),
                ("operating_income", 20.0),
                ("pretax_income", 16.0),
                ("income_tax", 4.0),
                ("interest_expense", 4.0),
                ("total_debt", 80.0),
                ("cash", 20.0),
            ]),
            last: items(&[("equity", 90.0), ("total_debt", 70.0), ("cash", 20.0)]),
            shares: Some(10.0),
            share_date: "2023-01-31".into(),
            ..Default::default()
        };
        let built = build(&[company], &PriceHistory::default(), &json!({}), 4);
        let row = &built.market["financials"][0];
        let number = |key: &str| row[key].as_f64().unwrap();
        // Tax is 4 of 16, 25%; capital 160 at the end and 140 at the start, 150 on average.
        assert_eq!(number("tax_rate"), 0.25);
        assert!((number("roic") - 20.0 * 0.75 / 150.0).abs() < 1e-9);
        // Equity worth 100 (10 shares at 10) at 9.5% (a beta of 1 without a benchmark),
        // debt of 80 at 5% before tax.
        let wacc = (100.0 * 0.095 + 80.0 * 0.05 * 0.75) / 180.0;
        assert!((number("wacc") - wacc).abs() < 1e-9, "{row}");
        assert!((number("cost_of_equity") - 0.095).abs() < 1e-12);
    }

    #[test]
    fn reports_are_dated_cited_and_on_todays_share_basis() {
        // Three for one on 2023-06-01. Yahoo's close is already divided, so it stays at 10.
        let company = acme(flat_prices(10.0, &[("2023-06-01", 3.0)]));
        let built = build(
            &[company],
            &PriceHistory::default(),
            &json!({"quant": 0.85}),
            4,
        );
        let by_period = |period: &str| {
            let rows = built.market["financials"].as_array().unwrap();
            rows.iter()
                .find(|f| f["period_end"] == period)
                .unwrap()
                .clone()
        };
        let (old, new) = (by_period("2022-12-31"), by_period("2023-12-31"));
        assert_eq!(
            (&old["record_id"], &old["filing_date"]),
            (&json!("A22"), &json!("2023-02-21"))
        );
        // 1,000 shares before the split are 3,000 of today's, so nothing was issued in 2023.
        assert_eq!(old["shares_out"], 3000.0);
        assert_eq!(
            (&new["shares_out"], &new["prev_shares_out"]),
            (&json!(3000.0), &json!(3000.0))
        );
        // The year before comes from the same filing: 205 as restated in A23, not A22's 200.
        assert_eq!(new["prev_total_assets"], 205.0);
        // Without a benchmark the cost of capital is the market's: 4% + 5.5%.
        assert!((new["wacc"].as_f64().unwrap() - 0.095).abs() < 1e-12);

        // Market value follows the price every day and does not jump at the split.
        let cap_on = |date: &str| {
            let rows = built.market["prices"].as_array().unwrap();
            rows.iter().find(|p| p["trade_date"] == date).unwrap()["market_cap"].clone()
        };
        assert_eq!(
            (cap_on("2023-05-31"), cap_on("2023-06-30")),
            (json!(30_000.0), json!(30_000.0))
        );
        assert!(cap_on("2023-01-31").is_null()); // nothing was on file yet
        let text = &built.market["filings"][0];
        assert_eq!(
            (
                &text["record_id"],
                &text["source"],
                &text["section"],
                &text["filing_date"]
            ),
            (
                &json!("A23:mdna"),
                &json!(SOURCE_10K),
                &json!("mdna"),
                &json!("2024-02-20")
            )
        );

        // The file is one `FixtureMarket` reads, and a date sees only what was filed by then.
        let market = FixtureMarket::parse(&built.market.to_string()).unwrap();
        let us = ["US".to_string()];
        let on = |date: &str| {
            market
                .get_pit_snapshot(&AsOfDate::new(date).unwrap(), &us)
                .unwrap()
        };
        assert!(on("2023-02-20").is_empty());
        assert_eq!(on("2023-12-29")[0].fin_record_id, "A22");
        let later = &on("2024-03-29")[0];
        assert_eq!(
            (later.fin_record_id.as_str(), later.market_cap),
            ("A23", 30_000.0)
        );
        // Three days after A23 was filed the latest price row is still January's, valued
        // with A22 and its 35 of debt. The snapshot values the report it shows: 32 of debt.
        let between = &on("2024-02-23")[0];
        assert_eq!(
            (between.fin_record_id.as_str(), between.enterprise_value),
            ("A23", 30_032.0)
        );
        assert!(
            market
                .assumptions()
                .contains(&"survivorship:universe_is_stocks_listed_today".to_string())
        );
    }

    #[test]
    fn a_company_without_a_usable_report_is_left_out_and_said_so() {
        let mut company = acme(flat_prices(10.0, &[]));
        for report in &mut company.reports {
            report.stated.shares = None;
        }
        let built = build(&[company], &PriceHistory::default(), &json!({}), 4);
        assert!(built.market["securities"].as_array().unwrap().is_empty());
        let notes = built.run["notes"]["ACME"].to_string();
        assert!(notes.contains("FY2022: left out") && notes.contains("left out: under a year"));
    }

    /// Six times the shares a year later, with no split: noted, since a misread count would
    /// make the company look six times as valuable.
    #[test]
    fn a_share_jump_without_a_split_is_noted() {
        let mut company = acme(flat_prices(10.0, &[]));
        company.reports[1].stated.shares = Some(6000.0);
        let built = build(&[company], &PriceHistory::default(), &json!({}), 4);
        let notes = built.run["notes"]["ACME"].to_string();
        assert!(
            notes.contains("FY2023: shares went from 1000 to 6000 with no split"),
            "{notes}"
        );
        // With the three-for-one split of 2023 the same counts are no jump at all.
        let split = acme(flat_prices(10.0, &[("2023-06-01", 3.0)]));
        let built = build(&[split], &PriceHistory::default(), &json!({}), 4);
        assert!(!built.run["notes"]["ACME"].to_string().contains("no split"));
    }

    /// Fama-French groups for a few SIC codes, at the edges of their ranges too.
    #[test]
    fn sic_codes_fall_into_five_industries() {
        let groups = [
            (3571, "HighTech"),      // computers
            (7372, "HighTech"),      // software
            (4813, "HighTech"),      // telephone
            (3622, "HighTech"),      // industrial controls, between two manufacturing ranges
            (2834, "Health"),        // drugs
            (3841, "Health"),        // medical instruments
            (2911, "Manufacturing"), // refining
            (4911, "Manufacturing"), // electric utilities
            (3531, "Manufacturing"), // construction machinery
            (2080, "Consumer"),      // beverages
            (5331, "Consumer"),      // variety stores
            (4011, "Other"),         // railroads
            (6022, "Other"),         // banks
            (0, "Other"),            // no code
        ];
        for (sic, group) in groups {
            assert_eq!(sector(sic), group, "SIC {sic}");
        }
    }

    #[test]
    fn beta_is_measured_before_the_date_only() {
        let mut stock = flat_prices(10.0, &[]);
        let mut index = flat_prices(100.0, &[]);
        // The stock moves twice as far as the index each month, until 2023; then wildly.
        for (k, (s, b)) in stock.days.iter_mut().zip(index.days.iter_mut()).enumerate() {
            let month = (day_number(&s.date) / 30) as f64;
            let wave = (month * 1.7).sin() * 0.03;
            b.adj_close = 100.0 * (1.0 + wave);
            s.adj_close = 10.0 * (1.0 + 2.0 * wave);
            if s.date.as_str() > "2023-01-01" {
                s.adj_close = 10.0 + (k % 7) as f64;
            }
        }
        let measured = beta(&stock, &index, "2022-12-30");
        assert!((measured - 2.0).abs() < 0.1, "{measured}");
        assert_eq!(beta(&stock, &index, "2020-06-30"), 1.0); // under a year of months
    }

    /// What a report does not tag is listed, not guessed, and reaches the snapshot; operating
    /// income comes from the line below it where that is tagged.
    #[test]
    fn untagged_items_are_listed_and_operating_income_is_derived() {
        let in_2023 = |value: f64| {
            let row = json!({"start": "2023-01-01", "end": "2023-12-31", "val": value,
                             "accn": "A23", "form": "10-K"});
            json!({"units": {"USD": [row]}})
        };
        let mut facts = facts();
        let tags = facts["facts"]["us-gaap"].as_object_mut().unwrap();
        let pretax = "IncomeLossFromContinuingOperationsBeforeIncomeTaxesExtraordinaryItemsNoncontrollingInterest";
        tags.insert(pretax.into(), in_2023(15.0));
        tags.insert("InterestPaidNet".into(), in_2023(2.0));
        let mut company = acme(flat_prices(10.0, &[]));
        for report in &mut company.reports {
            report.stated = statement(&facts, &report.filing);
        }
        let built = build(&[company], &PriceHistory::default(), &json!({}), 4);
        let row = |record: &str| {
            let rows = built.market["financials"].as_array().unwrap();
            rows.iter()
                .find(|f| f["record_id"] == record)
                .unwrap()
                .clone()
        };
        let missing = |record: &str| -> Vec<String> {
            serde_json::from_value(row(record)["not_stated"].clone()).unwrap()
        };
        // FY2022 tags neither: both are placeholders, and said to be.
        let old = missing("A22");
        for item in [
            "gross_profit",
            "operating_income",
            "interest_expense",
            "cash",
        ] {
            assert!(old.contains(&item.to_string()), "{item}: {old:?}");
        }
        assert!(!old.contains(&"total_debt".to_string())); // summed from its parts
        // FY2023: 15 before taxes plus 2 of interest.
        let new = row("A23");
        assert_eq!(
            (&new["ebit"], &new["interest_expense"]),
            (&json!(17.0), &json!(2.0))
        );
        let new = missing("A23");
        assert!(
            !new.iter()
                .any(|i| i == "operating_income" || i == "interest_expense")
        );
        assert!(new.contains(&"gross_profit".to_string()));

        let market = FixtureMarket::parse(&built.market.to_string()).unwrap();
        let on = AsOfDate::new("2024-03-29").unwrap();
        let snapshot = &market.get_pit_snapshot(&on, &["US".to_string()]).unwrap()[0];
        assert_eq!(snapshot.not_stated, new);
        let notes = built.run["notes"]["ACME"].to_string();
        assert!(notes.contains("operating_income: income before taxes plus interest expense"));
        assert!(notes.contains("gross_profit: not tagged in some years; what rests on it is left"));
    }

    /// No row depends on what came after its date. The data is built again from only what
    /// was known on 2023-09-29 (prices to that day, reports filed by then), and every price
    /// row, report and text it has is in the full build unchanged: market value, momentum,
    /// liquidity, the cost of capital and the accounting scores alike.
    #[test]
    fn nothing_changes_when_the_future_is_cut_off() {
        let moving = |base: f64| {
            let mut history = flat_prices(base, &[("2021-03-01", 2.0)]);
            for (k, day) in history.days.iter_mut().enumerate() {
                let k = k as f64;
                day.close = base * (1.0 + 0.2 * (k / 37.0).sin() + 0.001 * k);
                day.adj_close = day.close * (1.0 + 0.0001 * k);
                day.volume = 1e6 * (1.5 + (k / 11.0).cos());
            }
            history
        };
        let with_texts = |mut company: Company| {
            for report in &mut company.reports {
                report.texts = [("mdna".to_string(), "Sales rose. ".repeat(60))].into();
            }
            company
        };
        let cut = "2023-09-29"; // the last trading day of its month
        let known = |mut history: PriceHistory| {
            history.days.retain(|d| d.date.as_str() <= cut);
            history
        };
        let full = build(
            &[with_texts(acme(moving(10.0)))],
            &moving(100.0),
            &json!({}),
            4,
        );
        let mut then = with_texts(acme(known(moving(10.0))));
        then.reports.retain(|r| r.filing.filed.as_str() <= cut);
        let then = build(&[then], &known(moving(100.0)), &json!({}), 4);
        // The next day's close is the one thing a row holds about its future, for trading
        // on: the last row known on the day cannot have it, and nothing else may differ.
        let without_next = |rows: &Value| -> Vec<Value> {
            let mut rows = rows.as_array().unwrap().clone();
            for row in &mut rows {
                let row = row.as_object_mut().unwrap();
                row.remove("next_trade_date");
                row.remove("next_adj_close");
            }
            rows
        };
        let last = then.market["prices"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .clone();
        assert_eq!(last["trade_date"], cut);
        assert!(last.get("next_adj_close").is_none());
        let earlier = &then.market["prices"].as_array().unwrap()[0];
        assert!(earlier["next_adj_close"].is_number(), "{earlier}");
        for table in ["prices", "financials", "filings"] {
            let (rows, all) = (
                without_next(&then.market[table]),
                without_next(&full.market[table]),
            );
            assert!(!rows.is_empty() && rows.len() < all.len(), "{table}");
            for row in &rows {
                assert!(all.contains(row), "{table} changed: {row}");
            }
        }
        // The index is cut the same way.
        let (index, all) = (
            without_next(&then.market["index"]["prices"]),
            without_next(&full.market["index"]["prices"]),
        );
        assert!(!index.is_empty() && index.iter().all(|row| all.contains(row)));
    }
}
