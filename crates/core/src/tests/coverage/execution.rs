use crate::{BacktestEngine, ExecutionError, MarketOrder, OrderAction, Side};

fn add_ask(engine: &mut BacktestEngine, sequence: u64, price: crate::Decimal, quantity: u64) {
    engine
        .apply_event(super::super::event(
            sequence,
            "X",
            Side::Sell,
            sequence,
            OrderAction::Add,
            &price.to_string(),
            quantity,
            None,
        ))
        .unwrap();
}

fn assert_buy_overflow_is_atomic(mut engine: BacktestEngine, quantity: u64) {
    let cash = engine.cash;
    let positions = engine.positions.clone();
    let liquidity = engine.liquidity.clone();
    let executions = engine.executions.clone();

    assert_eq!(
        engine.submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("X".into()),
            side: Side::Buy,
            quantity,
        }),
        Err(ExecutionError::Overflow)
    );
    assert_eq!(engine.cash, cash);
    assert_eq!(engine.positions, positions);
    assert_eq!(engine.liquidity, liquidity);
    assert_eq!(engine.executions, executions);
}

fn assert_sell_overflow_is_atomic(mut engine: BacktestEngine) {
    let cash = engine.cash;
    let positions = engine.positions.clone();
    let liquidity = engine.liquidity.clone();
    let executions = engine.executions.clone();

    assert_eq!(
        engine.submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("X".into()),
            side: Side::Sell,
            quantity: 1,
        }),
        Err(ExecutionError::Overflow)
    );
    assert_eq!(engine.cash, cash);
    assert_eq!(engine.positions, positions);
    assert_eq!(engine.liquidity, liquidity);
    assert_eq!(engine.executions, executions);
}

#[test]
fn execution_rejects_zero_unknown_and_unaffordable_orders_without_side_effects() {
    let mut engine = BacktestEngine::new(super::super::config("1")).unwrap();
    assert_eq!(
        engine.submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 0,
        }),
        Err(ExecutionError::InvalidQuantity)
    );
    assert_eq!(
        engine.submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("Y".into()),
            side: Side::Buy,
            quantity: 1,
        }),
        Err(ExecutionError::UnknownInstrument)
    );

    engine
        .apply_event(super::super::event(
            1,
            "X",
            Side::Sell,
            1,
            OrderAction::Add,
            "2",
            1,
            None,
        ))
        .unwrap();
    let cash = engine.cash;
    let depth = engine.snapshot(&crate::InstrumentId("X".into())).unwrap();
    assert_eq!(
        engine.submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 1,
        }),
        Err(ExecutionError::InsufficientCash)
    );
    assert_eq!(engine.cash, cash);
    assert_eq!(
        engine.snapshot(&crate::InstrumentId("X".into())).unwrap(),
        depth
    );
}

#[test]
fn execution_skips_internal_zero_available_depth() {
    let mut engine = BacktestEngine::new(super::super::config("100")).unwrap();
    add_ask(&mut engine, 1, "3".parse().unwrap(), 1);
    engine
        .liquidity
        .get_mut(&crate::InstrumentId("X".into()))
        .unwrap()
        .1
        .insert("3".parse().unwrap(), 0);

    let report = engine
        .submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("X".into()),
            side: crate::Side::Buy,
            quantity: 1,
        })
        .unwrap();

    assert!(report.fills.is_empty());
    assert_eq!(report.remainder, 1);
}

#[test]
fn execution_enforces_report_limit_without_mutating_state() {
    let mut config = super::super::config("100");
    config.replay.max_execution_reports = 1;
    let mut engine = BacktestEngine::new(config).unwrap();
    add_ask(&mut engine, 1, "3".parse().unwrap(), 2);
    let order = MarketOrder {
        instrument: crate::InstrumentId("X".into()),
        side: crate::Side::Buy,
        quantity: 1,
    };
    engine.submit_market_order(order.clone()).unwrap();
    let cash = engine.cash;
    let liquidity = engine.liquidity.clone();

    assert_eq!(
        engine.submit_market_order(order),
        Err(ExecutionError::ReportLimit)
    );
    assert_eq!(engine.cash, cash);
    assert_eq!(engine.liquidity, liquidity);
}

#[test]
fn execution_skips_zero_price_levels_and_preserves_partial_fill_accounting() {
    let mut engine = BacktestEngine::new(super::super::config("100")).unwrap();
    engine
        .apply_event(super::super::event(
            1,
            "X",
            Side::Sell,
            1,
            OrderAction::Add,
            "0",
            2,
            None,
        ))
        .unwrap();
    engine
        .apply_event(super::super::event(
            2,
            "X",
            Side::Sell,
            2,
            OrderAction::Add,
            "3",
            1,
            None,
        ))
        .unwrap();
    let report = engine
        .submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 2,
        })
        .unwrap();
    assert_eq!(report.fills.len(), 1);
    assert_eq!(report.fills[0].price.to_string(), "3");
    assert_eq!(report.remainder, 1);
    assert_eq!(report.vwap.unwrap().to_string(), "3");
    assert_eq!(engine.cash.to_string(), "96.97");
}

#[test]
fn execution_sell_with_position_but_no_bid_depth_preserves_state() {
    let mut engine = BacktestEngine::new(super::super::config("100")).unwrap();
    engine
        .apply_event(super::super::event(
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
    engine
        .submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 1,
        })
        .unwrap();

    let cash = engine.cash;
    let report = engine
        .submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("X".into()),
            side: Side::Sell,
            quantity: 1,
        })
        .unwrap();

    assert!(report.fills.is_empty());
    assert_eq!(report.vwap, None);
    assert_eq!(report.remainder, 1);
    assert_eq!(report.fees.to_string(), "0");
    assert_eq!(engine.cash, cash);
    assert_eq!(
        engine.positions.get(&crate::InstrumentId("X".into())),
        Some(&1)
    );
}

#[test]
fn execution_sell_fees_above_proceeds_reduce_cash_without_underflow() {
    let mut config = super::super::config("1");
    config.replay.fee_schedule.rate = "0".parse().unwrap();
    let mut engine = BacktestEngine::new(config).unwrap();
    add_ask(&mut engine, 1, "1".parse().unwrap(), 1);
    engine
        .submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 1,
        })
        .unwrap();

    engine.config.replay.fee_schedule.rate = "2".parse().unwrap();
    engine
        .apply_event(super::super::event(
            2,
            "X",
            Side::Buy,
            2,
            OrderAction::Add,
            "1",
            1,
            None,
        ))
        .unwrap();
    let report = engine
        .submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("X".into()),
            side: Side::Sell,
            quantity: 1,
        })
        .unwrap();

    assert_eq!(report.fees.to_string(), "2");
    assert_eq!(engine.cash.to_string(), "-1");
    assert_eq!(
        engine.positions.get(&crate::InstrumentId("X".into())),
        Some(&0)
    );
}

#[test]
fn execution_checked_arithmetic_overflows_preserve_state() {
    let maximum = i128::MAX;
    let upper_half = crate::Decimal::new(maximum / 2 + 1, 0).unwrap();

    let mut multiplication = BacktestEngine::new(super::super::config("100")).unwrap();
    add_ask(
        &mut multiplication,
        1,
        crate::Decimal::new(maximum, 0).unwrap(),
        2,
    );
    assert_buy_overflow_is_atomic(multiplication, 2);

    let mut fee_multiplication_config = super::super::config("100");
    fee_multiplication_config.replay.fee_schedule.rate = crate::Decimal::new(2, 0).unwrap();
    let mut fee_multiplication = BacktestEngine::new(fee_multiplication_config).unwrap();
    add_ask(&mut fee_multiplication, 1, upper_half, 1);
    assert_buy_overflow_is_atomic(fee_multiplication, 1);

    let mut impact_multiplication_config = super::super::config("100");
    impact_multiplication_config.replay.impact.per_unit = upper_half;
    let mut impact_multiplication = BacktestEngine::new(impact_multiplication_config).unwrap();
    add_ask(
        &mut impact_multiplication,
        1,
        crate::Decimal::new(1, 0).unwrap(),
        2,
    );
    assert_buy_overflow_is_atomic(impact_multiplication, 2);

    let mut notional_sum = BacktestEngine::new(super::super::config("100")).unwrap();
    add_ask(&mut notional_sum, 1, upper_half, 1);
    add_ask(
        &mut notional_sum,
        2,
        crate::Decimal::new(maximum / 2 + 2, 0).unwrap(),
        1,
    );
    assert_buy_overflow_is_atomic(notional_sum, 2);

    let mut fee_sum_config = super::super::config("100");
    fee_sum_config.replay.fee_schedule.rate = crate::Decimal::new(maximum, 0).unwrap();
    let mut fee_sum = BacktestEngine::new(fee_sum_config).unwrap();
    add_ask(&mut fee_sum, 1, crate::Decimal::new(1, 0).unwrap(), 1);
    add_ask(&mut fee_sum, 2, crate::Decimal::new(1, 0).unwrap(), 1);
    assert_buy_overflow_is_atomic(fee_sum, 2);

    let mut impact_sum_config = super::super::config("100");
    impact_sum_config.replay.impact.per_unit = upper_half;
    let mut impact_sum = BacktestEngine::new(impact_sum_config).unwrap();
    add_ask(&mut impact_sum, 1, crate::Decimal::new(1, 0).unwrap(), 1);
    add_ask(&mut impact_sum, 2, crate::Decimal::new(2, 0).unwrap(), 1);
    assert_buy_overflow_is_atomic(impact_sum, 2);

    let mut total_config = super::super::config("100");
    total_config.replay.fee_schedule.rate = crate::Decimal::new(1, 0).unwrap();
    let mut total = BacktestEngine::new(total_config).unwrap();
    add_ask(&mut total, 1, upper_half, 1);
    assert_buy_overflow_is_atomic(total, 1);

    let mut cash_config = super::super::config("0");
    cash_config.starting_cash_rub = crate::Decimal::new(i128::MIN, 0).unwrap();
    let mut cash = BacktestEngine::new(cash_config).unwrap();
    add_ask(&mut cash, 1, crate::Decimal::new(1, 0).unwrap(), 1);
    assert_buy_overflow_is_atomic(cash, 1);

    let mut vwap_config = super::super::config("0");
    vwap_config.starting_cash_rub = crate::Decimal::new(maximum, 0).unwrap();
    vwap_config.replay.fee_schedule.rate = crate::Decimal::new(0, 0).unwrap();
    let mut vwap = BacktestEngine::new(vwap_config).unwrap();
    add_ask(&mut vwap, 1, crate::Decimal::new(maximum, 0).unwrap(), 1);
    assert_buy_overflow_is_atomic(vwap, 1);

    let mut sell_cash_config = super::super::config("0");
    sell_cash_config.starting_cash_rub = crate::Decimal::new(maximum, 0).unwrap();
    sell_cash_config.replay.fee_schedule.rate = crate::Decimal::new(0, 0).unwrap();
    let mut sell_cash = BacktestEngine::new(sell_cash_config).unwrap();
    add_ask(&mut sell_cash, 1, crate::Decimal::new(1, 0).unwrap(), 1);
    sell_cash
        .submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 1,
        })
        .unwrap();
    sell_cash
        .apply_event(super::super::event(
            2,
            "X",
            Side::Buy,
            2,
            OrderAction::Add,
            "2",
            1,
            None,
        ))
        .unwrap();
    assert_sell_overflow_is_atomic(sell_cash);

    let mut sell_fee_subtraction_config = super::super::config("0");
    sell_fee_subtraction_config.starting_cash_rub = crate::Decimal::new(maximum, 0).unwrap();
    sell_fee_subtraction_config.replay.fee_schedule.rate = crate::Decimal::new(0, 0).unwrap();
    let mut sell_fee_subtraction = BacktestEngine::new(sell_fee_subtraction_config).unwrap();
    add_ask(
        &mut sell_fee_subtraction,
        1,
        crate::Decimal::new(1, 0).unwrap(),
        1,
    );
    sell_fee_subtraction
        .submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("X".into()),
            side: crate::Side::Buy,
            quantity: 1,
        })
        .unwrap();
    sell_fee_subtraction.config.replay.fee_schedule.rate =
        crate::Decimal::new(i128::MIN, 0).unwrap();
    sell_fee_subtraction
        .apply_event(super::super::event(
            2,
            "X",
            Side::Buy,
            2,
            OrderAction::Add,
            "1",
            1,
            None,
        ))
        .unwrap();
    assert_sell_overflow_is_atomic(sell_fee_subtraction);

    let mut position_config = super::super::config("0");
    position_config.starting_cash_rub = crate::Decimal::new(maximum, 0).unwrap();
    position_config.replay.fee_schedule.rate = crate::Decimal::new(0, 0).unwrap();
    position_config.replay.max_position = u64::MAX;
    let mut position = BacktestEngine::new(position_config).unwrap();
    add_ask(
        &mut position,
        1,
        crate::Decimal::new(1, 0).unwrap(),
        u64::MAX,
    );
    position
        .submit_market_order(MarketOrder {
            instrument: crate::InstrumentId("X".into()),
            side: Side::Buy,
            quantity: u64::MAX,
        })
        .unwrap();
    add_ask(&mut position, 2, crate::Decimal::new(2, 0).unwrap(), 1);
    assert_buy_overflow_is_atomic(position, 1);
}
