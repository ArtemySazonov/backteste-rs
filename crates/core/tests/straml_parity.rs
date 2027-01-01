use backteste_rs_core::{
    straml::{Strategy, Value},
    Decimal, DepthSignals, InstrumentId, MarketOrder, Side, TwapCursor, TwapSchedule,
};
use proptest::prelude::*;
use std::time::Duration;

const SECOND: u64 = 1_000_000;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn example_matches_native_slices_on_sparse_and_dense_sessions(
        origin in SECOND..86_000 * SECOND,
        lot_size in 1u64..=1000,
        extra_lots in prop_oneof![0u64..4096, 0u64..u64::MAX / 1024],
        ticks in prop::collection::vec((0..SECOND, any::<bool>()), 1..64),
    ) {
        // The example uses one-second slots. Native schedules also require
        // enough lots for every slot, even those skipped by a sparse feed.
        let slices = ticks.len() as u64 + 2;
        let lots = slices + extra_lots;
        let id = InstrumentId("TEST".into());
        let mut compiled = Strategy::compile(include_str!("../examples/twap.straml"), [
            ("target", Value::Ticker { instrument: id.clone(), lot_size }),
            ("position", Value::Lots(lots)),
            ("horizon", Value::Timedelta(Duration::from_secs(slices))),
        ]).unwrap();
        let mut cursor = TwapCursor::default();
        let bid = "99".parse().unwrap();
        for session in 1..=2 {
            let start = origin + session * 37;
            let end = start + slices * SECOND;
            let schedule = TwapSchedule::new(start, end, slices, lots * lot_size, lot_size).unwrap();
            let dense = session == 2;
            let mut quotes = vec![
                (start - SECOND, false), // One-sided quotes cannot start the clock.
                (start, true),
                (start, true),
                (start + SECOND - 1, true),
                (start + SECOND, dense),
            ];
            quotes.extend(ticks.iter().enumerate().map(|(i, &(offset, valid))| {
                (start + (i as u64 + 2) * SECOND + offset, dense || valid)
            }));
            quotes.extend([(end - 1, true), (end, true), (end + 1, true)]);

            for (micros, two_sided) in quotes {
                let ask = Decimal::new(10_000 + i128::from(micros % 100), 2).unwrap();
                let signals = DepthSignals::from_levels(
                    [(bid, 10)], two_sided.then_some((ask, 10)), 1,
                ).unwrap();
                let expected = if two_sided {
                    cursor.take(&schedule, session, micros).map(|slice| {
                        let order = MarketOrder {
                            instrument: id.clone(), side: Side::Buy, quantity: slice.quantity,
                        };
                        (order, Some(ask))
                    })
                } else {
                    None
                };
                let actual = compiled.on_quote(&id, session, micros, signals).unwrap();
                prop_assert_eq!(
                    actual.map(|r| (r.order, r.limit)), expected,
                    "session {}, micros {}", session, micros
                );
            }
        }
    }
}
