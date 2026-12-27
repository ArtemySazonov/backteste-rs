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
mod tests {
    use super::*;
    use crate::{replay::Replay, InstrumentConfig, ReplayConfig};

    const TIME: u64 = 36_061_000_007;
    fn price(n: i128) -> Decimal {
        Decimal::new(n, 0).unwrap()
    }

    fn command(side: Side, id: u64, action: CommandAction) -> Command {
        Command {
            instrument: InstrumentId("TEST".into()),
            micros: TIME,
            side,
            order_id: OrderId(id),
            action,
        }
    }

    fn add(seq: u64, side: Side, id: u64, p: i128, volume: u64) -> OrderEvent {
        OrderEvent {
            sequence: EventSeq(seq),
            instrument: InstrumentId("TEST".into()),
            timestamp: Timestamp {
                raw: "100000000000".into(),
                micros_since_midnight: 36_000_000_000,
            },
            side,
            order_id: OrderId(id),
            action: OrderAction::Add,
            price: price(p),
            volume,
            trade_id: None,
            trade_price: None,
        }
    }

    fn submit(m: &mut Matcher, cmd: Command) -> Vec<OrderEvent> {
        let mut rows = vec![];
        m.submit(&cmd, &mut |e| {
            rows.push(e);
            Ok(())
        })
        .unwrap();
        rows
    }

    #[test]
    fn market_respects_price_then_arrival_and_emits_replayable_pairs() {
        let mut matcher = Matcher::default();
        let symbol = InstrumentId("TEST".into());
        let mut replay = Replay::new(
            &[InstrumentConfig {
                id: symbol.clone(),
                price_scale: 2,
                quantity_scale: 0,
            }],
            OrderBookBackend::Tree,
        )
        .unwrap();
        let config = ReplayConfig::default();
        let mut history = vec![
            add(1, Side::Sell, 1, 101, 1),
            add(2, Side::Sell, 2, 0, 9),
            add(3, Side::Sell, 99, 100, 3),
            add(4, Side::Sell, 90, 100, 9),
            add(5, Side::Sell, 8, 100, 1),
            add(6, Side::Buy, 5, 100, 1),
        ];
        let mut cancel = history[3].clone();
        cancel.sequence = EventSeq(7);
        cancel.action = OrderAction::Cancel;
        history.push(cancel);
        for i in [2, 5] {
            let mut trade = history[i].clone();
            trade.sequence = EventSeq(history.len() as u64 + 1);
            trade.action = OrderAction::Trade;
            trade.trade_price = Some(price(100));
            trade.trade_id = Some(TradeId(123));
            trade.volume = 1;
            history.push(trade);
        }
        for event in &history {
            replay.apply(event, &config, 100).unwrap();
            matcher.ingest(event).unwrap();
        }
        let rows = submit(
            &mut matcher,
            command(Side::Buy, 99, CommandAction::Market { quantity: 10 }),
        );
        assert_eq!(rows.len(), 8);
        assert_eq!(rows[0].action, OrderAction::Add);
        assert_eq!(rows[0].volume, 10);
        for (i, (id, volume, p)) in [(99, 2, 100), (8, 1, 100), (1, 1, 101)]
            .into_iter()
            .enumerate()
        {
            let maker = &rows[1 + 2 * i];
            let taker = &rows[2 + 2 * i];
            assert_eq!(maker.side, Side::Sell);
            assert_eq!(maker.order_id, OrderId(id));
            assert_eq!(maker.price, price(p));
            assert_eq!(taker.side, Side::Buy);
            assert_eq!(taker.price, price(0));
            for leg in [maker, taker] {
                assert_eq!(leg.action, OrderAction::Trade);
                assert_eq!(leg.volume, volume);
                assert_eq!(leg.trade_id, Some(TradeId(124 + i as u64)));
                assert_eq!(leg.trade_price, Some(price(p)));
            }
        }
        assert_eq!(rows[7].action, OrderAction::Cancel);
        assert_eq!(rows[7].volume, 6);
        for (i, mut event) in rows.into_iter().enumerate() {
            assert_eq!(event.sequence, EventSeq(0));
            assert_eq!(event.timestamp.raw, "100101000007");
            event.sequence = EventSeq(history.len() as u64 + i as u64 + 1);
            replay.apply(&event, &config, 100).unwrap();
        }
        replay.finish().unwrap();
        assert_eq!(replay.books[&symbol].order_count(), 1);
        assert_eq!(
            replay.books[&symbol].remaining(Side::Sell, OrderId(2)),
            Some(9)
        );
        assert!(matcher.book.best_ask().is_none());
        assert!(matcher.queues.is_empty());
        assert!(matcher.arrival.is_empty());
    }

    #[test]
    fn crossing_limits_rest_then_keep_priority_through_partial_fills() {
        let mut matcher = Matcher::default();
        for (id, p) in [(1, 99), (2, 100)] {
            submit(
                &mut matcher,
                command(
                    Side::Buy,
                    id,
                    CommandAction::Limit {
                        price: price(p),
                        quantity: 2,
                    },
                ),
            );
        }
        let sell = CommandAction::Limit {
            price: price(100),
            quantity: 5,
        };
        let rows = submit(&mut matcher, command(Side::Sell, 3, sell));
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].order_id, OrderId(2));
        assert_eq!(rows[1].volume, 2);
        assert_eq!(matcher.book.remaining(Side::Buy, OrderId(1)), Some(2));
        submit(&mut matcher, command(Side::Sell, 4, sell));
        let rows = submit(
            &mut matcher,
            command(
                Side::Buy,
                5,
                CommandAction::Limit {
                    price: price(105),
                    quantity: 1,
                },
            ),
        );
        assert_eq!(rows[1].order_id, OrderId(3));
        assert_eq!(rows[2].price, price(105));
        assert_eq!(rows[2].trade_price, Some(price(100)));
        let rows = submit(&mut matcher, command(Side::Sell, 3, CommandAction::Cancel));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].action, OrderAction::Cancel);
        assert_eq!(rows[0].volume, 2);
        assert_eq!(rows[0].price, price(100));
        assert_eq!(matcher.book.best_ask().unwrap().visible, 5);
    }

    #[test]
    fn invalid_commands_and_id_exhaustion_produce_no_rows() {
        let mut matcher = Matcher::default();
        for seq in 1..=2 {
            matcher.ingest(&add(seq, Side::Sell, seq, 100, 1)).unwrap();
        }
        matcher.last_trade = u64::MAX - 1;
        for cmd in [
            command(Side::Buy, 3, CommandAction::Market { quantity: 2 }),
            command(Side::Buy, 3, CommandAction::Cancel),
            command(Side::Buy, 3, CommandAction::Market { quantity: 0 }),
            command(
                Side::Sell,
                1,
                CommandAction::Limit {
                    price: price(1),
                    quantity: 2,
                },
            ),
            command(
                Side::Buy,
                3,
                CommandAction::Limit {
                    price: price(0),
                    quantity: 2,
                },
            ),
            Command {
                micros: 1,
                ..command(Side::Buy, 3, CommandAction::Market { quantity: 1 })
            },
            Command {
                micros: 86_400_000_000,
                ..command(Side::Buy, 3, CommandAction::Market { quantity: 1 })
            },
            Command {
                instrument: InstrumentId("OTHER".into()),
                ..command(Side::Buy, 3, CommandAction::Market { quantity: 1 })
            },
        ] {
            assert!(matcher
                .submit(&cmd, &mut |_| panic!("unexpected row"))
                .is_err());
            assert_eq!(matcher.book.order_count(), 2);
        }
        let cmd = command(Side::Buy, 3, CommandAction::Market { quantity: 1 });
        let rows = submit(&mut matcher, cmd.clone());
        assert_eq!(rows[1].trade_id, Some(TradeId(u64::MAX)));
        assert!(matcher
            .submit(&cmd, &mut |_| panic!("unexpected row"))
            .is_err());
    }

    #[test]
    fn stopped_sink_invalidates_matcher() {
        let mut matcher = Matcher::default();
        let cmd = command(Side::Buy, 3, CommandAction::Market { quantity: 1 });
        assert_eq!(
            matcher.submit(&cmd, &mut |_| Err("sink failure".into())),
            Err("sink failure".into())
        );
        assert!(matcher
            .submit(&cmd, &mut |_| panic!("unexpected row"))
            .is_err());
    }
}
