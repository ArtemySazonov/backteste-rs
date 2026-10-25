use crate::{BookSnapshot, Decimal, InstrumentId, Side};
use std::collections::HashMap;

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
