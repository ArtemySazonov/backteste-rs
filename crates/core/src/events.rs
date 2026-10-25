use crate::Decimal;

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
