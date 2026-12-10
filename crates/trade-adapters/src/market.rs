//! Point-in-time market data from a fixture file such as `fixtures/market.json`.
//!
//! For each date it shows only what was public then: securities listed and not yet
//! delisted, each one's latest financials filed by that date, and its latest price on or
//! before it. What happened afterwards (returns, delistings) is kept apart and only the
//! backtest asks for it.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Map, Value};
use trade_core::{
    AsOfDate, FilingDate, PeriodEndDate, PitMarketSource, PitSecuritySnapshot, ReadOnlyPitView,
    UntrustedFiling, date_of_day, day_number,
};

/// Fields the point-in-time rules look at are typed; `rest` keeps the others as they are.
#[derive(Debug, Deserialize)]
struct Security {
    ticker: String,
    market: String,
    list_date: String,
    delist_date: Option<String>,
    /// What a holder got back when the security was delisted. Never part of a snapshot.
    #[serde(default)]
    delist_return: Option<f64>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
struct Financial {
    record_id: String,
    ticker: String,
    /// `10-K` or `10-Q`. Data built before quarterly reports were read does not say: its
    /// reports are annual.
    #[serde(default)]
    form: Option<String>,
    filing_date: String,
    /// The first day whose close may use it. Data built before this was recorded uses the
    /// filing date.
    #[serde(default)]
    public_from: Option<String>,
    period_end: String,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl Financial {
    fn public_from(&self) -> &str {
        self.public_from.as_deref().unwrap_or(&self.filing_date)
    }

    fn quarterly(&self) -> bool {
        self.form.as_deref() == Some("10-Q")
    }
}

#[derive(Debug, Deserialize)]
struct Price {
    ticker: String,
    trade_date: String,
    /// The close adjusted for splits and dividends, for returns only. Without it the
    /// plain close is used. Never part of a snapshot.
    #[serde(default)]
    adj_close: Option<f64>,
    /// The next trading day's adjusted close: what a decision at this close trades at. For
    /// returns only, and never part of a snapshot, since it lies in this row's future.
    #[serde(default)]
    next_adj_close: Option<f64>,
    /// Typed only so that it never reaches a snapshot.
    #[serde(default)]
    #[allow(dead_code)]
    next_trade_date: Option<String>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl Price {
    /// The price a holding is bought or sold at by a decision at this row's close: the next
    /// trading day's close where the data gives it, else this one.
    fn traded_at(&self) -> Result<f64, String> {
        self.next_adj_close
            .or(self.adj_close)
            .or_else(|| self.rest.get("close_price")?.as_f64())
            .filter(|p| *p > 0.0)
            .ok_or_else(|| format!("bad_price:{}:{}", self.ticker, self.trade_date))
    }
}

/// A broad market index, as month-end rows like the securities' own.
#[derive(Debug, Deserialize)]
struct Index {
    #[serde(default)]
    ticker: String,
    prices: Vec<IndexPrice>,
}

#[derive(Debug, Deserialize)]
struct IndexPrice {
    trade_date: String,
    adj_close: f64,
    #[serde(default)]
    next_adj_close: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct Filing {
    record_id: String,
    ticker: String,
    source: String,
    #[serde(default)]
    section: String,
    period_end: String,
    filing_date: String,
    /// As for [`Financial`]: when it may be used, with the filing date as the fallback.
    #[serde(default)]
    public_from: Option<String>,
    content: String,
}

impl Filing {
    fn public_from(&self) -> &str {
        self.public_from.as_deref().unwrap_or(&self.filing_date)
    }
}

#[derive(Debug, Deserialize)]
struct Fixture {
    securities: Vec<Security>,
    financials: Vec<Financial>,
    prices: Vec<Price>,
    filings: Vec<Filing>,
    #[serde(default)]
    agent_calibration: BTreeMap<String, f64>,
    /// What whoever built this data says about it, such as how the universe was chosen.
    #[serde(default)]
    assumptions: Vec<String>,
    #[serde(default)]
    index: Option<Index>,
    #[serde(default)]
    events: Vec<Event>,
}

/// A filing that says something went wrong with the accounts.
#[derive(Debug, Deserialize)]
struct Event {
    ticker: String,
    kind: String,
    filing_date: String,
    public_from: String,
}

/// The events of `ticker` in the year before `as_of`: public by its close, and not older,
/// as `kind:filing date`.
fn within_a_year(events: &[Event], ticker: &str, as_of: &AsOfDate) -> Vec<String> {
    let year_before = date_of_day(day_number(as_of.as_str()) - 365);
    (events.iter())
        .filter(|e| e.ticker == ticker && e.public_from.as_str() <= as_of.as_str())
        .filter(|e| e.public_from > year_before)
        .map(|e| format!("{}:{}", e.kind, e.filing_date))
        .collect()
}

/// Market data loaded from a fixture. Cheap to clone.
#[derive(Debug, Clone)]
pub struct FixtureMarket(Arc<Fixture>);

impl FixtureMarket {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Self::parse(&raw)
    }

    pub fn parse(json: &str) -> Result<Self, String> {
        let mut fixture: Fixture =
            serde_json::from_str(json).map_err(|e| format!("bad market fixture: {e}"))?;
        fixture.securities.sort_by(|a, b| a.ticker.cmp(&b.ticker));
        Ok(Self(Arc::new(fixture)))
    }

    /// Starting calibration per agent, to seed the store with.
    pub fn seed_calibrations(&self) -> &BTreeMap<String, f64> {
        &self.0.agent_calibration
    }

    /// The assumptions behind this data, which go into every contract and delivery made
    /// from it. Data that states none says so, rather than claiming to be unbiased.
    pub fn assumptions(&self) -> Vec<String> {
        if self.0.assumptions.is_empty() {
            return vec!["data_assumptions_not_stated".into()];
        }
        self.0.assumptions.clone()
    }

    /// What a worker may read: filings in `markets` only, and the given calibrations.
    pub fn view(&self, markets: Vec<String>, calibrations: BTreeMap<String, f64>) -> ScopedView {
        ScopedView {
            market: self.clone(),
            markets,
            calibrations,
            sources: Vec::new(),
        }
    }

    /// Securities active on `as_of` in `markets`, with their latest financials filed by
    /// then and their latest price on or before it, by ticker.
    fn active(&self, as_of: &AsOfDate, markets: &[String]) -> Vec<(&Security, &Financial, &Price)> {
        let day = as_of.as_str();
        self.0
            .securities
            .iter()
            .filter(|s| markets.contains(&s.market) && s.list_date.as_str() <= day)
            .filter(|s| s.delist_date.as_deref().is_none_or(|d| d >= day))
            .filter_map(|s| {
                let financial = self
                    .0
                    .financials
                    .iter()
                    .filter(|f| f.ticker == s.ticker && f.public_from() <= day)
                    // The latest period reported by then: a 10-K filed late does not put an
                    // older year before a quarter already reported.
                    .max_by(|a, b| {
                        (&a.period_end, &a.filing_date).cmp(&(&b.period_end, &b.filing_date))
                    })?;
                let price = self
                    .0
                    .prices
                    .iter()
                    .filter(|p| p.ticker == s.ticker && p.trade_date.as_str() <= day)
                    .max_by(|a, b| a.trade_date.cmp(&b.trade_date))?;
                Some((s, financial, price))
            })
            .collect()
    }

    /// Whether a filing or financial record exists and was public on `as_of`. Used to check
    /// what the specialists cite.
    pub fn record_public(&self, record_id: &str, as_of: &AsOfDate) -> bool {
        let filed = |date: &str| date <= as_of.as_str();
        self.0
            .filings
            .iter()
            .any(|f| f.record_id == record_id && filed(f.public_from()))
            || self
                .0
                .financials
                .iter()
                .any(|f| f.record_id == record_id && filed(f.public_from()))
    }

    /// Where a filing came from, such as `SEC_EDGAR_10K`. `None` for a record that is not a
    /// filing.
    pub fn filing_source(&self, record_id: &str) -> Option<&str> {
        let filings = &self.0.filings;
        let filing = filings.iter().find(|f| f.record_id == record_id)?;
        Some(filing.source.as_str())
    }

    /// The market index the data carries, by its ticker, if any.
    pub fn index(&self) -> Option<&str> {
        self.0.index.as_ref().map(|i| i.ticker.as_str())
    }

    /// The last day with a price: the latest date this data can answer for.
    pub fn last_trade_date(&self) -> Option<&str> {
        self.0.prices.iter().map(|p| p.trade_date.as_str()).max()
    }

    fn market_of(&self, ticker: &str) -> Option<&str> {
        self.0
            .securities
            .iter()
            .find(|s| s.ticker == ticker)
            .map(|s| s.market.as_str())
    }

    /// The day the latest annual accounts of `ticker` public on `as_of` were filed. The
    /// texts are of annual reports, so a 10-Q since then is no later report whose text is
    /// missing: the company's last annual report is still the one to read.
    fn accounts_filed(&self, ticker: &str, as_of: &AsOfDate) -> Option<&str> {
        let filed = (self.0.financials.iter())
            .filter(|f| f.ticker == ticker && f.public_from() <= as_of.as_str())
            .filter(|f| !f.quarterly());
        filed.map(|f| f.filing_date.as_str()).max()
    }

    fn filings(&self, ticker: &str, as_of: &AsOfDate) -> Result<Vec<UntrustedFiling>, String> {
        let mut visible: Vec<&Filing> = self
            .0
            .filings
            .iter()
            .filter(|f| f.ticker == ticker && f.public_from() <= as_of.as_str())
            .collect();
        visible.sort_by(|a, b| {
            b.filing_date
                .cmp(&a.filing_date)
                .then_with(|| a.record_id.cmp(&b.record_id))
        });
        visible.into_iter().map(untrusted).collect()
    }

    /// Every report from one of `sources`, as its sections, oldest first: what was filed
    /// together by one company on one day. For measuring how well a reader reads.
    pub fn reports(&self, sources: &[String]) -> Result<Vec<Vec<UntrustedFiling>>, String> {
        let mut by: BTreeMap<(&str, &str), Vec<&Filing>> = BTreeMap::new();
        for f in self
            .0
            .filings
            .iter()
            .filter(|f| sources.contains(&f.source))
        {
            by.entry((f.filing_date.as_str(), f.ticker.as_str()))
                .or_default()
                .push(f);
        }
        by.into_values()
            .map(|report| report.into_iter().map(untrusted).collect())
            .collect()
    }
}

fn untrusted(f: &Filing) -> Result<UntrustedFiling, String> {
    let period_end = PeriodEndDate::new(&f.period_end).map_err(|e| e.0)?;
    let filing_date = FilingDate::new(&f.filing_date).map_err(|e| e.0)?;
    UntrustedFiling::new(
        &f.record_id,
        &f.ticker,
        &f.source,
        period_end,
        filing_date,
        &f.content,
    )
    .map(|filing| filing.in_section(&f.section))
    .map_err(|e| e.0)
}

/// One snapshot row: the security's name and delisting, the financials' market, industry
/// and figures, and the price as of that date.
///
/// A price row that carries a market value makes valuation follow the price. That value was
/// worked out with the report on file on the row's own day, which between a new report and
/// the next price row is the report before. So the snapshot values its own report at the
/// row's close: this year's earnings are never set against last year's debt and shares.
fn snapshot_of(s: &Security, f: &Financial, p: &Price) -> Result<PitSecuritySnapshot, String> {
    let mut row = s.rest.clone();
    row.extend(f.rest.clone());
    row.extend(p.rest.clone());
    let number = |from: &Map<String, Value>, key: &str| from.get(key).and_then(Value::as_f64);
    let close_and_shares = number(&p.rest, "close_price").zip(number(&f.rest, "shares_out"));
    if let (true, Some((close, shares))) = (p.rest.contains_key("market_cap"), close_and_shares) {
        let market_cap = close * shares;
        let net_debt =
            number(&f.rest, "total_debt").unwrap_or(0.0) - number(&f.rest, "cash").unwrap_or(0.0);
        row.insert("market_cap".into(), market_cap.into());
        row.insert("enterprise_value".into(), (market_cap + net_debt).into());
    }
    for (key, value) in [
        ("ticker", Value::from(s.ticker.as_str())),
        ("list_date", Value::from(s.list_date.as_str())),
        ("fin_record_id", Value::from(f.record_id.as_str())),
        ("period_end", Value::from(f.period_end.as_str())),
        ("filing_date", Value::from(f.filing_date.as_str())),
        ("trade_date", Value::from(p.trade_date.as_str())),
    ] {
        row.insert(key.into(), value);
    }
    serde_json::from_value(Value::Object(row)).map_err(|e| format!("bad row for {}: {e}", s.ticker))
}

impl PitMarketSource for FixtureMarket {
    fn get_pit_snapshot(
        &self,
        as_of: &AsOfDate,
        markets: &[String],
    ) -> Result<Vec<PitSecuritySnapshot>, String> {
        self.active(as_of, markets)
            .into_iter()
            .map(|(s, f, p)| {
                let mut snapshot = snapshot_of(s, f, p)?;
                snapshot.filing_events = within_a_year(&self.0.events, &s.ticker, as_of);
                Ok(snapshot)
            })
            .collect()
    }

    fn get_returns(
        &self,
        from: &AsOfDate,
        to: &AsOfDate,
        markets: &[String],
    ) -> Result<BTreeMap<String, f64>, String> {
        let end = to.as_str();
        self.active(from, markets)
            .into_iter()
            .map(|(s, _, bought)| {
                let ticker = &s.ticker;
                if s.delist_date.as_deref().is_some_and(|day| day <= end) {
                    let lost = s
                        .delist_return
                        .ok_or_else(|| format!("missing_delist_return:{ticker}"))?;
                    return Ok((ticker.clone(), lost));
                }
                let sold = self
                    .0
                    .prices
                    .iter()
                    .filter(|p| &p.ticker == ticker && p.trade_date.as_str() <= end)
                    .max_by(|a, b| a.trade_date.cmp(&b.trade_date))
                    .filter(|p| p.trade_date > bought.trade_date)
                    .ok_or_else(|| format!("missing_price:{ticker}:{end}"))?;
                Ok((
                    ticker.clone(),
                    sold.traded_at()? / bought.traded_at()? - 1.0,
                ))
            })
            .collect()
    }

    fn get_market_return(&self, from: &AsOfDate, to: &AsOfDate) -> Result<Option<f64>, String> {
        let Some(index) = &self.0.index else {
            return Ok(None);
        };
        let on = |day: &str| {
            (index.prices.iter())
                .filter(|p| p.trade_date.as_str() <= day)
                .max_by(|a, b| a.trade_date.cmp(&b.trade_date))
        };
        let (Some(bought), Some(sold)) = (on(from.as_str()), on(to.as_str())) else {
            return Ok(None);
        };
        let traded = |p: &IndexPrice| p.next_adj_close.unwrap_or(p.adj_close);
        if sold.trade_date <= bought.trade_date || traded(bought) <= 0.0 {
            return Ok(None);
        }
        Ok(Some(traded(sold) / traded(bought) - 1.0))
    }
}

/// A worker's read-only window: filings in its authorised markets, and calibrations.
#[derive(Debug, Clone)]
pub struct ScopedView {
    market: FixtureMarket,
    markets: Vec<String>,
    calibrations: BTreeMap<String, f64>,
    /// When not empty, only the latest report from these sources is shown.
    sources: Vec<String>,
}

impl ScopedView {
    /// The same view, showing only the latest report from the official `sources`: what a
    /// specialist may rest a claim on. Older reports are left out, so a red flag in a report
    /// filed years ago does not veto a company for good. A report filed before the latest
    /// accounts is an older one too: when the report those accounts come from has no text,
    /// nothing is shown, and the reader says it had no text. An empty list shows everything.
    pub fn official(mut self, sources: &[String]) -> Self {
        self.sources = sources.to_vec();
        self
    }
}

impl ReadOnlyPitView for ScopedView {
    fn get_pit_filings(
        &self,
        ticker: &str,
        as_of: &AsOfDate,
    ) -> Result<Vec<UntrustedFiling>, String> {
        // One answer whether the ticker is unknown or in another market, naming neither: a
        // worker must not learn what lies outside its markets from being refused.
        let authorised = |m: &str| self.markets.iter().any(|a| a == m);
        match self.market.market_of(ticker) {
            Some(m) if authorised(m) => {
                let mut filings = self.market.filings(ticker, as_of)?;
                if !self.sources.is_empty() {
                    // Newest first: keep the texts of the latest official report.
                    filings.retain(|f| self.sources.contains(&f.source));
                    let latest = filings.first().map(|f| f.filing_date.clone());
                    filings.retain(|f| Some(&f.filing_date) == latest.as_ref());
                    // The accounts are of a later report than this text: what the company
                    // said then is not read as what it says now.
                    let accounts = self.market.accounts_filed(ticker, as_of);
                    if latest.as_ref().map(FilingDate::as_str) < accounts {
                        filings.clear();
                    }
                }
                Ok(filings)
            }
            _ => Err(format!(
                "permission_denied:{ticker} is not in the authorised markets {:?}",
                self.markets
            )),
        }
    }

    fn get_agent_calibration(&self, agent_name: &str) -> f64 {
        self.calibrations.get(agent_name).copied().unwrap_or(0.75)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn market() -> FixtureMarket {
        FixtureMarket::load(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/market.json"
        ))
        .unwrap()
    }

    /// Data says what it assumes; data that says nothing is not taken to be unbiased.
    #[test]
    fn assumptions_come_from_the_data() {
        let stated = market().assumptions();
        assert!(
            stated.contains(&"survivorship:universe_is_point_in_time_with_delisted".to_string())
        );
        let silent = r#"{"securities": [], "financials": [], "prices": [], "filings": []}"#;
        let silent = FixtureMarket::parse(silent).unwrap();
        assert_eq!(silent.assumptions(), ["data_assumptions_not_stated"]);
    }

    fn tickers(market: &FixtureMarket, day: &str) -> Vec<String> {
        let as_of = AsOfDate::new(day).unwrap();
        market
            .get_pit_snapshot(&as_of, &["US".to_string()])
            .unwrap()
            .into_iter()
            .map(|s| s.ticker)
            .collect()
    }

    #[test]
    fn snapshots_show_only_what_was_public_on_the_day() {
        let market = market();
        let us = ["US".to_string()];
        for day in ["2024-06-30", "2025-06-30", "2026-02-10", "2026-05-01"] {
            let as_of = AsOfDate::new(day).unwrap();
            let snapshot = market.get_pit_snapshot(&as_of, &us).unwrap();
            assert!(!snapshot.is_empty(), "{day}");
            for row in &snapshot {
                assert!(
                    row.filing_date.is_visible_at(&as_of),
                    "{} on {day}",
                    row.ticker
                );
                assert!(row.trade_date.as_str() <= day);
            }
        }
        // Delisted on 2026-03-15: present before, gone after.
        assert!(tickers(&market, "2026-02-10").contains(&"DEBT_FAIL".to_string()));
        assert!(!tickers(&market, "2026-05-01").contains(&"DEBT_FAIL".to_string()));
        assert!(
            market
                .get_pit_snapshot(&AsOfDate::new("2026-02-10").unwrap(), &[])
                .unwrap()
                .is_empty()
        );
    }

    /// An event counts from its first close and for a year: not before, not after.
    #[test]
    fn an_event_counts_for_the_year_after_it_was_public() {
        let event = |ticker: &str, public: &str| Event {
            ticker: ticker.into(),
            kind: "auditor_change".into(),
            filing_date: "2014-07-30".into(),
            public_from: public.into(),
        };
        let events = [event("HON", "2014-07-31"), event("ABT", "2014-07-31")];
        let on = |d: &str| within_a_year(&events, "HON", &AsOfDate::new(d).unwrap());
        assert!(on("2014-07-30").is_empty());
        assert_eq!(on("2014-07-31"), ["auditor_change:2014-07-30"]);
        assert_eq!(on("2015-07-30").len(), 1);
        assert!(on("2015-07-31").is_empty());
    }

    /// A decision at a close trades at the next day's close where the data gives it, for
    /// the securities and the index alike; the next day's price never reaches a snapshot.
    #[test]
    fn a_decision_at_a_close_trades_at_the_next_one() {
        let data = serde_json::json!({
            "securities": [{"ticker": "A", "market": "US", "list_date": "2000-01-01"}],
            "financials": [{"record_id": "F", "ticker": "A", "filing_date": "2023-02-01",
                            "period_end": "2022-12-31"}],
            "prices": [
                {"ticker": "A", "trade_date": "2024-01-31", "adj_close": 100.0,
                 "next_trade_date": "2024-02-01", "next_adj_close": 110.0},
                {"ticker": "A", "trade_date": "2024-02-29", "adj_close": 120.0,
                 "next_trade_date": "2024-03-01", "next_adj_close": 121.0},
                {"ticker": "A", "trade_date": "2024-03-28", "adj_close": 130.0},
            ],
            "filings": [],
            "index": {"ticker": "SPY", "prices": [
                {"trade_date": "2024-01-31", "adj_close": 400.0, "next_adj_close": 404.0},
                {"trade_date": "2024-03-28", "adj_close": 420.0},
            ]},
        });
        let market = FixtureMarket::parse(&data.to_string()).unwrap();
        let day = |d: &str| AsOfDate::new(d).unwrap();
        let us = ["US".to_string()];
        // Bought at 110 the day after January's close, sold at 121 the day after February's.
        let earned = market
            .get_returns(&day("2024-01-31"), &day("2024-02-29"), &us)
            .unwrap();
        assert!((earned["A"] - 0.1).abs() < 1e-12, "{earned:?}");
        // The last row has no next day: it trades at its own close.
        let earned = market
            .get_returns(&day("2024-02-29"), &day("2024-03-28"), &us)
            .unwrap();
        assert!(
            (earned["A"] - (130.0 / 121.0 - 1.0)).abs() < 1e-12,
            "{earned:?}"
        );
        let index = market
            .get_market_return(&day("2024-01-31"), &day("2024-03-28"))
            .unwrap();
        assert!((index.unwrap() - (420.0 / 404.0 - 1.0)).abs() < 1e-12);
        assert_eq!(market.index(), Some("SPY"));
    }

    /// A report accepted after the close counts from the next day, its figures and its texts
    /// alike. Data that does not say when falls back to the filing date.
    #[test]
    fn a_report_counts_from_its_first_close() {
        let data = serde_json::json!({
            "securities": [{"ticker": "GIS", "market": "US", "list_date": "2000-01-01"}],
            "financials": [
                {"record_id": "FY20", "ticker": "GIS", "filing_date": "2020-07-02",
                 "period_end": "2020-05-31"},
                {"record_id": "FY21", "ticker": "GIS", "filing_date": "2021-06-30",
                 "public_from": "2021-07-01", "period_end": "2021-05-30"},
            ],
            "prices": [],
            "filings": [{"record_id": "FY21:mdna", "ticker": "GIS", "source": "SEC_EDGAR_10K",
                         "section": "mdna", "period_end": "2021-05-30",
                         "filing_date": "2021-06-30", "public_from": "2021-07-01",
                         "content": "text"}],
        });
        let market = FixtureMarket::parse(&data.to_string()).unwrap();
        let day = |d: &str| AsOfDate::new(d).unwrap();
        assert!(market.record_public("FY20", &day("2020-07-02")));
        for record in ["FY21", "FY21:mdna"] {
            assert!(
                !market.record_public(record, &day("2021-06-30")),
                "{record}"
            );
            assert!(market.record_public(record, &day("2021-07-01")), "{record}");
        }
        let view = market.view(vec!["US".into()], BTreeMap::new());
        let read = |d: &str| view.get_pit_filings("GIS", &day(d)).unwrap().len();
        assert_eq!((read("2021-06-30"), read("2021-07-01")), (0, 1));
    }

    /// Returns run from one date to the next, for exactly the securities in the first
    /// date's snapshot; a delisting in between pays the delisting return.
    #[test]
    fn returns_are_what_a_holder_earned_between_two_dates() {
        let market = market();
        let us = ["US".to_string()];
        let day = |d: &str| AsOfDate::new(d).unwrap();
        let earned = market
            .get_returns(&day("2026-02-10"), &day("2026-05-01"), &us)
            .unwrap();
        assert_eq!(
            earned.keys().cloned().collect::<Vec<_>>(),
            tickers(&market, "2026-02-10")
        );
        assert!((earned["AAPL_MOAT"] - (242.0 / 225.0 - 1.0)).abs() < 1e-12);
        assert_eq!(earned["DEBT_FAIL"], -0.9); // delisted on 2026-03-15

        // No price after the first date: an error, not a zero return.
        let err = market
            .get_returns(&day("2026-05-01"), &day("2026-08-01"), &us)
            .unwrap_err();
        assert!(err.starts_with("missing_price:"), "{err}");

        // The adjusted close, when given, is what returns are measured with.
        let split = r#"{"securities": [{"ticker": "S", "market": "US", "list_date": "2020-01-01"}],
            "financials": [{"record_id": "F", "ticker": "S", "filing_date": "2020-02-01",
                            "period_end": "2019-12-31"}],
            "prices": [{"ticker": "S", "trade_date": "2024-01-31", "close_price": 300.0, "adj_close": 100.0},
                       {"ticker": "S", "trade_date": "2024-04-30", "close_price": 110.0, "adj_close": 110.0}],
            "filings": []}"#;
        let split = FixtureMarket::parse(split).unwrap();
        let earned = split
            .get_returns(&day("2024-01-31"), &day("2024-04-30"), &us)
            .unwrap();
        assert!((earned["S"] - 0.10).abs() < 1e-12);
    }

    #[test]
    fn workers_read_filings_only_in_their_markets() {
        let market = market();
        let as_of = AsOfDate::new("2026-02-10").unwrap();
        let us = market.view(vec!["US".into()], BTreeMap::new());
        assert!(!us.get_pit_filings("TRAP_CO", &as_of).unwrap().is_empty());
        // Refused the same way whether the ticker is in another market or nowhere, and the
        // refusal never says where a ticker is.
        let other = market.view(vec!["HK".into()], BTreeMap::new());
        let elsewhere = other.get_pit_filings("TRAP_CO", &as_of).unwrap_err();
        let nowhere = other.get_pit_filings("NOPE", &as_of).unwrap_err();
        assert!(elsewhere.starts_with("permission_denied") && !elsewhere.contains("US"));
        assert_eq!(
            elsewhere.replace("TRAP_CO", "?"),
            nowhere.replace("NOPE", "?")
        );
        assert_eq!(us.get_agent_calibration("moat"), 0.75);
    }

    /// A specialist's view shows official texts only; news is for whoever reads everything.
    #[test]
    fn a_view_can_be_limited_to_official_sources() {
        let data = r#"{"securities": [{"ticker": "S", "market": "US", "list_date": "2020-01-01"}],
            "financials": [], "prices": [], "filings": [
              {"record_id": "K", "ticker": "S", "source": "SEC_EDGAR_10K", "section": "mdna",
               "period_end": "2023-12-31", "filing_date": "2024-02-20", "content": "Sales rose."},
              {"record_id": "N", "ticker": "S", "source": "Wire", "period_end": "2024-03-01",
               "filing_date": "2024-03-01", "content": "Rumours."}]}"#;
        let market = FixtureMarket::parse(data).unwrap();
        let as_of = AsOfDate::new("2024-06-30").unwrap();
        let all = market.view(vec!["US".into()], BTreeMap::new());
        assert_eq!(all.get_pit_filings("S", &as_of).unwrap().len(), 2);
        let official = all.official(&["SEC_EDGAR_10K".to_string()]);
        let shown = official.get_pit_filings("S", &as_of).unwrap();
        assert_eq!(shown.len(), 1);
        assert_eq!(
            (shown[0].record_id.as_str(), shown[0].section.as_str()),
            ("K", "mdna")
        );
    }

    /// Of the official reports, only the latest one filed by the date is shown, with all
    /// its sections: an old red flag does not follow a company forever.
    #[test]
    fn a_specialist_reads_only_the_latest_official_report() {
        let data = r#"{"securities": [{"ticker": "S", "market": "US", "list_date": "2010-01-01"}],
            "financials": [], "prices": [], "filings": [
              {"record_id": "A12:mdna", "ticker": "S", "source": "SEC_EDGAR_10K", "section": "mdna",
               "period_end": "2011-12-31", "filing_date": "2012-02-20", "content": "A restatement."},
              {"record_id": "A24:mdna", "ticker": "S", "source": "SEC_EDGAR_10K", "section": "mdna",
               "period_end": "2023-12-31", "filing_date": "2024-02-20", "content": "Sales rose."},
              {"record_id": "A24:controls", "ticker": "S", "source": "SEC_EDGAR_10K",
               "section": "controls", "period_end": "2023-12-31", "filing_date": "2024-02-20",
               "content": "Effective."},
              {"record_id": "N", "ticker": "S", "source": "Wire", "period_end": "2024-03-01",
               "filing_date": "2024-03-01", "content": "Rumours."}]}"#;
        let market = FixtureMarket::parse(data).unwrap();
        let official = market
            .view(vec!["US".into()], BTreeMap::new())
            .official(&["SEC_EDGAR_10K".to_string()]);
        let ids = |date: &str| -> Vec<String> {
            let as_of = AsOfDate::new(date).unwrap();
            let shown = official.get_pit_filings("S", &as_of).unwrap();
            shown.into_iter().map(|f| f.record_id).collect()
        };
        assert_eq!(ids("2013-06-30"), ["A12:mdna"]);
        assert_eq!(ids("2024-06-30"), ["A24:controls", "A24:mdna"]);
    }

    /// The text of an older report does not stand in for the latest one. When the report
    /// the latest accounts come from has no text, a specialist is shown none: it then says
    /// it had no filing text, where it would have read the words of years ago as today's.
    #[test]
    fn an_older_report_is_not_read_in_place_of_the_latest() {
        let accounts = |id: &str, period: &str, filed: &str| {
            format!(
                r#"{{"record_id": "{id}", "ticker": "S", "market": "US", "industry": "Tech",
                    "period_end": "{period}", "filing_date": "{filed}"}}"#
            )
        };
        let data = format!(
            r#"{{"securities": [{{"ticker": "S", "market": "US", "list_date": "2010-01-01"}}],
            "financials": [{}, {}, {}], "prices": [], "filings": [
              {{"record_id": "A16:mdna", "ticker": "S", "source": "SEC_EDGAR_10K",
                "section": "mdna", "period_end": "2016-12-31", "filing_date": "2017-02-17",
                "content": "A restatement."}},
              {{"record_id": "N", "ticker": "S", "source": "Wire", "period_end": "2023-03-01",
                "filing_date": "2023-03-01", "content": "Rumours."}},
              {{"record_id": "A24:mdna", "ticker": "S", "source": "SEC_EDGAR_10K",
                "section": "mdna", "period_end": "2024-12-31", "filing_date": "2025-01-31",
                "content": "Sales rose."}}]}}"#,
            accounts("A16", "2016-12-31", "2017-02-17"),
            accounts("A22", "2022-12-31", "2023-01-27"),
            accounts("A24", "2024-12-31", "2025-01-31"),
        );
        let market = FixtureMarket::parse(&data).unwrap();
        let all = market.view(vec!["US".into()], BTreeMap::new());
        let official = all.clone().official(&["SEC_EDGAR_10K".to_string()]);
        let ids = |view: &ScopedView, date: &str| -> Vec<String> {
            let as_of = AsOfDate::new(date).unwrap();
            let shown = view.get_pit_filings("S", &as_of).unwrap();
            shown.into_iter().map(|f| f.record_id).collect()
        };
        // Read while its accounts are the latest; not once newer accounts are filed whose
        // report has no text; and the next report with a text is read again.
        assert_eq!(ids(&official, "2022-06-30"), ["A16:mdna"]);
        assert!(ids(&official, "2023-06-30").is_empty());
        assert_eq!(ids(&official, "2025-06-30"), ["A24:mdna"]);
        // Whoever reads everything is still shown everything.
        assert_eq!(ids(&all, "2023-06-30"), ["N", "A16:mdna"]);
    }
}
