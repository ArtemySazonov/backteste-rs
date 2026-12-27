use super::*;

#[test]
fn strategy_and_engine_are_send() {
    fn assert_send<T: Send>() {}

    assert_send::<Box<dyn RustStrategy>>();
    assert_send::<BacktestEngine>();
}

#[test]
fn replay_configuration_defaults_match_documented_limits() {
    let replay = ReplayConfig::default();
    assert_eq!(replay.pending_trade_pair_limit, 100_000);
    assert_eq!(replay.completed_trade_pair_limit, 1_000_000);
    assert_eq!(replay.max_execution_reports, 1_000_000);
    assert_eq!(replay.max_position, 1_000_000_000);
    assert_eq!(
        replay.observation,
        crate::ObservationBoundary::CompletedTradePair
    );
    assert_eq!(replay.fee_schedule.rate.to_string(), "0");
    assert_eq!(replay.impact.per_unit.to_string(), "0");
}

#[test]
fn feed_errors_accept_owned_and_borrowed_messages() {
    let owned = FeedError::from(String::from("owned"));
    let borrowed = FeedError::from("borrowed");

    assert_eq!(owned.0, "owned");
    assert_eq!(borrowed.0, "borrowed");
}
