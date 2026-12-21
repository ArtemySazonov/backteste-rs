# Paper quotes and alternative histories

All trading in this package is offline. Nothing sends orders to an exchange. Choose the API by the state you want to change.

| Operation | Changes the paper account | Changes book liquidity | Output |
| --- | --- | --- | --- |
| `quote_market_order` | No | No | One independent estimate |
| `BacktestConfig(..., quote_only=True)` | No | No | VWAP and executed volume per request |
| Default paper backtest | Yes | No | Executions, fees, positions and P&L |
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

## Generate a replacement future

```python
path = "results/what-if.parquet"
with bt.AlternativeHistory(paths, date, cutoff, instruments, path) as scenario:
    scenario.submit_many([
        bt.OrderCommand.market("101500000001", "SBER", "buy", 900001, 50),
        bt.OrderCommand.limit("101500000002", "SBER", "sell", 900002, 20, "350.25"),
    ])
    print(scenario.event_count, scenario.snapshot("SBER").sequence)

result = bt.BacktestEngine(bt.BacktestConfig(instruments, "1000000")).run(path)
print(result.event_count)
```

Only explicit commands drive the future after the cutoff. The original future is omitted because it could reference orders already filled or cancelled in the scenario. Paper strategies cannot create scenario commands. Each call to `submit` or `submit_many` returns the number of emitted rows. Use batches to amortize the Python call. Times must be nondecreasing across all instruments. Commands at the cutoff follow all source rows with that timestamp.

- Use an unused live order ID within the instrument and side. New market and limit orders emit an add record. Market orders have a zero order price.
- The offline matcher takes the best opposite price first. At a given price it fills the earliest visible add first, including its partially filled remainder. Timestamp ties use source arrival sequence. A match emits two trade rows, resting order first, with the same trade ID, size and resting price. Generated trade IDs increase from the highest historical trade ID for that instrument.
- Unfilled limit quantity rests in the queue. An unfilled market remainder emits a cancellation. A command such as `bt.OrderCommand.cancel("101500000003", "SBER", "sell", 900002)` requires a live order and cancels its actual remaining quantity.
- Only positive-price orders provide liquidity. Existing crossed prices, incomplete opening state, hidden quantity, auction rules, latency and reactions of other participants cannot be inferred. FIFO is a scenario assumption.

## Store and replay

A successful context exit closes and publishes the Zstandard-compressed Parquet file. Without a context manager, call `finish()` to publish and obtain the total row count, or `abort()` to discard it. Use a new destination. Invalid commands, output errors and uncaught exceptions discard staged output. An empty history cannot be published. A forced process termination may leave a temporary file.

The ten MOEX columns use a dense, one-based `NO` for selected rows, 12-digit `TIME`, exact price strings and integer quantities. Additional columns record `session_date`, `cutoff_micros` and `origin`. The prefix is `historical` for exchange logs or `inherited` for a previous Parquet scenario. New rows are `generated`. Only configured instruments are included.

Read the log with `pyarrow.parquet.read_table(path)`, replay it via `run(path)`, or pass it to `run_archives`, `load_until`, `calculate_features` or another `AlternativeHistory`. Use one version per date in a multi-day run. The ordinary fills and orders datasets describe hypothetical account activity and cannot serve as full L3 history inputs.

Run [the complete example](../examples/alternative_history.py) with `python examples/alternative_history.py`. It demonstrates an unchanged four-unit paper quote at VWAP 101 and a separate matched scenario with only two units left at 102.
