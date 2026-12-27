//! Shared fixtures for cross-module unit tests.
use super::*;

mod api;
mod book_validation;
mod branch;
mod decimal_invariants;
mod engine_errors;
mod execution_limits;
mod paper_execution;
mod replay_boundaries;
mod strategy;

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn event(
    sequence: u64,
    instrument: &str,
    side: Side,
    id: u64,
    action: OrderAction,
    price: &str,
    volume: u64,
    trade: Option<u64>,
) -> OrderEvent {
    OrderEvent {
        sequence: EventSeq(sequence),
        instrument: InstrumentId(instrument.into()),
        side,
        timestamp: Timestamp {
            raw: "100000000000".into(),
            micros_since_midnight: 36_000_000_000,
        },
        order_id: OrderId(id),
        action,
        price: dec(price),
        volume,
        trade_id: trade.map(TradeId),
        trade_price: trade.map(|_| dec(price)),
    }
}

pub(crate) fn book_of(symbol: &str, bids: &[(&str, u64)], asks: &[(&str, u64)]) -> Book {
    let mut book = Book::new();
    let mut seq = 0;
    for (side, rows) in [(Side::Buy, bids), (Side::Sell, asks)] {
        for &(price, volume) in rows {
            seq += 1;
            book.apply(&event(
                seq,
                symbol,
                side,
                seq,
                OrderAction::Add,
                price,
                volume,
                None,
            ))
            .unwrap();
        }
    }
    book
}

pub(crate) fn config(cash: &str) -> BacktestConfig {
    BacktestConfig {
        instruments: vec![InstrumentConfig {
            id: InstrumentId("X".into()),
            price_scale: 2,
            quantity_scale: 0,
        }],
        starting_cash_rub: dec(cash),
        replay: ReplayConfig {
            book_backend: OrderBookBackend::Tree,
            pending_trade_pair_limit: 8,
            completed_trade_pair_limit: 1_000_000,
            max_execution_reports: DEFAULT_MAX_EXECUTION_REPORTS,
            max_position: DEFAULT_MAX_POSITION,
            observation: ObservationBoundary::EachRecord,
            fee_schedule: FeeSchedule { rate: dec("0.01") },
            impact: ImpactModel { per_unit: dec("0") },
        },
        strategies: vec![],
    }
}

pub(crate) struct Source(pub(crate) Vec<OrderEvent>);

impl EventSource for Source {
    fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError> {
        if self.0.is_empty() {
            Ok(None)
        } else {
            Ok(Some(self.0.remove(0)))
        }
    }
}
