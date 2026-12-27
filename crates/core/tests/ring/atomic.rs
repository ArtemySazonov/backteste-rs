use super::*;

fn price(value: i128) -> Decimal {
    Decimal::new(value, 0).unwrap()
}

fn cancelled(seq: u64, row: &OrderEvent) -> OrderEvent {
    OrderEvent {
        sequence: EventSeq(seq),
        action: OrderAction::Cancel,
        ..row.clone()
    }
}

#[test]
fn rejection_preserves_the_unbound_book_and_all_preexisting_orders() {
    for backend in [OrderBookBackend::Tree, ring(1, 0), ring(65, 2)] {
        let mut book = Book::with_backend(backend).unwrap();
        let first = add(1, Side::Sell, price(100), 5);
        let mut next = add(2, Side::Sell, price(101), 3);
        next.instrument = InstrumentId("OTHER".into());
        let invalid = [first.clone(), next];
        assert_eq!(book.apply_batch(&invalid), Err(BookError::InvalidEvent));
        compare(&Book::new(), &book);
        book.apply_batch(&[]).unwrap();
        book.apply_batch(std::slice::from_ref(&first)).unwrap();

        let far = add(2, Side::Buy, price(i128::MAX), 1);
        let reduce = trade(3, &first, 4);
        for (bad, expected) in [
            (trade(4, &first, 2), BookError::Overfill),
            (
                add(4, Side::Sell, first.price, u64::MAX),
                BookError::Overflow,
            ),
            (
                cancelled(4, &add(10, Side::Sell, price(101), 1)),
                BookError::UnknownOrder,
            ),
            (trade(3, &first, 1), BookError::Sequence),
        ] {
            let before = book.clone();
            assert_eq!(
                book.apply_batch(&[far.clone(), reduce.clone(), bad]),
                Err(expected)
            );
            compare(&before, &book);
            assert_eq!(book.remaining(first.side, first.order_id), Some(5));
            assert_eq!(book.price(far.side, far.order_id), None);
        }
        book.apply_batch(&[far, reduce]).unwrap();
        assert_eq!(book.remaining(first.side, first.order_id), Some(1));
        assert_eq!(book.best_bid().unwrap().price, price(i128::MAX));
    }
}

#[test]
fn one_batch_can_cancel_reuse_and_partially_fill_an_order_id() {
    let first = add(1, Side::Buy, price(90), u64::MAX);
    let sibling = add(3, Side::Buy, price(90), 3);
    let replacement = OrderEvent {
        order_id: first.order_id,
        ..add(4, Side::Buy, price(105), 7)
    };
    let rows = [
        first.clone(),
        cancelled(2, &first),
        sibling,
        replacement.clone(),
        trade(5, &replacement, 2),
        add(6, Side::Buy, price(105), 1),
    ];
    let mut reference = Book::new();
    for row in &rows {
        reference.apply(row).unwrap();
    }
    for backend in [OrderBookBackend::Tree, ring(1, 0), ring(32, 0)] {
        let mut book = Book::with_backend(backend).unwrap();
        book.apply_batch(&rows).unwrap();
        compare(&reference, &book);
        assert_eq!(book.remaining(Side::Buy, first.order_id), Some(5));
        assert_eq!(book.price(Side::Buy, first.order_id), Some(price(105)));
        assert_eq!(book.best_bid().unwrap().order_count, 2);
    }
}

proptest! {
    #[test]
    fn accepted_prefix_matches_sequential_replay_and_bad_tail_is_atomic(
        inputs in prop::collection::vec((any::<bool>(), 1_i128..2000, 1_u64..1000), 1..64),
        capacity in 1_usize..66,
    ) {
        let mut rows: Vec<_> = inputs.iter().enumerate().map(|(i, &(buy, p, q))| {
            let side = if buy { Side::Buy } else { Side::Sell };
            add(i as u64 + 1, side, price(p), q)
        }).collect();
        let mut book = Book::with_backend(ring(capacity, 0)).unwrap();
        let mut reference = Book::default();
        for row in &rows {
            reference.apply(row).unwrap();
        }
        rows.push(trade(rows.len() as u64 + 1, &rows[0], rows[0].volume + 1));
        prop_assert_eq!(book.apply_batch(&rows), Err(BookError::Overfill));
        compare(&Book::default(), &book);
        rows.pop();
        book.apply_batch(&rows).unwrap();
        compare(&reference, &book);
    }
}

#[test]
fn empty_final_depth_keeps_the_committed_identity_and_sequence_only() {
    for backend in [OrderBookBackend::Tree, ring(1, 0)] {
        let mut book = Book::with_backend(backend).unwrap();
        let first = add(1, Side::Sell, price(23), 2);
        let mut blank = first.clone();
        blank.instrument = InstrumentId("  ".into());
        assert_eq!(book.apply(&blank), Err(BookError::InvalidEvent));
        assert_eq!(book.instrument(), None);
        book.apply_batch(&[first.clone(), cancelled(2, &first)])
            .unwrap();
        assert_eq!(book.instrument(), Some(&symbol()));
        assert_eq!(book.sequence(), EventSeq(2));
        assert_eq!(book.order_count(), 0);
        assert!(book.best_ask().is_none());
        assert_eq!(book.remaining(first.side, first.order_id), None);
        assert_eq!(book.apply(&first), Err(BookError::Sequence));
    }
}

#[test]
fn rejected_replacement_cannot_relabel_the_book_or_cancel_the_remaining_lots() {
    for backend in [OrderBookBackend::Tree, ring(2, 0)] {
        let mut book = Book::with_backend(backend).unwrap();
        let initial = add(1, Side::Buy, price(98), 6);
        book.apply(&initial).unwrap();
        book.apply(&trade(2, &initial, 2)).unwrap();
        let before = book.snapshot(symbol(), BookCompleteness::FromFileStart);
        let mut cancel = cancelled(3, &initial);
        cancel.volume = 4;
        let mut replacement = add(4, Side::Buy, price(102), 3);
        replacement.order_id = initial.order_id;
        replacement.instrument = InstrumentId("OTHER".into());
        let rejected = [cancel, replacement];
        assert_eq!(book.apply_batch(&rejected), Err(BookError::InvalidEvent));
        let requested = rejected[1].instrument.clone();
        let after = book.snapshot(requested, BookCompleteness::FromFileStart);
        assert_eq!(after, before);
        assert_eq!(book.remaining(initial.side, initial.order_id), Some(4));

        let mut corrected = rejected;
        corrected[1].instrument = symbol();
        book.apply_batch(&corrected).unwrap();
        assert_eq!(book.sequence(), EventSeq(4));
        assert_eq!(book.remaining(initial.side, initial.order_id), Some(3));
        assert_eq!(book.price(initial.side, initial.order_id), Some(price(102)));
        assert_eq!(book.order_count(), 1);
    }
}
