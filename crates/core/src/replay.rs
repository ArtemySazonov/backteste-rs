//! Reconcile trade legs in source order. No observer can see a partially
//! reconciled book, even when another instrument trades between the legs.
use crate::*;
use std::collections::HashSet;

type TradeKey = (InstrumentId, TradeId);

/// Physical sequencing includes filtered records. The observation clock and
/// per-instrument book sequences still belong to selected events only.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct SourcePosition {
    pub sequence: EventSeq,
    micros: u64,
}

impl SourcePosition {
    pub fn next(self, event: &OrderEvent) -> Result<Self, RunError> {
        if event.sequence <= self.sequence {
            return Err(RunError::Book(BookError::Sequence));
        }
        let micros = event.timestamp.micros_since_midnight;
        if micros < self.micros || micros >= 86_400_000_000 {
            return Err(RunError::Timestamp);
        }
        Ok(Self {
            sequence: event.sequence,
            micros,
        })
    }
}

#[derive(Clone, Default, Debug)]
pub(crate) struct Replay {
    pub books: HashMap<InstrumentId, Book>,
    pending: HashMap<TradeKey, (Side, u64, Decimal, bool)>,
    pub trade_price_anomalies: u64,
    completed: HashSet<TradeKey>,
    position: SourcePosition,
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
                    .insert(i.id.clone(), Book::for_instrument(i.id.clone(), backend)?)
                    .is_some()
            {
                return Err(ConfigError("invalid or duplicate instrument".into()));
            }
        }
        Ok(replay)
    }

    /// The branch uses dense output numbering. The unmodified source must
    /// resume after the last physical sequence, including any skipped rows.
    pub(crate) fn fork_source(&self, position: SourcePosition) -> Self {
        Self {
            position,
            ..self.clone()
        }
    }

    pub fn skip_unselected(&mut self, event: &OrderEvent) -> Result<bool, String> {
        if self.books.contains_key(&event.instrument) {
            return Ok(false);
        }
        self.position = self
            .position
            .next(event)
            .map_err(|cause| self.describe_error(event, cause))?;
        Ok(true)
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
        let Err(error) = self.finish() else {
            return Ok(());
        };
        let mut message = format!("{context}: {error:?}");
        if let Some(((instrument, id), (side, volume, price, _))) = self
            .pending
            .iter()
            .min_by_key(|((symbol, trade), _)| (&symbol.0, trade.0))
        {
            message.push_str(&format!(
                ", instrument {}, trade {}, {side:?} volume {volume} at {price}",
                instrument.0, id.0
            ));
        }
        Err(message)
    }

    /// The caller poisons the run on error. Each leg updates its own historical
    /// order immediately so interleaved updates use the right remaining size.
    pub fn apply(
        &mut self,
        event: &OrderEvent,
        cfg: &ReplayConfig,
        max_live_orders: usize,
    ) -> Result<bool, RunError> {
        let next = self.position.next(event)?;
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
            // A zero-priced order is a market order. Better execution
            // than a positive limit is normal on either side.
            let outside = event.price.coefficient() > 0
                && match event.side {
                    Side::Buy => trade_price > event.price,
                    Side::Sell => trade_price < event.price,
                };
            if outside && cfg.reject_trade_price_anomalies {
                return Err(RunError::TradePriceOutsideLimit);
            }
            if let Some(&(side, qty, price, first_outside)) = self.pending.get(&key) {
                if side == event.side || event.volume != qty || trade_price != price {
                    return Err(RunError::InvalidTrade);
                }

                book.apply(event).map_err(RunError::Book)?;
                self.pending.remove(&key);
                self.completed.insert(key);
                if first_outside || outside {
                    self.trade_price_anomalies += 1;
                }
                completed = true;
            } else {
                if self.completed.contains(&key) {
                    return Err(RunError::InvalidTrade);
                }
                // Reserve a completion slot before touching the first order.
                if self.completed.len() + self.pending.len() >= cfg.completed_trade_pair_limit {
                    return Err(RunError::SeenTradeLimit);
                }
                if self.pending.len() >= cfg.pending_trade_pair_limit {
                    return Err(RunError::Book(BookError::PendingLimit));
                }
                book.apply(event).map_err(RunError::Book)?;
                self.pending
                    .insert(key, (event.side, event.volume, trade_price, outside));
            }
        } else {
            book.apply(event).map_err(RunError::Book)?;
        }
        self.live_orders = self.live_orders - previous_count + book.order_count();
        self.position = next;
        self.micros = next.micros;
        Ok(completed)
    }
}
