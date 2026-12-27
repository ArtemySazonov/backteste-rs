# Paper quotes and alternative histories

All trading in this package is offline. Nothing sends orders to an exchange. Choose the API by the state you want to change.

| Operation | Changes the paper account | Changes book liquidity | Output |
| --- | --- | --- | --- |
| `quote_market_order` | No | No | One independent estimate |
| `BacktestConfig(..., quote_only=True)` | No | No | VWAP and executed volume per request |
| Default paper backtest | Yes | No | VWAP, executed volume, fees, cash, positions and P&L |
| `AlternativeHistory.submit` | No | Yes, in the separate scenario | Replayable order log |

## Inspect one moment

```python
import backteste_rs as bt

paths = ["data/2020.zip"]
instruments = [("SBER", 2, 0)]
date, cutoff = "20200218", "101500000000"

engine = bt.BacktestEngine(bt.BacktestConfig(instruments, "1000000"))
count = engine.load_until(paths, date, cutoff)
book = engine.snapshot("SBER", depth=5)
estimate = engine.quote_market_order(bt.MarketOrder("SBER", "buy", 100))
print(count, estimate.vwap, estimate.executed_volume)
```

Use a fresh engine. The date selects one trading day. The time is the MOEX clock in HHMMSSmmm or HHMMSSffffff format, with no timezone conversion. All records at the cutoff are included in source order. The loader stops at the first later timestamp, assuming nondecreasing session times. A cutoff that splits a trade pair raises an error. For ZIP inputs the remaining bytes are drained to verify integrity. Only the selected prefix updates the book. Loading does not run strategies or execute paper orders.

A quote sweeps visible opposite prices even when the account could not afford the trade. A request exceeding the book returns the available quantity. Without a fill the VWAP is `None` and the executed volume is zero. Quotes never debit cash, accrue fees, check inventory or reserve depth. The default `submit_market_order` and `submit_ioc_limit` retain the account checks and never deplete depth.

For independent estimates throughout a session, use the same Rust strategies with `quote_only=True`. The archive orders dataset includes sequence, time, symbol, order ID, side, requested quantity, limit price, executed volume and VWAP. No fills, equity or positions datasets are created in this mode. The report's cash stays at the configured initial value. Imbalance strategies can quote both sides without holding inventory.

## Rematch later orders on a changed book

```python
path = "results/what-if.parquet"
with bt.AlternativeHistory(
    paths, date, cutoff, instruments, path, replay_future=True
) as scenario:
    scenario.submit_many([
        bt.OrderCommand.market("101500000001", "SBER", "buy", 900001, 50),
        bt.OrderCommand.limit("101500000002", "SBER", "sell", 900002, 20, "350.25"),
    ])
    scenario.advance_to("101600000000")
    print(scenario.snapshot("SBER", depth=5).asks)

print(scenario.event_count, scenario.skipped_cancels)

result = bt.BacktestEngine(bt.BacktestConfig(instruments, "1000000")).run(path)
print(result.event_count)
```

With `replay_future=True`, Rust merges the rest of the selected day with your commands. `submit` and `submit_many` first process source records through each command's timestamp. Historical rows win ties in physical file order. Tied commands follow in submission order. Use `advance_to(time)` to inspect an inclusive point without placing an order. Times must be nondecreasing across all instruments, including advances that emit no rows. Each call returns the total number of rows it emitted. Use batches to reduce Python calls.

The original log is validated independently through the end of the session. A historical add after the cutoff becomes an incoming order on the changed book. Zero price means market. A historical cancellation removes the entire current remainder, which may be larger or smaller than the original. If that order is gone or its ID was reused by a command, the cancellation is counted in `skipped_cancels` and emits no row. A conflicting add for a still-live ID is an error. Choose a separate ID range for your commands.

Original trades after the cutoff are checked on the source ledger only. The matcher computes fresh pairs from the incoming orders. For instance, if your buy clears the ask at 100, a later historical market buy may fill at 102, fill partially or find no liquidity. A genuine source overfill, malformed cancellation or incomplete trade pair still aborts publication. A successful `finish()` or context exit processes the rest of the day and leaves `event_count` and `skipped_cancels` available.

The default `replay_future=False` replaces everything after the cutoff with your commands alone. In this mode `advance_to` is unavailable. Neither mode allows a paper strategy to send orders to the matcher.

### Matching assumptions

- Use an unused live order ID within the instrument and side. New market and limit orders emit an add record. Market orders have a zero order price.
- The offline matcher takes the best opposite price first. At a given price it fills the earliest visible add first, including its partially filled remainder. Timestamp ties use source arrival sequence. A match emits two trade rows, resting order first, with the same trade ID, size and resting price. Generated trade IDs increase from the highest historical trade ID for that instrument.
- Unfilled limit quantity rests in the queue. An unfilled market remainder emits a cancellation. A command such as `bt.OrderCommand.cancel("101500000003", "SBER", "sell", 900002)` requires a live order and cancels its actual remaining quantity.
- Only positive-price orders provide liquidity. Choose a cutoff outside auctions with no pending market orders or crossed prices. Only new adds initiate matches. Two orders already present at the cutoff do not automatically cross, even if they traded later in the source. Hidden quantity, latency, incomplete opening state and participant reactions cannot be inferred. FIFO is a scenario assumption.

### When a command commits

The matcher plans the entire price-time sweep and reserves sequence and trade IDs before publishing a row. It validates the incoming order, every maker and taker leg, and any cancellation against one staged book. Resting orders and cancellations take the single-row path. The book, FIFO priority, counters and clock advance together after the sink accepts every row.

A Rust callback can receive a valid prefix of a command before reporting a write failure. Buffer or stage those rows until the call succeeds. A sink failure makes the matcher unavailable and the caller must discard that staged output. The Parquet writer does this for the whole scenario. A later invalid order cannot leave a published prefix.

## Store and replay

A successful context exit closes and publishes the Zstandard-compressed Parquet file. Without a context manager, call `finish()` to publish and obtain the total row count, or `abort()` to discard it. Use a new destination. Invalid commands, output errors and uncaught exceptions discard staged output. An empty history cannot be published. A forced process termination may leave a temporary file.

The ten MOEX columns use a dense, one-based `NO` for selected rows, 12-digit `TIME`, exact price strings and integer quantities. Additional columns record `session_date`, `cutoff_micros` and `origin`. The prefix is `historical` for exchange logs or `inherited` for a previous Parquet scenario. The initiating order determines the origin of all its output rows, including both trade legs. Explicit commands produce `generated` rows and later source orders produce `rematched` rows. Only configured instruments are included.

Read the log with `pyarrow.parquet.read_table(path)`, replay it via `run(path)`, or pass it to `run_archives`, `load_until`, `calculate_features` or another `AlternativeHistory`. Use one version per date in a multi-day run. The ordinary fills and orders datasets describe hypothetical account activity and cannot serve as full L3 history inputs.

Run [the complete example](../examples/alternative_history.py) with `python examples/alternative_history.py`. It demonstrates two four-unit paper fills at VWAP 101 and a separate scenario where a later historical buy trades at 102 and leaves one unit.
