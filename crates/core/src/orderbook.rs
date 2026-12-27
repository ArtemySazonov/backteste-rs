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
            || event.instrument.0.is_empty()
            || self
                .instrument
                .as_ref()
                .is_some_and(|id| id != &event.instrument)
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
#[path = "../tests/unit/orderbook.rs"]
mod tests;
