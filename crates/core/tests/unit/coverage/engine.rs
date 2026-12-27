use crate::{
    BacktestEngine, EventSource, FeedError, InstrumentId, OrderAction, RunError, Side, StrategySpec,
};

struct FailingSource;

impl EventSource for FailingSource {
    fn next_event(&mut self) -> Result<Option<crate::OrderEvent>, FeedError> {
        Err(FeedError::from("source failed"))
    }
}

#[test]
fn engine_rejects_invalid_configuration_and_unknown_strategies() {
    let mut empty = super::super::config("1");
    empty.instruments.clear();
    assert!(BacktestEngine::new(empty).is_err());

    let mut duplicate = super::super::config("1");
    duplicate.instruments.push(duplicate.instruments[0].clone());
    assert!(BacktestEngine::new(duplicate).is_err());

    let mut zero_limit = super::super::config("1");
    zero_limit.replay.pending_trade_pair_limit = 0;
    assert!(BacktestEngine::new(zero_limit).is_err());

    let mut invalid_strategy = super::super::config("1");
    invalid_strategy.strategies.push(StrategySpec {
        kind: "unknown".into(),
        after_events: 1,
        instrument: InstrumentId("X".into()),
        side: Side::Buy,
        quantity: 1,
    });
    assert!(BacktestEngine::new(invalid_strategy).is_err());
}

#[test]
fn engine_validates_instrument_sequence_timestamp_and_trade_fields() {
    let mut engine = BacktestEngine::new(super::super::config("100")).unwrap();
    let unknown = super::super::event(1, "Y", Side::Buy, 1, OrderAction::Add, "1", 1, None);
    assert!(matches!(
        engine.apply_event(unknown),
        Err(RunError::Book(_))
    ));

    let first = super::super::event(1, "X", Side::Buy, 1, OrderAction::Add, "1", 2, None);
    engine.apply_event(first.clone()).unwrap();
    assert!(matches!(
        engine.apply_event(first),
        Err(RunError::Book(crate::BookError::Sequence))
    ));

    let mut late = super::super::event(2, "X", Side::Buy, 1, OrderAction::Trade, "1", 1, Some(7));
    late.timestamp.micros_since_midnight = 0;
    assert_eq!(engine.apply_event(late), Err(RunError::Timestamp));

    let missing_id = super::super::event(2, "X", Side::Buy, 1, OrderAction::Trade, "1", 1, None);
    assert_eq!(engine.apply_event(missing_id), Err(RunError::InvalidTrade));
    let mut missing_price =
        super::super::event(2, "X", Side::Buy, 1, OrderAction::Trade, "1", 1, Some(7));
    missing_price.trade_price = None;
    assert_eq!(
        engine.apply_event(missing_price),
        Err(RunError::InvalidTrade)
    );
}

#[test]
fn engine_poisons_failed_runs_and_rejects_unmatched_pairs_and_feed_errors() {
    let mut unmatched = BacktestEngine::new(super::super::config("100")).unwrap();
    let open = super::super::event(1, "X", Side::Buy, 1, OrderAction::Add, "1", 1, None);
    let event = super::super::event(2, "X", Side::Buy, 1, OrderAction::Trade, "1", 1, Some(8));
    assert_eq!(
        unmatched.run(super::super::Source(vec![open, event])),
        Err(RunError::UnmatchedTrade(1))
    );
    assert_eq!(
        unmatched.run(super::super::Source(vec![])),
        Err(RunError::Poisoned)
    );

    let mut failed_source = BacktestEngine::new(super::super::config("100")).unwrap();
    assert_eq!(
        failed_source.run(FailingSource),
        Err(RunError::Feed(FeedError::from("source failed")))
    );
    assert_eq!(
        failed_source.run(super::super::Source(vec![])),
        Err(RunError::Poisoned)
    );
}

#[test]
fn strategy_execution_failure_is_returned_and_poisons_engine() {
    let mut config = super::super::config("1");
    config.strategies.push(StrategySpec {
        kind: "once_after_events".into(),
        after_events: 1,
        instrument: InstrumentId("X".into()),
        side: Side::Buy,
        quantity: 1,
    });
    let mut engine = BacktestEngine::new(config).unwrap();
    engine.set_fail_on_rejection(true).unwrap();
    let event = super::super::event(1, "X", Side::Sell, 1, OrderAction::Add, "10", 1, None);

    assert_eq!(
        engine.run(super::super::Source(vec![event])),
        Err(RunError::Execution(crate::ExecutionError::InsufficientCash))
    );
    assert_eq!(
        engine.run(super::super::Source(vec![])),
        Err(RunError::Poisoned)
    );
}

#[test]
fn pending_trade_limit_and_mismatched_pairs_fail_without_advancing_the_boundary() {
    use super::super::event;
    use crate::{BookError, ExecutionError, MarketOrder};
    let mut cfg = super::super::config("100");
    cfg.replay.pending_trade_pair_limit = 1;
    let mut engine = BacktestEngine::new(cfg).unwrap();
    let x = InstrumentId("X".into());
    let quote = MarketOrder {
        instrument: x.clone(),
        side: Side::Buy,
        quantity: 1,
    };
    for e in [
        event(1, "X", Side::Buy, 1, OrderAction::Add, "1", 2, None),
        event(2, "X", Side::Sell, 2, OrderAction::Add, "1", 2, None),
    ] {
        engine.apply_event(e).unwrap();
    }
    let missing = event(3, "X", Side::Buy, 3, OrderAction::Trade, "1", 1, Some(3));
    assert_eq!(
        engine.apply_event(missing),
        Err(RunError::Book(BookError::UnknownOrder))
    );
    let first = event(3, "X", Side::Buy, 1, OrderAction::Trade, "1", 1, Some(3));
    assert_eq!(engine.apply_event(first), Ok(false));
    let second = event(4, "X", Side::Sell, 2, OrderAction::Trade, "1", 1, Some(3));
    let mut wrong_price = second.clone();
    wrong_price.trade_price = Some("2".parse().unwrap());
    for (invalid, reason) in [
        (
            event(4, "X", Side::Sell, 2, OrderAction::Trade, "1", 1, Some(4)),
            RunError::Book(BookError::PendingLimit),
        ),
        (
            event(4, "X", Side::Buy, 1, OrderAction::Trade, "1", 1, Some(3)),
            RunError::InvalidTrade,
        ),
        (
            event(4, "X", Side::Sell, 2, OrderAction::Trade, "1", 2, Some(3)),
            RunError::InvalidTrade,
        ),
        (wrong_price, RunError::InvalidTrade),
        (
            event(4, "X", Side::Sell, 9, OrderAction::Trade, "1", 1, Some(3)),
            RunError::Book(BookError::UnknownOrder),
        ),
    ] {
        assert_eq!(engine.apply_event(invalid), Err(reason));
        assert!(engine.snapshot(&x).is_none());
        assert_eq!(
            engine.quote_market_order(&quote),
            Err(ExecutionError::Unavailable)
        );
        assert_eq!(engine.stats().event_count, 3);
    }
    assert_eq!(engine.apply_event(second), Ok(true));
    let before = engine.snapshot(&x).unwrap();
    assert_eq!(before.asks[0].visible, 1);
    assert_eq!(before.bids[0].visible, 1);
    let duplicate = event(5, "X", Side::Buy, 1, OrderAction::Trade, "1", 1, Some(3));
    assert_eq!(engine.apply_event(duplicate), Err(RunError::InvalidTrade));
    assert_eq!(engine.snapshot(&x).unwrap(), before);
}

#[test]
fn rejection_policy_is_fixed_before_the_first_observation() {
    let mut cfg = super::super::config("1");
    cfg.strategies.push(StrategySpec {
        kind: "once_after_events".into(),
        after_events: 1,
        instrument: InstrumentId("X".into()),
        side: Side::Buy,
        quantity: 1,
    });
    let mut engine = BacktestEngine::new(cfg).unwrap();
    assert!(!engine.fail_on_rejection());
    let event = super::super::event(1, "X", Side::Sell, 1, OrderAction::Add, "10", 1, None);
    let report = engine.run(super::super::Source(vec![event])).unwrap();
    assert!(report.executions.is_empty());
    assert_eq!(report.final_cash_rub.to_string(), "1");
    assert_eq!(engine.stats().rejected, 1);
    assert_eq!(
        engine.rejections()[0].2,
        crate::ExecutionError::InsufficientCash
    );
    assert!(engine.set_fail_on_rejection(true).is_err());
    assert!(!engine.fail_on_rejection());
}

#[test]
fn state_loading_filters_without_running_strategies_and_refuses_reuse() {
    use crate::tests::{config, event, Source};
    let mut engine = BacktestEngine::new(config("10")).unwrap();
    assert!(engine.set_max_live_orders(0).is_err());
    engine.set_max_live_orders(1).unwrap();
    let mut rows = Source(vec![
        event(1, "OTHER", Side::Buy, 1, OrderAction::Add, "9", 1, None),
        event(2, "X", Side::Sell, 1, OrderAction::Add, "10", 2, None),
    ]);
    assert_eq!(engine.load_state(&mut rows), Ok(1));
    assert_eq!(engine.stats().skipped, 1);
    assert_eq!(engine.max_live_orders(), 1);
    assert!(engine.set_max_live_orders(2).is_err());
    assert!(matches!(
        engine.load_state(&mut rows),
        Err(RunError::Config(_))
    ));
    assert_eq!(
        engine.snapshot(&InstrumentId("X".into())).unwrap().asks[0].visible,
        2
    );
}

#[test]
fn a_bad_state_load_never_exposes_the_valid_prefix() {
    use crate::tests::{config, event, Source};
    let mut engine = BacktestEngine::new(config("10")).unwrap();
    let mut rows = Source(vec![
        event(1, "X", Side::Buy, 1, OrderAction::Add, "9", 1, None),
        event(2, "X", Side::Buy, 1, OrderAction::Cancel, "9", 2, None),
    ]);
    let error = engine.load_state(&mut rows).unwrap_err();
    assert!(
        matches!(error, RunError::Source(e) if e.contains("Overfill") && e.contains("remaining 1"))
    );
    assert_eq!(engine.load_state(&mut rows), Err(RunError::Poisoned));
    assert!(engine.snapshot(&InstrumentId("X".into())).is_none());
}

#[test]
fn a_fatal_execution_error_is_not_a_risk_rejection() {
    use crate::tests::{config, event, Source};
    use crate::{AfterEvents, ExecutionError, MarketOrder, Request};
    let mut engine = BacktestEngine::new(config("100")).unwrap();
    engine.add_strategy(AfterEvents {
        count: 1,
        request: Some(Request {
            order: MarketOrder {
                instrument: InstrumentId("ABSENT".into()),
                side: Side::Buy,
                quantity: 1,
            },
            limit: None,
        }),
    });
    let row = event(1, "X", Side::Sell, 1, OrderAction::Add, "2", 1, None);
    assert_eq!(
        engine.run(Source(vec![row])),
        Err(RunError::Execution(ExecutionError::UnknownInstrument))
    );
    assert_eq!(engine.stats().rejected, 0);
    assert!(engine.rejections().is_empty());
}
