//! The tree book is the differential oracle for storage, ordering, rejection
//! and all downstream quoting. Include jumps beyond exact tick coordinates.
use backteste_rs_core::{
    quote, Book, BookCompleteness, BookError, Command, CommandAction, Decimal, EventSeq,
    EventSource, FeedError, HistoryBranch, IncrementalReplay, InstrumentConfig, InstrumentId,
    MarketOrder, ObservationBoundary, OrderAction, OrderBookBackend, OrderEvent, OrderId,
    ReplayConfig, Side, Timestamp, TradeId, MAX_RING_SLOTS_PER_SIDE,
};
use proptest::prelude::*;

fn ring(capacity: usize, price_scale: u32) -> OrderBookBackend {
    OrderBookBackend::Ring {
        capacity,
        price_scale,
    }
}

fn symbol() -> InstrumentId {
    InstrumentId("TEST".into())
}

fn instruments() -> [InstrumentConfig; 1] {
    [InstrumentConfig {
        id: symbol(),
        price_scale: 2,
        quantity_scale: 0,
    }]
}

fn add(seq: u64, side: Side, price: Decimal, volume: u64) -> OrderEvent {
    OrderEvent {
        sequence: EventSeq(seq),
        order_id: OrderId(seq),
        side,
        instrument: symbol(),
        timestamp: Timestamp {
            raw: String::new(),
            micros_since_midnight: seq,
        },
        action: OrderAction::Add,
        price,
        volume,
        trade_id: None,
        trade_price: None,
    }
}

fn trade(seq: u64, order: &OrderEvent, volume: u64) -> OrderEvent {
    OrderEvent {
        sequence: EventSeq(seq),
        timestamp: Timestamp {
            raw: String::new(),
            micros_since_midnight: seq,
        },
        action: OrderAction::Trade,
        volume,
        trade_id: Some(TradeId(1)),
        trade_price: Some("12".parse().unwrap()),
        ..order.clone()
    }
}

fn compare(tree: &Book, other: &Book) {
    assert_eq!(tree.order_count(), other.order_count());
    assert_eq!(tree.levels(Side::Buy).next(), other.best_bid());
    assert_eq!(tree.levels(Side::Sell).next(), other.best_ask());
    assert_eq!(tree.sequence(), other.sequence());
    assert_eq!(tree.instrument(), other.instrument());
    let snapshot = |book: &Book| book.snapshot(symbol(), BookCompleteness::FromFileStart);
    assert_eq!(snapshot(tree), snapshot(other));
    assert_eq!(tree.signals(5), other.signals(5));
    for side in [Side::Buy, Side::Sell] {
        let request = MarketOrder {
            instrument: symbol(),
            side,
            quantity: 13,
        };
        assert_eq!(quote(&request, None, tree), quote(&request, None, other));
    }
}

#[test]
fn old_replay_configs_stay_tree_and_oversized_windows_fail_before_allocation() {
    let encoded = serde_json::to_value(ReplayConfig::default()).unwrap();
    assert!(encoded.get("book_backend").is_none());
    let mut replay: ReplayConfig = serde_json::from_value(encoded).unwrap();
    assert_eq!(replay.book_backend, OrderBookBackend::Tree);
    assert_eq!(Book::default().backend(), replay.book_backend);
    replay.book_backend = ring(3, 38);
    let restored: ReplayConfig =
        serde_json::from_slice(&serde_json::to_vec(&replay).unwrap()).unwrap();
    assert_eq!(restored, replay);
    for backend in [ring(0, 0), ring(1, 39), ring(usize::MAX, 2)] {
        assert!(Book::with_backend(backend).is_err());
    }
    let one = instruments()[0].clone();
    let mut two = one.clone();
    two.id = InstrumentId("OTHER".into());
    replay.book_backend = ring(MAX_RING_SLOTS_PER_SIDE / 2 + 1, 2);
    assert!(IncrementalReplay::new(&[one, two], replay, 10).is_err());
}

#[test]
fn rolling_through_bit_word_boundaries_never_discards_orders() {
    for capacity in [1, 2, 3, 7, 63, 64, 65, 127, 128, 129] {
        for side in [Side::Buy, Side::Sell] {
            let mut book = Book::with_backend(ring(capacity, 0)).unwrap();
            let mut tree = Book::new();
            let count = (capacity * 3 + 1) as u64;
            let mut rows = Vec::new();
            for seq in 1..=count {
                let p = if side == Side::Buy {
                    seq
                } else {
                    count + 1 - seq
                };
                let row = add(seq, side, Decimal::new(p.into(), 0).unwrap(), seq);
                book.apply(&row).unwrap();
                tree.apply(&row).unwrap();
                rows.push(row);
            }
            compare(&tree, &book);
            for (index, row) in rows.into_iter().rev().enumerate() {
                let cancel = OrderEvent {
                    sequence: EventSeq(count + index as u64 + 1),
                    action: OrderAction::Cancel,
                    ..row
                };
                book.apply(&cancel).unwrap();
                tree.apply(&cancel).unwrap();
                if index.is_multiple_of(capacity) {
                    compare(&tree, &book);
                }
            }
            assert_eq!(book.order_count(), 0);
            compare(&tree, &book);
        }
    }
}

#[test]
fn overflow_and_invalid_updates_are_atomic_on_both_stores() {
    let mut book = Book::with_backend(ring(1, 2)).unwrap();
    let original = add(1, Side::Sell, "101".parse().unwrap(), u64::MAX);
    book.apply(&original).unwrap();
    for seq in [2, 4] {
        let before = book.snapshot(symbol(), BookCompleteness::FromFileStart);
        let invalid = add(seq, Side::Sell, original.price, 1);
        assert_eq!(book.apply(&invalid), Err(BookError::Overflow));
        let duplicate = OrderEvent {
            sequence: EventSeq(seq),
            ..original.clone()
        };
        assert_eq!(book.apply(&duplicate), Err(BookError::ConflictingAdd));
        assert_eq!(
            book.snapshot(symbol(), BookCompleteness::FromFileStart),
            before
        );
        assert_eq!(
            book.remaining(Side::Sell, original.order_id),
            Some(u64::MAX)
        );
        if seq == 2 {
            book.apply(&add(3, Side::Sell, "0.01".parse().unwrap(), 10))
                .unwrap();
        }
    }
    book.apply(&trade(5, &original, u64::MAX - 2)).unwrap();
    assert_eq!(
        book.apply(&trade(6, &original, 3)),
        Err(BookError::Overfill)
    );
    assert_eq!(book.remaining(Side::Sell, original.order_id), Some(2));
    assert_eq!(book.sequence(), EventSeq(5));
    let levels: Vec<_> = book.levels(Side::Sell).map(|row| row.visible).collect();
    assert_eq!(levels, [10, 2]);
}

fn price(word: u16) -> Decimal {
    let cents = i128::from(word % 257) + 10_000;
    let (coefficient, scale) = match word % 16 {
        0 => (0, 0),                            // Non-quoting market order.
        1 => (i128::MAX - i128::from(word), 0), // Cannot rescale in u128.
        2 => (1, 38),
        3 => (cents * 10 + 1, 3), // Between grid prices.
        4 => (cents + 100_000_000_000, 2),
        5 => (1, 0),
        _ => (cents, 2),
    };
    Decimal::new(coefficient, scale).unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn arbitrary_l3_updates_match_tree_after_every_row(
        capacity in prop_oneof![Just(1usize), Just(65), 2usize..150],
        scale in prop_oneof![Just(2u32), Just(2), Just(0), Just(38)],
        rows in prop::collection::vec((any::<bool>(), 1u64..24, any::<u16>(), 1u64..24, 0u8..8), 1..130)
    ) {
        let mut book = Book::with_backend(ring(capacity, scale)).unwrap();
        let mut tree = Book::new();
        for (index, (bid, id, word, amount, operation)) in rows.into_iter().enumerate() {
            let seq = index as u64 + 1;
            let side = if bid { Side::Buy } else { Side::Sell };
            let order_id = OrderId(id);
            let mut event = add(seq, side, price(word), amount);
            event.order_id = order_id;
            if let Some(remaining) = tree.remaining(side, order_id) {
                if operation != 0 {
                    event.price = tree.price(side, order_id).unwrap();
                    if operation <= 3 {
                        event.action = OrderAction::Cancel;
                        event.volume = remaining;
                    } else {
                        let volume = if operation == 4 { remaining + 1 } else { amount.min(remaining) };
                        event = trade(seq, &event, volume);
                    }
                }
            }
            prop_assert_eq!(tree.apply(&event), book.apply(&event));
            prop_assert_eq!(tree.price(side, order_id), book.price(side, order_id));
            prop_assert_eq!(tree.remaining(side, order_id), book.remaining(side, order_id));
            compare(&tree, &book);
        }
    }
}

#[test]
fn paired_replay_retains_backend_on_daily_reset_and_rejects_bad_rows() {
    let config = ReplayConfig {
        book_backend: ring(2, 2),
        observation: ObservationBoundary::EachRecord,
        ..ReplayConfig::default()
    };
    let mut feed = IncrementalReplay::new(&instruments(), config.clone(), 20).unwrap();
    let bid = add(1, Side::Buy, "12".parse().unwrap(), 5);
    let ask = add(2, Side::Sell, "12".parse().unwrap(), 3);
    for _ in 0..2 {
        feed.apply(&bid).unwrap();
        feed.apply(&ask).unwrap();
        assert!(!feed.apply(&trade(3, &bid, 3)).unwrap().ready);
        assert!(feed.book(&symbol()).is_none());
        assert!(feed.apply(&trade(4, &ask, 3)).unwrap().completed_trade);
        assert_eq!(feed.book(&symbol()).unwrap().best_bid().unwrap().visible, 2);
        feed.reset_day().unwrap();
        let book = feed.book(&symbol()).unwrap();
        assert_eq!(book.backend(), config.book_backend);
        assert_eq!(book.order_count(), 0);
    }
    feed.apply(&ask).unwrap();
    let error = feed.apply(&trade(3, &ask, 4)).unwrap_err();
    assert!(error.contains("Overfill") && error.contains("remaining 3"));
    assert!(feed.book(&symbol()).is_none());
}

struct Rows(std::vec::IntoIter<OrderEvent>);

impl EventSource for Rows {
    fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError> {
        Ok(self.0.next())
    }
}

fn continuation(backend: OrderBookBackend) -> Vec<OrderEvent> {
    // At 101, order 25 precedes order 3 despite its larger numerical ID.
    let mut first = add(1, Side::Sell, "101".parse().unwrap(), 3);
    first.order_id = OrderId(25);
    let distant = add(2, Side::Sell, "0.01".parse().unwrap(), 1);
    let second = add(3, Side::Sell, first.price, 10);
    let mut prefix = Rows(vec![first, distant, second].into_iter());
    let mut output = Vec::new();
    let mut branch = HistoryBranch::load_continuing(
        &mut prefix,
        &instruments(),
        3,
        ReplayConfig {
            book_backend: backend,
            ..ReplayConfig::default()
        },
        100,
        |row| {
            output.push(row.clone());
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(branch.book(&symbol()).unwrap().backend(), backend);
    let command = Command {
        instrument: symbol(),
        micros: 3,
        side: Side::Buy,
        order_id: OrderId(11),
        action: CommandAction::Market { quantity: 5 },
    };
    branch
        .submit(&command, |row| {
            output.push(row.clone());
            Ok(())
        })
        .unwrap();
    assert_eq!(
        branch
            .book(&symbol())
            .unwrap()
            .remaining(Side::Sell, OrderId(3)),
        Some(9)
    );
    let buy = add(4, Side::Buy, "1000000".parse().unwrap(), 4);
    let mut future = Rows(vec![buy].into_iter());
    branch
        .advance(&mut future, 4, |row| {
            output.push(row.clone());
            Ok(())
        })
        .unwrap();
    assert_eq!(
        branch
            .book(&symbol())
            .unwrap()
            .remaining(Side::Sell, OrderId(3)),
        Some(5)
    );
    branch.finish().unwrap();
    output
}

#[test]
fn rematching_uses_identical_price_time_priority_across_displacements() {
    let expected = continuation(OrderBookBackend::Tree);
    for capacity in [1, 2, 65] {
        assert_eq!(continuation(ring(capacity, 2)), expected);
    }
}

fn physical(ordinal: u64, sequence: u64) -> OrderEvent {
    OrderEvent {
        sequence: EventSeq(sequence),
        ..add(ordinal, Side::Sell, "101".parse().unwrap(), 1)
    }
}

#[test]
fn filtering_cannot_hide_a_reordered_source_in_prefix_or_rematching() {
    let skipped = OrderEvent {
        instrument: InstrumentId("OTHER".into()),
        ..physical(3, 81)
    };
    // Cover the prefix, the cutoff transition, and a later window.
    for (cutoff, next, cause) in [
        (4, physical(4, 77), "Sequence"),
        (4, physical(2, 93), "Timestamp"),
        (3, physical(4, 77), "Sequence"),
        (1, physical(4, 77), "Sequence"),
        (1, physical(2, 93), "Timestamp"),
    ] {
        let (prefix, future): (Vec<_>, Vec<_>) = [physical(1, 51), skipped.clone(), next]
            .into_iter()
            .partition(|event| event.timestamp.micros_since_midnight <= cutoff);
        let mut output = Vec::new();
        let mut emit = |event: &OrderEvent| {
            output.push(event.sequence.0);
            Ok(())
        };
        let result = HistoryBranch::load_continuing(
            &mut Rows(prefix.into_iter()),
            &instruments(),
            cutoff,
            ReplayConfig::default(),
            10,
            &mut emit,
        )
        .and_then(|mut branch| branch.advance(&mut Rows(future.into_iter()), 4, &mut emit));
        let err = result.unwrap_err();
        assert!(err.contains(cause), "{err}");
        assert_eq!(output, [1]);
    }
}

#[test]
fn dense_branch_output_cannot_hide_a_duplicate_or_regressing_source_row() {
    for backend in [OrderBookBackend::Tree, ring(1, 2)] {
        let config = ReplayConfig {
            book_backend: backend,
            ..ReplayConfig::default()
        };
        for numbers in [vec![0], vec![81, 81], vec![81, 77]] {
            let prefix: Vec<_> = numbers
                .into_iter()
                .enumerate()
                .map(|(i, n)| physical(i as u64 + 1, n))
                .collect();
            let result = HistoryBranch::load(
                &mut Rows(prefix.into_iter()),
                &instruments(),
                2,
                config.clone(),
                10,
                |_| Ok(()),
            );
            assert!(matches!(result, Err(message) if message.contains("sequence")));
        }
    }
}

#[test]
fn first_continuation_row_must_follow_physical_prefix_despite_sequence_gaps() {
    for backend in [OrderBookBackend::Tree, ring(1, 2)] {
        for next in [77, 81, 93] {
            let mut prefix = Rows(vec![physical(1, 51), physical(2, 81)].into_iter());
            let mut output = Vec::new();
            let mut emit = |event: &OrderEvent| {
                output.push(event.sequence.0);
                Ok(())
            };
            let mut branch = HistoryBranch::load_continuing(
                &mut prefix,
                &instruments(),
                2,
                ReplayConfig {
                    book_backend: backend,
                    ..ReplayConfig::default()
                },
                10,
                &mut emit,
            )
            .unwrap();
            let mut suffix = Rows(vec![physical(3, next)].into_iter());
            let result = branch.advance(&mut suffix, 3, &mut emit);
            if next > 81 {
                result.unwrap();
                branch.finish().unwrap();
                assert_eq!(output, [1, 2, 3]);
            } else {
                assert!(result.unwrap_err().contains("Sequence"));
                assert!(branch.finish().is_err());
                assert_eq!(output, [1, 2]);
            }
        }
    }
}
