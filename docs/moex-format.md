# MOEX Full Order Log: Verified Format Contract

## Source scope

This contract covers the equity and currency market, Full Orders Log (type A), in `OrderLog20200218.txt`. It does not cover the derivatives schema in the bundled specification. The bundled product sheet describes the full order book as historical order-life data distributed as CSV. The bundled format specification defines the fields below. No exchange matching, priority, session, or delivery guarantees beyond those statements are assumed.

## CSV columns

The observed header is `NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE`.

| Field | Source meaning | Contract handling |
| --- | --- | --- |
| `NO` | Integer record number | Parse as an integer. Preserve source row order. The source does not promise global uniqueness or continuity. |
| `SECCODE` | Instrument code | Parse as an opaque string. Book and order identifiers are scoped by instrument. |
| `BUYSELL` | `B` buy, `S` sell | Parse to side; reject other values. |
| `TIME` | `HHMMSSZZZXXX` since March 2016; `HHMMSSZZZ` before March 2016 | Preserve raw digits and parse time-of-day plus fractional second. The last three digits in the 12-digit form extend milliseconds to microseconds. The file has no date field; date comes from its external dataset identity, not this value. |
| `ORDERNO` | Integer order number | Parse as integer. Scope by instrument. Do not assume that it is globally unique. |
| `ACTION` | `0` cancel, `1` add, `2` trade | Apply only the documented event meaning. |
| `PRICE` | Order price | Parse exact decimal text, never binary floating point. A zero price denotes a market order per the specification. |
| `VOLUME` | Action-dependent integer quantity | On add: visible order quantity. On cancel: remaining visible quantity. On trade: executed quantity. Keep as integer units; no multiplier or lot conversion is specified here. |
| `TRADENO` | Trade number, populated for trades | Optional integer; present only for action 2 in the documented schema. |
| `TRADEPRICE` | Trade price, populated for trades | Optional exact decimal; present only for action 2 in the documented schema. |

Blank trailing CSV fields are expected for non-trade rows. In the source sample, trade records appear as two action-2 rows with the same `TRADENO`, one for each side/order, and the same `TRADEPRICE`. Treat these as two order-ledger updates for one trade, not two separate executions for cash accounting. Pair by `(SECCODE, TRADENO)` and validate compatible price and quantity. The specification does not state whether pairs are always adjacent, unique forever, or complete in every dataset. Streaming pairing must therefore use a bounded pending map, reject conflicting duplicates, and report unmatched records at end of input; define a configurable cap and fail rather than silently evicting a pending pair.

## Replay and book rules

Read rows in physical file order. `NO` and `TIME` are data fields, not permission to reorder events. The sample includes many equal timestamps and action rows whose `NO` values are not consecutive within a multi-instrument subsequence. The core rejects a decreasing `TIME` value and accepts equal timestamps; source order remains the deterministic tie-break for equal times. The sources do not state a clock domain, date rollover encoding, or whether records can arrive late. A replay must not claim exchange chronology beyond the file.

Maintain a separate visible order book per `SECCODE`, keyed by side and `ORDERNO`. Action 1 inserts the specified visible quantity. Action 0 removes the order; its `VOLUME` is the remaining visible quantity, not the amount canceled. Action 2 reduces the referenced order by the trade quantity in `VOLUME`; a paired opposite-side record describes the other order in the same trade. Reject unknown-order updates, overfills, conflicting repeated adds, invalid side, negative quantity, and malformed trade pairs unless a later approved policy says otherwise. Do not infer hidden quantity, queue priority, partial-fill rules beyond these observed updates, or auction behavior.

The sources provide no reliable startup snapshot or reset marker. Replay from a file start can build only the state implied by rows observed from that start; its initial state is unknown unless the dataset supplies and validates a complete opening state. Auction, pre-open, halt, market-session, and cross-session semantics are not specified. The engine must expose these limitations and must not label an inferred state as a verified exchange book.

## Deterministic observation and simulation policy

For each input row, the provider first validates and applies its historical event. The default observation boundary is `CompletedTradePair`. No strategy observes any instrument while any trade pair is pending. After a pair completes and no other pair remains pending, apply both book updates before observation. This global barrier is intentionally conservative: it prevents cross-instrument lookahead but can delay observation while an unrelated pair is pending. `EachRecord` also uses the global pending-pair barrier. Preserve raw row-level updates in source order. No strategy decision may use later source rows, future timestamps, or a partially applied trade pair. The pending-pair map has a positive configurable cap and fails rather than evicting entries.

Historical depth is immutable with respect to simulated strategy orders. Simulated market orders sweep a private, consumable liquidity view initialized from currently visible opposite-side depth. Record each fill, exact-decimal VWAP, unfilled remainder, fee, and impact proxy. A consumed level is not available for another simulated order until a subsequent historical event changes that level; do not repeatedly reuse unchanged historical liquidity. This is a simulator policy, not a claim about exchange matching. Fee schedules, impact formula, price tick, lot size, and instrument currency metadata require explicit configuration; they are not supplied by these PDFs or this sample. Multi-instrument positions share one RUB cash ledger as a requested product rule; conversion and non-RUB settlement are out of scope until configured.

## Current provider-neutral Rust API

These names and semantics describe the implemented provider-neutral API. Keep parsing, replay, book, execution, and strategy evaluation in Rust. Python configures and reads the engine through PyO3; no per-event Python callback is permitted.

```rust
pub struct InstrumentId(pub String);
pub struct OrderId(pub u64);
pub struct TradeId(pub u64);
pub struct EventSeq(pub u64);
pub struct Timestamp { pub raw: String, pub micros_since_midnight: u64 }
pub struct Decimal { pub coefficient: i128, pub scale: u32 }
pub enum Side { Buy, Sell }
pub enum OrderAction { Add, Cancel, Trade }
pub struct OrderEvent {
    pub sequence: EventSeq, pub instrument: InstrumentId, pub side: Side,
    pub timestamp: Timestamp, pub order_id: OrderId, pub action: OrderAction,
    pub price: Decimal, pub volume: u64,
    pub trade_id: Option<TradeId>, pub trade_price: Option<Decimal>,
}
pub struct Level { pub price: Decimal, pub visible: u64 }
pub struct BookSnapshot { pub instrument: InstrumentId, pub sequence: EventSeq,
    pub bids: Vec<Level>, pub asks: Vec<Level>, pub completeness: BookCompleteness }
pub enum BookCompleteness { FromFileStart, UnknownStartup }
pub struct ReplayConfig { pub pending_trade_pair_limit: usize,
    pub observation: ObservationBoundary, pub fee_schedule: FeeSchedule,
    pub impact: ImpactModel }
pub enum ObservationBoundary { EachRecord, CompletedTradePair }
pub struct Fill { pub price: Decimal, pub quantity: u64, pub fee: Decimal,
    pub impact: Decimal }
pub struct ExecutionReport { pub fills: Vec<Fill>, pub vwap: Option<Decimal>,
    pub remainder: u64, pub fees: Decimal, pub impact_proxy: Decimal }
pub struct MarketOrder { pub instrument: InstrumentId, pub side: Side,
    pub quantity: u64 }
pub struct StrategySpec { /* Rust-native strategy kind and typed parameters */ }
pub struct StrategyContext { /* immutable portfolio and book observations */ }
pub struct StrategyDecision { pub market_orders: Vec<MarketOrder> }
pub trait RustStrategy {
    fn on_observation(&mut self, context: &StrategyContext) -> StrategyDecision;
}
pub struct StrategyFactory;
impl StrategyFactory {
    pub fn build(spec: StrategySpec) -> Result<Box<dyn RustStrategy>, ConfigError>;
}
pub struct RunReport { pub executions: Vec<ExecutionReport>,
    pub final_cash_rub: Decimal }
pub struct InstrumentConfig { pub id: InstrumentId, pub price_scale: u32,
    pub quantity_scale: u32 }
pub struct BacktestConfig { pub instruments: Vec<InstrumentConfig>,
    pub starting_cash_rub: Decimal, pub replay: ReplayConfig,
    pub strategies: Vec<StrategySpec> }
pub trait EventSource { fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError>; }
pub struct BacktestEngine;
impl BacktestEngine {
    pub fn new(config: BacktestConfig) -> Result<Self, ConfigError>;
    pub fn run<S: EventSource>(&mut self, source: S) -> Result<RunReport, RunError>;
    pub fn snapshot(&self, instrument: &InstrumentId) -> Option<BookSnapshot>;
    pub fn submit_market_order(&mut self, order: MarketOrder)
        -> Result<ExecutionReport, ExecutionError>;
}
```

`Decimal` must implement checked exact arithmetic and canonical normalization. Its textual parser preserves decimal meaning; no implicit conversion through `f32` or `f64` is allowed. `price_scale` and `quantity_scale` are explicit configured scales, not inferred from sampled prices. The CSV adapter is a streaming `EventSource`; memory use is bounded by live book state, configured strategy state, and the pending trade-pair cap, not file length. PyO3 exposes `BacktestConfig`, `StrategySpec`, `BacktestEngine` and `RunReport` through a maturin-built Python import named `backteste_rs`, distributed as `backteste-rs`. Rust-native strategies are selected and parameterized in Python; this does not compile arbitrary Python code.

`StrategyFactory` maps typed strategy specifications to Rust implementations. The engine calls each Rust strategy only at the configured observation boundary, then executes its returned `MarketOrder` values against consumable simulated depth. It returns each `ExecutionReport` in the `RunReport`; `submit_market_order` is the lower-level deterministic execution entry point for Rust callers. The PyO3 surface must expose `MarketOrder`, `ExecutionReport`, `Fill`, and nested `RunReport.executions` values so Python callers can submit orders and inspect VWAP, remainder, fees, and impact. Python may select strategy kinds and values, but it does not provide an event callback.

## Verification evidence and limits

- `full-orderbook.pdf`: one page; product description says historical order-life data and millisecond precision.
- `specifikacija-formata-dannyh.pdf`: four pages; equity/currency type-A field definitions, action meanings, time precision note, zero-price market-order note, and sample rows. The same PDF separately defines different derivatives fields; those fields are excluded here.
- `OrderLog20200218.txt`: header matches the ten fields above; 3,407,275 data rows; streaming action counts are 1,685,293 adds, 1,310,342 cancels, and 411,640 trade rows. Sampled trade pairs share `TRADENO` and `TRADEPRICE` across opposite-side orders. File timestamps are 12 digits, including `100000000000` at the beginning and `111836874372` at the end.
- Extracted both PDFs with macOS PDFKit (`swift -e ...`); inspected the first 30 rows, selected trade/cancel samples, final 8 rows, and a streaming action-count pass. No Python package or external extractor was installed.

The bundled documents do not establish tick size, lot size, currency per instrument, fee or impact model, complete startup state, trade-pair completeness/adjacency, exchange sequencing guarantees, market hours, auction behavior, or clock/date semantics. Require explicit configuration or report these as unknown. Full exchange matching and generative adversarial network (GAN) simulation are deferred.

## Current MOEX ISS metadata

The Python API can fetch current metadata from
`/iss/engines/{engine}/markets/{market}/boards/{board}/securities/{security}.json?iss.meta=off`.
The caller must select all four identifiers. The parser locates `SECID`,
`BOARDID`, `LOTSIZE`, `DECIMALS`, `MINSTEP`, and `CURRENCYID` by the names in
the JSON `columns` array. It rejects missing fields, missing or ambiguous
matching rows, invalid lot sizes or ticks, and empty currency values.

The result records the source URL and retrieval time. ISS values describe
current terms only; they do not validate historical terms for
`OrderLog20200218.txt`. `LOTSIZE` does not define the historical `VOLUME` unit,
so the adapter does not transform volume. Attaching metadata to
`BacktestConfig` does not alter its configured price or quantity scales.
Historical use requires reviewed overrides. Fees, impact, initial book state,
trade pairing, auction behavior, and exchange guarantees remain outside this
metadata response. The request has a 10-second timeout and occurs only when
the fetch method is called, never during import or replay.