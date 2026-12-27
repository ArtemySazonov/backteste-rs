//! Offline price-time matching for a continuation of a historical session.
//! The inherited prefix is a ledger. Only explicit commands and subsequent
//! source adds can initiate matches. Paper fills are independent of this book.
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
        if self.started {
            return Err("cannot append historical rows after matching has started".into());
        }
        self.apply(event)
    }

    fn apply(&mut self, event: &OrderEvent) -> Result<(), String> {
        let micros = event.timestamp.micros_since_midnight;
        if micros < self.micros || micros >= 86_400_000_000 {
            return Err("invalid or decreasing matching timestamp".into());
        }
        self.book.apply(event).map_err(|e| {
            format!(
                "{} {:?} order {}: {e:?}",
                event.instrument.0, event.side, event.order_id.0
            )
        })?;
        self.micros = micros;
        if let Some(trade) = event.trade_id {
            self.last_trade = self.last_trade.max(trade.0);
        }
        // Market orders can be reduced or cancelled but never contribute quotes.
        if event.price == Decimal::default() {
            return Ok(());
        }
        let level = (event.side, event.price);
        let key = (event.side, event.order_id);
        if event.action == OrderAction::Add {
            self.queues
                .entry(level)
                .or_default()
                .insert(event.sequence, event.order_id);
            self.arrival.insert(key, event.sequence);
        } else if self.book.remaining(event.side, event.order_id).is_none() {
            let seq = self
                .arrival
                .remove(&key)
                .ok_or("missing arrival sequence")?;
            let queue = self.queues.get_mut(&level).ok_or("missing order queue")?;
            queue.remove(&seq).ok_or("missing queue entry")?;
            if queue.is_empty() {
                self.queues.remove(&level);
            }
        }
        Ok(())
    }

    fn generate(
        &mut self,
        mut event: OrderEvent,
        emit: &mut dyn FnMut(OrderEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        event.sequence = EventSeq(
            self.book
                .sequence()
                .0
                .checked_add(1)
                .ok_or("matching sequence overflow")?,
        );
        self.apply(&event)?;
        self.started = true;
        event.sequence = EventSeq(0);
        self.failed = true;
        emit(event)?;
        self.failed = false;
        Ok(())
    }

    /// Stream one add, maker/taker pairs at resting prices, and any unfilled
    /// market cancellation. A cancel command emits only its remaining quantity.
    /// Assign global sequences in the sink. Discard the branch on a sink error.
    pub fn submit(
        &mut self,
        cmd: &Command,
        emit: &mut dyn FnMut(OrderEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.failed {
            return Err("cannot reuse matcher after failed output".into());
        }
        if cmd.micros >= 86_400_000_000 || cmd.micros < self.micros {
            return Err("invalid or decreasing matching timestamp".into());
        }
        if cmd.instrument.0.trim().is_empty()
            || self
                .book
                .instrument()
                .is_some_and(|id| id != &cmd.instrument)
        {
            return Err("invalid matching instrument".into());
        }
        let (price, quantity) = match cmd.action {
            CommandAction::Market { quantity } => (Decimal::default(), quantity),
            CommandAction::Limit { price, quantity } => {
                if price.coefficient() <= 0 {
                    return Err("limit price must be positive".into());
                }
                (price, quantity)
            }
            CommandAction::Cancel => (
                self.book
                    .price(cmd.side, cmd.order_id)
                    .ok_or("unknown order to cancel")?,
                self.book
                    .remaining(cmd.side, cmd.order_id)
                    .ok_or("unknown order to cancel")?,
            ),
        };
        if quantity == 0 {
            return Err("quantity must be positive".into());
        }
        let seconds = cmd.micros / 1_000_000;
        let mut incoming = OrderEvent {
            sequence: EventSeq(0),
            instrument: cmd.instrument.clone(),
            timestamp: Timestamp {
                raw: format!(
                    "{:02}{:02}{:02}{:06}",
                    seconds / 3600,
                    seconds / 60 % 60,
                    seconds % 60,
                    cmd.micros % 1_000_000
                ),
                micros_since_midnight: cmd.micros,
            },
            side: cmd.side,
            order_id: cmd.order_id,
            action: OrderAction::Add,
            price,
            volume: quantity,
            trade_id: None,
            trade_price: None,
        };
        if matches!(cmd.action, CommandAction::Cancel) {
            incoming.action = OrderAction::Cancel;
            return self.generate(incoming, emit);
        }

        let maker_side = match cmd.side {
            Side::Buy => Side::Sell,
            Side::Sell => Side::Buy,
        };
        self.check_capacity(maker_side, price, quantity)?;
        self.generate(incoming.clone(), emit)?;
        let mut remaining = quantity;
        while remaining != 0 {
            let Some((resting, _)) = self.book.quotes(maker_side).next() else {
                break;
            };
            if !crosses(maker_side, resting, price) {
                break;
            }
            let (_, &id) = self
                .queues
                .get(&(maker_side, resting))
                .and_then(BTreeMap::first_key_value)
                .ok_or("missing maker")?;
            let available = self
                .book
                .remaining(maker_side, id)
                .ok_or("missing maker quantity")?;
            let volume = available.min(remaining);
            let trade_id = TradeId(self.last_trade.checked_add(1).ok_or("trade ID overflow")?);
            incoming.action = OrderAction::Trade;
            incoming.trade_id = Some(trade_id);
            incoming.trade_price = Some(resting);
            incoming.volume = volume;
            let maker = OrderEvent {
                side: maker_side,
                order_id: id,
                price: resting,
                ..incoming.clone()
            };
            self.generate(maker, emit)?;
            self.generate(incoming.clone(), emit)?;
            remaining -= volume;
        }
        if remaining > 0 && matches!(cmd.action, CommandAction::Market { .. }) {
            incoming.action = OrderAction::Cancel;
            incoming.volume = remaining;
            incoming.trade_id = None;
            incoming.trade_price = None;
            self.generate(incoming, emit)?;
        }
        Ok(())
    }

    // Normally the number of live orders bounds the IDs needed. Near either
    // numeric limit, check only the marketable queue prefix before any output.
    fn check_capacity(
        &self,
        maker_side: Side,
        price: Decimal,
        mut quantity: u64,
    ) -> Result<(), String> {
        let trades = u64::MAX - self.last_trade;
        let rows = u64::MAX - self.book.sequence().0;
        let bound = self.book.order_count() as u128;
        if bound <= u128::from(trades) && 2 * bound + 2 <= u128::from(rows) {
            return Ok(());
        }
        let mut fills = 0u128;
        'levels: for (resting, _) in self.book.quotes(maker_side) {
            if !crosses(maker_side, resting, price) {
                break;
            }
            for &id in self.queues[&(maker_side, resting)].values() {
                fills += 1;
                if fills > u128::from(trades) {
                    return Err("trade ID overflow".into());
                }
                let volume = self
                    .book
                    .remaining(maker_side, id)
                    .ok_or("missing maker quantity")?;
                quantity = quantity.saturating_sub(volume);
                if quantity == 0 {
                    break 'levels;
                }
            }
        }
        let cancel = price == Decimal::default() && quantity != 0;
        if 1 + 2 * fills + u128::from(cancel) > u128::from(rows) {
            return Err("matching sequence overflow".into());
        }
        Ok(())
    }
}

fn crosses(maker_side: Side, maker_price: Decimal, incoming_price: Decimal) -> bool {
    incoming_price == Decimal::default()
        || match maker_side {
            Side::Sell => maker_price <= incoming_price,
            Side::Buy => maker_price >= incoming_price,
        }
}

#[cfg(test)]
#[path = "../tests/unit/matching.rs"]
mod tests;
