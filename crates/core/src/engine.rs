use crate::book::Book;
use crate::decimal::MAX_DECIMAL_SCALE;
use crate::{
    BacktestConfig, BookCompleteness, BookError, BookSnapshot, ConfigError, Decimal, EventSeq,
    EventSource, ExecutionReport, InstrumentId, ObservationBoundary, OrderAction, OrderEvent,
    RunError, RunReport, RustStrategy, Side, StrategyContext, StrategyFactory, TradeId,
};
use std::collections::{BTreeMap, HashMap};

pub(super) type PriceLevels = BTreeMap<Decimal, u64>;
pub(super) type ShadowDepth = (PriceLevels, PriceLevels);

pub struct BacktestEngine {
    pub(super) config: BacktestConfig,
    pub(super) books: HashMap<InstrumentId, Book>,
    pub(super) liquidity: HashMap<InstrumentId, ShadowDepth>,
    pub(super) positions: HashMap<InstrumentId, u64>,
    pub(super) strategies: Vec<Box<dyn RustStrategy>>,
    pub(super) cash: Decimal,
    pub(super) executions: Vec<ExecutionReport>,
    pub(super) event_count: u64,
    pub(super) last_sequence: Option<EventSeq>,
    pub(super) pending: HashMap<(InstrumentId, TradeId), OrderEvent>,
    pub(super) seen_trades: HashMap<(InstrumentId, TradeId), OrderEvent>,
    pub(super) last_timestamp: Option<u64>,
    pub(super) poisoned: bool,
}
impl BacktestEngine {
    pub fn new(config: BacktestConfig) -> Result<Self, ConfigError> {
        if config.instruments.is_empty()
            || config.replay.pending_trade_pair_limit == 0
            || config.replay.completed_trade_pair_limit == 0
            || config.replay.max_execution_reports == 0
            || config.replay.max_position == 0
            || config.starting_cash_rub.scale() > MAX_DECIMAL_SCALE
            || config.replay.fee_schedule.rate.scale() > MAX_DECIMAL_SCALE
            || config.replay.impact.per_unit.scale() > MAX_DECIMAL_SCALE
        {
            return Err(ConfigError(
                "invalid instruments, limits, or decimal scale".into(),
            ));
        }
        let mut books = HashMap::new();
        for i in &config.instruments {
            if books.insert(i.id.clone(), Book::default()).is_some() {
                return Err(ConfigError("duplicate instrument".into()));
            }
        }
        let strategies = config
            .strategies
            .clone()
            .into_iter()
            .map(StrategyFactory::build)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            cash: config.starting_cash_rub,
            config,
            books,
            liquidity: HashMap::new(),
            positions: HashMap::new(),
            strategies,
            executions: Vec::new(),
            event_count: 0,
            last_sequence: None,
            pending: HashMap::new(),
            seen_trades: HashMap::new(),
            last_timestamp: None,
            poisoned: false,
        })
    }
    pub fn snapshot(&self, instrument: &InstrumentId) -> Option<BookSnapshot> {
        self.books
            .get(instrument)
            .map(|b| b.snapshot(instrument.clone(), BookCompleteness::UnknownStartup))
    }

    fn refresh_liquidity(&mut self, instrument: &InstrumentId, side: Side, price: Decimal) {
        if let Some(book) = self.books.get(instrument) {
            let shadow = self.liquidity.entry(instrument.clone()).or_default();
            let historical = if side == Side::Buy {
                &book.bids
            } else {
                &book.asks
            };
            let simulated = if side == Side::Buy {
                &mut shadow.0
            } else {
                &mut shadow.1
            };
            match historical.get(&price) {
                Some(quantity) => {
                    simulated.insert(price, *quantity);
                }
                None => {
                    simulated.remove(&price);
                }
            }
        }
    }
    pub(super) fn apply_event(&mut self, event: OrderEvent) -> Result<bool, RunError> {
        if !self.books.contains_key(&event.instrument) {
            return Err(RunError::Book(BookError::InvalidEvent));
        }
        if self.last_sequence.is_some_and(|s| event.sequence <= s) {
            return Err(RunError::Book(BookError::Sequence));
        }
        if self
            .last_timestamp
            .is_some_and(|t| event.timestamp.micros_since_midnight < t)
        {
            return Err(RunError::Timestamp);
        }
        if event.price.scale() > MAX_DECIMAL_SCALE
            || event
                .trade_price
                .is_some_and(|p| p.scale() > MAX_DECIMAL_SCALE)
        {
            return Err(RunError::Book(BookError::InvalidEvent));
        }
        if event.action == OrderAction::Trade {
            let id = event.trade_id.ok_or(RunError::InvalidTrade)?;
            if event.trade_price.is_none() {
                return Err(RunError::InvalidTrade);
            }
            let key = (event.instrument.clone(), id);
            if self.pending.contains_key(&key)
                && self.seen_trades.len() >= self.config.replay.completed_trade_pair_limit
            {
                return Err(RunError::SeenTradeLimit);
            }
            if let Some(first) = self.pending.remove(&key) {
                if first.side == event.side
                    || first.trade_price != event.trade_price
                    || first.volume != event.volume
                {
                    return Err(RunError::InvalidTrade);
                }
                let first_price = self
                    .books
                    .get(&first.instrument)
                    .and_then(|book| book.orders.get(&first.order_id))
                    .map(|order| order.price)
                    .ok_or(RunError::Book(BookError::UnknownOrder))?;
                let second_price = self
                    .books
                    .get(&event.instrument)
                    .and_then(|book| book.orders.get(&event.order_id))
                    .map(|order| order.price)
                    .ok_or(RunError::Book(BookError::UnknownOrder))?;
                self.books
                    .get(&first.instrument)
                    .unwrap()
                    .validate_apply(&first)
                    .map_err(RunError::Book)?;
                self.books
                    .get(&event.instrument)
                    .unwrap()
                    .validate_apply(&event)
                    .map_err(RunError::Book)?;
                self.books
                    .get_mut(&first.instrument)
                    .unwrap()
                    .apply(&first)
                    .map_err(RunError::Book)?;
                self.books
                    .get_mut(&event.instrument)
                    .unwrap()
                    .apply(&event)
                    .map_err(RunError::Book)?;
                self.refresh_liquidity(&first.instrument, first.side, first_price);
                self.refresh_liquidity(&event.instrument, event.side, second_price);
                self.event_count = self
                    .event_count
                    .checked_add(2)
                    .ok_or(RunError::Book(BookError::Overflow))?;
                self.seen_trades.insert(key, event);
                return Ok(true);
            }
            if self.pending.len() >= self.config.replay.pending_trade_pair_limit {
                return Err(RunError::Book(BookError::PendingLimit));
            }
            if self.seen_trades.contains_key(&key) {
                return Err(RunError::InvalidTrade);
            }
            let sequence = event.sequence;
            let timestamp = event.timestamp.micros_since_midnight;
            self.pending.insert(key, event);
            self.last_sequence = Some(sequence);
            self.last_timestamp = Some(timestamp);
            return Ok(false);
        }
        self.last_sequence = Some(event.sequence);
        self.last_timestamp = Some(event.timestamp.micros_since_midnight);
        let price = self
            .books
            .get(&event.instrument)
            .and_then(|book| book.orders.get(&event.order_id))
            .map(|order| order.price)
            .unwrap_or(event.price);
        self.books
            .get_mut(&event.instrument)
            .unwrap()
            .apply(&event)
            .map_err(RunError::Book)?;
        self.refresh_liquidity(&event.instrument, event.side, price);
        self.event_count = self
            .event_count
            .checked_add(1)
            .ok_or(RunError::Book(BookError::Overflow))?;
        Ok(true)
    }
    fn observe(&mut self) -> Result<(), RunError> {
        let context = StrategyContext {
            books: self
                .books
                .iter()
                .map(|(id, b)| b.snapshot(id.clone(), BookCompleteness::UnknownStartup))
                .collect(),
            cash_rub: self.cash,
            positions: self.positions.clone(),
            event_count: self.event_count,
        };
        let decisions: Vec<_> = self
            .strategies
            .iter_mut()
            .map(|s| s.on_observation(&context))
            .collect();
        for decision in decisions {
            for order in decision.market_orders {
                self.submit_market_order(order)
                    .map_err(RunError::Execution)?;
            }
        }
        Ok(())
    }
    pub fn run<S: EventSource>(&mut self, mut source: S) -> Result<RunReport, RunError> {
        if self.poisoned {
            return Err(RunError::Poisoned);
        }
        let result = self.run_inner(&mut source);
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }
    fn run_inner<S: EventSource>(&mut self, source: &mut S) -> Result<RunReport, RunError> {
        while let Some(event) = source.next_event().map_err(RunError::Feed)? {
            let completed_trade = event.action == OrderAction::Trade
                && self.pending.contains_key(&(
                    event.instrument.clone(),
                    event.trade_id.unwrap_or(TradeId(u64::MAX)),
                ));
            if self.apply_event(event)?
                && self.pending.is_empty()
                && (self.config.replay.observation == ObservationBoundary::EachRecord
                    || completed_trade)
            {
                self.observe()?;
            }
        }
        if !self.pending.is_empty() {
            return Err(RunError::UnmatchedTrade(self.pending.len()));
        }
        Ok(RunReport {
            executions: self.executions.clone(),
            final_cash_rub: self.cash,
            event_count: self.event_count,
        })
    }
}

#[cfg(test)]
#[path = "tests/engine_invariants.rs"]
mod invariant_tests;
