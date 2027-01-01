# Engine architecture and simulation rules

## Components

| Crate | Responsibility |
| --- | --- |
| backteste-rs-core | Decimal math, typed events, order books, replay, execution, portfolio, native strategies and feature calculators |
| backteste-rs-moex | Session discovery and streaming MOEX parsing |
| backteste-rs-storage | Multi-day orchestration, bounded Arrow batches and transactional Parquet output |
| backteste-rs-python | PyO3 classes, validation, GIL management and optional Arrow transforms |

Implement `EventSource` to supply a new feed. The provider owns decoding and assigns increasing physical record sequences. The core has no Python, CSV or Parquet dependency. Use `BacktestEngine::run_session` with a `ResultSink` for streamed results or `storage::pipeline::run_archives` for the dated MOEX workflow. A failed sink aborts replay. The storage layer stages files in the destination's parent and renames the directory only after all tables and the summary finish. A hard process kill can leave a hidden staging directory.

## L3 storage

Ordered trees are the default. Use a ring when many updates concentrate on a narrow grid. Both implementations retain the complete book. The highest bid, lowest ask, depth, order counts and simulator quotes use the same price priority. Branch matching also retains its original FIFO queues.

```rust
use backteste_rs_core::{Book, OrderBookBackend, ReplayConfig};

let backend = OrderBookBackend::Ring { capacity: 1024, price_scale: 2 };
let book = Book::with_backend(backend).unwrap();
let replay = ReplayConfig { book_backend: backend, ..ReplayConfig::default() };
assert_eq!(book.backend(), replay.book_backend);
```

Pass `replay` to the historical, incremental, feature or history branch constructor. Daily resets preserve the selection. For Python, use `ring_capacity` and optionally `ring_price_scale` on `BacktestConfig`, `FeatureConfig` for standalone feature export, or `AlternativeHistory`. In a combined run the backtest configuration owns the book. Python defaults the grid to the largest configured instrument scale. Omitting both options selects trees.

- Each side has `capacity` circular slots, one per price increment of `10^(-price_scale)`. The grid scale is between 0 and 38. Capacity can be as small as one. A bitmap locates occupied slots across wraparound. Inside the window, resident quantities update by direct indexing.
- A better price rotates the window. Only displaced levels move into an ordered overflow map. Even a gap of billions of ticks visits at most one window of bitmap words, plus the displaced levels. Distant prices, values between grid points and decimals too wide for an integer tick coordinate keep their original exact prices in overflow. A displaced level can stay there until its last order leaves. Sorted reads merge both stores lazily.
- Capacity limits the dense allocation. Across one replay, `capacity × number of instruments` cannot exceed 1,048,576 per side, checked before allocation. On 64-bit Linux, 1,024 slots on each side reserve about 96 KiB per instrument, plus bitmaps, sparse levels and the common order index. Continuation can retain three books per instrument. The separate `max_live_orders` limit still rejects an excess add explicitly.
- Benchmark both choices on representative data. A wide or highly fragmented book can spend more time managing sparse prices than it saves on indexed updates. [Benchmark guide](../benchmarks/README.md) and [differential tests](../crates/core/tests/ring.rs).

## L3 book and observation boundaries

`OrderBook::apply` updates a single historical order. Each instrument has a hash map keyed by side and order ID, a selectable price index and per-level counts. A cancel must match the remaining quantity. Both trade and cancel rows must reference the original order price. Zero-price historical orders are tracked and appear in snapshots, but cannot supply liquidity or set quotes. Opening completeness remains `UnknownStartup`.

The replay engine handles trades by (instrument, trade ID). It checks side, quantity and trade price and reserves a completed-ID slot before accepting a first leg. Ledger changes follow physical row order. No strategy, feature row, external order or snapshot can observe a partially reconciled pair. An unfinished pair at EOF aborts the day. Decreasing intraday time or non-increasing sequence also fails. Timestamp ties preserve input order.

Inspect `trade_price_anomalies` before using historical marks or P&L. Each completed trade pair counts once if it executes above a positive bid or below a positive ask. A zero-priced order supplies no bound. Price improvement is valid. The default counts anomalies and retains the reported price because auction and other venue exceptions need independent validation. The count appears on the Python report and engine, in each archive source and its summary, and on Rust `RunStats` and `IncrementalReplay`. Set `reject_trade_price_anomalies=True` on `BacktestConfig`, standalone `FeatureConfig` or `AlternativeHistory` for feeds where positive limits must hold. Rust callers can set the same field on `ReplayConfig`. Strict mode fails before the price becomes a mark or a strategy observation.

The default `completed_trade_pair` strategy boundary fires when a pair closes and no other pair is open. `each_record` also fires after standalone adds and cancels. Records behind a pending pair coalesce at the next safe observation. Each strategy sees the same pre-order portfolio. Orders execute in registration order. A strategy may issue one market or IOC request per observation via `NativeStrategy::decide`. Register it with `add_strategy`. The borrowed `Observation` avoids copying books. Python only instantiates native strategies.

- `once_after_events` fires on the first eligible observation at or beyond the selected record count. Both legs count. Set `limit_price` for an inclusive IOC limit.
- `imbalance` compares the top-N signed depth ratio with a positive decimal threshold. It buys once on entry into the positive band and sells up to held inventory on entry into the negative band. Neutral observations rearm the signal. Missing sides do not trigger trades. The band persists across days.

## Execution and accounting

Market orders walk opposite-side prices in priority order. IOC buys stop above the limit, IOC sells below. Unfilled units expire immediately. Each paper order borrows the same historical book until a market event changes it. Executed volume is the sum of its fills. Multiple paper orders can therefore report more combined volume than the visible quantity. The [separate scenario matcher](alternative-history.md) can consume liquidity and create a replayable replacement history.

With portfolio accounting enabled, the account is long-only. Sell requests require the full requested inventory. Buys must cover the actual fill value plus fees and satisfy position limits. Failed orders preserve cash, inventory and depth. Risk rejections normally appear in orders with a reason. Configure [strict rejection handling](execution.md#risk-and-errors) before replay to abort instead. An accepted request with no eligible liquidity counts as an execution with full remainder and no fills. Arithmetic or report-limit failures stop the run.

Cash uses checked base-10 arithmetic with up to 38 fractional digits. Fees equal executed notional times the configured rate. Impact fields remain zero for compatibility. A nonzero impact configuration is rejected. Cost basis includes buy fees, and realized proceeds deduct sell fees. Partial sales prorate the open basis with a wide numerator and carry any rounding residue until liquidation. Only the final rounded amount must fit the decimal representation. VWAP, average cost, prorated sale basis, returns, drawdown and imbalance truncate toward zero at 12 fractional places. Turnover sums unsigned executed notional. Equity is marked at the latest completed historical trade, carried across days. Before the first trade, the opening simulated order's last fill sets the fallback mark until the position closes. Maximum drawdown is a positive fraction of peak equity. Return uses initial cash and is zero for an unfunded account.

## Alternative histories

`storage::alternative::AlternativeHistory::continuing` streams the selected day once. A Rust worker keeps the reader open across Python calls and passes selected events in batches of at most 1,024 rows through a two-batch queue. Each inclusive time window retains the first later record for the next call. Publication waits for a successful reader exit, including ZIP size and checksum checks. Abort disconnects the queue before joining the reader.

At the cutoff, `HistoryBranch` keeps a separate copy of the validated source ledger. The original and scenario ledgers each enforce the configured live-order and trade-pair limits. The matcher indexes scenario orders by price and arrival sequence. A source order that loses its ID to an explicit replacement is tracked until the original order closes, so its cancellation cannot target the replacement. Only the original ledger sees source trade legs after the cutoff. The scenario ledger validates the new trade pairs as they are written. See the [matching rules and examples](alternative-history.md).

## Features

Each instrument has fresh counters each day. After the global barrier clears, changed instruments sample in first-touch order. Sampling is independent of strategy cadence. `every=N` selects observation N, 2N and so on. An optional `interval_micros` additionally requires that much time since the last emitted row. There is no interpolation. Implement `FeatureCalculator` and call `run_session_with` for custom native calculations.

| Selection | Definition |
| --- | --- |
| top_of_book | best_bid, best_ask, bid_size, ask_size, also selectable individually |
| depth | bid_depth and ask_depth summed over up to N tradable price levels per side |
| spread, midprice | Ask minus bid and their arithmetic mean |
| microprice | Ask weighted by bid size plus bid weighted by ask size, divided by total quoted size |
| imbalance | (bid_depth − ask_depth) / (bid_depth + ask_depth) |
| order_flow | Cumulative bid additions minus ask additions, with reverse signs for removals |
| trade_volume | Cumulative matched quantity, counted once per completed pair |

Two-sided calculations return null when a side is missing. Empty depth is zero. Strategy imbalance uses decimal arithmetic. Only exported analytical columns use floating point.

## State limits

Defaults are 5,000,000 live orders across instruments, 100,000 pending trades and 1,000,000 reserved or completed trade IDs per day. Entries are never silently evicted. The default position limit is 1,000,000,000 units per instrument. Plain replay retains at most 1,000,000 order outcomes. Archive runs stream results with bounded buffers and rotate files to limit retained row-group metadata. Batch sizes range from 1 to 1,048,576. Python callbacks can retain their own memory.

## Historical acceptance

The earlier investigation of OrderLog20200218.txt found an overfill at physical line 58,214 (NO 58213). NVTK sell order 57752 was added for 100 and traded for 4. Trade 3097383901 reported 996 against 96 remaining. The source contract gives no verified explanation. Strict replay stops and reports the discrepancy. The test fixture isolates this sequence without redistributing the original data.
