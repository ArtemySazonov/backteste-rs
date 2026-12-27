//! Reconcile trade legs in source order. No observer can see a partially
//! reconciled book, even when another instrument trades between the legs.
use crate::*;
use std::collections::{hash_map::Entry, HashSet};

type TradeKey = (InstrumentId, TradeId);

#[derive(Clone, Default, Debug)]
pub(crate) struct Replay {
    pub books: HashMap<InstrumentId, Book>,
    pending: HashMap<TradeKey, (Side, u64, Decimal)>,
    completed: HashSet<TradeKey>,
    sequence: Option<EventSeq>,
    pub micros: u64,
    live_orders: usize,
}

impl Replay {
    pub fn new(
        instruments: &[InstrumentConfig],
        backend: OrderBookBackend,
    ) -> Result<Self, ConfigError> {
        backend.validate(instruments.len())?;
        let mut replay = Self::default();
        for i in instruments {
            if i.id.0.trim().is_empty()
                || i.price_scale > MAX_DECIMAL_SCALE
                || i.quantity_scale > MAX_DECIMAL_SCALE
                || replay
                    .books
                    .insert(i.id.clone(), Book::with_backend(backend)?)
                    .is_some()
            {
                return Err(ConfigError("invalid or duplicate instrument".into()));
            }
        }
        Ok(replay)
    }

    /// The branch uses dense output numbering. The unmodified source must
    /// resume after the last physical sequence, including any skipped rows.
    pub(crate) fn into_source(mut self, physical: EventSeq) -> Self {
        self.sequence = Some(physical);
        self
    }

    pub(crate) fn live_order_count(&self) -> usize {
        self.live_orders
    }

    pub(crate) fn completed_trade_count(&self) -> usize {
        self.completed.len()
    }

    pub fn describe_error(&self, event: &OrderEvent, cause: RunError) -> String {
        let remaining = self
            .books
            .get(&event.instrument)
            .and_then(|b| b.remaining(event.side, event.order_id));
        let show = |n: Option<u64>| n.map_or_else(|| "none".into(), |x| x.to_string());
        format!(
            "{cause:?}, sequence {}, instrument {}, {:?} order {}, trade {}, reported {}, remaining {}",
            event.sequence.0,event.instrument.0,event.side,event.order_id.0,
            show(event.trade_id.map(|t|t.0)),event.volume,show(remaining)
        )
    }

    pub fn ready(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn finish(&self) -> Result<(), RunError> {
        if self.ready() {
            Ok(())
        } else {
            Err(RunError::UnmatchedTrade(self.pending.len()))
        }
    }

    /// Include a deterministic example when a file or cutoff splits a pair.
    pub fn check_pairs(&self, context: &str) -> Result<(), String> {
        let Some(((instrument, id), (side, volume, price))) = self
            .pending
            .iter()
            .min_by_key(|((symbol, trade), _)| (&symbol.0, trade.0))
        else {
            return Ok(());
        };
        let error = RunError::UnmatchedTrade(self.pending.len());
        Err(format!(
            "{context}: {error:?}, instrument {}, trade {}, {side:?} volume {volume} at {price}",
            instrument.0, id.0
        ))
    }

    /// The caller poisons the run on error. Each leg updates its own historical
    /// order immediately so interleaved updates use the right remaining size.
    pub fn apply(
        &mut self,
        event: &OrderEvent,
        cfg: &ReplayConfig,
        max_live_orders: usize,
    ) -> Result<bool, RunError> {
        self.apply_with(event, cfg, max_live_orders, |_| Ok(()))
    }

    /// The hook runs only for a valid closing leg. If it rejects the mark,
    /// the row, pairing indexes, capacity and clock all stay at the prior row.
    pub(crate) fn apply_with(
        &mut self,
        event: &OrderEvent,
        cfg: &ReplayConfig,
        max_live_orders: usize,
        on_trade: impl FnOnce(Decimal) -> Result<(), RunError>,
    ) -> Result<bool, RunError> {
        if self.sequence.is_some_and(|s| event.sequence <= s) {
            return Err(RunError::Book(BookError::Sequence));
        }
        if event.timestamp.micros_since_midnight < self.micros
            || event.timestamp.micros_since_midnight >= 86_400_000_000
        {
            return Err(RunError::Timestamp);
        }
        let book = self
            .books
            .get_mut(&event.instrument)
            .ok_or(RunError::Book(BookError::InvalidEvent))?;
        let previous_count = book.order_count();
        if event.action == OrderAction::Add && self.live_orders >= max_live_orders {
            return Err(RunError::Book(BookError::LiveOrderLimit));
        }
        let mut completed = false;
        if event.action == OrderAction::Trade {
            let key = (
                event.instrument.clone(),
                event.trade_id.ok_or(RunError::InvalidTrade)?,
            );
            let trade_price = event
                .trade_price
                .filter(|p| p.coefficient() > 0)
                .ok_or(RunError::InvalidTrade)?;
            let pending = self.pending.len();
            match self.pending.entry(key) {
                Entry::Occupied(leg) => {
                    let &(side, qty, price) = leg.get();
                    if side == event.side || event.volume != qty || trade_price != price {
                        return Err(RunError::InvalidTrade);
                    }
                    let update = book.prepare(event).map_err(RunError::Book)?;
                    on_trade(trade_price)?;
                    update.commit();
                    let (key, _) = leg.remove_entry();
                    self.completed.insert(key);
                    completed = true;
                }
                Entry::Vacant(leg) => {
                    if self.completed.contains(leg.key()) {
                        return Err(RunError::InvalidTrade);
                    }
                    // Reserve a completion slot before touching the first order.
                    if self.completed.len() + pending >= cfg.completed_trade_pair_limit {
                        return Err(RunError::SeenTradeLimit);
                    }
                    if pending >= cfg.pending_trade_pair_limit {
                        return Err(RunError::Book(BookError::PendingLimit));
                    }
                    book.apply(event).map_err(RunError::Book)?;
                    leg.insert((event.side, event.volume, trade_price));
                }
            }
        } else {
            book.apply(event).map_err(RunError::Book)?;
        }
        self.live_orders = self.live_orders - previous_count + book.order_count();
        self.sequence = Some(event.sequence);
        self.micros = event.timestamp.micros_since_midnight;
        Ok(completed)
    }
}
