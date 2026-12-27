use super::*;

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
