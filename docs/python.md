# Python Usage

The package import is `backteste_rs`. The wheel distribution name is `backteste-rs`. The binding uses PyO3 and releases the GIL during `BacktestEngine.run`.

## Configuration

```python
from backteste_rs import BacktestConfig, BacktestEngine, MarketOrder, Strategy

config = BacktestConfig(
    instruments=[("SBER", 2, 0)],
    starting_cash_rub="10000",
    fee_rate="0.01",
    impact_per_unit="0.2",
    pending_trade_pair_limit=100_000,
    completed_trade_pair_limit=1_000_000,
    max_execution_reports=1_000_000,
    max_position=1_000_000_000,
    observation="completed_trade_pair",
    strategies=[],
)
engine = BacktestEngine(config)
```

`instruments` is a non-empty sequence of `(name, price_scale, quantity_scale)` tuples. Names must be non-empty and unique. Each scale is at most 38. Decimal fields are strings. The positive defaults are shown in the signature in [backteste_rs.pyi](../backteste_rs.pyi).

## Offline synthetic execution

The public Python API does not construct an in-memory book. Use a small temporary MOEX CSV file to create the book, then submit an order. This example uses only local data and no ISS request:

```python
from pathlib import Path
from tempfile import TemporaryDirectory

from backteste_rs import BacktestConfig, BacktestEngine, MarketOrder

csv = """NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE
1,SBER,S,100000000000,1,1,100,5,,
2,SBER,S,100000000001,2,1,101,7,,
"""

with TemporaryDirectory() as directory:
    path = Path(directory) / "synthetic.csv"
    path.write_text(csv, encoding="ascii")
    config = BacktestConfig([("SBER", 2, 0)], "10000")
    engine = BacktestEngine(config)
    replay = engine.run(str(path))
    report = engine.submit_market_order(MarketOrder("SBER", "buy", 12))
    assert replay.event_count == 2
    assert report.remainder == 0
    assert [fill.quantity for fill in report.fills] == [5, 7]
    assert report.vwap == "100.583333333333"
```

`run` requires a path to a valid ten-column MOEX file. `RunReport` exposes `executions`, `final_cash_rub`, and `event_count`. `ExecutionReport` exposes `fills`, optional `vwap`, `remainder`, `fees`, and `impact_proxy`. Each `Fill` exposes string `price`, integer `quantity`, string `fee`, and string `impact`.

## Strategies

```python
strategy = Strategy("once_after_events", 2, "SBER", "buy", 3)
config = BacktestConfig([("SBER", 2, 0)], "10000", strategies=[strategy])
```

The threshold and quantity must be positive. The kind must be `once_after_events`. The strategy instrument must be configured. It submits once when the observed event count reaches the threshold. Observation can be `each_record` or `completed_trade_pair`.

## ISS metadata

`IssInstrumentMetadata.fetch(engine, market, board, security)` retrieves current `LOTSIZE`, `DECIMALS`, `MINSTEP`, and `CURRENCYID` values. It records `retrieved_at` and `source_url`. Identifier segments must be non-empty URL-safe values. The call is network-dependent and is not performed during import or CSV replay. Current ISS values do not prove historical terms, historical volume units, fees, impact, or an opening book for `OrderLog20200218.txt`.

## Errors and clean validation

Invalid constructor values raise `ValueError`, including bad sides, zero quantities, invalid decimals, duplicate instruments, invalid scales, unknown strategy instruments, and zero caps. File, feed, book, pairing, and execution failures from `run` raise `RuntimeError` with the Rust error classification. A failed engine is poisoned; construct a new one.

For wheel evidence, follow [release.md](release.md) and install one selected wheel into a clean environment. The test suite mocks ISS responses and must not require network access.