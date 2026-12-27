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
    assert!(DepthSignals::from_levels(bids.iter().copied(), asks.iter().copied(), 0).is_err());
    assert!(book.signals(0).is_err());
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
fn l2_packets_are_atomic_and_loss_requires_a_complete_snapshot() {
    assert!(L2Book::with_limit(0).is_err());
    let mut book = L2Book::with_limit(2).unwrap();
    let bid = (d("10"), 5);
    let ask = (d("12"), 1);
    let edit = (Side::Buy, d("10"), 4);
    let new = (Side::Sell, d("11"), 7);
    let remove = (Side::Sell, d("12"), 0);
    for invalid in [
        vec![edit, edit],
        vec![edit, (Side::Sell, d("0"), 1)],
        vec![edit, (Side::Sell, d("13"), 0)],
        vec![edit, new],
        vec![edit; 5],
    ] {
        book.snapshot(1, &[bid], &[ask]).unwrap();
        assert!(book.update_batch(2, &invalid).is_err());
        assert_eq!(book.sequence(), None);
        for side in [Side::Buy, Side::Sell] {
            assert!(book.levels(side).next().is_none());
        }
        assert!(book.update_batch(2, &[edit]).is_err());
    }
    book.snapshot(1, &[bid], &[ask]).unwrap();
    book.update_batch(2, &[edit, new, remove]).unwrap();
    assert_eq!(book.sequence(), Some(2));
    assert_eq!(book.signals(1).unwrap().best_bid, Some((d("10"), 4)));
    assert_eq!(book.signals(1).unwrap().best_ask, Some((d("11"), 7)));
    assert!(book.snapshot(3, &[bid, bid], &[ask]).is_err());
    assert!(book.signals(1).is_err());
    book.snapshot(u64::MAX, &[bid], &[ask]).unwrap();
    assert!(book.update_batch(0, &[edit]).is_err());
    assert!(book.sequence().is_none());
}

#[test]
fn failed_incremental_feed_never_recovers_from_a_late_leg() {
    let invalid = IncrementalReplay::new(&[], ReplayConfig::default(), 1);
    assert!(invalid.is_err());
    let mut engine = feed();
    let row = add(1, Side::Sell, "2", 1);
    engine.apply(&row).unwrap();
    assert!(engine.apply(&row).is_err());
    assert!(engine.finish().is_err());
    assert!(engine.reset_day().is_err());
    assert!(engine.book(&row.instrument).is_none());
}
