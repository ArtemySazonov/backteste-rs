//! Single-instrument L3 ledger. All updates are source events. The backtester
//! owns trade pairing. Paper execution only borrows historical depth.
mod levels;
mod ring;
mod update;

use crate::{
    ConfigError, Decimal, EventSeq, InstrumentId, OrderAction, OrderEvent, OrderId, Side,
    MAX_DECIMAL_SCALE,
};
use levels::Levels;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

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

/// Quantity and order count are one value in either price store.
#[derive(Clone, Copy, Default, Debug)]
struct Totals {
    visible: u64,
    order_count: u64,
}

impl Totals {
    fn level(self, price: Decimal) -> Level {
        Level {
            price,
            visible: self.visible,
            order_count: self.order_count,
        }
    }
}

#[derive(Clone, Default, Debug)]
pub struct Book {
    instrument: Option<InstrumentId>,
    orders: HashMap<(Side, OrderId), LiveOrder>,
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

    fn side(&self, side: Side) -> &Levels {
        match side {
            Side::Buy => &self.bids,
            Side::Sell => &self.asks,
        }
    }

    /// Tradable quotes in price priority. Zero-price MOEX market orders
    /// remain in the historical ledger and snapshots only.
    pub fn quotes(&self, side: Side) -> impl Iterator<Item = (Decimal, u64)> + '_ {
        self.side(side)
            .iter(side)
            .filter(|(price, _)| price.coefficient() > 0)
            .map(|(price, totals)| (price, totals.visible))
    }

    pub fn levels(&self, side: Side) -> impl Iterator<Item = Level> + '_ {
        self.side(side)
            .iter(side)
            .filter(|(price, _)| price.coefficient() > 0)
            .map(|(price, totals)| totals.level(price))
    }

    pub fn best_bid(&self) -> Option<Level> {
        let (price, totals) = self.bids.best(Side::Buy)?;
        Some(totals.level(price))
    }

    pub fn best_ask(&self) -> Option<Level> {
        let (price, totals) = self.asks.best(Side::Sell)?;
        Some(totals.level(price))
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
            self.side(side)
                .iter(side)
                .take(depth)
                .map(|(price, totals)| totals.level(price))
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
