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
fn configured_book_rejects_other_instruments_even_before_first_quote() {
    let mut feed = feed();
    let first = add(1, Side::Sell, "10", 2);
    for _ in 0..2 {
        let book = feed.book(&first.instrument).unwrap();
        let mut order = MarketOrder {
            instrument: InstrumentId("OTHER".into()),
            side: Side::Buy,
            quantity: 1,
        };
        assert_eq!(
            quote(&order, None, book),
            Err(ExecutionError::UnknownInstrument)
        );
        assert_eq!(book.instrument(), Some(&first.instrument));
        order.instrument = first.instrument.clone();
        assert_eq!(quote(&order, None, book).unwrap().remainder, 1);
        feed.apply(&first).unwrap();
        feed.reset_day().unwrap();
    }
}

#[test]
fn selected_replay_preserves_pending_pairs_and_resets_the_source_each_day() {
    let mut engine = feed();
    let bid = add(1, Side::Buy, "10", 3);
    let ask = add(2, Side::Sell, "10", 2);
    let mut skipped = leg(&ask, 9);
    skipped.instrument = InstrumentId("OTHER".into());
    for _ in 0..2 {
        engine.apply(&bid).unwrap();
        engine.apply_selected(&ask).unwrap().unwrap();
        let pending = engine.apply_selected(&leg(&bid, 3)).unwrap().unwrap();
        assert!(!pending.ready);
        assert_eq!(engine.apply_selected(&skipped), Ok(None));
        assert!(engine.book(&bid.instrument).is_none());
        let done = engine.apply_selected(&leg(&ask, 10)).unwrap().unwrap();
        assert!(done.ready && done.completed_trade && done.observe);
        assert_eq!(
            engine
                .book(&bid.instrument)
                .unwrap()
                .best_bid()
                .unwrap()
                .visible,
            1
        );
        assert!(engine.book(&skipped.instrument).is_none());
        engine.reset_day().unwrap();
    }
    assert!(engine.apply(&skipped).unwrap_err().contains("InvalidEvent"));
}

#[test]
fn selected_replay_poisoning_covers_both_sides_of_a_filtered_row() {
    let row = add(1, Side::Buy, "10", 2);
    let mut skipped = row.clone();
    skipped.instrument = InstrumentId("OTHER".into());
    skipped.sequence = EventSeq(4);
    skipped.timestamp.micros_since_midnight += 1;
    for (seq, delta, cause) in [(4, 1, "Sequence"), (5, 0, "Timestamp")] {
        let mut engine = feed();
        engine.apply(&row).unwrap();
        assert_eq!(engine.apply_selected(&skipped), Ok(None));
        assert_eq!(
            engine.book(&row.instrument).unwrap().sequence(),
            row.sequence
        );
        let mut late = add(seq, Side::Buy, "9", 1);
        late.timestamp.micros_since_midnight += delta;
        assert!(engine.apply(&late).unwrap_err().contains(cause));
        assert!(engine.book(&row.instrument).is_none());
        assert!(engine
            .apply_selected(&skipped)
            .unwrap_err()
            .contains("unavailable"));
    }
    let mut engine = feed();
    engine.apply(&row).unwrap();
    skipped.timestamp.micros_since_midnight = 86_400_000_000;
    assert!(engine
        .apply_selected(&skipped)
        .unwrap_err()
        .contains("Timestamp"));
    assert!(engine.book(&row.instrument).is_none());
    assert!(engine.finish().is_err());
    for mut bad in [row, skipped] {
        bad.sequence = EventSeq(0);
        bad.timestamp.micros_since_midnight = 0;
        let mut engine = feed();
        assert!(engine
            .apply_selected(&bad)
            .unwrap_err()
            .contains("Sequence"));
        assert!(engine.reset_day().is_err());
        assert!(feed().apply(&bad).is_err());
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
fn l2_recovery_requires_a_current_snapshot_until_explicit_reconnect() {
    let mut depth = L2Book::default();
    depth.snapshot(20, &[(d("100"), 2)], &[]).unwrap();
    assert!(depth.snapshot(19, &[(d("99"), 3)], &[]).is_err());
    // Repeating a stale snapshot must never restore old liquidity.
    for seq in [19, 20] {
        assert!(depth.snapshot(seq, &[(d("99"), 3)], &[]).is_err());
        assert!(depth.sequence().is_none());
        assert!(depth.levels(Side::Buy).next().is_none());
        assert!(depth.signals(1).is_err());
    }
    depth.snapshot(21, &[(d("101"), 2)], &[]).unwrap();

    // Neither a late delta nor a snapshot preceding a known gap can heal it.
    assert!(depth.update(24, Side::Buy, d("105"), 8).is_err());
    assert!(depth.update(22, Side::Buy, d("102"), 4).is_err());
    assert!(depth.snapshot(23, &[(d("103"), 1)], &[]).is_err());
    assert!(depth.signals(1).is_err());
    depth.snapshot(24, &[(d("105"), 8)], &[]).unwrap();
    depth.update(25, Side::Buy, d("105"), 7).unwrap();
    assert_eq!(depth.signals(1).unwrap().best_bid, Some((d("105"), 7)));

    depth.snapshot(u64::MAX, &[(d("110"), 1)], &[]).unwrap();
    assert!(depth.update(0, Side::Buy, d("110"), 2).is_err());
    assert!(depth.snapshot(1, &[(d("90"), 1)], &[]).is_err());
    depth.invalidate();
    depth.snapshot(1, &[(d("90"), 1)], &[]).unwrap();
    assert_eq!(depth.sequence(), Some(1));
    assert_eq!(depth.signals(1).unwrap().best_bid, Some((d("90"), 1)));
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

#[test]
fn borrow_snapshots_and_sweep_the_same_depth_without_count_queries_or_mutation() {
    let mut feed = feed();
    let id = InstrumentId("S".into());
    for event in [
        add(1, Side::Sell, "12", 3),
        add(2, Side::Buy, "10", 2),
        add(3, Side::Sell, "11", 2),
        add(4, Side::Buy, "9", 5),
        add(5, Side::Buy, "10", 1),
        add(6, Side::Sell, "0", 8),
    ] {
        feed.apply(&event).unwrap();
    }
    let book = feed.book(&id).unwrap();
    let bids = [(d("10"), 3), (d("9"), 5)];
    let asks = [(d("11"), 2), (d("12"), 3)];
    assert!(book.quotes(Side::Buy).eq(bids));
    assert!(book.quotes(Side::Sell).eq(asks));
    assert!(DepthSignals::from_levels(bids, asks, 0).is_err());
    assert_eq!(
        DepthSignals::from_levels(bids, [], 2).unwrap().imbalance,
        None
    );
    for depth in [1, 2, usize::MAX] {
        let signal =
            DepthSignals::from_levels(bids.iter().copied(), asks.iter().copied(), depth).unwrap();
        assert_eq!(signal, book.signals(depth).unwrap());
    }
    for (side, limit, levels, expected) in [
        (Side::Buy, None, asks, vec![(d("11"), 2), (d("12"), 2)]),
        (Side::Buy, Some(d("11")), asks, vec![(d("11"), 2)]),
        (Side::Sell, None, bids, vec![(d("10"), 3), (d("9"), 1)]),
        (Side::Sell, Some(d("10")), bids, vec![(d("10"), 3)]),
        (Side::Sell, Some(d("10.1")), bids, vec![]),
    ] {
        let fills = sweep_levels(side, 4, limit, levels).unwrap();
        assert!(fills.eq(expected.iter().copied()));
        let order = MarketOrder {
            instrument: id.clone(),
            side,
            quantity: 4,
        };
        let paper = quote(&order, limit, book).unwrap();
        assert!(paper
            .fills
            .into_iter()
            .map(|f| (f.price, f.quantity))
            .eq(expected));
    }
    assert!(book.quotes(Side::Buy).eq(bids));
    assert!(book.quotes(Side::Sell).eq(asks));
}

#[test]
fn sweep_is_lazy_fused_and_does_not_read_past_a_complete_fill() {
    use std::cell::Cell;
    let reads = Cell::new(0);
    let source = [(d("9"), u64::MAX - 1), (d("10"), 3), (d("11"), 1)];
    let levels = || source.into_iter().inspect(|_| reads.set(reads.get() + 1));
    assert!(sweep_levels(Side::Buy, 0, None, levels()).is_err());
    assert!(sweep_levels(Side::Sell, 1, Some(d("0")), levels()).is_err());
    let mut sweep = sweep_levels(Side::Buy, u64::MAX, None, levels()).unwrap();
    assert_eq!(reads.get(), 0);
    assert_eq!(sweep.next(), Some(source[0]));
    assert_eq!(sweep.next(), Some((d("10"), 1)));
    assert_eq!(sweep.next(), None);
    assert_eq!(sweep.next(), None);
    assert_eq!(reads.get(), 2);

    reads.set(0);
    let mut limited = sweep_levels(Side::Buy, 1, Some(d("8")), levels()).unwrap();
    assert_eq!(limited.next(), None);
    assert_eq!(limited.next(), None);
    assert_eq!(reads.get(), 1);
    assert!(sweep_levels(Side::Sell, 1, None, [])
        .unwrap()
        .next()
        .is_none());
}

#[test]
fn anomalous_marks_count_once_per_completed_pair_and_strict_mode_stops_before_observation() {
    let bid = add(1, Side::Buy, "9", 3);
    let ask = add(2, Side::Sell, "11", 2);
    let mut normal = feed();
    for row in [&bid, &ask, &leg(&bid, 3)] {
        normal.apply(row).unwrap();
    }
    assert_eq!(normal.trade_price_anomalies(), 0);
    assert!(normal.apply(&leg(&ask, 4)).unwrap().completed_trade);
    assert_eq!(normal.trade_price_anomalies(), 1);
    normal.reset_day().unwrap();
    assert_eq!(normal.trade_price_anomalies(), 0);

    let config = ReplayConfig {
        reject_trade_price_anomalies: true,
        ..ReplayConfig::default()
    };
    let instrument = InstrumentConfig {
        id: bid.instrument.clone(),
        price_scale: 2,
        quantity_scale: 0,
    };
    let mut strict = IncrementalReplay::new(&[instrument], config, 10).unwrap();
    strict.apply(&bid).unwrap();
    strict.apply(&ask).unwrap();
    let err = strict.apply(&leg(&bid, 3)).unwrap_err();
    assert!(err.contains("TradePriceOutsideLimit"));
    assert!(strict.book(&bid.instrument).is_none());
}
