//! Provider-neutral L3 replay, native signals and paper execution.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

mod accounting;
pub mod backtest;
pub use accounting::*;
mod contracts;
pub use contracts::*;
mod dates;
pub use dates::{date_from_ymd, parse_session_date};
mod clock;
pub use clock::*;
mod incremental;
pub use incremental::*;
mod branch;
pub use branch::HistoryBranch;
mod decimal;
mod execution;
pub use execution::{protective_limit, quote, sweep_levels};
pub mod matching;
pub use matching::*;
pub mod features;
pub mod orderbook;
mod portfolio;
mod replay;
pub mod straml;
pub mod strategies;

pub use backtest::*;
pub use decimal::*;
pub use features::*;
pub use orderbook::*;
pub use portfolio::*;
pub use strategies::*;

const DEFAULT_MAX_EXECUTION_REPORTS: usize = 1_000_000;
const DEFAULT_MAX_POSITION: u64 = 1_000_000_000;

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct InstrumentId(pub String);
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct OrderId(pub u64);
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct TradeId(pub u64);
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize,
)]
pub struct EventSeq(pub u64);
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Timestamp {
    pub raw: String,
    pub micros_since_midnight: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum Side {
    Buy,
    Sell,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum OrderAction {
    Add,
    Cancel,
    Trade,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OrderEvent {
    pub sequence: EventSeq,
    pub instrument: InstrumentId,
    pub side: Side,
    pub timestamp: Timestamp,
    pub order_id: OrderId,
    pub action: OrderAction,
    pub price: Decimal,
    pub volume: u64,
    pub trade_id: Option<TradeId>,
    pub trade_price: Option<Decimal>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeedError(pub String);
impl From<String> for FeedError {
    fn from(value: String) -> Self {
        Self(value)
    }
}
impl From<&str> for FeedError {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}
pub trait EventSource {
    fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ObservationBoundary {
    EachRecord,
    CompletedTradePair,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FeeSchedule {
    pub rate: Decimal,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ImpactModel {
    pub per_unit: Decimal,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReplayConfig {
    #[serde(default, skip_serializing_if = "OrderBookBackend::is_tree")]
    pub book_backend: OrderBookBackend,
    /// Count out-of-bound trade pairs by default. A verified feed whose
    /// positive order prices are firm limits may opt into strict rejection.
    #[serde(default)]
    pub reject_trade_price_anomalies: bool,
    pub pending_trade_pair_limit: usize,
    pub completed_trade_pair_limit: usize,
    pub max_execution_reports: usize,
    pub max_position: u64,
    pub observation: ObservationBoundary,
    pub fee_schedule: FeeSchedule,
    pub impact: ImpactModel,
}
impl Default for ReplayConfig {
    fn default() -> Self {
        Self {
            book_backend: OrderBookBackend::Tree,
            reject_trade_price_anomalies: false,
            pending_trade_pair_limit: 100_000,
            completed_trade_pair_limit: 1_000_000,
            max_execution_reports: DEFAULT_MAX_EXECUTION_REPORTS,
            max_position: DEFAULT_MAX_POSITION,
            observation: ObservationBoundary::CompletedTradePair,
            fee_schedule: FeeSchedule {
                rate: Decimal::new(0, 0).expect("zero has a valid scale"),
            },
            impact: ImpactModel {
                per_unit: Decimal::new(0, 0).expect("zero has a valid scale"),
            },
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub price: Decimal,
    pub quantity: u64,
    pub fee: Decimal,
    pub impact: Decimal,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ExecutionReport {
    pub fills: Vec<Fill>,
    pub vwap: Option<Decimal>,
    pub remainder: u64,
    pub fees: Decimal,
    pub impact_proxy: Decimal,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MarketOrder {
    pub instrument: InstrumentId,
    pub side: Side,
    pub quantity: u64,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct InstrumentConfig {
    pub id: InstrumentId,
    pub price_scale: u32,
    pub quantity_scale: u32,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BacktestConfig {
    pub instruments: Vec<InstrumentConfig>,
    pub starting_cash_rub: Decimal,
    pub replay: ReplayConfig,
    pub strategies: Vec<StrategySpec>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunReport {
    pub executions: Vec<ExecutionReport>,
    pub final_cash_rub: Decimal,
    pub event_count: u64,
    pub trade_price_anomalies: u64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExecutionError {
    UnknownInstrument,
    InvalidPrice,
    Unavailable,
    InvalidQuantity,
    InsufficientCash,
    InsufficientPosition,
    Overflow,
    ReportLimit,
    PositionLimit,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RunError {
    Config(ConfigError),
    Output(String),
    Feature(String),
    Source(String),
    Feed(FeedError),
    Book(BookError),
    Execution(ExecutionError),
    UnmatchedTrade(usize),
    InvalidTrade,
    TradePriceOutsideLimit,
    Timestamp,
    SeenTradeLimit,
    Poisoned,
}

#[cfg(test)]
mod tests;
