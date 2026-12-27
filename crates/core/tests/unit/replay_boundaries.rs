use super::*;

#[test]
fn paired_trade_is_applied_once_before_observation() {
    let mut engine = BacktestEngine::new(config("1000")).unwrap();
    let events = vec![
        event(1, "X", Side::Buy, 1, OrderAction::Add, "10", 5, None),
        event(2, "X", Side::Sell, 2, OrderAction::Add, "11", 5, None),
        event(3, "X", Side::Buy, 1, OrderAction::Trade, "10", 2, Some(7)),
        event(4, "X", Side::Sell, 2, OrderAction::Trade, "11", 2, Some(7)),
    ];
    let mut events = events;
    events[3].trade_price = Some(dec("10"));
    let report = engine.run(Source(events)).unwrap();
    assert_eq!(report.event_count, 4);
    let snapshot = engine.snapshot(&InstrumentId("X".into())).unwrap();
    assert_eq!(snapshot.bids[0].visible, 3);
    assert_eq!(snapshot.asks[0].visible, 3);
}

#[test]
fn cancel_removes_remaining_quantity_and_unknown_updates_fail() {
    let mut book = Book::default();
    book.apply(&event(1, "X", Side::Buy, 9, OrderAction::Add, "2", 4, None))
        .unwrap();
    book.apply(&event(
        2,
        "X",
        Side::Buy,
        9,
        OrderAction::Cancel,
        "2",
        4,
        None,
    ))
    .unwrap();
    assert_eq!(book.order_count(), 0);
    assert!(book.best_bid().is_none());
    assert_eq!(
        book.apply(&event(
            3,
            "X",
            Side::Buy,
            99,
            OrderAction::Cancel,
            "2",
            1,
            None
        )),
        Err(BookError::UnknownOrder)
    );
}

#[test]
fn completed_pair_boundary_waits_for_pair() {
    let mut cfg = config("1000");
    cfg.replay.observation = ObservationBoundary::CompletedTradePair;
    cfg.strategies.push(StrategySpec {
        kind: "once_after_events".into(),
        after_events: 1,
        instrument: InstrumentId("X".into()),
        side: Side::Buy,
        quantity: 1,
    });
    let report = BacktestEngine::new(cfg)
        .unwrap()
        .run(Source(vec![event(
            1,
            "X",
            Side::Sell,
            1,
            OrderAction::Add,
            "10",
            1,
            None,
        )]))
        .unwrap();
    assert!(report.executions.is_empty());
}

#[test]
fn pending_pair_on_one_instrument_blocks_observation_and_fill_on_another() {
    let mut cfg = config("1000");
    cfg.instruments.push(InstrumentConfig {
        id: InstrumentId("Y".into()),
        price_scale: 2,
        quantity_scale: 0,
    });
    cfg.replay.observation = ObservationBoundary::CompletedTradePair;
    cfg.strategies.push(StrategySpec {
        kind: "once_after_events".into(),
        after_events: 1,
        instrument: InstrumentId("Y".into()),
        side: Side::Buy,
        quantity: 1,
    });
    let events = vec![
        event(1, "Y", Side::Sell, 10, OrderAction::Add, "10", 1, None),
        event(2, "X", Side::Buy, 1, OrderAction::Add, "9", 1, None),
        event(3, "X", Side::Sell, 2, OrderAction::Add, "9", 1, None),
        event(4, "X", Side::Buy, 1, OrderAction::Trade, "9", 1, Some(7)),
        event(5, "X", Side::Sell, 2, OrderAction::Trade, "9", 1, Some(7)),
    ];
    let report = BacktestEngine::new(cfg)
        .unwrap()
        .run(Source(events))
        .unwrap();
    assert_eq!(report.executions.len(), 1);
    assert_eq!(report.executions[0].fills[0].price, dec("10"));
}

#[test]
fn completed_trade_limit_is_lifetime_bound_separate_from_pending_limit() {
    let mut cfg = config("1000");
    cfg.replay.pending_trade_pair_limit = 2;
    cfg.replay.completed_trade_pair_limit = 1;
    let mut engine = BacktestEngine::new(cfg).unwrap();
    let mut events = vec![
        event(1, "X", Side::Buy, 1, OrderAction::Add, "10", 3, None),
        event(2, "X", Side::Sell, 2, OrderAction::Add, "10", 3, None),
        event(3, "X", Side::Buy, 1, OrderAction::Trade, "10", 1, Some(7)),
        event(4, "X", Side::Sell, 2, OrderAction::Trade, "10", 1, Some(7)),
        event(5, "X", Side::Buy, 1, OrderAction::Trade, "10", 1, Some(8)),
    ];
    events[3].trade_price = Some(dec("10"));
    events[4].trade_price = Some(dec("10"));
    let rejected = events.pop().unwrap();
    for event in events {
        engine.apply_event(event).unwrap();
    }
    let before = engine.snapshot(&InstrumentId("X".into())).unwrap();
    assert_eq!(engine.apply_event(rejected), Err(RunError::SeenTradeLimit));
    assert_eq!(engine.snapshot(&InstrumentId("X".into())).unwrap(), before);
}

#[test]
fn live_order_cap_releases_on_cancel_and_poison_stops_future_orders() {
    let mut engine = BacktestEngine::new(config("1000")).unwrap();
    engine.set_max_live_orders(1).unwrap();
    let rows = vec![
        event(1, "X", Side::Buy, 1, OrderAction::Add, "10", 1, None),
        event(2, "X", Side::Buy, 1, OrderAction::Cancel, "10", 1, None),
        event(3, "X", Side::Sell, 1, OrderAction::Add, "11", 1, None),
        event(4, "X", Side::Buy, 2, OrderAction::Add, "10", 1, None),
    ];
    assert_eq!(
        engine.run(Source(rows)),
        Err(RunError::Book(BookError::LiveOrderLimit))
    );
    assert_eq!(engine.stats().event_count, 3);
    assert_eq!(engine.run(Source(vec![])), Err(RunError::Poisoned));
    assert_eq!(
        engine.submit_market_order(MarketOrder {
            instrument: InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 1
        }),
        Err(ExecutionError::Unavailable)
    );
    assert!(engine.snapshot(&InstrumentId("X".into())).is_none());
}

#[test]
fn unmatched_pair_cannot_publish_partial_state() {
    let mut engine = BacktestEngine::new(config("1000")).unwrap();
    let rows = vec![
        event(1, "X", Side::Buy, 1, OrderAction::Add, "10", 1, None),
        event(2, "X", Side::Buy, 1, OrderAction::Trade, "10", 1, Some(12)),
    ];
    assert_eq!(engine.run(Source(rows)), Err(RunError::UnmatchedTrade(1)));
    assert!(engine.snapshot(&InstrumentId("X".into())).is_none());
}

#[test]
fn same_order_ids_on_opposite_sides_and_crossed_trade_pairs_replay_deterministically() {
    // All four trade rows touch the same symbol. The two pairs overlap.
    let rows = vec![
        event(1, "X", Side::Buy, 1, OrderAction::Add, "10", 5, None),
        event(2, "X", Side::Sell, 1, OrderAction::Add, "10", 5, None),
        event(3, "X", Side::Buy, 1, OrderAction::Trade, "10", 1, Some(4)),
        event(4, "X", Side::Sell, 1, OrderAction::Trade, "10", 2, Some(5)),
        event(5, "X", Side::Sell, 1, OrderAction::Trade, "10", 1, Some(4)),
        event(6, "X", Side::Buy, 1, OrderAction::Trade, "10", 2, Some(5)),
    ];
    let replay = || {
        let mut engine = BacktestEngine::new(config("1000")).unwrap();
        engine.add_strategy(AfterEvents {
            count: 3,
            request: Some(Request {
                order: MarketOrder {
                    instrument: InstrumentId("X".into()),
                    side: Side::Buy,
                    quantity: 4,
                },
                limit: None,
            }),
        });
        let report = engine.run(Source(rows.clone())).unwrap();
        assert_eq!(report.executions[0].remainder, 2);
        let snapshot = engine.snapshot(&InstrumentId("X".into())).unwrap();
        assert_eq!((snapshot.bids[0].visible, snapshot.asks[0].visible), (2, 2));
        (report, snapshot)
    };
    assert_eq!(replay(), replay());
}

#[test]
fn invalid_pair_or_nonmonotonic_row_fails_without_exposing_a_book() {
    let base = vec![
        event(1, "X", Side::Buy, 1, OrderAction::Add, "10", 5, None),
        event(2, "X", Side::Sell, 2, OrderAction::Add, "10", 5, None),
        event(3, "X", Side::Buy, 1, OrderAction::Trade, "10", 1, Some(4)),
        event(4, "X", Side::Sell, 2, OrderAction::Trade, "10", 1, Some(4)),
    ];
    for case in 0..6 {
        let mut rows = base.clone();
        let mut expected = RunError::InvalidTrade;
        match case {
            0 => rows[3].volume = 2,
            1 => rows[3].side = Side::Buy,
            2 => rows[3].trade_price = Some(dec("11")),
            3 => rows.push(event(
                5,
                "X",
                Side::Sell,
                2,
                OrderAction::Trade,
                "10",
                1,
                Some(4),
            )),
            4 => {
                rows[3].timestamp.micros_since_midnight -= 1;
                expected = RunError::Timestamp;
            }
            _ => {
                rows[3].sequence = EventSeq(3);
                expected = RunError::Book(BookError::Sequence);
            }
        }
        let mut engine = BacktestEngine::new(config("1000")).unwrap();
        assert_eq!(engine.run(Source(rows)), Err(expected));
        assert!(engine.snapshot(&InstrumentId("X".into())).is_none());
    }
}
