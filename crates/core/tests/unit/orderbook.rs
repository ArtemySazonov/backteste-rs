use super::*;
use crate::{Timestamp, TradeId};
use proptest::prelude::*;
use std::collections::BTreeMap;

fn event(
    seq: u64,
    side: Side,
    id: u64,
    action: OrderAction,
    price: Decimal,
    volume: u64,
) -> OrderEvent {
    OrderEvent {
        sequence: EventSeq(seq),
        instrument: InstrumentId("TEST".into()),
        side,
        timestamp: Timestamp {
            raw: "100000000".into(),
            micros_since_midnight: 36_000_000_000,
        },
        order_id: OrderId(id),
        action,
        price,
        volume,
        trade_id: (action == OrderAction::Trade).then_some(TradeId(seq)),
        trade_price: (action == OrderAction::Trade).then_some(price),
    }
}

#[test]
fn zero_price_orders_do_not_set_best_quotes() {
    let mut book = Book::default();
    for (i, (side, price)) in [
        (Side::Buy, "0"),
        (Side::Sell, "0"),
        (Side::Sell, "0.003"),
        (Side::Buy, "0.002"),
    ]
    .into_iter()
    .enumerate()
    {
        book.apply(&event(
            i as u64 + 1,
            side,
            i as u64 / 2,
            OrderAction::Add,
            price.parse().unwrap(),
            1,
        ))
        .unwrap();
    }
    assert_eq!(book.best_bid().unwrap().price.to_string(), "0.002");
    assert_eq!(book.best_ask().unwrap().price.to_string(), "0.003");
    let slice = book.snapshot_depth(
        InstrumentId("TEST".into()),
        BookCompleteness::UnknownStartup,
        1,
    );
    assert_eq!(slice.asks.len(), 1);
    assert_eq!(slice.asks[0].price, Decimal::default());
    assert_eq!(slice.bids.len(), 1);
    assert_eq!(slice.bids[0].price, book.best_bid().unwrap().price);
}

#[test]
fn sequence_instrument_and_trade_metadata_are_strict() {
    let mut book = OrderBook::new();
    let price = Decimal::new(1, 0).unwrap();
    let add = event(1, Side::Buy, 1, OrderAction::Add, price, 3);
    book.apply(&add).unwrap();
    assert_eq!(book.apply(&add), Err(BookError::Sequence));
    let mut trade = event(2, Side::Buy, 1, OrderAction::Trade, price, 1);
    trade.instrument = InstrumentId("OTHER".into());
    assert_eq!(book.apply(&trade), Err(BookError::InvalidEvent));
    trade.instrument = add.instrument;
    trade.trade_id = None;
    assert_eq!(book.apply(&trade), Err(BookError::InvalidTrade));
    assert_eq!(book.sequence(), EventSeq(1));
    assert_eq!(book.remaining(Side::Buy, OrderId(1)), Some(3));
}

#[test]
fn rejected_rows_keep_the_previous_order_and_level() {
    let mut book = Book::default();
    let price = Decimal::new(10988, 1).unwrap();
    book.apply(&event(1, Side::Sell, 57752, OrderAction::Add, price, 100))
        .unwrap();
    book.apply(&event(2, Side::Sell, 57752, OrderAction::Trade, price, 4))
        .unwrap();
    for (id, action, price, quantity, expected) in [
        (57752, OrderAction::Trade, price, 996, BookError::Overfill),
        (57752, OrderAction::Cancel, price, 95, BookError::Overfill),
        (57752, OrderAction::Add, price, 1, BookError::ConflictingAdd),
        (
            57752,
            OrderAction::Cancel,
            Decimal::default(),
            96,
            BookError::InvalidEvent,
        ),
        (7, OrderAction::Add, price, u64::MAX, BookError::Overflow),
    ] {
        assert_eq!(
            book.apply(&event(3, Side::Sell, id, action, price, quantity)),
            Err(expected)
        );
        assert_eq!(book.remaining(Side::Sell, OrderId(57752)), Some(96));
        assert_eq!(book.sequence, EventSeq(2));
        assert_eq!(book.best_ask().unwrap().visible, 96);
        assert_eq!(book.best_ask().unwrap().order_count, 1);
    }
}

proptest! {
    /// Rebuild levels by scanning all active orders after each event.
    #[test]
    fn incremental_aggregates_match_reference(
        actions in prop::collection::vec((any::<bool>(),0..12u64,1..6i128,1..11u64,any::<bool>()),1..128)
    ) {
        let mut reference: HashMap<(Side,u64),(Decimal,u64)> = HashMap::new();
        let mut book = Book::default();
        for (index,(is_buy,id,price,size,cancel)) in actions.into_iter().enumerate() {
            let side = if is_buy {Side::Buy} else {Side::Sell};
            let key = (side,id);
            let (action,price,quantity) = if let Some((price,remaining)) = reference.get(&key).copied() {
                let quantity = if cancel { remaining } else { size.min(remaining) };
                if quantity == remaining {
                    reference.remove(&key);
                } else {
                    reference.insert(key,(price,remaining-quantity));
                }
                (if cancel {OrderAction::Cancel} else {OrderAction::Trade},price,quantity)
            } else {
                let price = Decimal::new(price,1).unwrap();
                reference.insert(key,(price,size));
                (OrderAction::Add,price,size)
            };
            book.apply(&event(index as u64+1,side,id,action,price,quantity)).unwrap();
            prop_assert_eq!(book.order_count(),reference.len());
            for side in [Side::Buy,Side::Sell] {
                let mut expected = BTreeMap::<Decimal,(u64,u64)>::new();
                for (&(s,_),&(price,size)) in &reference {
                    if side==s {
                        let (volume,count) = expected.entry(price).or_default();
                        *volume += size;
                        *count += 1;
                    }
                }
                let mut expected = expected.into_iter().map(|(price,(visible,order_count))| Level{price,visible,order_count}).collect::<Vec<_>>();
                if side == Side::Buy {expected.reverse();}
                prop_assert_eq!(book.levels(side).collect::<Vec<_>>(), expected);
            }
        }
    }
}
