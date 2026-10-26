use crate::{
    BacktestConfig, BacktestEngine, EventSource, FeedError, InstrumentId, OrderAction, RunError,
    Side, StrategySpec, TradeId,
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
    let event = super::super::event(1, "X", Side::Buy, 1, OrderAction::Trade, "1", 1, Some(8));
    assert_eq!(
        unmatched.run(super::super::Source(vec![event])),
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
fn pending_trade_limit_and_mismatched_pairs_fail() {
    let mut limited_config: BacktestConfig = super::super::config("100");
    limited_config.replay.pending_trade_pair_limit = 1;
    let mut limited = BacktestEngine::new(limited_config).unwrap();
    limited
        .apply_event(super::super::event(
            1,
            "X",
            Side::Buy,
            1,
            OrderAction::Trade,
            "1",
            1,
            Some(1),
        ))
        .unwrap();
    assert_eq!(
        limited.apply_event(super::super::event(
            2,
            "X",
            Side::Buy,
            2,
            OrderAction::Trade,
            "1",
            1,
            Some(2)
        )),
        Err(RunError::Book(crate::BookError::PendingLimit))
    );

    let mut mismatched = BacktestEngine::new(super::super::config("100")).unwrap();
    mismatched
        .apply_event(super::super::event(
            1,
            "X",
            Side::Buy,
            1,
            OrderAction::Trade,
            "1",
            1,
            Some(3),
        ))
        .unwrap();
    let mut second =
        super::super::event(2, "X", Side::Sell, 2, OrderAction::Trade, "1", 1, Some(3));
    second.trade_price = Some("2".parse().unwrap());
    assert_eq!(mismatched.apply_event(second), Err(RunError::InvalidTrade));

    let mut replayed = BacktestEngine::new(super::super::config("100")).unwrap();
    for event in [
        super::super::event(1, "X", Side::Buy, 1, OrderAction::Add, "1", 1, None),
        super::super::event(2, "X", Side::Sell, 2, OrderAction::Add, "1", 1, None),
        super::super::event(3, "X", Side::Buy, 1, OrderAction::Trade, "1", 1, Some(4)),
        super::super::event(4, "X", Side::Sell, 2, OrderAction::Trade, "1", 1, Some(4)),
    ] {
        replayed.apply_event(event).unwrap();
    }
    let duplicate = super::super::event(5, "X", Side::Buy, 1, OrderAction::Trade, "1", 1, Some(4));
    assert_eq!(replayed.apply_event(duplicate), Err(RunError::InvalidTrade));
    assert_eq!(replayed.seen_trades.len(), 1);
    assert_eq!(
        replayed
            .pending
            .get(&(InstrumentId("X".into()), TradeId(4))),
        None
    );
}

#[test]
fn trade_pairs_reject_same_side_volume_mismatch_and_missing_orders() {
    let mut same_side = BacktestEngine::new(super::super::config("100")).unwrap();
    same_side
        .apply_event(super::super::event(
            1,
            "X",
            Side::Buy,
            1,
            OrderAction::Trade,
            "1",
            1,
            Some(10),
        ))
        .unwrap();
    assert_eq!(
        same_side.apply_event(super::super::event(
            2,
            "X",
            Side::Buy,
            2,
            OrderAction::Trade,
            "1",
            1,
            Some(10),
        )),
        Err(RunError::InvalidTrade)
    );

    let mut volume_mismatch = BacktestEngine::new(super::super::config("100")).unwrap();
    volume_mismatch
        .apply_event(super::super::event(
            1,
            "X",
            Side::Buy,
            1,
            OrderAction::Trade,
            "1",
            1,
            Some(11),
        ))
        .unwrap();
    assert_eq!(
        volume_mismatch.apply_event(super::super::event(
            2,
            "X",
            Side::Sell,
            2,
            OrderAction::Trade,
            "1",
            2,
            Some(11),
        )),
        Err(RunError::InvalidTrade)
    );

    let mut missing_first = BacktestEngine::new(super::super::config("100")).unwrap();
    missing_first
        .apply_event(super::super::event(
            1,
            "X",
            Side::Buy,
            1,
            OrderAction::Trade,
            "1",
            1,
            Some(12),
        ))
        .unwrap();
    assert_eq!(
        missing_first.apply_event(super::super::event(
            2,
            "X",
            Side::Sell,
            2,
            OrderAction::Trade,
            "1",
            1,
            Some(12),
        )),
        Err(RunError::Book(crate::BookError::UnknownOrder))
    );

    let mut missing_second = BacktestEngine::new(super::super::config("100")).unwrap();
    missing_second
        .apply_event(super::super::event(
            1,
            "X",
            Side::Buy,
            1,
            OrderAction::Add,
            "1",
            1,
            None,
        ))
        .unwrap();
    missing_second
        .apply_event(super::super::event(
            2,
            "X",
            Side::Buy,
            1,
            OrderAction::Trade,
            "1",
            1,
            Some(13),
        ))
        .unwrap();
    assert_eq!(
        missing_second.apply_event(super::super::event(
            3,
            "X",
            Side::Sell,
            2,
            OrderAction::Trade,
            "1",
            1,
            Some(13),
        )),
        Err(RunError::Book(crate::BookError::UnknownOrder))
    );
}
