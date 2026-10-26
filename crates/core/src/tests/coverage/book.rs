use crate::book::Book;
use crate::{BookCompleteness, BookError, EventSeq, OrderAction, Side, TradeId};

#[test]
fn book_rejects_invalid_sequence_duplicate_orders_and_overfills() {
    let mut book = Book::default();
    let add = super::super::event(1, "X", Side::Buy, 1, OrderAction::Add, "10", 2, None);
    assert_eq!(book.validate_apply(&add), Ok(()));
    book.apply(&add).unwrap();
    assert_eq!(book.validate_apply(&add), Err(BookError::Sequence));
    assert_eq!(book.apply(&add), Err(BookError::Sequence));

    let duplicate = super::super::event(2, "X", Side::Buy, 1, OrderAction::Add, "10", 1, None);
    assert_eq!(
        book.validate_apply(&duplicate),
        Err(BookError::ConflictingAdd)
    );
    assert_eq!(book.apply(&duplicate), Err(BookError::ConflictingAdd));

    let wrong_side =
        super::super::event(2, "X", Side::Sell, 1, OrderAction::Trade, "10", 1, Some(4));
    assert_eq!(book.validate_apply(&wrong_side), Err(BookError::Overfill));
    let partial_cancel =
        super::super::event(2, "X", Side::Buy, 1, OrderAction::Cancel, "10", 1, None);
    assert_eq!(book.apply(&partial_cancel), Err(BookError::Overfill));
    let overfill = super::super::event(2, "X", Side::Buy, 1, OrderAction::Trade, "10", 3, Some(4));
    assert_eq!(book.validate_apply(&overfill), Err(BookError::Overfill));

    let mut invalid = super::super::event(2, "X", Side::Buy, 2, OrderAction::Add, "9", 0, None);
    assert_eq!(book.apply(&invalid), Err(BookError::InvalidEvent));
    invalid.volume = 1;
    invalid.trade_id = Some(TradeId(8));
    assert_eq!(book.validate_apply(&invalid), Err(BookError::InvalidEvent));
}

#[test]
fn book_validates_both_sides_and_orders_snapshot_levels_by_price() {
    let mut book = Book::default();
    for event in [
        super::super::event(1, "X", Side::Buy, 1, OrderAction::Add, "9", 2, None),
        super::super::event(2, "X", Side::Buy, 2, OrderAction::Add, "10", 3, None),
        super::super::event(3, "X", Side::Sell, 3, OrderAction::Add, "12", 4, None),
    ] {
        assert_eq!(book.validate_apply(&event), Ok(()));
        book.apply(&event).unwrap();
    }
    let snapshot = book.snapshot(
        crate::InstrumentId("X".into()),
        BookCompleteness::FromFileStart,
    );
    assert_eq!(snapshot.sequence, EventSeq(3));
    assert_eq!(
        snapshot
            .bids
            .iter()
            .map(|level| level.price.to_string())
            .collect::<Vec<_>>(),
        ["10", "9"]
    );
    assert_eq!(snapshot.asks[0].price.to_string(), "12");

    let mut overflow_book = Book::default();
    overflow_book
        .apply(&super::super::event(
            1,
            "X",
            Side::Buy,
            4,
            OrderAction::Add,
            "10",
            u64::MAX,
            None,
        ))
        .unwrap();
    let overflow = super::super::event(2, "X", Side::Buy, 5, OrderAction::Add, "10", 1, None);
    assert_eq!(
        overflow_book.validate_apply(&overflow),
        Err(BookError::Overflow)
    );
    assert_eq!(overflow_book.apply(&overflow), Err(BookError::Overflow));
}
