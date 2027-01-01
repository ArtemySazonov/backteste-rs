mod strategy_config;
use super::*;
mod coverage;
mod decimal_invariants;
fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}
#[allow(clippy::too_many_arguments)]
fn event(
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
fn config(cash: &str) -> BacktestConfig {
    BacktestConfig {
        instruments: vec![InstrumentConfig {
            id: InstrumentId("X".into()),
            price_scale: 2,
            quantity_scale: 0,
        }],
        starting_cash_rub: dec(cash),
        replay: ReplayConfig {
            book_backend: OrderBookBackend::Tree,
            reject_trade_price_anomalies: false,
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
#[test]
fn strategy_and_engine_are_send() {
    fn assert_send<T: Send>() {}

    assert_send::<Box<dyn RustStrategy>>();
    assert_send::<BacktestEngine>();
}
struct Source(Vec<OrderEvent>);
impl EventSource for Source {
    fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError> {
        if self.0.is_empty() {
            Ok(None)
        } else {
            Ok(Some(self.0.remove(0)))
        }
    }
}

#[test]
fn filtered_reconstruction_preserves_the_physical_cursor_without_importing_depth() {
    let first = event(1, "X", Side::Sell, 1, OrderAction::Add, "9", 1, None);
    let mut skipped = event(5, "Y", Side::Buy, 2, OrderAction::Add, "10", 2, None);
    skipped.timestamp.micros_since_midnight += 1;
    for (seq, delta, cause) in [(5, 1, "Sequence"), (6, 0, "Timestamp"), (6, 1, "")] {
        let mut next = event(seq, "X", Side::Sell, 3, OrderAction::Add, "9", 2, None);
        next.timestamp.micros_since_midnight += delta;
        let mut engine = BacktestEngine::new(config("0")).unwrap();
        let result = engine.load_state(&mut Source(vec![first.clone(), skipped.clone(), next]));
        assert_eq!(engine.stats().skipped, 1);
        if cause.is_empty() {
            assert_eq!(result, Ok(2));
            let book = engine.snapshot(&first.instrument).unwrap();
            assert!(book.bids.is_empty());
            assert_eq!(book.asks[0].visible, 3);
        } else {
            assert!(matches!(result, Err(RunError::Source(e)) if e.contains(cause)));
            assert!(engine.snapshot(&first.instrument).is_none());
            assert_eq!(engine.stats().event_count, 1);
        }
    }
}

#[test]
fn continuation_rejects_a_reader_that_would_drop_the_first_future_add() {
    let cfg = config("0");
    let mut unbounded = Source(vec![event(
        1,
        "X",
        Side::Sell,
        1,
        OrderAction::Add,
        "9",
        1,
        None,
    )]);
    let result =
        HistoryBranch::load_continuing(&mut unbounded, &cfg.instruments, 0, cfg.replay, 10, |_| {
            Ok(())
        });
    assert!(matches!(result, Err(e) if e.contains("past prefix cutoff")));
}

#[test]
fn continuation_checks_live_limits_on_both_timelines_and_poisons_failures() {
    let cfg = config("0");
    let time = 36_000_000_000;
    for source_exceeds_limit in [true, false] {
        let mut branch = HistoryBranch::load_continuing(
            &mut Source(vec![]),
            &cfg.instruments,
            0,
            cfg.replay.clone(),
            1,
            |_| Ok(()),
        )
        .unwrap();
        let command = Command {
            instrument: cfg.instruments[0].id.clone(),
            side: Side::Sell,
            order_id: OrderId(1),
            micros: time,
            action: if source_exceeds_limit {
                CommandAction::Cancel
            } else {
                CommandAction::Limit {
                    price: dec("9"),
                    quantity: 1,
                }
            },
        };
        let mut first = Source(vec![]);
        if source_exceeds_limit {
            first
                .0
                .push(event(1, "X", Side::Sell, 1, OrderAction::Add, "9", 1, None));
        }
        branch.advance(&mut first, time, |_| Ok(())).unwrap();
        branch.submit(&command, |_| Ok(())).unwrap();
        let mut next = event(2, "X", Side::Sell, 2, OrderAction::Add, "9", 1, None);
        next.timestamp.micros_since_midnight += 1;
        let err = branch
            .advance(&mut Source(vec![next]), time + 1, |_| Ok(()))
            .unwrap_err();
        assert!(err.contains("LiveOrderLimit"), "{err}");
        assert_eq!(err.contains("original session"), source_exceeds_limit);
        assert!(branch.finish().is_err());
        assert!(branch.book(&command.instrument).is_err());
    }
}

#[test]
fn continuation_cannot_publish_half_a_match_after_a_sink_failure() {
    let cfg = config("0");
    let mut branch = HistoryBranch::load_continuing(
        &mut Source(vec![]),
        &cfg.instruments,
        0,
        cfg.replay,
        10,
        |_| Ok(()),
    )
    .unwrap();
    let mut events = Source(vec![
        event(1, "X", Side::Sell, 1, OrderAction::Add, "10", 2, None),
        event(2, "X", Side::Buy, 2, OrderAction::Add, "10", 2, None),
    ]);
    let error = branch
        .advance(&mut events, 36_000_000_000, |row| {
            if row.action == OrderAction::Trade {
                Err("sink failure".into())
            } else {
                Ok(())
            }
        })
        .unwrap_err();
    assert!(error.contains("sink failure"));
    assert!(branch.finish().is_err());
}

#[test]
fn decimal_is_exact_and_checked() {
    assert_eq!(dec("1.2300").to_string(), "1.23");
    assert_eq!(
        dec("0.1").checked_add(dec("0.2")).unwrap().to_string(),
        "0.3"
    );
    assert_eq!(dec("0.9").cmp(&dec("1")), std::cmp::Ordering::Less);
    assert!(Decimal::new(i128::MAX, 0)
        .unwrap()
        .checked_mul(Decimal::new(10, 0).unwrap())
        .is_err());
    assert!(Decimal::new(1, MAX_DECIMAL_SCALE + 1).is_err());
    assert!(Decimal::try_new(1, MAX_DECIMAL_SCALE + 1).is_err());
    assert!(format!("1.{}", "0".repeat(MAX_DECIMAL_SCALE as usize + 1))
        .parse::<Decimal>()
        .is_err());
    assert_eq!(
        dec("0.0").cmp(&Decimal::new(0, 0).unwrap()),
        std::cmp::Ordering::Equal
    );
}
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
fn repeated_paper_orders_reuse_depth_but_pay_fees_each_time() {
    let mut engine = BacktestEngine::new(config("100")).unwrap();
    engine
        .apply_event(event(
            1,
            "X",
            Side::Sell,
            1,
            OrderAction::Add,
            "10",
            2,
            None,
        ))
        .unwrap();
    let buy = MarketOrder {
        instrument: InstrumentId("X".into()),
        side: Side::Buy,
        quantity: 3,
    };
    let before = engine.snapshot(&buy.instrument).unwrap();
    let first = engine.submit_market_order(buy.clone()).unwrap();
    assert_eq!(first.fills[0].quantity, 2);
    assert_eq!(first.vwap, Some(dec("10")));
    assert_eq!(first.remainder, 1);
    assert_eq!(first.fees, dec("0.2"));
    assert_eq!(first.impact_proxy, dec("0"));
    assert_eq!(engine.account().unwrap().cash(), dec("79.8"));
    assert_eq!(engine.submit_market_order(buy.clone()), Ok(first));
    assert_eq!(engine.account().unwrap().cash(), dec("59.6"));
    assert_eq!(engine.account().unwrap().positions()[&buy.instrument], 4);
    assert_eq!(engine.snapshot(&buy.instrument).unwrap(), before);
}
#[test]
fn only_historical_updates_change_the_next_paper_fill() {
    let mut engine = BacktestEngine::new(config("1000")).unwrap();
    engine
        .apply_event(event(
            1,
            "X",
            Side::Sell,
            1,
            OrderAction::Add,
            "10",
            1,
            None,
        ))
        .unwrap();
    let buy = MarketOrder {
        instrument: InstrumentId("X".into()),
        side: Side::Buy,
        quantity: 1,
    };
    let first = engine.submit_market_order(buy.clone()).unwrap();
    assert_eq!(first.vwap, Some(dec("10")));
    engine
        .apply_event(event(
            2,
            "X",
            Side::Sell,
            2,
            OrderAction::Add,
            "11",
            1,
            None,
        ))
        .unwrap();
    assert_eq!(engine.submit_market_order(buy.clone()), Ok(first));
    engine
        .apply_event(event(
            3,
            "X",
            Side::Sell,
            1,
            OrderAction::Cancel,
            "10",
            1,
            None,
        ))
        .unwrap();
    assert_eq!(
        engine.submit_market_order(buy).unwrap().vwap,
        Some(dec("11"))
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
fn sell_orders_cannot_create_unbacked_cash() {
    let mut engine = BacktestEngine::new(config("1000")).unwrap();
    engine
        .apply_event(event(1, "X", Side::Buy, 1, OrderAction::Add, "9", 2, None))
        .unwrap();
    engine
        .apply_event(event(
            2,
            "X",
            Side::Sell,
            2,
            OrderAction::Add,
            "10",
            1,
            None,
        ))
        .unwrap();
    let buy = MarketOrder {
        instrument: InstrumentId("X".into()),
        side: Side::Buy,
        quantity: 1,
    };
    engine.submit_market_order(buy).unwrap();
    let sell = MarketOrder {
        instrument: InstrumentId("X".into()),
        side: Side::Sell,
        quantity: 2,
    };
    assert_eq!(
        engine.submit_market_order(sell),
        Err(ExecutionError::InsufficientPosition)
    );
}
#[test]
fn partial_sell_reduces_position_only_by_filled_quantity() {
    let mut engine = BacktestEngine::new(config("1000")).unwrap();
    engine
        .apply_event(event(1, "X", Side::Buy, 1, OrderAction::Add, "9", 1, None))
        .unwrap();
    engine
        .apply_event(event(
            2,
            "X",
            Side::Sell,
            2,
            OrderAction::Add,
            "10",
            2,
            None,
        ))
        .unwrap();
    engine
        .submit_market_order(MarketOrder {
            instrument: InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 2,
        })
        .unwrap();
    assert_eq!(
        engine
            .account()
            .unwrap()
            .positions()
            .get(&InstrumentId("X".into())),
        Some(&2)
    );
    let report = engine
        .submit_market_order(MarketOrder {
            instrument: InstrumentId("X".into()),
            side: Side::Sell,
            quantity: 2,
        })
        .unwrap();
    assert_eq!(report.remainder, 1);
    assert_eq!(
        engine
            .account()
            .unwrap()
            .positions()
            .get(&InstrumentId("X".into())),
        Some(&1)
    );
}
#[test]
fn failed_execution_does_not_consume_depth_or_cash() {
    let mut engine = BacktestEngine::new(config("1")).unwrap();
    engine
        .apply_event(event(
            1,
            "X",
            Side::Sell,
            1,
            OrderAction::Add,
            "10",
            2,
            None,
        ))
        .unwrap();
    let before = engine.snapshot(&InstrumentId("X".into())).unwrap();
    let cash = engine.account().unwrap().cash();
    assert_eq!(
        engine.submit_market_order(MarketOrder {
            instrument: InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 1
        }),
        Err(ExecutionError::InsufficientCash)
    );
    assert_eq!(engine.snapshot(&InstrumentId("X".into())).unwrap(), before);
    assert_eq!(engine.account().unwrap().cash(), cash);
}
#[test]
fn configured_result_and_position_limits_fail_without_side_effects() {
    let mut cfg = config("1000");
    cfg.replay.max_execution_reports = 1;
    cfg.replay.max_position = 1;
    let mut engine = BacktestEngine::new(cfg).unwrap();
    engine
        .apply_event(event(
            1,
            "X",
            Side::Sell,
            1,
            OrderAction::Add,
            "10",
            2,
            None,
        ))
        .unwrap();
    let buy = MarketOrder {
        instrument: InstrumentId("X".into()),
        side: Side::Buy,
        quantity: 2,
    };
    assert_eq!(
        engine.submit_market_order(buy.clone()),
        Err(ExecutionError::PositionLimit)
    );
    assert_eq!(engine.account().unwrap().cash(), dec("1000"));
    assert_eq!(
        engine.snapshot(&InstrumentId("X".into())).unwrap().asks[0].visible,
        2
    );
    let first = engine
        .submit_market_order(MarketOrder {
            quantity: 1,
            ..buy.clone()
        })
        .unwrap();
    assert_eq!(first.remainder, 0);
    assert_eq!(
        engine.submit_market_order(MarketOrder { quantity: 1, ..buy }),
        Err(ExecutionError::ReportLimit)
    );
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
#[cfg(panic = "unwind")]
fn unwinding_after_a_fill_cannot_leave_a_tradable_partial_run() {
    struct BrokenCallback(Option<Request>);
    impl NativeStrategy for BrokenCallback {
        fn decide(&mut self, _: &Observation<'_>) -> Result<Option<Request>, String> {
            Ok(self.0.take())
        }
        fn on_execution(&mut self, _: &Request, _: Result<&ExecutionReport, &ExecutionError>) {
            panic!("interrupted before report publication")
        }
    }

    let order = MarketOrder {
        instrument: InstrumentId("X".into()),
        side: Side::Buy,
        quantity: 1,
    };
    let mut engine = BacktestEngine::new(config("100")).unwrap();
    engine.add_strategy(BrokenCallback(Some(Request {
        order: order.clone(),
        limit: None,
    })));
    let source = Source(vec![event(
        1,
        "X",
        Side::Sell,
        1,
        OrderAction::Add,
        "10",
        2,
        None,
    )]);
    let aborted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.run(source)));
    assert!(aborted.is_err());
    assert_eq!(engine.stats().executed, 1);
    assert_eq!(
        engine.submit_market_order(order.clone()),
        Err(ExecutionError::Unavailable)
    );
    assert!(engine.snapshot(&order.instrument).is_none());
    assert_eq!(engine.run(Source(vec![])), Err(RunError::Poisoned));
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

#[test]
fn stateless_quote_ignores_risk_limits_and_leaves_the_account_unchanged() {
    let mut cfg = config("0");
    cfg.replay.max_execution_reports = 1;
    let mut engine = BacktestEngine::new(cfg).unwrap();
    engine
        .apply_event(event(1, "X", Side::Buy, 1, OrderAction::Add, "9", 3, None))
        .unwrap();
    engine
        .apply_event(event(
            2,
            "X",
            Side::Sell,
            2,
            OrderAction::Add,
            "10",
            1,
            None,
        ))
        .unwrap();
    let before = engine.account().unwrap().metrics().unwrap();
    for (side, expected, rejection) in [
        (Side::Buy, 1, ExecutionError::InsufficientCash),
        (Side::Sell, 3, ExecutionError::InsufficientPosition),
    ] {
        let request = MarketOrder {
            instrument: InstrumentId("X".into()),
            side,
            quantity: 4,
        };
        let quote = engine.quote_market_order(&request).unwrap();
        assert_eq!(quote.executed_volume(), expected);
        assert_eq!(quote.fees, dec("0"));
        assert_eq!(quote.impact_proxy, dec("0"));
        assert_eq!(engine.quote_market_order(&request), Ok(quote));
        assert_eq!(engine.submit_market_order(request), Err(rejection));
    }
    assert_eq!(engine.account().unwrap().metrics().unwrap(), before);
    assert_eq!(engine.stats().executed, 0);
}

#[test]
fn simultaneous_strategies_get_the_same_visible_liquidity() {
    let mut cfg = config("1000");
    cfg.strategies = vec![
        StrategySpec {
            kind: "once_after_events".into(),
            after_events: 1,
            instrument: InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 3,
        };
        2
    ];
    let mut engine = BacktestEngine::new(cfg).unwrap();
    let report = engine
        .run(Source(vec![event(
            1,
            "X",
            Side::Sell,
            1,
            OrderAction::Add,
            "10",
            2,
            None,
        )]))
        .unwrap();
    assert_eq!(report.executions.len(), 2);
    assert_eq!(report.executions[0].executed_volume(), 2);
    assert_eq!(report.executions[0], report.executions[1]);
    assert_eq!(report.final_cash_rub, dec("959.6"));
}
