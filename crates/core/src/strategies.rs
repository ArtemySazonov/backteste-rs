//! Borrowed observations, execution feedback and small native examples.
mod twap;
pub use twap::{TimeSlice, Twap, TwapCursor, TwapSchedule};

use crate::*;
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StrategySpec {
    pub kind: String,
    pub after_events: u64,
    pub instrument: InstrumentId,
    pub side: Side,
    pub quantity: u64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StrategyContext {
    pub books: Vec<BookSnapshot>,
    pub cash_rub: Decimal,
    pub positions: HashMap<InstrumentId, u64>,
    pub event_count: u64,
}
#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct StrategyDecision {
    pub market_orders: Vec<MarketOrder>,
}
pub trait RustStrategy: Send {
    fn on_observation(&mut self, context: &StrategyContext) -> StrategyDecision;
}
pub struct StrategyFactory;
struct OnceAfter {
    spec: StrategySpec,
    fired: bool,
}
impl RustStrategy for OnceAfter {
    fn on_observation(&mut self, context: &StrategyContext) -> StrategyDecision {
        if !self.fired && context.event_count >= self.spec.after_events {
            self.fired = true;
            StrategyDecision {
                market_orders: vec![MarketOrder {
                    instrument: self.spec.instrument.clone(),
                    side: self.spec.side,
                    quantity: self.spec.quantity,
                }],
            }
        } else {
            StrategyDecision::default()
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfigError(pub String);
impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ConfigError {}

impl StrategySpec {
    pub(crate) fn validate(&self) -> Result<(), ConfigError> {
        if self.kind != "once_after_events"
            || self.after_events == 0
            || self.quantity == 0
            || self.instrument.0.trim().is_empty()
        {
            return Err(ConfigError(
                "expected once_after_events with a symbol and positive count and quantity".into(),
            ));
        }
        Ok(())
    }
}

impl StrategyFactory {
    pub fn build(spec: StrategySpec) -> Result<Box<dyn RustStrategy>, ConfigError> {
        spec.validate()?;
        Ok(Box::new(OnceAfter { spec, fired: false }))
    }
}

/// The borrowed view keeps strategy evaluation free of full-book copies.
/// All strategies observe the same portfolio before any of their orders execute.
pub struct Observation<'a> {
    /// One-based session ordinal, independent of exchange dates.
    pub session: u64,
    /// Instrument of the row that released this safe observation.
    pub updated: &'a InstrumentId,
    pub quote_only: bool,
    pub books: &'a HashMap<InstrumentId, Book>,
    pub positions: &'a HashMap<InstrumentId, u64>,
    pub cash: Decimal,
    pub event_count: u64,
    pub micros: u64,
}

pub struct Request {
    pub order: MarketOrder,
    /// None selects a market order, Some an inclusive IOC limit.
    pub limit: Option<Decimal>,
}

pub trait NativeStrategy: Send {
    fn decide(&mut self, view: &Observation<'_>) -> Result<Option<Request>, String>;

    /// Only the submitting strategy receives this result. All decisions for
    /// the current observation have already been collected. No book is copied.
    fn on_execution(
        &mut self,
        _request: &Request,
        _result: Result<&ExecutionReport, &ExecutionError>,
    ) {
    }
}

pub struct AfterEvents {
    pub count: u64,
    pub request: Option<Request>,
}

impl NativeStrategy for AfterEvents {
    fn decide(&mut self, view: &Observation<'_>) -> Result<Option<Request>, String> {
        Ok(if view.event_count >= self.count {
            self.request.take()
        } else {
            None
        })
    }
}

/// One buy on entry into the positive band, one inventory-limited sell
/// on entry into the negative band. A neutral signal rearms either side.
pub struct ImbalanceStrategy {
    instrument: InstrumentId,
    depth: usize,
    threshold: Decimal,
    quantity: u64,
    last: Option<Side>,
}

impl ImbalanceStrategy {
    pub fn new(
        instrument: InstrumentId,
        depth: usize,
        threshold: Decimal,
        quantity: u64,
    ) -> Result<Self, ConfigError> {
        if instrument.0.trim().is_empty() {
            return Err(ConfigError("empty instrument".into()));
        }
        if depth == 0
            || quantity == 0
            || threshold <= Decimal::default()
            || threshold > Decimal::new(1, 0).unwrap()
        {
            return Err(ConfigError(
                "depth and quantity must be positive, threshold in (0, 1]".into(),
            ));
        }
        Ok(Self {
            instrument,
            depth,
            threshold,
            quantity,
            last: None,
        })
    }
}

impl NativeStrategy for ImbalanceStrategy {
    fn decide(&mut self, view: &Observation<'_>) -> Result<Option<Request>, String> {
        let book = view
            .books
            .get(&self.instrument)
            .ok_or("unconfigured instrument")?;
        let Some(value) = imbalance(book, self.depth)? else {
            return Ok(None);
        };
        let side = if value >= self.threshold {
            Some(Side::Buy)
        } else if value
            <= Decimal::default()
                .checked_sub(self.threshold)
                .map_err(|e| e.to_string())?
        {
            Some(Side::Sell)
        } else {
            None
        };
        if self.last == side {
            return Ok(None);
        }
        self.last = side;
        let Some(side) = side else { return Ok(None) };
        let quantity = match side {
            Side::Buy => self.quantity,
            Side::Sell if view.quote_only => self.quantity,
            Side::Sell => self.quantity.min(
                view.positions
                    .get(&self.instrument)
                    .copied()
                    .unwrap_or_default(),
            ),
        };
        Ok((quantity > 0).then(|| Request {
            order: MarketOrder {
                instrument: self.instrument.clone(),
                side,
                quantity,
            },
            limit: None,
        }))
    }
}
