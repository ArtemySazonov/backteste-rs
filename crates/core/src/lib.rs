mod engine;
pub use engine::BacktestEngine;
mod config;
mod execution;
pub use config::{FeeSchedule, ImpactModel, ObservationBoundary, ReplayConfig};
mod strategy;
pub use strategy::{
    ConfigError, ExecutionReport, Fill, MarketOrder, RustStrategy, StrategyContext,
    StrategyDecision, StrategyFactory, StrategySpec,
};
mod model;
pub use model::{BacktestConfig, ExecutionError, InstrumentConfig, RunError, RunReport};
mod events;
pub use events::*;
mod book;
pub use book::{BookCompleteness, BookError, BookSnapshot, Level};
mod decimal;
pub use decimal::{Decimal, DecimalError};

#[cfg(test)]
mod tests;
