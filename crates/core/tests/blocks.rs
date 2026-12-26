use backteste_rs_core::*;
use proptest::prelude::*;
use std::sync::{Arc, Mutex};

#[test]
fn rejects_empty_windows_fractional_lots_and_empty_slices() {
    for (start, end, slices, quantity, lot) in [
        (4, 4, 1, 1, 1),
        (4, 1, 1, 1, 1),
        (0, 86_400_000_001, 1, 1, 1),
        (0, 10, 0, 1, 1),
        (0, 1, 2, 2, 1),
        (0, 10, 2, 1, 1),
        (0, 10, 1, 5, 2),
        (0, 10, 1, 1, 0),
        (0, 10, 1, 0, 1),
    ] {
        assert!(TwapSchedule::new(start, end, slices, quantity, lot).is_err());
    }
}

#[test]
fn cursor_survives_restart_skips_holes_and_ignores_old_sessions() {
    let schedule = TwapSchedule::new(10, 20, 3, 70, 10).unwrap();
    let mut cursor = TwapCursor::default();
    assert_eq!(cursor.take(&schedule, 1, 9), None);
    assert_eq!(cursor.take(&schedule, 1, 10).unwrap().quantity, 20);
    assert_eq!(cursor.take(&schedule, 1, 13), None);
    assert_eq!(schedule.slice_at(14).unwrap().index, 1);
    let mut resumed: TwapCursor =
        serde_json::from_slice(&serde_json::to_vec(&cursor).unwrap()).unwrap();
    assert_eq!(resumed.take(&schedule, 1, 10), None);
    let last = resumed.take(&schedule, 1, 17).unwrap();
    assert_eq!((last.index, last.quantity), (2, 30));
    assert_eq!(resumed.take(&schedule, 1, 14), None);
    assert_eq!(resumed.take(&schedule, 1, 20), None);
    assert_eq!(resumed.take(&schedule, 2, 10).unwrap().index, 0);
    assert_eq!(resumed.take(&schedule, 1, 19), None);
}

proptest! {
    #[test]
    fn exact_conservation_and_bounded_slice_error(
        slices in 1u64..128,
        extra_lots in 0u64..u64::MAX / 1024,
        lot in 1u64..=1000,
        extra_time in 0u64..86_399_999_000
    ) {
        let lots = slices + extra_lots;
        let duration = slices + extra_time;
        let schedule = TwapSchedule::new(0, duration, slices, lots * lot, lot).unwrap();
        let mut total = 0u64;
        for i in 0..slices {
            let start = (i * duration).div_ceil(slices);
            let stop = ((i + 1) * duration).div_ceil(slices);
            let part = schedule.slice_at(start).unwrap();
            prop_assert_eq!(part.index, i);
            prop_assert_eq!(Some(part), schedule.slice_at(stop - 1));
            prop_assert_eq!(part.quantity % lot, 0);
            prop_assert!((lots / slices..=lots.div_ceil(slices)).contains(&(part.quantity / lot)));
            total += part.quantity;
        }
        prop_assert_eq!(total, lots * lot);
    }
}

#[test]
fn extreme_parent_and_elapsed_times_are_overflow_safe() {
    let schedule = TwapSchedule::new(0, 86_400_000_000, 3, u64::MAX, 1).unwrap();
    assert_eq!(
        schedule.slice_at(86_399_999_999).unwrap().quantity,
        u64::MAX / 3
    );
    assert_eq!(schedule.slice_at(u64::MAX), None);
    let dense = TwapSchedule::new(0, 86_400_000_000, 86_400_000_000, u64::MAX, 1).unwrap();
    assert_eq!(
        dense.slice_at(86_399_999_999).unwrap().index,
        86_399_999_999
    );
}

#[test]
fn aggregated_volume_feature_handles_empty_sides_and_checks_sign_and_overflow() {
    assert_eq!(depth_ratio((3, 1)).unwrap(), Some("0.5".parse().unwrap()));
    assert_eq!(
        depth_ratio((1, 2)).unwrap(),
        Some("-0.333333333333".parse().unwrap())
    );
    assert_eq!(depth_ratio((1, 0)).unwrap(), None);
    assert_eq!(depth_ratio((0, 2)).unwrap(), None);
    assert!(depth_ratio((1, i128::MIN)).is_err());
    assert!(depth_ratio((i128::MAX, 1)).is_err());
}

struct SingleEvent(Option<OrderEvent>);
impl EventSource for SingleEvent {
    fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError> {
        Ok(self.0.take())
    }
}

struct Subscriber {
    side: Side,
    responses: Arc<Mutex<Vec<Result<u64, ExecutionError>>>>,
}

impl NativeStrategy for Subscriber {
    fn decide(&mut self, view: &Observation<'_>) -> Result<Option<Request>, String> {
        assert_eq!(view.cash, "500".parse().unwrap());
        assert_eq!(view.session, 1);
        assert!(view.positions.is_empty());
        Ok(Some(Request {
            order: MarketOrder {
                side: self.side,
                instrument: view.updated.clone(),
                quantity: 3,
            },
            limit: None,
        }))
    }

    fn on_execution(
        &mut self,
        request: &Request,
        result: Result<&ExecutionReport, &ExecutionError>,
    ) {
        assert_eq!(request.order.side, self.side);
        self.responses.lock().unwrap().push(
            result
                .map(ExecutionReport::executed_volume)
                .map_err(Clone::clone),
        );
    }
}

#[test]
fn execution_feedback_is_private_and_decisions_share_one_pretrade_state() {
    let id = InstrumentId("TEST".into());
    let mut engine = BacktestEngine::new(BacktestConfig {
        instruments: vec![InstrumentConfig {
            id: id.clone(),
            price_scale: 2,
            quantity_scale: 0,
        }],
        replay: ReplayConfig {
            observation: ObservationBoundary::EachRecord,
            ..Default::default()
        },
        strategies: vec![],
        starting_cash_rub: "500".parse().unwrap(),
    })
    .unwrap();
    let buyers = Arc::default();
    let sellers = Arc::default();
    engine.add_strategy(Subscriber {
        side: Side::Buy,
        responses: Arc::clone(&buyers),
    });
    engine.add_strategy(Subscriber {
        side: Side::Sell,
        responses: Arc::clone(&sellers),
    });
    engine
        .run(SingleEvent(Some(OrderEvent {
            sequence: EventSeq(1),
            instrument: id,
            side: Side::Sell,
            timestamp: Timestamp {
                raw: String::new(),
                micros_since_midnight: 1,
            },
            order_id: OrderId(1),
            action: OrderAction::Add,
            price: "100".parse().unwrap(),
            volume: 2,
            trade_id: None,
            trade_price: None,
        })))
        .unwrap();
    assert_eq!(*buyers.lock().unwrap(), [Ok(2)]);
    assert_eq!(
        *sellers.lock().unwrap(),
        [Err(ExecutionError::InsufficientPosition)]
    );
}

#[test]
fn collar_rounds_inward_and_rejects_empty_tick_intervals() {
    let d = |price: &str| price.parse::<Decimal>().unwrap();
    let limit = |side, reference, fraction, tick| {
        protective_limit(side, d(reference), d(fraction), d(tick))
    };
    assert_eq!(limit(Side::Buy, "100.05", "0.01", "0.1"), Ok(d("101")));
    assert_eq!(limit(Side::Sell, "100.05", "0.01", "0.1"), Ok(d("99.1")));
    for side in [Side::Buy, Side::Sell] {
        assert_eq!(limit(side, "100", "0", "0.01"), Ok(d("100")));
        for (reference, fraction, tick) in [
            ("0", "0.1", "1"),
            ("10", "0.1", "0"),
            ("10", "-0.1", "1"),
            ("10", "1", "1"),
            ("100.5", "0.0001", "1"),
        ] {
            assert_eq!(
                limit(side, reference, fraction, tick),
                Err(ExecutionError::InvalidPrice)
            );
        }
    }
}

proptest! {
    #[test]
    fn protection_is_the_furthest_admissible_tick(
        cents in 1_i128..1_000_000_000_000, basis_points in 0_i128..10000
    ) {
        let reference = Decimal::new(cents, 2).unwrap();
        let fraction = Decimal::new(basis_points, 4).unwrap();
        let tick = Decimal::new(1, 2).unwrap();
        for side in [Side::Buy, Side::Sell] {
            let price = protective_limit(side, reference, fraction, tick).unwrap();
            let movement = match side {
                Side::Buy => price.checked_sub(reference).unwrap(),
                Side::Sell => reference.checked_sub(price).unwrap(),
            };
            let distance = reference.checked_mul(fraction).unwrap();
            prop_assert!(price.scale() <= 2 && price.coefficient() > 0);
            prop_assert!(movement >= Decimal::default() && movement <= distance);
            prop_assert!(movement.checked_add(tick).unwrap() > distance);
        }
    }
}

#[test]
fn protection_keeps_valid_prices_when_intermediate_values_exceed_decimal_range() {
    let smallest = Decimal::new(1, MAX_DECIMAL_SCALE).unwrap();
    let largest = Decimal::new(i128::MAX, 0).unwrap();
    let fraction = Decimal::new(5, 2).unwrap();
    let whole = |n| Decimal::new(n, 0).unwrap();
    for (side, expected) in [(Side::Buy, 105), (Side::Sell, 95)] {
        // The number of ticks can be wider than the final price.
        assert_eq!(
            protective_limit(side, whole(100), fraction, smallest),
            Ok(whole(expected))
        );
        // A sub-tick distance still admits the reference tick itself.
        for value in [smallest, largest] {
            assert_eq!(protective_limit(side, value, fraction, value), Ok(value));
        }
        assert_eq!(
            protective_limit(
                side,
                smallest,
                fraction,
                smallest.checked_mul_u64(2).unwrap()
            ),
            Err(ExecutionError::InvalidPrice)
        );
    }
    assert_eq!(
        protective_limit(Side::Buy, largest, fraction, whole(1)),
        Err(ExecutionError::Overflow)
    );
}

proptest! {
    #[test]
    fn protection_matches_integer_oracle_at_maximum_scale(
        price in 1_u64..1_000_000,
        step in 1_u64..10_000,
        bps in 0_u64..10_000,
    ) {
        let d = |n: u64| Decimal::new(n.into(), MAX_DECIMAL_SCALE).unwrap();
        let fraction = Decimal::new(bps.into(), 4).unwrap();
        for side in [Side::Buy, Side::Sell] {
            let ticks = match side {
                Side::Buy => price * (10_000 + bps) / (step * 10_000),
                Side::Sell => (price * (10_000 - bps)).div_ceil(step * 10_000),
            };
            let valid = match side {
                Side::Buy => ticks * step >= price,
                Side::Sell => ticks * step <= price,
            };
            let expected = valid.then(|| d(ticks * step)).ok_or(ExecutionError::InvalidPrice);
            prop_assert_eq!(
                protective_limit(side, d(price), fraction, d(step)),
                expected,
            );
        }
    }
}
