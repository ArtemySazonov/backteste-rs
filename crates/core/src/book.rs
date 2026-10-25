use crate::{Decimal, EventSeq, InstrumentId, OrderAction, OrderEvent, OrderId, Side};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BookCompleteness {
    FromFileStart,
    UnknownStartup,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Level {
    pub price: Decimal,
    pub visible: u64,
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
    Sequence,
    Overflow,
}

#[derive(Clone)]
pub(super) struct LiveOrder {
    pub(super) side: Side,
    pub(super) price: Decimal,
    pub(super) volume: u64,
}
#[derive(Clone, Default)]
pub(super) struct Book {
    pub(super) orders: HashMap<OrderId, LiveOrder>,
    pub(super) bids: BTreeMap<Decimal, u64>,
    pub(super) asks: BTreeMap<Decimal, u64>,
    pub(super) sequence: EventSeq,
}
impl Book {
    pub(super) fn levels_mut(&mut self, side: Side) -> &mut BTreeMap<Decimal, u64> {
        if side == Side::Buy {
            &mut self.bids
        } else {
            &mut self.asks
        }
    }
    pub(super) fn change(
        &mut self,
        order: &LiveOrder,
        amount: u64,
        add: bool,
    ) -> Result<(), BookError> {
        let levels = self.levels_mut(order.side);
        let current = levels.get(&order.price).copied().unwrap_or(0);
        let next = if add {
            current.checked_add(amount).ok_or(BookError::Overflow)?
        } else {
            current.checked_sub(amount).ok_or(BookError::Overfill)?
        };
        if next == 0 {
            levels.remove(&order.price);
        } else {
            levels.insert(order.price, next);
        }
        Ok(())
    }
    pub(super) fn apply(&mut self, event: &OrderEvent) -> Result<(), BookError> {
        if event.volume == 0
            || (event.action != OrderAction::Trade
                && (event.trade_id.is_some() || event.trade_price.is_some()))
        {
            return Err(BookError::InvalidEvent);
        }
        if event.sequence <= self.sequence {
            return Err(BookError::Sequence);
        }
        match event.action {
            OrderAction::Add => {
                if self.orders.contains_key(&event.order_id) {
                    return Err(BookError::ConflictingAdd);
                }
                let order = LiveOrder {
                    side: event.side,
                    price: event.price,
                    volume: event.volume,
                };
                self.change(&order, event.volume, true)?;
                self.orders.insert(event.order_id, order);
            }
            OrderAction::Cancel | OrderAction::Trade => {
                let mut order = self
                    .orders
                    .get(&event.order_id)
                    .cloned()
                    .ok_or(BookError::UnknownOrder)?;
                if order.side != event.side
                    || event.volume > order.volume
                    || (event.action == OrderAction::Cancel && event.volume != order.volume)
                {
                    return Err(BookError::Overfill);
                }
                let removed = if event.action == OrderAction::Cancel {
                    order.volume
                } else {
                    event.volume
                };
                self.change(&order, removed, false)?;
                order.volume -= removed;
                if order.volume == 0 {
                    self.orders.remove(&event.order_id);
                } else {
                    self.orders.insert(event.order_id, order);
                }
            }
        }
        self.sequence = event.sequence;
        Ok(())
    }
    pub(super) fn validate_apply(&self, event: &OrderEvent) -> Result<(), BookError> {
        if event.volume == 0
            || (event.action != OrderAction::Trade
                && (event.trade_id.is_some() || event.trade_price.is_some()))
        {
            return Err(BookError::InvalidEvent);
        }
        if event.sequence <= self.sequence {
            return Err(BookError::Sequence);
        }
        match event.action {
            OrderAction::Add => {
                if self.orders.contains_key(&event.order_id) {
                    return Err(BookError::ConflictingAdd);
                }
                let levels = if event.side == Side::Buy {
                    &self.bids
                } else {
                    &self.asks
                };
                levels
                    .get(&event.price)
                    .copied()
                    .unwrap_or(0)
                    .checked_add(event.volume)
                    .ok_or(BookError::Overflow)?;
            }
            OrderAction::Cancel | OrderAction::Trade => {
                let order = self
                    .orders
                    .get(&event.order_id)
                    .ok_or(BookError::UnknownOrder)?;
                if order.side != event.side
                    || event.volume > order.volume
                    || (event.action == OrderAction::Cancel && event.volume != order.volume)
                {
                    return Err(BookError::Overfill);
                }
            }
        }
        Ok(())
    }
    pub(super) fn snapshot(
        &self,
        instrument: InstrumentId,
        complete: BookCompleteness,
    ) -> BookSnapshot {
        let bids = self
            .bids
            .iter()
            .rev()
            .map(|(price, visible)| Level {
                price: *price,
                visible: *visible,
            })
            .collect();
        let asks = self
            .asks
            .iter()
            .map(|(price, visible)| Level {
                price: *price,
                visible: *visible,
            })
            .collect();
        BookSnapshot {
            instrument,
            sequence: self.sequence,
            bids,
            asks,
            completeness: complete,
        }
    }
}
