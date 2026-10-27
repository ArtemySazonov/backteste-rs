# Architecture and Replay

## Ownership

```mermaid
flowchart LR
    CSV[MOEX CSV] --> Adapter[backteste-rs-moex\nMoexEventSource]
    Adapter --> Events[core events\nEventSource and OrderEvent]
    Events --> Engine[BacktestEngine\nordering, pairing, books]
    Engine --> Strategy[RustStrategy\nobservation and decisions]
    Engine --> Execution[market execution\nshadow liquidity and ledger]
    Execution --> Report[RunReport and ExecutionReport]
    Python[PyO3 backteste_rs] --> Engine
    ISS[Current MOEX ISS] -. setup metadata only .-> Python
```

`crates/moex` validates the ten-column header and streams one `OrderEvent` per physical data row. `crates/core` owns exact decimals, books, pairing, replay state, strategies, execution, limits, and reports. `crates/python` converts Python values at the binding boundary and releases the GIL during `BacktestEngine.run`. The ISS helper is separate from CSV parsing and replay.

## Event lifecycle

```mermaid
sequenceDiagram
    participant S as EventSource
    participant E as BacktestEngine
    participant P as Pending pairs
    participant B as Instrument books
    participant T as Strategy
    S->>E: next_event()
    E->>E: validate increasing EventSeq
    E->>P: store or complete (instrument, trade_id)
    E->>B: apply add, cancel, or trade update
    E->>E: enforce global pending-pair barrier
    E->>T: observe at configured boundary
    T-->>E: ordered MarketOrder values
    E->>E: sweep private liquidity and update ledger
    E-->>S: continue or return error
```

The adapter assigns `EventSeq` from physical data-row order. It does not reorder by `NO` or `TIME`. The core rejects a timestamp that decreases from the previous event; equal timestamps are allowed. Sequence values must still increase. Instrument and order identity remain scoped as defined by the source contract.

## Trade pairing and observation

Trade rows pair by `(instrument, trade_id)`. A valid pair has opposite sides, equal volume, and equal trade price. A pending pair consumes the configured `pending_trade_pair_limit`. End of input with pending pairs returns `RunError::UnmatchedTrade`. Completed keys remain in memory for the run and consume `completed_trade_pair_limit`; the engine does not evict them.

The default observation boundary is `CompletedTradePair`. `EachRecord` observes after each valid non-trade record and after a completed pair. Neither boundary observes while any pair is pending, even for another instrument. This is a global barrier. It can delay observations, but it prevents a strategy from seeing a partially applied pair or a later cross-instrument state.

Strategies read only the current `StrategyContext`: books, cash, positions, and event count. They cannot read future rows. A strategy decision is executed in returned order. A failed execution poisons the engine. Earlier state is not rolled back, so create a new engine and replay from the required starting state after a failed run.

## Startup and source limits

Replay from file start creates a book from observed rows, not a verified opening snapshot. `BookCompleteness::UnknownStartup` is therefore valid for the initial state. The source does not define session resets, auction semantics, queue priority, date rollover, or historical completeness. The bundled log fails strict quantity replay at the documented NVTK overfill. Do not relax the check or call that file a successful full replay.

See [core.md](core.md), [moex-format.md](moex-format.md), and [moex-parser.md](moex-parser.md) for the canonical contracts.