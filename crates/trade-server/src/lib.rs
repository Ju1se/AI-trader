#![forbid(unsafe_code)]
//! The application: settings from files, the governed tools, and the use cases that drive
//! a task through Diagram 0. The HTTP interface and the command line sit on top.

pub mod agent;
pub mod api;
pub mod changes;
pub mod config;
pub mod data;
pub mod evaluate;
pub mod forward;
pub mod gold;
mod jsonl;
pub mod labels;
mod lesson;
pub mod readcheck;
pub mod reader;
pub mod tools;
pub mod track;
pub mod web;
pub mod workflow;

pub use agent::AgentModel;
pub use api::{App, Change};
pub use config::{Strategy, load_task_types};
pub use tools::{DRAFT_TOOL, ORDER_TOOL};
pub use workflow::{Framing, Harness, PAPER_BROKER_KEY, REBALANCE, RESEARCH, Step, TaskRequest};
