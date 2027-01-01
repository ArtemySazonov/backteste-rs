# Rust API

Generate the signatures for your checkout with `cargo doc --workspace --locked --no-deps`. The workspace uses the same release number for core, MOEX, storage and Python.

| Interface | Responsibility |
| --- | --- |
| [EventSource](../crates/core/src/lib.rs) | Decode the next physical event or surface a feed error |
| [Book](../crates/core/src/orderbook.rs) | Track individual orders and aggregated depth on the selected backend |
| [BacktestEngine](../crates/core/src/backtest.rs) | Coordinate validation, strategy observations, executions and sessions |
| [NativeStrategy](../crates/core/src/strategies.rs) | Decide from a borrowed view and receive the result of the strategy's own request |
| [straml::Strategy](straml.md) | Compile a strategy with named arguments for replay or direct quote evaluation |
| [ResultSink](../crates/core/src/backtest.rs) | Stream execution, position, feature and equity rows |
| [ArchiveJob](../crates/storage/src/pipeline.rs) | Configure dated inputs and an output directory |
| [HistoryBranch](../crates/core/src/branch.rs) | Maintain source and rematched scenario states |

## Extending the core

Implement `EventSource` to feed ordered data. Give each data row an increasing `EventSeq`, respect the session clock and scope IDs by instrument. The [MOEX reader](../crates/moex/src/lib.rs) shows the required trade fields. Errors from the source abort the run.

For a new strategy, implement `NativeStrategy::decide` and install the object with `add_strategy`. All strategies see the same observation before any execution. Use `on_execution` for fill-aware state. The original factory interface remains available for a one-shot event trigger. The [TWAP example](../crates/core/examples/twap.rs) demonstrates composable scheduling and order limits.

Use `run` for bounded in-memory results, `run_session` with a sink for successive days and `run_archives` in the storage pipeline for streamed files. Inspect `rejections()` when using the default risk policy. Call `set_fail_on_rejection(true)` before replay if a rejected strategy request invalidates the entire study.

The separate [incremental API](incremental.md) exposes the L2 and L3 books, clocks, instrument terms and multi-currency ledger to downstream Rust applications.
