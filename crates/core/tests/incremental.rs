use backteste_rs_core::*;

fn d(value: &str) -> Decimal {
    value.parse().unwrap()
}

fn add(seq: u64, side: Side, price: &str, size: u64) -> OrderEvent {
    OrderEvent {
        sequence: EventSeq(seq),
        instrument: InstrumentId("S".into()),
        side,
        timestamp: Timestamp {
            raw: "100000000".into(),
            micros_since_midnight: 36_000_000_000,
        },
        order_id: OrderId(seq),
        action: OrderAction::Add,
        price: d(price),
        volume: size,
        trade_id: None,
        trade_price: None,
    }
}

fn feed() -> IncrementalReplay {
    let instruments = [InstrumentConfig {
        id: InstrumentId("S".into()),
        price_scale: 2,
        quantity_scale: 0,
    }];
    IncrementalReplay::new(&instruments, ReplayConfig::default(), 10).unwrap()
}

fn leg(row: &OrderEvent, seq: u64) -> OrderEvent {
    OrderEvent {
        sequence: EventSeq(seq),
        action: OrderAction::Trade,
        trade_id: Some(TradeId(12)),
        trade_price: Some(d("10")),
        volume: 2,
        ..row.clone()
    }
}

#[test]
fn incremental_barrier_observation_and_native_counters() {
    let mut engine = feed();
    let mut counters = FeatureState::default();
    let bid = add(1, Side::Buy, "10", 3);
    let ask = add(2, Side::Sell, "10", 2);
    let id = &bid.instrument;
    for row in [&bid, &ask, &leg(&bid, 3)] {
        let boundary = engine.apply(row).unwrap();
        counters.ingest(row, boundary.completed_trade).unwrap();
        assert!(!boundary.observe);
    }
    assert!(engine.book(id).is_none());
    let last = leg(&ask, 4);
    let boundary = engine.apply(&last).unwrap();
    counters.ingest(&last, boundary.completed_trade).unwrap();
    assert_eq!(
        boundary,
        Boundary {
            ready: true,
            completed_trade: true,
            observe: true
        }
    );
    assert_eq!((counters.trade_volume(), counters.order_flow()), (2, 1));
    assert_eq!(engine.book(id).unwrap().best_bid().unwrap().visible, 1);
    engine.reset_day().unwrap();
    assert!(engine.book(id).unwrap().best_bid().is_none());
    engine.apply(&bid).unwrap();
    engine.apply(&ask).unwrap();
    engine.apply(&leg(&bid, 3)).unwrap();
    assert!(engine.reset_day().unwrap_err().contains("trade 12"));
    assert!(engine.apply(&last).is_err());
    assert!(engine.book(id).is_none());
}

#[test]
fn l2_and_l3_exact_signals_agree_and_invalid_feeds_expose_nothing() {
    let mut feed = feed();
    let row = add(1, Side::Sell, "12", 1);
    feed.apply(&row).unwrap();
    feed.apply(&add(2, Side::Buy, "10", 2)).unwrap();
    feed.apply(&add(3, Side::Sell, "11", 2)).unwrap();
    let book = feed.book(&row.instrument).unwrap();
    let mut depth = L2Book::with_limit(3).unwrap();
    depth.snapshot(9, &[(d("10"), 2)], &[(d("12"), 1)]).unwrap();
    depth.update(10, Side::Sell, d("11"), 2).unwrap();
    for n in 1..=4 {
        assert_eq!(depth.signals(n).unwrap(), book.signals(n).unwrap());
    }
    assert_eq!(depth.signals(2).unwrap().imbalance, Some(d("-0.2")));
    assert!(feed.apply(&row).is_err());
    assert!(feed.book(&row.instrument).is_none());

    depth
        .update_batch(11, &[(Side::Sell, d("13"), 1), (Side::Sell, d("12"), 0)])
        .unwrap();
    assert_eq!(depth.sequence(), Some(11));
    assert!(depth.update(13, Side::Buy, d("10"), 1).is_err());
    assert!(depth.levels(Side::Sell).next().is_none());
    assert!(depth.signals(1).is_err());
    assert!(depth.update(12, Side::Buy, d("9"), 2).is_err());
    depth.snapshot(100, &[], &[]).unwrap();
    assert!(depth.snapshot(99, &[], &[]).is_err());
    assert!(depth
        .snapshot(101, &[(d("10"), 1), (d("10"), 2)], &[])
        .is_err());
    depth.snapshot(102, &[(d("10"), 1)], &[]).unwrap();
    assert!(depth
        .update_batch(103, &[(Side::Buy, d("9"), 3), (Side::Buy, d("8"), 0)])
        .is_err());
    assert!(depth.sequence().is_none());
}

#[test]
fn simulated_and_live_clocks_keep_elapsed_time_separate() {
    let mut clock = SimClock::new(1_750_000_000_000_000);
    let start = clock.now().unwrap();
    clock.advance_to(start.unix_micros + 10).unwrap();
    assert_eq!(clock.now().unwrap().age_since(start).unwrap(), 10);
    assert!(clock.advance_to(start.unix_micros).is_err());
    assert_eq!(clock.now().unwrap().monotonic_micros, 10);
    let live = LiveClock::default();
    let prior = live.now().unwrap();
    live.now().unwrap().age_since(prior).unwrap();
}
