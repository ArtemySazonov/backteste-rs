//! Row validation is read-only. A failed row or batch never enters the
//! commit step, so failures require neither inverse events nor a book clone.
use super::*;
use std::collections::hash_map::Entry;

type OrderKey = (Side, OrderId);
type PriceKey = (Side, Decimal);

fn validate(
    sequence: EventSeq,
    instrument: Option<&InstrumentId>,
    event: &OrderEvent,
) -> Result<(), BookError> {
    if event.sequence <= sequence {
        return Err(BookError::Sequence);
    }
    if event.volume == 0
        || event.price.coefficient() < 0
        || match instrument {
            Some(id) => id != &event.instrument,
            None => event.instrument.0.trim().is_empty(),
        }
    {
        return Err(BookError::InvalidEvent);
    }
    match (event.action, event.trade_id, event.trade_price) {
        (OrderAction::Trade, Some(_), Some(price)) if price.coefficient() > 0 => Ok(()),
        (OrderAction::Trade, _, _) => Err(BookError::InvalidTrade),
        (_, None, None) => Ok(()),
        _ => Err(BookError::InvalidEvent),
    }
}

/// Compute the next order and its level together. Positive order sizes
/// ensure the level count never exceeds the checked aggregate quantity.
fn transition(
    event: &OrderEvent,
    current: Option<LiveOrder>,
    mut totals: Totals,
) -> Result<(Option<LiveOrder>, Totals), BookError> {
    let next = match event.action {
        OrderAction::Add => {
            if current.is_some() {
                return Err(BookError::ConflictingAdd);
            }
            totals.visible = totals
                .visible
                .checked_add(event.volume)
                .ok_or(BookError::Overflow)?;
            totals.order_count += 1;
            Some(LiveOrder {
                price: event.price,
                volume: event.volume,
            })
        }
        OrderAction::Cancel | OrderAction::Trade => {
            let mut order = current.ok_or(BookError::UnknownOrder)?;
            if event.volume > order.volume
                || (event.action == OrderAction::Cancel && event.volume != order.volume)
            {
                return Err(BookError::Overfill);
            }
            if order.price != event.price {
                return Err(BookError::InvalidEvent);
            }
            totals.visible -= event.volume;
            order.volume -= event.volume;
            if order.volume == 0 {
                totals.order_count -= 1;
                None
            } else {
                Some(order)
            }
        }
    };
    Ok((next, totals))
}

/// Holds the only mutable borrow of the exact state that was validated.
/// Dropping the preparation aborts the row. Commit cannot return an error.
#[must_use]
pub(crate) struct PreparedUpdate<'a> {
    slot: Entry<'a, OrderKey, LiveOrder>,
    levels: &'a mut Levels,
    instrument: &'a mut Option<InstrumentId>,
    sequence: &'a mut EventSeq,
    event: &'a OrderEvent,
    order: Option<LiveOrder>,
    level: Totals,
}

impl PreparedUpdate<'_> {
    pub(crate) fn commit(self) {
        set_order(self.slot, self.order);
        self.levels.set(self.event.price, self.level);
        if self.instrument.is_none() {
            *self.instrument = Some(self.event.instrument.clone());
        }
        *self.sequence = self.event.sequence;
    }
}

/// Write the final order state. A batch that both adds and removes a new
/// order ends with a vacant slot and no value to install.
fn set_order(slot: Entry<'_, OrderKey, LiveOrder>, order: Option<LiveOrder>) {
    if let Some(order) = order {
        slot.insert_entry(order);
    } else if let Entry::Occupied(slot) = slot {
        slot.remove();
    }
}

impl Book {
    fn put_level(&mut self, (side, price): PriceKey, totals: Totals) {
        match side {
            Side::Buy => self.bids.set(price, totals),
            Side::Sell => self.asks.set(price, totals),
        }
    }

    /// Apply one L3 event atomically. The hot path needs no staging maps.
    /// A trade reduces one order. Replay owns the trade-pair barrier.
    pub fn apply(&mut self, event: &OrderEvent) -> Result<(), BookError> {
        self.prepare(event)?.commit();
        Ok(())
    }

    pub(crate) fn prepare<'a>(
        &'a mut self,
        event: &'a OrderEvent,
    ) -> Result<PreparedUpdate<'a>, BookError> {
        validate(self.sequence, self.instrument(), event)?;
        let levels = match event.side {
            Side::Buy => &mut self.bids,
            Side::Sell => &mut self.asks,
        };
        // Keep the entry across validation and commit. No second hash lookup
        // is needed and the order cannot be replaced between the two steps.
        let slot = self.orders.entry((event.side, event.order_id));
        let prior = match &slot {
            Entry::Occupied(entry) => Some(*entry.get()),
            Entry::Vacant(_) => None,
        };
        let totals = levels.get(event.price).unwrap_or_default();
        let (order, level) = transition(event, prior, totals)?;
        Ok(PreparedUpdate {
            slot,
            levels,
            instrument: &mut self.instrument,
            sequence: &mut self.sequence,
            event,
            order,
            level,
        })
    }

    /// Apply a single-instrument batch in sequence order, or reject all rows.
    /// Later rows see earlier edits. Staging scales with distinct touched
    /// orders and levels, independent of total depth and ring capacity.
    pub fn apply_batch(&mut self, events: &[OrderEvent]) -> Result<(), BookError> {
        if let [event] = events {
            return self.apply(event);
        }
        self.transact(|batch| events.iter().try_for_each(|row| batch.push(row)))
    }

    pub(crate) fn transact<T, E>(
        &mut self,
        prepare: impl FnOnce(&mut Batch<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut batch = Batch {
            base: self,
            sequence: self.sequence,
            edits: Edits::default(),
        };
        let result = prepare(&mut batch)?;
        let sequence = batch.sequence;
        let edits = batch.edits;
        for (key, order) in edits.orders {
            set_order(self.orders.entry(key), order);
        }
        // Keep ring placement deterministic regardless of hash seeds.
        for key in edits.priority {
            self.put_level(key, edits.levels[&key]);
        }
        if let Some(instrument) = edits.binding {
            self.instrument = Some(instrument);
        }
        self.sequence = sequence;
        Ok(result)
    }
}

#[derive(Default)]
struct Edits {
    binding: Option<InstrumentId>,
    orders: HashMap<OrderKey, Option<LiveOrder>>,
    levels: HashMap<PriceKey, Totals>,
    priority: Vec<PriceKey>,
}

pub(crate) struct Batch<'a> {
    base: &'a Book,
    sequence: EventSeq,
    edits: Edits,
}

impl Batch<'_> {
    pub(crate) fn push(&mut self, event: &OrderEvent) -> Result<(), BookError> {
        let base = self.base;
        let edits = &mut self.edits;
        let instrument = base.instrument().or(edits.binding.as_ref());
        validate(self.sequence, instrument, event)?;
        let key = (event.side, event.order_id);
        let price = (event.side, event.price);
        let prior = edits
            .orders
            .get(&key)
            .copied()
            .unwrap_or_else(|| base.orders.get(&key).copied());
        let totals = edits
            .levels
            .get(&price)
            .copied()
            .or_else(|| base.side(event.side).get(event.price))
            .unwrap_or_default();
        let (order, level) = transition(event, prior, totals)?;
        if instrument.is_none() {
            edits.binding = Some(event.instrument.clone());
        }
        edits.orders.insert(key, order);
        if edits.levels.insert(price, level).is_none() {
            edits.priority.push(price);
        }
        self.sequence = event.sequence;
        Ok(())
    }
}
