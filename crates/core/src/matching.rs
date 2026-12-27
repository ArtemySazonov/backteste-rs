//! Offline price-time matching for a continuation of a historical session.
//! The inherited prefix is a ledger. Only explicit commands and subsequent
//! source adds can initiate matches. Paper fills are independent of this book.
mod plan;

use crate::{
    Book, ConfigError, Decimal, EventSeq, InstrumentId, OrderAction, OrderBookBackend, OrderEvent,
    OrderId, Side, Timestamp, TradeId,
};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug)]
pub struct Command {
    pub instrument: InstrumentId,
    pub micros: u64,
    pub side: Side,
    pub order_id: OrderId,
    pub action: CommandAction,
}

#[derive(Clone, Copy, Debug)]
pub enum CommandAction {
    Market { quantity: u64 },
    Limit { price: Decimal, quantity: u64 },
    Cancel,
}

/// Capacity available to one generated command across the whole branch.
pub(crate) struct Limits {
    pub sequence: EventSeq,
    pub allow_add: bool,
    pub remaining_trades: usize,
}

#[derive(Default)]
pub struct Matcher {
    book: Book,
    // Source sequence breaks timestamp ties. The reverse index supports
    // cancellation or historical removal from the middle of any queue.
    queues: HashMap<(Side, Decimal), BTreeMap<EventSeq, OrderId>>,
    arrival: HashMap<(Side, OrderId), EventSeq>,
    last_trade: u64,
    micros: u64,
    started: bool,
    failed: bool,
}

impl Matcher {
    /// FIFO queues are independent of the selected price-level store.
    pub fn with_backend(backend: OrderBookBackend) -> Result<Self, ConfigError> {
        Ok(Self {
            book: Book::with_backend(backend)?,
            ..Self::default()
        })
    }

    /// Consume an already validated historical prefix for one instrument.
    /// The caller must finish all pending trade pairs before the first command.
    pub fn ingest(&mut self, event: &OrderEvent) -> Result<(), String> {
        if self.failed || self.started {
            return Err("cannot append historical rows after matching has started".into());
        }
        let micros = event.timestamp.micros_since_midnight;
        if micros < self.micros || micros >= 86_400_000_000 {
            return Err("invalid or decreasing matching timestamp".into());
        }
        self.book
            .apply(event)
            .map_err(|error| describe(event, error))?;
        self.micros = micros;
        if let Some(trade) = event.trade_id {
            self.last_trade = self.last_trade.max(trade.0);
        }
        self.index(event);
        Ok(())
    }

    pub(crate) fn book(&self) -> &Book {
        &self.book
    }

    fn index(&mut self, event: &OrderEvent) {
        if event.price == Decimal::default() {
            return;
        }
        let key = (event.side, event.order_id);
        if event.action == OrderAction::Add {
            if self.book.remaining(event.side, event.order_id).is_some() {
                self.queues
                    .entry((event.side, event.price))
                    .or_default()
                    .insert(event.sequence, event.order_id);
                self.arrival.insert(key, event.sequence);
            }
        } else {
            self.retire(event.side, event.price, event.order_id);
        }
    }

    fn retire(&mut self, side: Side, price: Decimal, id: OrderId) {
        if self.book.remaining(side, id).is_some() {
            return;
        }
        let arrival = self
            .arrival
            .remove(&(side, id))
            .expect("indexed limit order");
        let queue = self.queues.get_mut(&(side, price)).expect("indexed price");
        queue.remove(&arrival);
        if queue.is_empty() {
            self.queues.remove(&(side, price));
        }
    }

    /// Commit a command only after its complete output has been accepted.
    /// The standalone sink assigns global sequences, so it receives zero.
    /// Stage external writes until success. A sink error poisons this matcher.
    pub fn submit(
        &mut self,
        cmd: &Command,
        emit: &mut dyn FnMut(OrderEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        let limits = Limits {
            sequence: self.book.sequence(),
            allow_add: true,
            remaining_trades: usize::MAX,
        };
        self.submit_at(cmd, limits, |event| {
            let mut row = event.clone();
            row.sequence = EventSeq(0);
            emit(row)
        })?;
        Ok(())
    }

    /// Publish all maker/taker pairs together. No fallible work follows
    /// the first mutation of either the book or price-time indexes.
    pub(crate) fn submit_at(
        &mut self,
        cmd: &Command,
        limits: Limits,
        mut emit: impl FnMut(&OrderEvent) -> Result<(), String>,
    ) -> Result<usize, String> {
        if self.failed {
            return Err("cannot reuse matcher after failed output".into());
        }
        let plan = plan::Plan::build(self, cmd, limits)?;
        if plan.last_sequence == plan.incoming.sequence {
            // A cancellation or a resting limit needs no staging maps.
            let update = self
                .book
                .prepare(&plan.incoming)
                .map_err(|error| describe(&plan.incoming, error))?;
            self.failed = true;
            emit(&plan.incoming)?;
            update.commit();
        } else {
            self.book.transact(|batch| {
                plan.visit(|row| batch.push(row).map_err(|error| describe(row, error)))?;
                self.failed = true;
                plan.visit(emit)
            })?;
        }
        self.index(&plan.incoming);
        for maker in &plan.fills {
            self.retire(plan.maker_side, maker.price, maker.id);
        }
        self.micros = cmd.micros;
        self.last_trade = plan.last_trade;
        self.started = true;
        self.failed = false;
        Ok(plan.fills.len())
    }
}

fn describe(event: &OrderEvent, error: crate::BookError) -> String {
    format!(
        "{} {:?} order {}: {error:?}",
        event.instrument.0, event.side, event.order_id.0
    )
}

#[cfg(test)]
#[path = "../tests/unit/matching.rs"]
mod tests;
