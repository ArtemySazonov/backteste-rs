use crate::{
    BookError, ConfigError, Decimal, ExecutionReport, FeedError, InstrumentId, ReplayConfig,
    StrategySpec,
};

#[derive(Clone, Debug, Eq, PartialEq)]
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
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExecutionError {
    UnknownInstrument,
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
    Feed(FeedError),
    Book(BookError),
    Execution(ExecutionError),
    UnmatchedTrade(usize),
    InvalidTrade,
    Timestamp,
    SeenTradeLimit,
    Poisoned,
}
