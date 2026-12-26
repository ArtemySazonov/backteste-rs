# Engine architecture and simulation rules

## Components

| Crate | Responsibility |
| --- | --- |
| backteste-rs-core | Decimal math, typed events, order books, replay, execution, portfolio, native strategies and feature calculators |
| backteste-rs-moex | Session discovery and streaming MOEX parsing |
| backteste-rs-storage | Multi-day orchestration, bounded Arrow batches and transactional Parquet output |
| backteste-rs-python | PyO3 classes, validation, GIL management and optional Arrow transforms |

Implement `EventSource` to supply a new feed. The provider owns decoding and assigns increasing physical record sequences. The core has no Python, CSV or Parquet dependency. Use `BacktestEngine::run_session` with a `ResultSink` for streamed results or `storage::pipeline::run_archives` for the dated MOEX workflow. A failed sink aborts replay. The storage layer stages files in the destination's parent and renames the directory only after all tables and the summary finish. A hard process kill can leave a hidden staging directory.

## L3 book and observation boundaries

`OrderBook::apply` updates a single historical order. Each instrument has a hash map keyed by side and order ID, ordered price maps and per-level counts. Adds, trades and cancels update aggregate depth in logarithmic time in the number of price levels. A cancel must match the remaining quantity. Both trade and cancel rows must reference the original order price. Zero-price historical orders are tracked and appear in snapshots, but cannot supply liquidity or set quotes. Opening completeness remains `UnknownStartup`.

The replay engine handles trades by (instrument, trade ID). It checks side, quantity and trade price and reserves a completed-ID slot before accepting a first leg. Ledger changes follow physical row order. No strategy, feature row, external order or snapshot can observe a partially reconciled pair. An unfinished pair at EOF aborts the day. Decreasing intraday time or non-increasing sequence also fails. Timestamp ties preserve input order.

The default `completed_trade_pair` strategy boundary fires when a pair closes and no other pair is open. `each_record` also fires after standalone adds and cancels. Records behind a pending pair coalesce at the next safe observation. Each strategy sees the same pre-order portfolio. Orders execute in registration order. A strategy may issue one market or IOC request per observation via `NativeStrategy::decide`. Register it with `add_strategy`. The borrowed `Observation` avoids copying books. Python only instantiates native strategies.

- `once_after_events` fires on the first eligible observation at or beyond the selected record count. Both legs count. Set `limit_price` for an inclusive IOC limit.
- `imbalance` compares the top-N signed depth ratio with a positive decimal threshold. It buys once on entry into the positive band and sells up to held inventory on entry into the negative band. Neutral observations rearm the signal. Missing sides do not trigger trades. The band persists across days.

## Execution and accounting

Market orders walk opposite-side prices in priority order. IOC buys stop above the limit, IOC sells below. Unfilled units expire immediately. Each paper order borrows the same historical book until a market event changes it. Executed volume is the sum of its fills. Multiple paper orders can therefore report more combined volume than the visible quantity. The [separate scenario matcher](alternative-history.md) can consume liquidity and create a replayable replacement history.

With portfolio accounting enabled, the account is long-only. Sell requests require the full requested inventory. Buys must cover the actual fill value plus fees and satisfy position limits. Failed orders preserve cash, inventory and depth. Risk rejections appear in orders with a reason. An accepted request with no eligible liquidity counts as an execution with full remainder and no fills. Arithmetic or report-limit failures stop the run.

Cash uses checked base-10 arithmetic with up to 38 fractional digits. Fees equal executed notional times the configured rate. Impact fields remain zero for compatibility. A nonzero impact configuration is rejected. Cost basis includes buy fees, and realized proceeds deduct sell fees. Partial sales prorate the open basis and carry any rounding residue until liquidation. VWAP, average cost, prorated sale basis, returns, drawdown and imbalance truncate toward zero at 12 fractional places. Turnover sums unsigned executed notional. Equity is marked at the latest completed historical trade, carried across days. Before the first trade, the opening simulated order's last fill sets the fallback mark until the position closes. Maximum drawdown is a positive fraction of peak equity. Return uses initial cash and is zero for an unfunded account.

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
