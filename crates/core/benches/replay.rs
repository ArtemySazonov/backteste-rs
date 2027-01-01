use backteste_rs_core::{
    BacktestConfig, BacktestEngine, Book, Decimal, EventSeq, EventSource, FeedError,
    InstrumentConfig, InstrumentId, NativeStrategy, ObservationBoundary, OrderAction,
    OrderBookBackend, OrderEvent, OrderId, ReplayConfig, Side, Timestamp, TradeId,
};
use criterion::{criterion_group, criterion_main, BatchSize, Criterion, Throughput};
use std::hint::black_box;

mod straml;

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

/// Keep the old band live while a new band arrives, then cancel old orders
/// by ID. Both workloads do identical work apart from the size of the move.
fn depth_events(jump: bool) -> Vec<OrderEvent> {
    let mut rows = Vec::new();
    let mut previous = Vec::new();
    for block in 0..128 {
        let center = if jump && block % 2 == 1 {
            100_000_000
        } else {
            10_000 + block
        };
        let mut current = Vec::new();
        for n in 0..OPEN_ORDERS {
            let buy = n % 2 == 0;
            let offset = i128::from(n / 2 + 1);
            let id = (rows.len() + 1) as u64;
            let event = OrderEvent {
                sequence: EventSeq(id),
                instrument: InstrumentId("TEST".into()),
                side: if buy { Side::Buy } else { Side::Sell },
                timestamp: Timestamp {
                    raw: String::new(),
                    micros_since_midnight: id,
                },
                order_id: OrderId(id),
                action: OrderAction::Add,
                price: Decimal::new(center + if buy { -offset } else { offset }, 2).unwrap(),
                volume: 10,
                trade_id: None,
                trade_price: None,
            };
            current.push(event.clone());
            rows.push(event);
        }
        for event in previous {
            let id = (rows.len() + 1) as u64;
            rows.push(OrderEvent {
                sequence: EventSeq(id),
                action: OrderAction::Cancel,
                timestamp: Timestamp {
                    raw: String::new(),
                    micros_since_midnight: id,
                },
                ..event
            });
        }
        previous = current;
    }
    rows
}

fn price_levels(c: &mut Criterion) {
    let mut group = c.benchmark_group("l3_depth");
    for (workload, jump) in [("local", false), ("jumps", true)] {
        let rows = depth_events(jump);
        group.throughput(Throughput::Elements(rows.len() as u64));
        for (name, backend) in [
            ("tree", OrderBookBackend::Tree),
            (
                "ring",
                OrderBookBackend::Ring {
                    capacity: 128,
                    price_scale: 2,
                },
            ),
        ] {
            group.bench_function(format!("{workload}/{name}"), |b| {
                b.iter(|| {
                    let mut book = Book::with_backend(backend).unwrap();
                    for event in &rows {
                        book.apply(event).unwrap();
                        black_box(book.best_bid());
                        black_box(book.best_ask());
                    }
                    assert_eq!(book.order_count(), OPEN_ORDERS as usize);
                })
            });
        }
    }
    group.finish();
}

fn strategies(c: &mut Criterion) {
    let id = InstrumentId("TEST".into());
    let quotes = straml::quotes();
    let mut group = c.benchmark_group("straml");
    group.bench_function("setup_native_twap", |b| {
        b.iter(|| straml::native_quotes(black_box(&id)));
    });
    group.bench_function("compile_twap", |b| {
        b.iter(|| straml::Case::Twap.compile(black_box(&id)));
    });
    group.throughput(Throughput::Elements(straml::QUOTES));
    let clock_source = straml::clock_source();
    group.bench_function("clock_twap", |b| {
        b.iter_batched_ref(
            || backteste_rs_core::straml::Program::compile(&clock_source, &[]).unwrap(),
            |program| {
                for (i, &quote) in quotes.iter().enumerate() {
                    let d = program
                        .on_clock(1, i as u64 * 1_000_000, Some(quote), &[])
                        .unwrap();
                    black_box(d);
                }
            },
            BatchSize::PerIteration,
        );
    });
    for (name, case) in straml::CASES {
        group.bench_function(name, |b| {
            b.iter_batched_ref(
                || case.compile(&id),
                |strategy| case.run(|i, t| strategy.on_quote(&id, 1, t, quotes[i])),
                BatchSize::PerIteration,
            );
        });
    }
    for (name, case) in straml::TWAP_CASES {
        group.bench_function(format!("native_{name}"), |b| {
            b.iter_batched_ref(
                || straml::native_quotes(&id),
                |strategy| case.run(|i, t| strategy(&id, t, quotes[i])),
                BatchSize::PerIteration,
            );
        });
    }
    let snapshots = straml::Snapshots::new(&id, &quotes);
    for (name, case) in straml::TWAP_CASES {
        for implementation in ["rust", "straml"] {
            group.bench_function(format!("decide/{name}/{implementation}"), |b| {
                b.iter_batched_ref(
                    || -> Box<dyn NativeStrategy> {
                        match implementation {
                            "rust" => Box::new(straml::native_book(&id)),
                            _ => Box::new(straml::straml_book(&id)),
                        }
                    },
                    |strategy| case.run(|i, t| strategy.decide(&snapshots.view(&id, i, t))),
                    BatchSize::PerIteration,
                );
            });
        }
    }
    group.finish();
}

criterion_group!(benches, benchmark, price_levels, strategies);
criterion_main!(benches);
