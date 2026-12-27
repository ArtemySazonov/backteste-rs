//! Plan the complete command against immutable price-time queues. A plan
//! holds one compact record per affected maker, not copies of the book or log.
use super::*;

pub(super) struct Fill {
    pub id: OrderId,
    pub price: Decimal,
    pub volume: u64,
}

pub(super) struct Plan {
    pub incoming: OrderEvent,
    pub maker_side: Side,
    pub fills: Vec<Fill>,
    pub last_sequence: EventSeq,
    pub last_trade: u64,
    cancel: u64,
}

impl Plan {
    pub fn build(matcher: &Matcher, cmd: &Command, limits: Limits) -> Result<Self, String> {
        let start = limits
            .sequence
            .0
            .checked_add(1)
            .ok_or("matching sequence overflow")?;
        let incoming = matcher.incoming(cmd, EventSeq(start))?;
        let maker_side = match cmd.side {
            Side::Buy => Side::Sell,
            Side::Sell => Side::Buy,
        };
        let mut plan = Self {
            incoming,
            maker_side,
            fills: Vec::new(),
            last_sequence: EventSeq(start),
            last_trade: matcher.last_trade,
            cancel: 0,
        };
        if plan.incoming.action == OrderAction::Cancel {
            return Ok(plan);
        }
        if !limits.allow_add {
            return Err("Book(LiveOrderLimit)".into());
        }
        plan.sweep(matcher, limits.remaining_trades)?;
        Ok(plan)
    }

    fn sweep(&mut self, matcher: &Matcher, remaining_trades: usize) -> Result<(), String> {
        let mut left = self.incoming.volume;
        let side = self.maker_side;
        for (price, _) in matcher.book.quotes(side) {
            if !crosses(side, price, self.incoming.price) {
                break;
            }
            let queue = matcher.queues.get(&(side, price)).ok_or("missing maker")?;
            for &id in queue.values() {
                if self.fills.len() >= remaining_trades {
                    return Err("SeenTradeLimit".into());
                }
                let available = matcher
                    .book
                    .remaining(side, id)
                    .ok_or("missing maker quantity")?;
                let volume = available.min(left);
                self.last_trade = self.last_trade.checked_add(1).ok_or("trade ID overflow")?;
                self.last_sequence.0 = self
                    .last_sequence
                    .0
                    .checked_add(2)
                    .ok_or("matching sequence overflow")?;
                self.fills.push(Fill { id, price, volume });
                left -= volume;
                if left == 0 {
                    return Ok(());
                }
            }
        }
        if self.incoming.price == Decimal::default() {
            self.last_sequence.0 = self
                .last_sequence
                .0
                .checked_add(1)
                .ok_or("matching sequence overflow")?;
            self.cancel = left;
        }
        Ok(())
    }

    /// The same checked sequence drives book preparation and output.
    pub fn visit(
        &self,
        mut visit: impl FnMut(&OrderEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut row = self.incoming.clone();
        visit(&row)?;
        let mut trade = self.last_trade - self.fills.len() as u64;
        for fill in &self.fills {
            trade += 1;
            row.sequence.0 += 1;
            row.action = OrderAction::Trade;
            row.trade_id = Some(TradeId(trade));
            row.trade_price = Some(fill.price);
            row.volume = fill.volume;
            row.side = self.maker_side;
            row.order_id = fill.id;
            row.price = fill.price;
            visit(&row)?;

            row.sequence.0 += 1;
            row.side = self.incoming.side;
            row.order_id = self.incoming.order_id;
            row.price = self.incoming.price;
            visit(&row)?;
        }
        if self.cancel > 0 {
            row.sequence.0 += 1;
            row.action = OrderAction::Cancel;
            row.volume = self.cancel;
            row.trade_id = None;
            row.trade_price = None;
            visit(&row)?;
        }
        Ok(())
    }
}

impl Matcher {
    fn incoming(&self, cmd: &Command, sequence: EventSeq) -> Result<OrderEvent, String> {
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
        Ok(OrderEvent {
            sequence,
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
            action: if matches!(cmd.action, CommandAction::Cancel) {
                OrderAction::Cancel
            } else {
                OrderAction::Add
            },
            price,
            volume: quantity,
            trade_id: None,
            trade_price: None,
        })
    }
}

fn crosses(maker_side: Side, maker_price: Decimal, incoming_price: Decimal) -> bool {
    incoming_price == Decimal::default()
        || match maker_side {
            Side::Sell => maker_price <= incoming_price,
            Side::Buy => maker_price >= incoming_price,
        }
}
