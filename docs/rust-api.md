# Rust API

Generate the signatures for your checkout with `cargo doc --workspace --locked --no-deps`. The workspace uses the same release number for core, MOEX, storage and Python.

| Interface | Responsibility |
| --- | --- |
| [EventSource](../crates/core/src/lib.rs) | Decode the next physical event or surface a feed error |
| [Book](../crates/core/src/orderbook.rs) | Track individual orders and aggregated depth on the selected backend |
| [BacktestEngine](../crates/core/src/backtest.rs) | Coordinate validation, strategy observations, executions and sessions |
| [NativeStrategy](../crates/core/src/strategies.rs) | Decide from a borrowed view and receive the result of the strategy's own request |
| [ResultSink](../crates/core/src/backtest.rs) | Stream execution, position, feature and equity rows |
| [ArchiveJob](../crates/storage/src/pipeline.rs) | Configure dated inputs and an output directory |
| [HistoryBranch](../crates/core/src/branch.rs) | Maintain source and rematched scenario states |

## Atomic book updates

Use `apply` for one event or `apply_batch` for an ordered group of dependent edits. This example groups cancellation and replacement so a bad replacement leaves the resting order intact.

```rust
use backteste_rs_core::{Book, BookError, EventSeq, OrderAction, OrderEvent};

fn replace(
    book: &mut Book,
    resting: &OrderEvent,
    replacement: OrderEvent,
) -> Result<(), BookError> {
    let next = book.sequence().0.checked_add(1).ok_or(BookError::Overflow)?;
    let remaining = book
        .remaining(resting.side, resting.order_id)
        .ok_or(BookError::UnknownOrder)?;
    let cancel = OrderEvent {
        sequence: EventSeq(next),
        timestamp: replacement.timestamp.clone(),
        action: OrderAction::Cancel,
        volume: remaining,
        ..resting.clone()
    };
    book.apply_batch(&[cancel, replacement])
}
```

Pass the original add as `resting`. The cancellation uses the remaining size after any partial fills. The replacement needs a sequence strictly after the cancellation. If its validation fails, the original order keeps its quantity and the sequence stays unchanged. See [the executable examples](../crates/core/tests/ring/atomic.rs) for cancellation, ID reuse and rollback. Use [incremental replay](incremental.md) for the cross-instrument trade-pair barrier.

## Extending the core

Implement `EventSource` to feed ordered data. Give each data row an increasing `EventSeq`, respect the session clock and scope IDs by instrument. The [MOEX reader](../crates/moex/src/lib.rs) shows the required trade fields. Errors from the source abort the run.

For a new strategy, implement `NativeStrategy::decide` and install the object with `add_strategy`. All strategies see the same observation before any execution. Use `on_execution` for fill-aware state. The original factory interface remains available for a one-shot event trigger. The [TWAP example](../crates/core/examples/twap.rs) demonstrates composable scheduling and order limits.

Use `run` for bounded in-memory results, `run_session` with a sink for successive days and `run_archives` in the storage pipeline for streamed files. Inspect `rejections()` when using the default risk policy. Call `set_fail_on_rejection(true)` before replay if a rejected strategy request invalidates the entire study.

The separate [incremental API](incremental.md) exposes the L2 and L3 books, clocks, instrument terms and multi-currency ledger to downstream Rust applications.
