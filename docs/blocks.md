# Composing native strategies

The library supplies market state, calculations, scheduling, execution and accounting. Put application-specific strategies, statistical models, portfolio policies, parameters and broker adapters in a separate crate. Implement `NativeStrategy` there and register it with `BacktestEngine::add_strategy`. Engines that own their own dispatch loop can use `IncrementalReplay`, `L2Book`, `Ledger` and the pure functions directly.

## Time-weighted execution

`TwapSchedule::new(start_micros, end_micros, slices, quantity, lot_size)` takes exchange microseconds since midnight and a parent in units. `slice_at(micros)` is a stateless lookup. For each of N equal windows it allocates the difference between consecutive cumulative targets `floor(total_lots × k / N)`. Every child has at least one lot. A full schedule allocates precisely the parent quantity. An uneven duration is divided at the first whole microsecond at or beyond each boundary.

`TwapCursor::take` releases a given slice at most once. Use one cursor per parent and symbol, with a monotonically increasing session key. Call it only after deciding a quote is eligible. Persist the cursor alongside the order decision if dispatch survives a process restart. A separate execution report is required to determine how many units actually traded.

`Twap` is a small example that composes the cursor with a market order or an inclusive IOC price limit. It acts on the first eligible update to its own instrument within each window. It skips locked, crossed, one-sided and unmarketable quotes. A new trade pair must be reconciled before any decision. With the default observation boundary a window with no completed trades may be skipped. Use `each_record` for finer scheduling.

```python
plan = bt.Strategy.twap(
    "SBER", "buy", 100, start="100000000", end="110000000",
    slices=6, lot_size=10, limit_price="311.50",
)
cfg = bt.BacktestConfig(
    [("SBER", 2, 0)], "50000", observation="each_record", strategies=[plan]
)
```

Input times use the [MOEX timestamp format](moex-format.md). The window includes the start and excludes the end. Use `end="240000000"` or `end="240000000000"` to include the last microsecond before midnight. The start and all event timestamps must fall inside the day. Missed windows, rejected children and unfilled quantities expire. A pause in observations cannot trigger a burst of catch-up trades. For example, with 70 units, a lot of 10 and three windows, the requests are 20, 20 and 30 units. If the second window is missed and the first fills only 11, a complete last child brings the total executed to 41 units.

The parent applies to the **first input session** only. Explicit `repeat_daily=True` starts a new parent on each subsequent date. Cash and holdings still carry. Orders can remain partially filled, and risk checks can reject the full requested amount. Inspect `orders` for `quantity`, `executed_volume`, `vwap` and, in portfolio mode, `remainder` and `rejection`. There is no timer, closing auction, liquidity forecast or completion guarantee.

## Combining blocks in Rust

Run [the snapshot example](../crates/core/examples/twap.rs) with `cargo run --locked -p backteste-rs-core --example twap`. A 70-unit buy with a limit of 101 sees just 10 eligible units in its first window, no observations in its second window and 20 eligible units in its third. The example verifies 30 units at a VWAP of 100 without changing either side of the book.

| Block | Contract |
| --- | --- |
| `date_from_ymd` and `parse_session_date` | Validate a numeric ledger key or a fixed-width YYYYMMDD label without consulting the host clock. |
| `Observation` | Borrows all books and the pre-decision portfolio. `updated` identifies the row releasing the observation and `session` counts input sessions from one. |
| `NativeStrategy::decide` | Returns at most one market or IOC request. All strategies decide before the first paper execution. |
| `NativeStrategy::on_execution` | Receives its own request and a borrowed fill report or error in registration order. Never called for manual orders. |
| `Book::quotes` | Read best-first price and visible volume without looking up order counts. Zero-price entries remain in the ledger. |
| `DepthSignals::from_levels` | Compute top of book, cumulative volumes and imbalance from validated best-first depth. A single level on each side supports L1. |
| `sweep_levels` | Iterate executable units without allocation on a validated opposite side. Select asks for a buy and bids for a sell. Stops at the inclusive limit, requested quantity or last observed level. |
| `depth_ratio((bid_units, ask_units))` | Same decimal calculation on nonnegative volume sums from a snapshot or L3. A missing side has no ratio. |
| `protective_limit(side, reference, fraction, tick)` | Rounds towards a trusted positive reference. Returns an error when the allowed interval contains no valid tick. The caller checks quote freshness and marketability. |
| `quote` | Sweeps the displayed book without altering it. There is no assumption about hidden volume. |
| `FeatureCalculator` | Ingests individual ledger updates and exports samples at the safe boundary. Python batch callbacks are downstream consumers. |

The included event trigger and depth threshold demonstrate the interface. The latter is a simple transition between three bands. No trading performance is implied. A strategy relying on simultaneous updates across symbols must check the relevant books at the barrier. A single `updated` identifier does not enumerate every change inside a paired trade.
