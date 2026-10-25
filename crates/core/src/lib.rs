use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::str::FromStr;

const MAX_DECIMAL_SCALE: u32 = 38;
const DEFAULT_MAX_EXECUTION_REPORTS: usize = 1_000_000;
const DEFAULT_MAX_POSITION: u64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Decimal {
    coefficient: i128,
    scale: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecimalError {
    Invalid,
    Overflow,
    DivisionByZero,
}
impl fmt::Display for DecimalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for DecimalError {}

impl Decimal {
    pub fn coefficient(self) -> i128 {
        self.coefficient
    }
    pub fn scale(self) -> u32 {
        self.scale
    }
    pub fn new(coefficient: i128, scale: u32) -> Result<Self, DecimalError> {
        if scale > MAX_DECIMAL_SCALE {
            return Err(DecimalError::Invalid);
        }
        let mut value = Self { coefficient, scale };
        value.normalize();
        Ok(value)
    }
    pub fn try_new(coefficient: i128, scale: u32) -> Result<Self, DecimalError> {
        Self::new(coefficient, scale)
    }
    fn normalize(&mut self) {
        while self.scale > 0 && self.coefficient % 10 == 0 {
            self.coefficient /= 10;
            self.scale -= 1;
        }
    }
    fn aligned(self, other: Self) -> Result<(i128, i128, u32), DecimalError> {
        if self.scale > MAX_DECIMAL_SCALE || other.scale > MAX_DECIMAL_SCALE {
            return Err(DecimalError::Invalid);
        }
        let scale = self.scale.max(other.scale);
        let left = self
            .coefficient
            .checked_mul(pow10(scale - self.scale)?)
            .ok_or(DecimalError::Overflow)?;
        let right = other
            .coefficient
            .checked_mul(pow10(scale - other.scale)?)
            .ok_or(DecimalError::Overflow)?;
        Ok((left, right, scale))
    }
    pub fn checked_add(self, other: Self) -> Result<Self, DecimalError> {
        let (a, b, scale) = self.aligned(other)?;
        Self::new(a.checked_add(b).ok_or(DecimalError::Overflow)?, scale)
    }
    pub fn checked_sub(self, other: Self) -> Result<Self, DecimalError> {
        let (a, b, scale) = self.aligned(other)?;
        Self::new(a.checked_sub(b).ok_or(DecimalError::Overflow)?, scale)
    }
    pub fn checked_mul(self, other: Self) -> Result<Self, DecimalError> {
        if self.scale > MAX_DECIMAL_SCALE || other.scale > MAX_DECIMAL_SCALE {
            return Err(DecimalError::Invalid);
        }
        Self::new(
            self.coefficient
                .checked_mul(other.coefficient)
                .ok_or(DecimalError::Overflow)?,
            self.scale
                .checked_add(other.scale)
                .ok_or(DecimalError::Overflow)?,
        )
    }
    pub fn checked_div(self, other: Self, precision: u32) -> Result<Self, DecimalError> {
        if self.scale > MAX_DECIMAL_SCALE
            || other.scale > MAX_DECIMAL_SCALE
            || precision > MAX_DECIMAL_SCALE
        {
            return Err(DecimalError::Invalid);
        }
        if other.coefficient == 0 {
            return Err(DecimalError::DivisionByZero);
        }
        let numerator = self
            .coefficient
            .checked_mul(pow10(
                precision
                    .checked_add(other.scale)
                    .ok_or(DecimalError::Overflow)?,
            )?)
            .ok_or(DecimalError::Overflow)?;
        let denominator = pow10(self.scale)?
            .checked_mul(other.coefficient)
            .ok_or(DecimalError::Overflow)?;
        Self::new(
            numerator
                .checked_div(denominator)
                .ok_or(DecimalError::Overflow)?,
            precision,
        )
    }
    pub fn checked_mul_u64(self, value: u64) -> Result<Self, DecimalError> {
        if self.scale > MAX_DECIMAL_SCALE {
            return Err(DecimalError::Invalid);
        }
        Self::new(
            self.coefficient
                .checked_mul(i128::from(value))
                .ok_or(DecimalError::Overflow)?,
            self.scale,
        )
    }
}
fn pow10(scale: u32) -> Result<i128, DecimalError> {
    (0..scale).try_fold(1i128, |v, _| {
        v.checked_mul(10).ok_or(DecimalError::Overflow)
    })
}
impl FromStr for Decimal {
    type Err = DecimalError;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        if text.is_empty() {
            return Err(DecimalError::Invalid);
        }
        let negative = text.starts_with('-');
        let unsigned = text
            .strip_prefix('-')
            .or_else(|| text.strip_prefix('+'))
            .unwrap_or(text);
        let mut parts = unsigned.split('.');
        let whole = parts.next().ok_or(DecimalError::Invalid)?;
        let fraction = parts.next().unwrap_or("");
        if parts.next().is_some()
            || (whole.is_empty() && fraction.is_empty())
            || !whole.bytes().all(|b| b.is_ascii_digit())
            || !fraction.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(DecimalError::Invalid);
        }
        if fraction.len() > MAX_DECIMAL_SCALE as usize {
            return Err(DecimalError::Invalid);
        }
        let digits = format!("{}{}", if whole.is_empty() { "0" } else { whole }, fraction);
        let mut coefficient = digits.parse::<i128>().map_err(|_| DecimalError::Overflow)?;
        if negative {
            coefficient = coefficient.checked_neg().ok_or(DecimalError::Overflow)?;
        }
        Self::new(
            coefficient,
            fraction
                .len()
                .try_into()
                .map_err(|_| DecimalError::Overflow)?,
        )
    }
}
impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.scale > MAX_DECIMAL_SCALE {
            return Err(fmt::Error);
        }
        let negative = self.coefficient < 0;
        let digits = self.coefficient.unsigned_abs().to_string();
        if negative {
            write!(f, "-")?;
        }
        if self.scale == 0 {
            return write!(f, "{digits}");
        }
        let scale = self.scale as usize;
        if digits.len() <= scale {
            write!(f, "0.{}{}", "0".repeat(scale - digits.len()), digits)
        } else {
            write!(
                f,
                "{}.{}",
                &digits[..digits.len() - scale],
                &digits[digits.len() - scale..]
            )
        }
    }
}
impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        if self.scale > MAX_DECIMAL_SCALE || other.scale > MAX_DECIMAL_SCALE {
            return self
                .coefficient
                .cmp(&other.coefficient)
                .then(self.scale.cmp(&other.scale));
        }
        let left_negative = self.coefficient < 0;
        let right_negative = other.coefficient < 0;
        if left_negative != right_negative {
            return if left_negative {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        let left = self.coefficient.unsigned_abs().to_string();
        let right = other.coefficient.unsigned_abs().to_string();
        let left_integer_digits = left.len() as i64 - i64::from(self.scale);
        let right_integer_digits = right.len() as i64 - i64::from(other.scale);
        let magnitude = left_integer_digits
            .cmp(&right_integer_digits)
            .then_with(|| {
                let length = left
                    .len()
                    .max(right.len())
                    .max(self.scale as usize)
                    .max(other.scale as usize);
                let left = format!("{}{}", left, "0".repeat(length.saturating_sub(left.len())));
                let right = format!(
                    "{}{}",
                    right,
                    "0".repeat(length.saturating_sub(right.len()))
                );
                left.cmp(&right)
            });
        if left_negative {
            magnitude.reverse()
        } else {
            magnitude
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct InstrumentId(pub String);
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct OrderId(pub u64);
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct TradeId(pub u64);
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct EventSeq(pub u64);
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Timestamp {
    pub raw: String,
    pub micros_since_midnight: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Side {
    Buy,
    Sell,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrderAction {
    Add,
    Cancel,
    Trade,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OrderEvent {
    pub sequence: EventSeq,
    pub instrument: InstrumentId,
    pub side: Side,
    pub timestamp: Timestamp,
    pub order_id: OrderId,
    pub action: OrderAction,
    pub price: Decimal,
    pub volume: u64,
    pub trade_id: Option<TradeId>,
    pub trade_price: Option<Decimal>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeedError(pub String);
impl From<String> for FeedError {
    fn from(value: String) -> Self {
        Self(value)
    }
}
impl From<&str> for FeedError {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}
pub trait EventSource {
    fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError>;
}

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
struct LiveOrder {
    side: Side,
    price: Decimal,
    volume: u64,
}
#[derive(Clone, Default)]
struct Book {
    orders: HashMap<OrderId, LiveOrder>,
    bids: BTreeMap<Decimal, u64>,
    asks: BTreeMap<Decimal, u64>,
    sequence: EventSeq,
}
impl Book {
    fn levels_mut(&mut self, side: Side) -> &mut BTreeMap<Decimal, u64> {
        if side == Side::Buy {
            &mut self.bids
        } else {
            &mut self.asks
        }
    }
    fn change(&mut self, order: &LiveOrder, amount: u64, add: bool) -> Result<(), BookError> {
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
    fn apply(&mut self, event: &OrderEvent) -> Result<(), BookError> {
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
    fn validate_apply(&self, event: &OrderEvent) -> Result<(), BookError> {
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
    fn snapshot(&self, instrument: InstrumentId, complete: BookCompleteness) -> BookSnapshot {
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObservationBoundary {
    EachRecord,
    CompletedTradePair,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeSchedule {
    pub rate: Decimal,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImpactModel {
    pub per_unit: Decimal,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplayConfig {
    pub pending_trade_pair_limit: usize,
    pub completed_trade_pair_limit: usize,
    pub max_execution_reports: usize,
    pub max_position: u64,
    pub observation: ObservationBoundary,
    pub fee_schedule: FeeSchedule,
    pub impact: ImpactModel,
}
impl Default for ReplayConfig {
    fn default() -> Self {
        Self {
            pending_trade_pair_limit: 100_000,
            completed_trade_pair_limit: 1_000_000,
            max_execution_reports: DEFAULT_MAX_EXECUTION_REPORTS,
            max_position: DEFAULT_MAX_POSITION,
            observation: ObservationBoundary::CompletedTradePair,
            fee_schedule: FeeSchedule {
                rate: Decimal::new(0, 0).expect("zero has a valid scale"),
            },
            impact: ImpactModel {
                per_unit: Decimal::new(0, 0).expect("zero has a valid scale"),
            },
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fill {
    pub price: Decimal,
    pub quantity: u64,
    pub fee: Decimal,
    pub impact: Decimal,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionReport {
    pub fills: Vec<Fill>,
    pub vwap: Option<Decimal>,
    pub remainder: u64,
    pub fees: Decimal,
    pub impact_proxy: Decimal,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketOrder {
    pub instrument: InstrumentId,
    pub side: Side,
    pub quantity: u64,
}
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
impl StrategyFactory {
    pub fn build(spec: StrategySpec) -> Result<Box<dyn RustStrategy>, ConfigError> {
        if spec.kind != "once_after_events" || spec.quantity == 0 {
            return Err(ConfigError("unsupported strategy or zero quantity".into()));
        }
        Ok(Box::new(OnceAfter { spec, fired: false }))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstrumentConfig {
    pub id: InstrumentId,
    pub price_scale: u32,
    pub quantity_scale: u32,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BacktestConfig {
    pub instruments: Vec<InstrumentConfig>,
    pub starting_cash_rub: Decimal,
    pub replay: ReplayConfig,
    pub strategies: Vec<StrategySpec>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunReport {
    pub executions: Vec<ExecutionReport>,
    pub final_cash_rub: Decimal,
    pub event_count: u64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExecutionError {
    UnknownInstrument,
    InvalidQuantity,
    InsufficientCash,
    InsufficientPosition,
    Overflow,
    ReportLimit,
    PositionLimit,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RunError {
    Config(ConfigError),
    Feed(FeedError),
    Book(BookError),
    Execution(ExecutionError),
    UnmatchedTrade(usize),
    InvalidTrade,
    Timestamp,
    SeenTradeLimit,
    Poisoned,
}

type PriceLevels = BTreeMap<Decimal, u64>;
type ShadowDepth = (PriceLevels, PriceLevels);

pub struct BacktestEngine {
    config: BacktestConfig,
    books: HashMap<InstrumentId, Book>,
    liquidity: HashMap<InstrumentId, ShadowDepth>,
    positions: HashMap<InstrumentId, u64>,
    strategies: Vec<Box<dyn RustStrategy>>,
    cash: Decimal,
    executions: Vec<ExecutionReport>,
    event_count: u64,
    last_sequence: Option<EventSeq>,
    pending: HashMap<(InstrumentId, TradeId), OrderEvent>,
    seen_trades: HashMap<(InstrumentId, TradeId), OrderEvent>,
    last_timestamp: Option<u64>,
    poisoned: bool,
}
impl BacktestEngine {
    pub fn new(config: BacktestConfig) -> Result<Self, ConfigError> {
        if config.instruments.is_empty()
            || config.replay.pending_trade_pair_limit == 0
            || config.replay.completed_trade_pair_limit == 0
            || config.replay.max_execution_reports == 0
            || config.replay.max_position == 0
            || config.starting_cash_rub.scale > MAX_DECIMAL_SCALE
            || config.replay.fee_schedule.rate.scale > MAX_DECIMAL_SCALE
            || config.replay.impact.per_unit.scale > MAX_DECIMAL_SCALE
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
    pub fn submit_market_order(
        &mut self,
        order: MarketOrder,
    ) -> Result<ExecutionReport, ExecutionError> {
        if self.executions.len() >= self.config.replay.max_execution_reports {
            return Err(ExecutionError::ReportLimit);
        }
        if order.quantity == 0 {
            return Err(ExecutionError::InvalidQuantity);
        }
        if order.side == Side::Sell
            && self.positions.get(&order.instrument).copied().unwrap_or(0) < order.quantity
        {
            return Err(ExecutionError::InsufficientPosition);
        }
        let (bids, asks) = self
            .liquidity
            .get(&order.instrument)
            .ok_or(ExecutionError::UnknownInstrument)?;
        let levels = if order.side == Side::Buy { asks } else { bids };
        let mut remaining = order.quantity;
        let mut fills = Vec::new();
        let mut notional = Decimal::new(0, 0).map_err(|_| ExecutionError::Overflow)?;
        let mut fees = Decimal::new(0, 0).map_err(|_| ExecutionError::Overflow)?;
        let mut impact_total = Decimal::new(0, 0).map_err(|_| ExecutionError::Overflow)?;
        let prices: Vec<_> = if order.side == Side::Buy {
            levels.keys().copied().collect()
        } else {
            levels.keys().rev().copied().collect()
        };
        for price in prices {
            if remaining == 0 {
                break;
            }
            if price.coefficient == 0 {
                continue;
            }
            let available = if order.side == Side::Buy {
                self.liquidity.get(&order.instrument).unwrap().1.get(&price)
            } else {
                self.liquidity.get(&order.instrument).unwrap().0.get(&price)
            }
            .copied()
            .unwrap_or(0);
            let quantity = remaining.min(available);
            if quantity == 0 {
                continue;
            }
            let value = price
                .checked_mul_u64(quantity)
                .map_err(|_| ExecutionError::Overflow)?;
            let fee = value
                .checked_mul(self.config.replay.fee_schedule.rate)
                .map_err(|_| ExecutionError::Overflow)?;
            let impact = self
                .config
                .replay
                .impact
                .per_unit
                .checked_mul_u64(quantity)
                .map_err(|_| ExecutionError::Overflow)?;
            notional = notional
                .checked_add(value)
                .map_err(|_| ExecutionError::Overflow)?;
            fees = fees
                .checked_add(fee)
                .map_err(|_| ExecutionError::Overflow)?;
            impact_total = impact_total
                .checked_add(impact)
                .map_err(|_| ExecutionError::Overflow)?;
            fills.push(Fill {
                price,
                quantity,
                fee,
                impact,
            });
            remaining -= quantity;
        }
        let total = notional
            .checked_add(fees)
            .map_err(|_| ExecutionError::Overflow)?;
        let new_cash = if order.side == Side::Buy {
            self.cash
                .checked_sub(total)
                .map_err(|_| ExecutionError::Overflow)?
        } else {
            self.cash
                .checked_add(
                    notional
                        .checked_sub(fees)
                        .map_err(|_| ExecutionError::Overflow)?,
                )
                .map_err(|_| ExecutionError::Overflow)?
        };
        if order.side == Side::Buy && new_cash.coefficient < 0 {
            return Err(ExecutionError::InsufficientCash);
        }
        let filled = order.quantity - remaining;
        let old_position = self.positions.get(&order.instrument).copied().unwrap_or(0);
        let new_position = if order.side == Side::Buy {
            old_position
                .checked_add(filled)
                .ok_or(ExecutionError::Overflow)?
        } else {
            old_position - filled
        };
        if new_position > self.config.replay.max_position {
            return Err(ExecutionError::PositionLimit);
        }
        let vwap = if remaining < order.quantity {
            Some(
                notional
                    .checked_div(
                        Decimal::new((order.quantity - remaining) as i128, 0)
                            .map_err(|_| ExecutionError::Overflow)?,
                        12,
                    )
                    .map_err(|_| ExecutionError::Overflow)?,
            )
        } else {
            None
        };
        if let Some((bids, asks)) = self.liquidity.get_mut(&order.instrument) {
            for fill in &fills {
                let book = if order.side == Side::Buy {
                    &mut *asks
                } else {
                    &mut *bids
                };
                let rem = book.get(&fill.price).copied().unwrap_or(0) - fill.quantity;
                if rem == 0 {
                    book.remove(&fill.price);
                } else {
                    book.insert(fill.price, rem);
                }
            }
        }
        self.cash = new_cash;
        let position = self.positions.entry(order.instrument).or_default();
        *position = new_position;
        let report = ExecutionReport {
            fills,
            vwap,
            remainder: remaining,
            fees,
            impact_proxy: impact_total,
        };
        self.executions.push(report.clone());
        Ok(report)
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
    fn apply_event(&mut self, event: OrderEvent) -> Result<bool, RunError> {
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
        if event.price.scale > MAX_DECIMAL_SCALE
            || event
                .trade_price
                .is_some_and(|p| p.scale > MAX_DECIMAL_SCALE)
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
    fn observe(&mut self) {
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
                let _ = self.submit_market_order(order);
            }
        }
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
                self.observe();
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
mod tests {
    use super::*;
    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }
    #[allow(clippy::too_many_arguments)]
    fn event(
        sequence: u64,
        instrument: &str,
        side: Side,
        id: u64,
        action: OrderAction,
        price: &str,
        volume: u64,
        trade: Option<u64>,
    ) -> OrderEvent {
        OrderEvent {
            sequence: EventSeq(sequence),
            instrument: InstrumentId(instrument.into()),
            side,
            timestamp: Timestamp {
                raw: "100000000000".into(),
                micros_since_midnight: 36_000_000_000,
            },
            order_id: OrderId(id),
            action,
            price: dec(price),
            volume,
            trade_id: trade.map(TradeId),
            trade_price: trade.map(|_| dec(price)),
        }
    }
    fn config(cash: &str) -> BacktestConfig {
        BacktestConfig {
            instruments: vec![InstrumentConfig {
                id: InstrumentId("X".into()),
                price_scale: 2,
                quantity_scale: 0,
            }],
            starting_cash_rub: dec(cash),
            replay: ReplayConfig {
                pending_trade_pair_limit: 8,
                completed_trade_pair_limit: 1_000_000,
                max_execution_reports: DEFAULT_MAX_EXECUTION_REPORTS,
                max_position: DEFAULT_MAX_POSITION,
                observation: ObservationBoundary::EachRecord,
                fee_schedule: FeeSchedule { rate: dec("0.01") },
                impact: ImpactModel { per_unit: dec("0") },
            },
            strategies: vec![],
        }
    }
    #[test]
    fn strategy_and_engine_are_send() {
        fn assert_send<T: Send>() {}

        assert_send::<Box<dyn RustStrategy>>();
        assert_send::<BacktestEngine>();
    }
    struct Source(Vec<OrderEvent>);
    impl EventSource for Source {
        fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError> {
            if self.0.is_empty() {
                Ok(None)
            } else {
                Ok(Some(self.0.remove(0)))
            }
        }
    }
    #[test]
    fn decimal_is_exact_and_checked() {
        assert_eq!(dec("1.2300").to_string(), "1.23");
        assert_eq!(
            dec("0.1").checked_add(dec("0.2")).unwrap().to_string(),
            "0.3"
        );
        assert_eq!(dec("0.9").cmp(&dec("1")), std::cmp::Ordering::Less);
        assert!(Decimal::new(i128::MAX, 0)
            .unwrap()
            .checked_mul(Decimal::new(10, 0).unwrap())
            .is_err());
        assert!(Decimal::new(1, MAX_DECIMAL_SCALE + 1).is_err());
        assert!(Decimal::try_new(1, MAX_DECIMAL_SCALE + 1).is_err());
        assert!(format!("1.{}", "0".repeat(MAX_DECIMAL_SCALE as usize + 1))
            .parse::<Decimal>()
            .is_err());
        assert_eq!(
            dec("0.0").cmp(&Decimal::new(0, 0).unwrap()),
            std::cmp::Ordering::Equal
        );
    }
    #[test]
    fn paired_trade_is_applied_once_before_observation() {
        let mut engine = BacktestEngine::new(config("1000")).unwrap();
        let events = vec![
            event(1, "X", Side::Buy, 1, OrderAction::Add, "10", 5, None),
            event(2, "X", Side::Sell, 2, OrderAction::Add, "11", 5, None),
            event(3, "X", Side::Buy, 1, OrderAction::Trade, "10", 2, Some(7)),
            event(4, "X", Side::Sell, 2, OrderAction::Trade, "11", 2, Some(7)),
        ];
        let mut events = events;
        events[3].trade_price = Some(dec("10"));
        let report = engine.run(Source(events)).unwrap();
        assert_eq!(report.event_count, 4);
        let snapshot = engine.snapshot(&InstrumentId("X".into())).unwrap();
        assert_eq!(snapshot.bids[0].visible, 3);
        assert_eq!(snapshot.asks[0].visible, 3);
    }
    #[test]
    fn cancel_removes_remaining_quantity_and_unknown_updates_fail() {
        let mut book = Book::default();
        book.apply(&event(1, "X", Side::Buy, 9, OrderAction::Add, "2", 4, None))
            .unwrap();
        book.apply(&event(
            2,
            "X",
            Side::Buy,
            9,
            OrderAction::Cancel,
            "2",
            4,
            None,
        ))
        .unwrap();
        assert!(book.bids.is_empty());
        assert_eq!(
            book.apply(&event(
                3,
                "X",
                Side::Buy,
                99,
                OrderAction::Cancel,
                "2",
                1,
                None
            )),
            Err(BookError::UnknownOrder)
        );
    }
    #[test]
    fn execution_consumes_depth_and_accounts_for_fees() {
        let mut engine = BacktestEngine::new(config("100")).unwrap();
        engine
            .apply_event(event(
                1,
                "X",
                Side::Sell,
                1,
                OrderAction::Add,
                "10",
                2,
                None,
            ))
            .unwrap();
        let first = engine
            .submit_market_order(MarketOrder {
                instrument: InstrumentId("X".into()),
                side: Side::Buy,
                quantity: 3,
            })
            .unwrap();
        assert_eq!(first.fills[0].quantity, 2);
        assert_eq!(first.vwap, Some(dec("10")));
        assert_eq!(first.remainder, 1);
        assert_eq!(first.fees, dec("0.2"));
        assert_eq!(engine.cash, dec("79.8"));
        let second = engine
            .submit_market_order(MarketOrder {
                instrument: InstrumentId("X".into()),
                side: Side::Buy,
                quantity: 1,
            })
            .unwrap();
        assert!(second.fills.is_empty());
        assert_eq!(second.remainder, 1);
    }
    #[test]
    fn unrelated_price_change_does_not_restore_consumed_depth() {
        let mut engine = BacktestEngine::new(config("1000")).unwrap();
        engine
            .apply_event(event(
                1,
                "X",
                Side::Sell,
                1,
                OrderAction::Add,
                "10",
                1,
                None,
            ))
            .unwrap();
        engine
            .apply_event(event(
                2,
                "X",
                Side::Sell,
                2,
                OrderAction::Add,
                "11",
                1,
                None,
            ))
            .unwrap();
        let buy = MarketOrder {
            instrument: InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 1,
        };
        engine.submit_market_order(buy.clone()).unwrap();
        engine
            .apply_event(event(
                3,
                "X",
                Side::Sell,
                3,
                OrderAction::Add,
                "11",
                1,
                None,
            ))
            .unwrap();
        let next = engine.submit_market_order(buy).unwrap();
        assert_eq!(next.fills[0].price, dec("11"));
    }
    #[test]
    fn completed_pair_boundary_waits_for_pair() {
        let mut cfg = config("1000");
        cfg.replay.observation = ObservationBoundary::CompletedTradePair;
        cfg.strategies.push(StrategySpec {
            kind: "once_after_events".into(),
            after_events: 1,
            instrument: InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 1,
        });
        let report = BacktestEngine::new(cfg)
            .unwrap()
            .run(Source(vec![event(
                1,
                "X",
                Side::Sell,
                1,
                OrderAction::Add,
                "10",
                1,
                None,
            )]))
            .unwrap();
        assert!(report.executions.is_empty());
    }
    #[test]
    fn pending_pair_on_one_instrument_blocks_observation_and_fill_on_another() {
        let mut cfg = config("1000");
        cfg.instruments.push(InstrumentConfig {
            id: InstrumentId("Y".into()),
            price_scale: 2,
            quantity_scale: 0,
        });
        cfg.replay.observation = ObservationBoundary::CompletedTradePair;
        cfg.strategies.push(StrategySpec {
            kind: "once_after_events".into(),
            after_events: 1,
            instrument: InstrumentId("Y".into()),
            side: Side::Buy,
            quantity: 1,
        });
        let events = vec![
            event(1, "Y", Side::Sell, 10, OrderAction::Add, "10", 1, None),
            event(2, "X", Side::Buy, 1, OrderAction::Add, "9", 1, None),
            event(3, "X", Side::Sell, 2, OrderAction::Add, "9", 1, None),
            event(4, "X", Side::Buy, 1, OrderAction::Trade, "9", 1, Some(7)),
            event(5, "X", Side::Sell, 2, OrderAction::Trade, "9", 1, Some(7)),
        ];
        let report = BacktestEngine::new(cfg)
            .unwrap()
            .run(Source(events))
            .unwrap();
        assert_eq!(report.executions.len(), 1);
        assert_eq!(report.executions[0].fills[0].price, dec("10"));
    }
    #[test]
    fn completed_trade_limit_is_lifetime_bound_separate_from_pending_limit() {
        let mut cfg = config("1000");
        cfg.replay.pending_trade_pair_limit = 2;
        cfg.replay.completed_trade_pair_limit = 1;
        let mut engine = BacktestEngine::new(cfg).unwrap();
        let mut events = vec![
            event(1, "X", Side::Buy, 1, OrderAction::Add, "10", 3, None),
            event(2, "X", Side::Sell, 2, OrderAction::Add, "10", 3, None),
            event(3, "X", Side::Buy, 1, OrderAction::Trade, "10", 1, Some(7)),
            event(4, "X", Side::Sell, 2, OrderAction::Trade, "10", 1, Some(7)),
            event(5, "X", Side::Buy, 1, OrderAction::Trade, "10", 1, Some(8)),
            event(6, "X", Side::Sell, 2, OrderAction::Trade, "10", 1, Some(8)),
        ];
        events[3].trade_price = Some(dec("10"));
        events[4].trade_price = Some(dec("10"));
        events[5].trade_price = Some(dec("10"));
        let rejected = events.pop().unwrap();
        for event in events {
            engine.apply_event(event).unwrap();
        }
        let before = engine.snapshot(&InstrumentId("X".into())).unwrap();
        assert_eq!(engine.apply_event(rejected), Err(RunError::SeenTradeLimit));
        assert_eq!(engine.snapshot(&InstrumentId("X".into())).unwrap(), before);
    }
    #[test]
    fn sell_orders_cannot_create_unbacked_cash() {
        let mut engine = BacktestEngine::new(config("1000")).unwrap();
        engine
            .apply_event(event(1, "X", Side::Buy, 1, OrderAction::Add, "9", 2, None))
            .unwrap();
        engine
            .apply_event(event(
                2,
                "X",
                Side::Sell,
                2,
                OrderAction::Add,
                "10",
                1,
                None,
            ))
            .unwrap();
        let buy = MarketOrder {
            instrument: InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 1,
        };
        engine.submit_market_order(buy).unwrap();
        let sell = MarketOrder {
            instrument: InstrumentId("X".into()),
            side: Side::Sell,
            quantity: 2,
        };
        assert_eq!(
            engine.submit_market_order(sell),
            Err(ExecutionError::InsufficientPosition)
        );
    }
    #[test]
    fn partial_sell_reduces_position_only_by_filled_quantity() {
        let mut engine = BacktestEngine::new(config("1000")).unwrap();
        engine
            .apply_event(event(1, "X", Side::Buy, 1, OrderAction::Add, "9", 1, None))
            .unwrap();
        engine
            .apply_event(event(
                2,
                "X",
                Side::Sell,
                2,
                OrderAction::Add,
                "10",
                2,
                None,
            ))
            .unwrap();
        engine
            .submit_market_order(MarketOrder {
                instrument: InstrumentId("X".into()),
                side: Side::Buy,
                quantity: 2,
            })
            .unwrap();
        assert_eq!(engine.positions.get(&InstrumentId("X".into())), Some(&2));
        let report = engine
            .submit_market_order(MarketOrder {
                instrument: InstrumentId("X".into()),
                side: Side::Sell,
                quantity: 2,
            })
            .unwrap();
        assert_eq!(report.remainder, 1);
        assert_eq!(engine.positions.get(&InstrumentId("X".into())), Some(&1));
    }
    #[test]
    fn failed_execution_does_not_consume_depth_or_cash() {
        let mut engine = BacktestEngine::new(config("1")).unwrap();
        engine
            .apply_event(event(
                1,
                "X",
                Side::Sell,
                1,
                OrderAction::Add,
                "10",
                2,
                None,
            ))
            .unwrap();
        let before = engine.snapshot(&InstrumentId("X".into())).unwrap();
        let cash = engine.cash;
        assert_eq!(
            engine.submit_market_order(MarketOrder {
                instrument: InstrumentId("X".into()),
                side: Side::Buy,
                quantity: 1
            }),
            Err(ExecutionError::InsufficientCash)
        );
        assert_eq!(engine.snapshot(&InstrumentId("X".into())).unwrap(), before);
        assert_eq!(engine.cash, cash);
    }
    #[test]
    fn configured_result_and_position_limits_fail_without_side_effects() {
        let mut cfg = config("1000");
        cfg.replay.max_execution_reports = 1;
        cfg.replay.max_position = 1;
        let mut engine = BacktestEngine::new(cfg).unwrap();
        engine
            .apply_event(event(
                1,
                "X",
                Side::Sell,
                1,
                OrderAction::Add,
                "10",
                2,
                None,
            ))
            .unwrap();
        let buy = MarketOrder {
            instrument: InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 2,
        };
        assert_eq!(
            engine.submit_market_order(buy.clone()),
            Err(ExecutionError::PositionLimit)
        );
        assert_eq!(engine.cash, dec("1000"));
        assert_eq!(
            engine.snapshot(&InstrumentId("X".into())).unwrap().asks[0].visible,
            2
        );
        let first = engine
            .submit_market_order(MarketOrder {
                quantity: 1,
                ..buy.clone()
            })
            .unwrap();
        assert_eq!(first.remainder, 0);
        assert_eq!(
            engine.submit_market_order(MarketOrder { quantity: 1, ..buy }),
            Err(ExecutionError::ReportLimit)
        );
    }
}
