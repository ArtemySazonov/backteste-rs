use super::super::{config, dec, event};
use crate::{
    BacktestEngine, Decimal, ExecutionError, InstrumentId, MarketOrder, OrderAction, Side,
};

fn order(side: Side, quantity: u64) -> MarketOrder {
    MarketOrder {
        instrument: InstrumentId("X".into()),
        side,
        quantity,
    }
}

fn add(engine: &mut BacktestEngine, side: Side, price: &str, quantity: u64) {
    let seq = engine.stats().event_count + 1;
    engine
        .apply_event(event(
            seq,
            "X",
            side,
            seq,
            OrderAction::Add,
            price,
            quantity,
            None,
        ))
        .unwrap();
}

fn assert_atomic_error(
    engine: &mut BacktestEngine,
    request: MarketOrder,
    expected: ExecutionError,
) {
    let id = InstrumentId("X".into());
    let state = |e: &BacktestEngine| {
        let p = e.account().unwrap();
        (
            p.metrics().unwrap(),
            p.positions().clone(),
            p.average_cost(&id),
            e.snapshot(&id),
            e.stats(),
            e.rejections().to_vec(),
        )
    };
    let before = state(engine);
    assert_eq!(engine.submit_market_order(request), Err(expected));
    assert_eq!(state(engine), before);
}

#[test]
fn rejects_invalid_requests_without_consuming_the_report_budget() {
    let mut cfg = config("5");
    cfg.replay.max_execution_reports = 1;
    let mut engine = BacktestEngine::new(cfg).unwrap();
    add(&mut engine, Side::Sell, "3", 2);
    let unknown = MarketOrder {
        instrument: InstrumentId("Y".into()),
        ..order(Side::Buy, 1)
    };
    for (request, error) in [
        (unknown, ExecutionError::UnknownInstrument),
        (order(Side::Buy, 0), ExecutionError::InvalidQuantity),
        (order(Side::Buy, 2), ExecutionError::InsufficientCash),
        (order(Side::Sell, 1), ExecutionError::InsufficientPosition),
    ] {
        assert_atomic_error(&mut engine, request, error);
    }
    assert_eq!(
        engine
            .submit_market_order(order(Side::Buy, 1))
            .unwrap()
            .executed_volume(),
        1
    );
    assert_atomic_error(
        &mut engine,
        order(Side::Buy, 1),
        ExecutionError::ReportLimit,
    );
}

#[test]
fn zero_price_and_missing_bids_do_not_create_liquidity() {
    let mut engine = BacktestEngine::new(config("100")).unwrap();
    add(&mut engine, Side::Sell, "0", 2);
    add(&mut engine, Side::Sell, "3", 1);
    let r = engine.submit_market_order(order(Side::Buy, 2)).unwrap();
    assert_eq!(r.fills.len(), 1);
    assert_eq!(r.vwap, Some(dec("3")));
    assert_eq!(r.remainder, 1);
    assert_eq!(engine.account().unwrap().cash(), dec("96.97"));
    let before = engine.account().unwrap().metrics().unwrap();
    let sale = engine.submit_market_order(order(Side::Sell, 1)).unwrap();
    assert!(sale.fills.is_empty());
    assert_eq!(sale.vwap, None);
    assert_eq!(sale.remainder, 1);
    assert_eq!(engine.account().unwrap().metrics().unwrap(), before);
    assert_eq!(
        engine.account().unwrap().positions()[&InstrumentId("X".into())],
        1
    );
}

#[test]
fn fees_exceeding_sale_proceeds_cannot_overdraw_the_account() {
    let mut cfg = config("3");
    cfg.replay.fee_schedule.rate = dec("2");
    let mut engine = BacktestEngine::new(cfg).unwrap();
    add(&mut engine, Side::Sell, "1", 1);
    add(&mut engine, Side::Buy, "1", 1);
    engine.submit_market_order(order(Side::Buy, 1)).unwrap();
    assert_eq!(engine.account().unwrap().cash(), Decimal::default());
    assert_atomic_error(
        &mut engine,
        order(Side::Sell, 1),
        ExecutionError::InsufficientCash,
    );
}

#[test]
fn price_fee_aggregate_and_quantity_overflow_preserve_the_account_and_book() {
    let max = i128::MAX.to_string();
    let high = (i128::MAX / 2 + 1).to_string();
    for (price, qty, fee) in [
        (&max, 2, "0"),  // price times quantity
        (&max, 1, "2"),  // commission
        (&high, 1, "1"), // total debit
    ] {
        let mut cfg = config(&max);
        cfg.replay.fee_schedule.rate = dec(fee);
        let mut e = BacktestEngine::new(cfg).unwrap();
        add(&mut e, Side::Sell, price, qty);
        assert_atomic_error(&mut e, order(Side::Buy, qty), ExecutionError::Overflow);
    }
    let mut cfg = config(&max);
    cfg.replay.fee_schedule.rate = dec("0");
    cfg.replay.max_position = u64::MAX;
    let mut sum = BacktestEngine::new(cfg.clone()).unwrap();
    add(&mut sum, Side::Sell, "1", 1);
    add(&mut sum, Side::Sell, &max, 1);
    assert_atomic_error(&mut sum, order(Side::Buy, 2), ExecutionError::Overflow);

    let mut sell = BacktestEngine::new(cfg.clone()).unwrap();
    add(&mut sell, Side::Sell, "1", 1);
    sell.submit_market_order(order(Side::Buy, 1)).unwrap();
    add(&mut sell, Side::Buy, "2", 1);
    assert_atomic_error(&mut sell, order(Side::Sell, 1), ExecutionError::Overflow);

    let mut position = BacktestEngine::new(cfg).unwrap();
    add(&mut position, Side::Sell, "1", u64::MAX);
    position
        .submit_market_order(order(Side::Buy, u64::MAX))
        .unwrap();
    assert_atomic_error(&mut position, order(Side::Buy, 1), ExecutionError::Overflow);
}

#[test]
fn execution_failures_have_distinct_operator_diagnostics() {
    use crate::ExecutionError::*;
    for (error, message) in [
        (UnknownInstrument, "unknown instrument"),
        (InvalidPrice, "invalid price"),
        (Unavailable, "execution unavailable"),
        (InvalidQuantity, "invalid order quantity"),
        (InsufficientCash, "insufficient cash"),
        (InsufficientPosition, "insufficient inventory"),
        (Overflow, "execution arithmetic overflow"),
        (ReportLimit, "execution report limit reached"),
        (PositionLimit, "position limit exceeded"),
    ] {
        assert_eq!(error.to_string(), message);
    }
}
