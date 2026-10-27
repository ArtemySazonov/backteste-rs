# backteste-rs

`backteste-rs` is a Rust order-log replay engine with a Python API. Rust parses
and replays the MOEX equity/currency Full Orders Log (type A). Python selects
Rust-native strategies and reads exact-decimal reports. Python callbacks do
not run for individual events.

The distribution name is `backteste-rs`. Import it as `backteste_rs`. The
public classes are `Strategy`, `BacktestConfig`, `IssInstrumentMetadata`, `MarketOrder`,
`BacktestEngine`, `Fill`, `ExecutionReport`, and `RunReport`.

## Install and run
See [the documentation package](docs/README.md) for architecture, execution, API, Python, and operations guides.


Build and install the extension in the active Python environment with maturin:

```sh
python -m pip install maturin
maturin develop
```

Run this complete example after installation. It uses a synthetic two-row CSV
and does not claim to reconstruct a complete exchange opening book.

```python
import backteste_rs
from pathlib import Path
from tempfile import TemporaryDirectory

with TemporaryDirectory() as directory:
    sample = Path(directory) / "sample.csv"
    sample.write_text(
        "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n"
        "1,SBER,S,100000000000,10,1,100,2,,\n"
        "2,SBER,B,100000000001,11,1,99,2,,\n",
        encoding="utf-8",
    )
    strategy = backteste_rs.Strategy("once_after_events", 1, "SBER", "buy", 1)
    config = backteste_rs.BacktestConfig(
        [("SBER", 2, 0)],
        "1000000",
        observation="each_record",
        strategies=[strategy],
    )
    report = backteste_rs.BacktestEngine(config).run(str(sample))
    assert len(report.executions) == 1
    execution = report.executions[0]
    assert len(execution.fills) == 1
    assert execution.vwap == "100"
    assert report.final_cash_rub == "999900"
    print(len(execution.fills), execution.vwap, report.final_cash_rub)
```

The bundled `OrderLog20200218.txt` is 177 MB and contains 307 symbols. Full
replay is not validated. Strict replay rejects physical CSV line 58,214
(`NO=58213`): the NVTK sell-side trade quantity exceeds the tracked order
remainder. The source contract does not explain this mismatch. Do not bypass
the overfill check or use the SBER-only example against that file. Filtered
replay is unsupported unless selected rows preserve required source order and
state. Filtering does not establish a complete opening book. No replay,
memory, or runtime result is claimed for future 1 TB workloads.

All exact decimal values passed to and returned from the API are decimal
strings. Do not pass binary floating-point values. `BacktestConfig` accepts
positive limits for pending pairs, completed pair identifiers, execution
reports, and positions. `completed_trade_pair_limit` defaults to 1,000,000.
`MarketOrder` and `submit_market_order` provide direct simulated order
submission. Reports expose fills, VWAP, remainder, fees, and impact proxy.
`BacktestEngine.run` releases the Python Global Interpreter Lock while Rust
reads and replays the file. A failed strategy-generated market order fails the
run. The engine is then poisoned and cannot resume; create a new engine and
replay from the required starting state.

## Current instrument metadata

Call `IssInstrumentMetadata.fetch(engine, market, board, security)` to request
current terms from the official MOEX ISS JSON endpoint. The request uses all
four identifiers, has a 10-second timeout, and runs only when called. The
result contains lot size, exact minimum tick, price decimals, currency,
retrieval time, source URL, and a historical-use warning. The parser locates
values by the names in the ISS JSON `columns` array.

Pass metadata with the matching security to `BacktestConfig(...,
iss_metadata=[metadata])` to retain it with the configuration. This does not
change configured price or quantity scales, multiply CSV `VOLUME` by lot size,
validate historical terms, or configure fees and impact. Current ISS data does
not establish 2020 terms, opening book state, trade pairing, auction behavior,
or exchange guarantees. Review the retrieval time and supply reviewed
historical overrides when historical validation is required.