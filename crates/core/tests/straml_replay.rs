use backteste_rs_core::straml::{Strategy, Value};
use backteste_rs_core::*;
use std::time::Duration;

struct Rows<I>(I);

impl<I: Iterator<Item = OrderEvent>> EventSource for Rows<I> {
    fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError> {
        Ok(self.0.next())
    }
}

fn replay(boundary: ObservationBoundary) -> (BacktestEngine, RunReport) {
    let target = InstrumentId("TEST".into());
    let strategy = Strategy::compile(
        r#"strategy demo(target: ticker, position: lots, horizon: timedelta) {
            frequency = 1s;
            var size = position / 3;
            fn check_trigger() { elapsed < horizon && bid >= 99 }
            fn action() { buy(target, size, 101) }
        }"#,
        [
            (
                "target",
                Value::Ticker {
                    instrument: target.clone(),
                    lot_size: 10,
                },
            ),
            ("position", Value::Lots(3)),
            ("horizon", Value::Timedelta(Duration::from_secs(3))),
        ],
    )
    .unwrap();
    let mut engine = BacktestEngine::new(BacktestConfig {
        instruments: [target, InstrumentId("OTHER".into())]
            .map(|id| InstrumentConfig {
                id,
                price_scale: 2,
                quantity_scale: 0,
            })
            .into(),
        starting_cash_rub: "5000".parse().unwrap(),
        replay: ReplayConfig {
            observation: boundary,
            reject_trade_price_anomalies: true,
            max_position: 14,
            fee_schedule: FeeSchedule {
                rate: "0.001".parse().unwrap(),
            },
            ..Default::default()
        },
        strategies: vec![],
    })
    .unwrap();
    engine.add_strategy(strategy);

    use OrderAction::{Add, Trade};
    use Side::{Buy, Sell};
    // Each row is one second later. TEST becomes two-sided behind OTHER's
    // pending pair. Only row 7 can start the strategy's three-second horizon.
    let rows = [
        ("TEST", Sell, 1, Add, "102", 10),
        ("OTHER", Buy, 1, Add, "50", 1),
        ("OTHER", Sell, 2, Add, "50", 1),
        ("OTHER", Buy, 1, Trade, "50", 1),
        ("TEST", Buy, 2, Add, "99", 10),
        ("OTHER", Sell, 2, Trade, "50", 1),
        ("TEST", Sell, 3, Add, "100", 7),
        ("TEST", Buy, 4, Add, "99", 1),
        ("TEST", Buy, 5, Add, "99", 1),
        ("TEST", Buy, 6, Add, "99", 1),
    ];
    let events =
        rows.into_iter()
            .enumerate()
            .map(|(index, (id, side, order, action, px, volume))| {
                let seq = index as u64 + 1;
                let price = px.parse().unwrap();
                OrderEvent {
                    sequence: EventSeq(seq),
                    timestamp: Timestamp {
                        raw: String::new(),
                        micros_since_midnight: seq * 1_000_000,
                    },
                    instrument: InstrumentId(id.into()),
                    side,
                    order_id: OrderId(order),
                    action,
                    price,
                    volume,
                    trade_id: (action == Trade).then_some(TradeId(1)),
                    trade_price: (action == Trade).then_some(price),
                }
            });
    let report = engine.run(Rows(events)).unwrap();
    assert_eq!(report.trade_price_anomalies, 0);
    (engine, report)
}

#[test]
fn each_record_respects_the_global_barrier_and_paper_execution_limits() {
    let (engine, report) = replay(ObservationBoundary::EachRecord);
    assert_eq!(report.event_count, 10);
    assert_eq!(report.executions.len(), 2);
    // Both IOC orders see the same seven units at 100. The ask at 102
    // exceeds the limit, and the third request breaches the position cap.
    for execution in report.executions {
        assert_eq!((execution.executed_volume(), execution.remainder), (7, 3));
        assert_eq!(execution.vwap, Some("100".parse().unwrap()));
        assert_eq!(execution.fees, "0.7".parse().unwrap());
    }
    assert_eq!(report.final_cash_rub, "3598.6".parse().unwrap());
    let id = InstrumentId("TEST".into());
    assert_eq!(engine.account().unwrap().positions()[&id], 14);
    assert_eq!(
        engine.rejections(),
        &[(
            9,
            MarketOrder {
                instrument: id,
                quantity: 10,
                side: Side::Buy
            },
            ExecutionError::PositionLimit
        )]
    );
}

#[test]
fn another_instruments_completed_pair_cannot_trigger_an_order() {
    let (engine, report) = replay(ObservationBoundary::CompletedTradePair);
    assert_eq!(report.event_count, 10);
    assert!(report.executions.is_empty());
    assert!(engine.rejections().is_empty());
}
