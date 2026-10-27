# Rust API

The public root exports are implemented in `backteste-rs-core`. The provider-neutral API is separate from the MOEX adapter.

## Core surfaces

| Surface | Implemented role |
| --- | --- |
| `Decimal` | Checked base-10 value with coefficient and scale accessors |
| `EventSource` | Streaming provider boundary returning `OrderEvent` values |
| `BacktestEngine::new` | Validate configuration and initialize state |
| `BacktestEngine::run` | Consume an `EventSource` and return `RunReport` |
| `BacktestEngine::snapshot` | Read a book snapshot for one instrument |
| `BacktestEngine::submit_market_order` | Execute one deterministic market order |
| `RustStrategy` | Receive immutable context and return market orders |
| `StrategyFactory::build` | Build the implemented strategy from `StrategySpec` |
| `MoexEventSource` | Parse the ten-column MOEX CSV from a path or reader |

`BacktestConfig` contains instrument scales, starting RUB cash, `ReplayConfig`, and Rust strategy specifications. `ReplayConfig` contains pair limits, observation boundary, fee rate, impact per unit, report limit, and position limit. `InstrumentConfig.quantity_scale` is configuration metadata; the current execution quantity is an integer `u64` and is not lot-converted.

## Strategy extension

Implement `RustStrategy` when the strategy needs Rust-native state:

```rust
impl RustStrategy for MyStrategy {
    fn on_observation(&mut self, context: &StrategyContext) -> StrategyDecision {
        // Return validated MarketOrder values derived from this context.
        StrategyDecision { market_orders: Vec::new() }
    }
}
```

The trait requires `Send`. The engine calls it only at the configured observation boundary. The current factory accepts only `kind == "once_after_events"` with a positive quantity. Python can select that typed strategy. It cannot provide a Python callback for every event.

## Errors

Configuration errors cover empty or duplicate instruments, invalid scales, invalid observation names, invalid decimals, zero caps, invalid strategy values, and metadata for an unknown instrument. Replay errors include feed, book, timestamp, invalid trade, unmatched trade, completed-pair limit, execution, and poisoned-engine failures. Execution errors include unknown instrument, invalid quantity, insufficient cash, insufficient position, overflow, report limit, and position limit.

## Provider contract

An `EventSource` must preserve source order and return `None` only at end of input. The MOEX implementation validates the exact header, row-dependent trade fields, time ranges, positive volumes, and exact decimal fields. It assigns sequence from physical data rows. It does not infer an opening snapshot or reconcile trades; the core performs pairing and book mutation.

See [core.md](core.md) and [moex-parser.md](moex-parser.md) for module details. The source files are [core/lib.rs](../crates/core/src/lib.rs), [engine.rs](../crates/core/src/engine.rs), [strategy.rs](../crates/core/src/strategy.rs), and [execution.rs](../crates/core/src/execution.rs).