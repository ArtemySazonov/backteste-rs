use backteste_rs_core::{
    BacktestConfig, BacktestEngine, Decimal, EventSeq, EventSource, FeedError, InstrumentConfig,
    InstrumentId, ObservationBoundary, OrderAction, OrderEvent, OrderId, ReplayConfig, Side,
    Timestamp, TradeId,
};
use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use std::hint::black_box;

const OPEN_ORDERS: u64 = 128;
const ROWS: u64 = OPEN_ORDERS * 2 * 128;

/// Generate orders in blocks, then remove the same orders in source order.
/// Only engine state, never the source, grows with the number of completed trades.
struct Log {
    row: u64,
    trades: bool,
}

impl EventSource for Log {
    fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError> {
        if self.row == ROWS {
            return Ok(None);
        }
        let block = self.row / OPEN_ORDERS;
        let slot = self.row % OPEN_ORDERS;
        let id = (block / 2) * OPEN_ORDERS + slot + 1;
        let action = if block.is_multiple_of(2) {
            OrderAction::Add
        } else if self.trades {
            OrderAction::Trade
        } else {
            OrderAction::Cancel
        };
        let buy = slot.is_multiple_of(2);
        let offset = if self.trades {
            0
        } else {
            i128::from(slot / 2 + 1)
        };
        let price = Decimal::new(10_000 + if buy { -offset } else { offset }, 2).unwrap();
        self.row += 1;
        Ok(Some(OrderEvent {
            sequence: EventSeq(self.row),
            instrument: InstrumentId("TEST".into()),
            side: if buy { Side::Buy } else { Side::Sell },
            timestamp: Timestamp {
                raw: "100000000000".into(),
                micros_since_midnight: 36_000_000_000,
            },
            order_id: OrderId(id),
            action,
            price,
            volume: 1,
            trade_id: (action == OrderAction::Trade).then_some(TradeId(id.div_ceil(2))),
            trade_price: (action == OrderAction::Trade).then_some(price),
        }))
    }
}

fn replay(trades: bool) {
    let mut engine = BacktestEngine::new(BacktestConfig {
        instruments: vec![InstrumentConfig {
            id: InstrumentId("TEST".into()),
            price_scale: 2,
            quantity_scale: 0,
        }],
        starting_cash_rub: "1000000".parse().unwrap(),
        replay: ReplayConfig {
            observation: ObservationBoundary::EachRecord,
            ..ReplayConfig::default()
        },
        strategies: Vec::new(),
    })
    .unwrap();
    let report = engine.run(Log { row: 0, trades }).unwrap();
    assert_eq!(report.event_count, ROWS);
    black_box(report);
}

fn benchmark(c: &mut Criterion) {
    let mut group = c.benchmark_group("streaming_replay");
    group.throughput(Throughput::Elements(ROWS));
    for (name, trades) in [("cancel", false), ("paired_trade", true)] {
        group.bench_function(name, |b| b.iter(|| replay(trades)));
    }
    group.finish();
}

criterion_group!(benches, benchmark);
criterion_main!(benches);
