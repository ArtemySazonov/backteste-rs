//! Single-instrument L3 ledger. All updates are source events. The backtester
//! owns trade pairing. Paper execution only borrows historical depth.
mod levels;
mod ring;

use crate::{
    ConfigError, Decimal, EventSeq, InstrumentId, OrderAction, OrderEvent, OrderId, Side,
    MAX_DECIMAL_SCALE,
};
use levels::Levels;
use serde::{Deserialize, Serialize};
use std::collections::{hash_map::Entry, HashMap};

/// Bounds resident memory across all instruments in one replay. Sparse
/// levels and active orders are subject to the normal live order limit.
pub const MAX_RING_SLOTS_PER_SIDE: usize = 1 << 20;

/// Price-level storage for the exact L3 book. Ring capacity counts ticks on
/// each side. The decimal grid affects placement only, never price validity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum OrderBookBackend {
    #[default]
    Tree,
    Ring {
        capacity: usize,
        price_scale: u32,
    },
}

impl OrderBookBackend {
    /// Validate the complete universe before allocating any price slots.
    pub fn validate(self, instruments: usize) -> Result<(), ConfigError> {
        if let Self::Ring {
            capacity,
            price_scale,
        } = self
        {
            if capacity == 0
                || capacity > MAX_RING_SLOTS_PER_SIDE / instruments.max(1)
                || price_scale > MAX_DECIMAL_SCALE
            {
                return Err(ConfigError(format!(
                    "ring needs positive capacity, at most {MAX_RING_SLOTS_PER_SIDE} slots per side across instruments and price scale 0..={MAX_DECIMAL_SCALE}"
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn is_tree(&self) -> bool {
        matches!(self, Self::Tree)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BookCompleteness {
    FromFileStart,
    UnknownStartup,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Level {
    pub price: Decimal,
    pub visible: u64,
    pub order_count: u64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BookSnapshot {
    pub instrument: InstrumentId,
    pub sequence: EventSeq,
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
    pub completeness: BookCompleteness,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BookError {
    InvalidEvent,
    UnknownOrder,
    ConflictingAdd,
    Overfill,
    InvalidTrade,
    PendingLimit,
    LiveOrderLimit,
    Sequence,
    Overflow,
}

#[derive(Clone, Copy, Debug)]
struct LiveOrder {
    price: Decimal,
    volume: u64,
}

#[derive(Clone, Default, Debug)]
pub struct Book {
    instrument: Option<InstrumentId>,
    orders: HashMap<(Side, OrderId), LiveOrder>,
    counts: HashMap<(Side, Decimal), u64>,
    bids: Levels,
    asks: Levels,
    pub(crate) sequence: EventSeq,
}

pub type OrderBook = Book;

impl Book {
    /// An empty ledger binds to the instrument of its first accepted event.
    pub fn new() -> Self {
        Self::default()
    }

    /// Select a storage policy while keeping all L3 validation and identity.
    pub fn with_backend(backend: OrderBookBackend) -> Result<Self, ConfigError> {
        backend.validate(1)?;
        Ok(Self {
            bids: Levels::new(backend, Side::Buy),
            asks: Levels::new(backend, Side::Sell),
            ..Self::default()
        })
    }

    /// Replay knows the symbol even before the first event of a session.
    pub(crate) fn for_instrument(
        instrument: InstrumentId,
        backend: OrderBookBackend,
    ) -> Result<Self, ConfigError> {
        Ok(Self {
            instrument: Some(instrument),
            ..Self::with_backend(backend)?
        })
    }

    pub fn backend(&self) -> OrderBookBackend {
        self.bids.backend()
    }

    pub fn instrument(&self) -> Option<&InstrumentId> {
        self.instrument.as_ref()
    }

    pub fn sequence(&self) -> EventSeq {
        self.sequence
    }

    pub fn remaining(&self, side: Side, id: OrderId) -> Option<u64> {
        self.orders.get(&(side, id)).map(|order| order.volume)
    }

    pub fn price(&self, side: Side, id: OrderId) -> Option<Decimal> {
        self.orders.get(&(side, id)).map(|order| order.price)
    }

    pub fn order_count(&self) -> usize {
        self.orders.len()
    }

    /// Apply one historical row. Errors leave the book unchanged. A trade
    /// reduces a single order. Pair validation belongs to the replay engine.
    pub fn apply(&mut self, event: &OrderEvent) -> Result<(), BookError> {
        if event.sequence <= self.sequence {
            return Err(BookError::Sequence);
        }
        if event.volume == 0
            || event.price.coefficient() < 0
            || match &self.instrument {
                Some(id) => id != &event.instrument,
                None => event.instrument.0.trim().is_empty(),
            }
        {
            return Err(BookError::InvalidEvent);
        }
        match (event.action, event.trade_id, event.trade_price) {
            (OrderAction::Trade, Some(_), Some(price)) if price.coefficient() > 0 => {}
            (OrderAction::Trade, _, _) => return Err(BookError::InvalidTrade),
            (_, None, None) => {}
            _ => return Err(BookError::InvalidEvent),
        }

        let levels = match event.side {
            Side::Buy => &mut self.bids,
            Side::Sell => &mut self.asks,
        };
        let key = (event.side, event.order_id);
        let price_key = (event.side, event.price);
        match event.action {
            OrderAction::Add => {
                let Entry::Vacant(slot) = self.orders.entry(key) else {
                    return Err(BookError::ConflictingAdd);
                };
                levels.add(event.price, event.volume)?;
                // Every order has positive volume, so count <= aggregate volume.
                *self.counts.entry(price_key).or_default() += 1;
                slot.insert(LiveOrder {
                    price: event.price,
                    volume: event.volume,
                });
            }
            OrderAction::Cancel | OrderAction::Trade => {
                let Entry::Occupied(mut slot) = self.orders.entry(key) else {
                    return Err(BookError::UnknownOrder);
                };
                let order = slot.get_mut();
                if event.volume > order.volume
                    || (event.action == OrderAction::Cancel && event.volume != order.volume)
                {
                    return Err(BookError::Overfill);
                }
                if order.price != event.price {
                    return Err(BookError::InvalidEvent);
                }

                let count = self
                    .counts
                    .get_mut(&price_key)
                    .ok_or(BookError::UnknownOrder)?;
                let empty = levels.reduce(event.price, event.volume)?;
                order.volume -= event.volume;
                if order.volume == 0 {
                    slot.remove();
                    *count -= 1;
                }
                if empty {
                    self.counts.remove(&price_key);
                }
            }
        }

        if self.instrument.is_none() {
            self.instrument = Some(event.instrument.clone());
        }
        self.sequence = event.sequence;
        Ok(())
    }

    fn sorted_levels(&self, side: Side) -> impl Iterator<Item = (Decimal, u64)> + '_ {
        match side {
            Side::Buy => self.bids.iter(side),
            Side::Sell => self.asks.iter(side),
        }
    }

    /// Best-first tradable prices and visible quantities. Like [`Book::levels`]
    /// without looking up order counts. Zero-price entries stay in the ledger.
    pub fn quotes(&self, side: Side) -> impl Iterator<Item = (Decimal, u64)> + '_ {
        self.sorted_levels(side)
            .filter(|(price, _)| price.coefficient() > 0)
    }

    fn level(&self, side: Side, price: Decimal, visible: u64) -> Level {
        Level {
            price,
            visible,
            order_count: self.counts[&(side, price)],
        }
    }

    /// Tradable quotes in price priority. Zero-price MOEX market orders
    /// remain in the historical ledger and snapshots only.
    pub fn levels(&self, side: Side) -> impl Iterator<Item = Level> + '_ {
        self.quotes(side)
            .map(move |(price, visible)| self.level(side, price, visible))
    }

    /// Inside price and size without looking up order counts or merging iterators.
    pub(crate) fn best_quote(&self, side: Side) -> Option<(Decimal, u64)> {
        match side {
            Side::Buy => self.bids.best(side),
            Side::Sell => self.asks.best(side),
        }
    }

    pub fn best_bid(&self) -> Option<Level> {
        let (price, volume) = self.bids.best(Side::Buy)?;
        Some(self.level(Side::Buy, price, volume))
    }
    pub fn best_ask(&self) -> Option<Level> {
        let (price, volume) = self.asks.best(Side::Sell)?;
        Some(self.level(Side::Sell, price, volume))
    }

    pub fn snapshot(&self, instrument: InstrumentId, complete: BookCompleteness) -> BookSnapshot {
        self.snapshot_depth(instrument, complete, usize::MAX)
    }

    pub fn snapshot_depth(
        &self,
        instrument: InstrumentId,
        complete: BookCompleteness,
        depth: usize,
    ) -> BookSnapshot {
        let take = |side| {
            self.sorted_levels(side)
                .take(depth)
                .map(|(price, visible)| self.level(side, price, visible))
                .collect()
        };
        BookSnapshot {
            instrument: match &self.instrument {
                Some(id) if *id != instrument => id.clone(),
                _ => instrument,
            },
            sequence: self.sequence,
            bids: take(Side::Buy),
            asks: take(Side::Sell),
            completeness: complete,
        }
    }
}

#[cfg(test)]
mod tests {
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
        let mut blank = add.clone();
        blank.instrument = InstrumentId(" \t".into());
        assert_eq!(book.apply(&blank), Err(BookError::InvalidEvent));
        assert!(book.instrument().is_none());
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
}
