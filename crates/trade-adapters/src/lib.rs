#![forbid(unsafe_code)]
//! External systems: point-in-time market data, a paper broker, a chat model behind the
//! OpenAI-compatible API, and the sources a market file is built from (SEC EDGAR for
//! annual reports, Yahoo for prices). Nothing here touches the database.

mod broker;
mod dataset;
mod market;
mod model;
mod sec;
mod yahoo;

pub use broker::{BrokerFault, BrokerOrderLine, BrokerOrderReceipt, PaperBroker};
pub use dataset::{Company, Dataset, Report, Sources, build as build_dataset, control_for};
pub use market::{FixtureMarket, ScopedView};
pub use model::{ChatMessage, ChatModel, Reply};
pub use sec::{
    AnnualFiling, SEARCHED_FOR, SOURCE_10K, SecClient, Statement, annual_filings, kept_text,
    section_names, sections, statement, trigger_words, whole_sections,
};
pub use yahoo::{Day, PriceHistory, fetch_prices, kept_prices, last_closed_session, parse_chart};
