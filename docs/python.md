# Python usage

Install the `backteste-rs` wheel and import `backteste_rs`. Check `backteste_rs.__version__` to identify the native build. The [type stub](../backteste_rs.pyi) lists the supported classes and parameters.

## Offline execution

```python
from pathlib import Path
from tempfile import TemporaryDirectory
import backteste_rs as bt

with TemporaryDirectory() as root:
    source = Path(root) / "OrderLog20240229.csv"
    source.write_text(
        "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"
        "1,SBER,S,100000000,1,1,100,2,,\n",
        encoding="utf-8",
    )
    config = bt.BacktestConfig(
        [("SBER", 2, 0)], "1000",
        observation="each_record",
        strategies=[bt.Strategy("once_after_events", 1, "SBER", "buy", 1)],
    )
    engine = bt.BacktestEngine(config)
    result = engine.run(source)
    assert result.final_cash_rub == "900"
    quote = engine.quote_market_order(bt.MarketOrder("SBER", "buy", 3))
    assert quote.executed_volume == 2 and quote.remainder == 1
```

The example buys one unit and then quotes against the same historical depth. A quote leaves both cash and the book unchanged. `submit_market_order` and `submit_ioc_limit` book paper fills. Risk rejections appear in reports by default. Set `fail_on_rejection=True` to abort replay on a strategy risk rejection.

For streaming studies, use [two dated archives](../examples/two_days.py). The feature API accepts a Python callback that adds Arrow columns after native observations. Strategies use Rust inputs only. For a separate matching scenario, see [alternative histories](alternative-history.md).

## Current MOEX ISS metadata

Call the setup helper explicitly when network access is appropriate. This example contacts the MOEX ISS service.

```python
import backteste_rs as bt

current = bt.IssInstrumentMetadata.fetch("stock", "shares", "TQBR", "SBER")
print(current.source_url, current.retrieved_at, current.currency, current.minimum_tick)
config = bt.BacktestConfig([("SBER", 2, 0)], "10000", iss_metadata=[current])
assert config.iss_metadata[0].security == "SBER"
```

The helper requests one security on one board with a ten-second socket timeout and a one-MiB response limit. It identifies columns by name and requires exactly one matching `SECID` and `BOARDID`. The lot, minimum tick, decimal precision and currency must be valid. The timestamp is expressed in Unix seconds.

The configuration keeps a read-only copy of each snapshot. Record provenance separately when retaining a study. The helper never runs during replay and never changes the configured scales, fees, trading rules or raw historical quantities. Obtain date-effective reference data before applying current terms to earlier sessions.

## Error handling

An invalid argument or metadata field raises `ValueError`. Python-to-Rust conversion can raise `TypeError` or `OverflowError` before validation. A transport or replay failure raises `RuntimeError`. Use a fresh engine after any failed run. Python can run unrelated work during native replay. Concurrent mutation of one engine is rejected.
