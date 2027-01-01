use super::*;

#[test]
fn strategy_validation_and_trigger_are_consistent_at_both_entry_points() {
    let spec = StrategySpec {
        kind: "once_after_events".into(),
        after_events: 2,
        instrument: InstrumentId("X".into()),
        side: Side::Sell,
        quantity: 3,
    };
    let mut strategy = StrategyFactory::build(spec.clone()).unwrap();
    let mut view = StrategyContext {
        event_count: 1,
        books: vec![],
        cash_rub: dec("15"),
        positions: Default::default(),
    };
    for count in [1, 2, 2, 3] {
        let should_fire = count == 2 && view.event_count == 1;
        view.event_count = count;
        let decision = strategy.on_observation(&view);
        if should_fire {
            assert_eq!(decision.market_orders.len(), 1);
            let order = &decision.market_orders[0];
            assert_eq!(order.instrument, spec.instrument);
            assert_eq!(order.quantity, 3);
            assert_eq!(order.side, Side::Sell);
        } else {
            assert!(decision.market_orders.is_empty());
        }
    }

    for bad in [
        StrategySpec {
            kind: "unknown".into(),
            ..spec.clone()
        },
        StrategySpec {
            quantity: 0,
            ..spec.clone()
        },
        StrategySpec {
            after_events: 0,
            ..spec.clone()
        },
        StrategySpec {
            instrument: InstrumentId("  ".into()),
            ..spec.clone()
        },
    ] {
        let mut cfg = config("100");
        cfg.strategies = vec![bad.clone()];
        assert!(BacktestEngine::new(cfg).is_err());
        assert!(StrategyFactory::build(bad).is_err());
    }
    let mut cfg = config("100");
    cfg.strategies = vec![StrategySpec {
        instrument: InstrumentId("Y".into()),
        ..spec
    }];
    assert!(BacktestEngine::new(cfg).is_err());
}

#[test]
fn invalid_limits_or_market_impact_cannot_start_a_paper_run() {
    let invalid: [fn(&mut BacktestConfig); 8] = [
        |c| c.instruments.clear(),
        |c| c.replay.pending_trade_pair_limit = 0,
        |c| c.replay.completed_trade_pair_limit = 0,
        |c| c.replay.max_execution_reports = 0,
        |c| c.replay.max_position = 0,
        |c| c.replay.fee_schedule.rate = dec("-0.001"),
        |c| c.replay.impact.per_unit = dec("0.001"),
        |c| c.starting_cash_rub = dec("-1"),
    ];
    for change in invalid {
        let mut cfg = config("100");
        change(&mut cfg);
        assert!(BacktestEngine::new(cfg).is_err());
    }
    let mut engine = BacktestEngine::new(config("100")).unwrap();
    engine.set_max_live_orders(3).unwrap();
    assert!(engine.set_max_live_orders(0).is_err());
    let ask = event(1, "X", Side::Sell, 1, OrderAction::Add, "1", 1, None);
    engine.run(Source(vec![ask])).unwrap();
    assert!(engine.set_max_live_orders(1).is_err());
    assert_eq!(engine.max_live_orders(), 3);
}

#[test]
fn imbalance_requires_an_instrument_and_rearms_after_a_neutral_book() {
    let x = InstrumentId("X".into());
    for (symbol, depth, threshold, quantity) in [
        ("", 1, "1", 1),
        ("X", 0, "0.5", 1),
        ("X", 1, "0.5", 0),
        ("X", 1, "0", 1),
        ("X", 1, "1.01", 1),
    ] {
        assert!(ImbalanceStrategy::new(
            InstrumentId(symbol.into()),
            depth,
            dec(threshold),
            quantity
        )
        .is_err());
    }
    let mut strategy = ImbalanceStrategy::new(x.clone(), 1, dec("0.5"), 10).unwrap();
    for (bid, ask, expected) in [(1, 3, true), (1, 4, false), (1, 1, false), (1, 3, true)] {
        let view = Observation {
            session: 1,
            updated: &x,
            quote_only: true,
            books: &HashMap::from([(x.clone(), book_of("X", &[("1", bid)], &[("2", ask)]))]),
            positions: &Default::default(),
            cash: Decimal::default(),
            event_count: 1,
            micros: 1,
        };
        let request = strategy.decide(&view).unwrap();
        assert_eq!(request.is_some(), expected);
        if let Some(request) = request {
            assert_eq!(request.order.side, Side::Sell);
            assert_eq!(request.order.quantity, 10);
        }
    }
}
