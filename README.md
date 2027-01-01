# backteste-rs

Replay MOEX equity and currency Full Orders Logs (type A), simulate market and immediate-or-cancel (IOC) limit orders, or compute order book features. Rust streams the data, runs strategies and writes Zstandard-compressed Parquet. Python configures the run and can optionally add analytical columns in Arrow batches.

Rust consumers can also use the [incremental L3 and L2, clocks and multi-asset ledger APIs](docs/incremental.md) introduced in 0.2.0.

[Compose native strategies](docs/blocks.md) from reusable time schedules, exact volume signals, protective price limits and paper execution. The examples cover time-weighted average price (TWAP), an event trigger and a basic depth threshold.

[Compile a StraML strategy](docs/straml.md) in the Rust core and use it with replay or an external quote feed. StraML first appears in the **0.5.0rc1** development candidate. Version 0.4.1 predates StraML. Candidate **0.5.0rc2** adds standalone declarations and an independent decision clock with explicit no-action and position-target results. Run `cargo run --locked -p backteste-rs-core --example straml` from this checkout for a parameterized TWAP.

The [documentation index](docs/README.md) includes the Rust API, Python and MOEX ISS metadata, and the release checks.

## License and attribution

**[backteste-rs by Artemy Sazonov](https://github.com/ArtemySazonov/backteste-rs)** is distributed under the [backteste-rs Anti-Claude License 1.0](LICENSE). It permits commercial and personal use, modification and redistribution with attribution. It prohibits using Anthropic products, including Claude, renamed versions and integrations, to access or work on the repository or its covered material. This is a custom source-available license. It does not meet the Open Source Definition.

Keep the license and original credit with source and binary distributions. Mark your changes. See [third-party notices](THIRD_PARTY_NOTICES) for dependency terms. Supply your own authorized market data.

## Install a release

Download the [GitHub Packages source artifact](https://github.com/ArtemySazonov/backteste-rs/pkgs/container/backteste-rs). Follow the [digest-pinned Rust and Python installation](docs/release.md). Stable releases from `master` use `vMAJOR.MINOR.PATCH`. Candidates from `dev` use [feature counts](CONTRIBUTING.md#release-policy) and carry an `rcN` suffix. The [release workflow](.github/workflows/ci.yml) builds and tests wheels for CPython 3.12–3.14 on Linux, Windows and macOS.

## Get started from a checkout

Use stable Rust and a Python virtual environment. The extension has no required Python runtime dependencies. Install PyArrow for Python feature callbacks and to read the examples' output.

```sh
python -m venv .venv
source .venv/bin/activate
python -m pip install 'maturin>=1.12,<2' pyarrow numpy
maturin develop --release --locked
python examples/two_days.py
```

[The self-contained example](examples/two_days.py) generates two synthetic sessions in reverse order, buys two units at 100 on day one and sells at 103 on day two. It checks final equity of 1006 RUB and exports a separate Python feature.

## Paper execution and alternative histories

Paper backtests update cash, inventory and P&L and log VWAP and executed volume for each order. Two simultaneous orders see the same historical liquidity. Use `quote_only=True` in `BacktestConfig` for estimates without portfolio accounting or risk checks.

Risk rejections normally appear in reports. Set `fail_on_rejection=True` in `BacktestConfig` to stop on the first rejected strategy order. Malformed input and arithmetic errors always stop replay.

Check `report.trade_price_anomalies` before relying on marks or portfolio results. Pass `reject_trade_price_anomalies=True` to the backtest configuration when positive order prices are firm execution bounds. See [feed quality and the replay policy](docs/core.md).

Use `engine.load_until(paths, date, cutoff)` to reconstruct one point in a session. To change liquidity in a separate scenario, pass `replay_future=True` to `AlternativeHistory`. Rust interleaves your commands with later historical adds and cancellations and computes fresh trades against the changed book. The result is a replayable Parquet order log. With the default `replay_future=False`, only your commands follow the cutoff.

[API guide](docs/alternative-history.md) · [Runnable example](examples/alternative_history.py)

## Backtest your archives

Supply ZIP paths, dated plain files or generated Parquet histories. Each member must be named `OrderLogYYYYMMDD.txt`, `OrderLogYYYYMMDD.csv` or `OrderLogYYYYMMDD`. Safe subdirectories are allowed. Each date must occur exactly once across all inputs. Choose a new output directory for each run.

```python
from pathlib import Path
import backteste_rs as bt

paths = sorted(Path("data").glob("*.zip"))
instruments = [("SBER", 2, 0), ("GAZP", 2, 0)]
config = bt.BacktestConfig(
    instruments, "1000000", fee_rate="0.0005", observation="each_record",
    strategies=[
        bt.Strategy.twap("SBER", "buy", 100, start="100000000", end="110000000",
                         slices=6, lot_size=10, limit_price="311.50"),
        bt.Strategy("once_after_events", 500, "GAZP", "buy", 2, limit_price="150"),
    ],
)
engine = bt.BacktestEngine(config)
report = engine.run_archives(paths, output_dir="results/run-001")
print(report.final_equity_rub, report.max_drawdown, report.rejection_count)
print(engine.snapshot("SBER", depth=5).bids)
```

Pass cash, rates, thresholds and prices as decimal strings. Instrument tuples hold symbol, price scale and quantity scale. Scales are metadata. Quantities are integer feed units, and the engine assumes a shared RUB account with no FX or lot conversion.

The reader streams ZIP members directly into the parser. Source archives stay intact and no unpacked logs are created. Daily sessions run in date order. Books and trade IDs reset, while cash, inventory, marks, strategy state and the selected event counter continue. All rows are parsed. Only configured symbols enter replay, and the report counts skipped rows.

## Optional L3 price ring

Set `ring_capacity=1024, ring_price_scale=2` on `BacktestConfig`, standalone `FeatureConfig` or `AlternativeHistory` to keep a moving window of cent prices on each side. The default uses ordered trees. Both retain all live orders through large price jumps. Sparse overflow keeps distant and off-grid levels tradable. See [storage, memory limits and Rust configuration](docs/core.md#l3-storage).

## Features without trading

```python
import pyarrow.compute as pc

def relative_spread(batch):
    return {"relative_spread": pc.divide(batch["spread"], batch["midprice"])}

features = bt.FeatureConfig(
    instruments, features=["top_of_book", "depth", "spread", "midprice", "imbalance"],
    depth=10, every=1, batch_size=65536,
)
report = bt.calculate_features(paths, features, "results/features-001",
                               python_features=relative_spread)
print(report.feature_count)
```

Omit `python_features` for fully native execution. To export features during trading, pass `features=features` and optionally `python_features=relative_spread` to `run_archives`. Both configs must use the same instruments in the same order. Replay limits come from `BacktestConfig` in combined runs and from `FeatureConfig` in standalone runs.

Callbacks receive PyArrow RecordBatches via the Arrow C interface. Return a dictionary of new, equal-length columns with stable names, order and types across batches and days. Use flat typed arrays of integers, float32/64, Boolean, UTF-8 strings, date32 or timestamps. Parquet export converts second timestamps to milliseconds with checked scaling, preserving time zones and nulls. Use explicitly typed nulls. The final batch of each day may be short. Callbacks run only for export and cannot feed signals into trading. The GIL is released during native replay.

## Read results

`summary.json` contains inputs, counts, configuration and performance. Each populated table is a Parquet dataset under `<output>/<table>/date=YYYYMMDD/part-*.parquet`. Files and directories for empty tables are omitted.

| Table | Contents |
| --- | --- |
| orders | VWAP and executed_volume per request, including rejected and unfilled orders |
| fills | Per-price executions joined to orders by order_id |
| positions | End-of-session units and average cost per configured symbol |
| equity | Account values at strategy observations and session close |
| features | Native and optional Python columns at the configured sample cadence |

Read a dataset with `pyarrow.parquet.read_table("results/run-001/orders")`. Use `seq` for the global selected event count, `micros` for time since midnight, and `session_date` for the trading date. Ledger decimals are strings. Analytical columns are float64 and may lose precision. Returns and drawdown are fractions. Feature-only reports use counts, with no portfolio in the summary.

## Validation and limits

The archive workflow stops on inconsistent selected orders, incomplete trades, resource limits or output errors. Use a fresh engine after failure. Keep the sources immutable throughout a run. ZIP members stream directly from their archives. Metadata checks detect ordinary input changes and replacements. Use independent content hashes for archival verification.

Use a new name for each output. A run publishes one completed directory. Alternative history publishes one completed Parquet file. The writer syncs the files before promoting them without replacing a competing destination. Unix builds also sync directories. If a final directory sync fails, the error says `already published`. Inspect the visible result before retrying. Earlier failures discard the stage on normal unwinding. A forced exit can leave a hidden draft. Filesystems without exclusive directory rename cannot publish archive runs.

The original 2020 sample and exchange PDFs are absent from Git. A recorded NVTK overfill is reproduced in a synthetic regression. Full historical replay and production-scale performance need verification with representative archives.

- [Engine behavior and extension points](docs/core.md)
- [Feed contract](docs/moex-format.md) and [input limits](docs/moex-parser.md)
- [Migration from the original API](docs/migration.md)
- [Benchmarks and memory measurements](benchmarks/README.md)
- [Python signatures](backteste_rs.pyi)
- [Contribution scope and development checks](CONTRIBUTING.md)

```sh
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --locked --all-targets -- -D warnings
python -m pip install 'pytest>=8,<10'
python -m pytest -q tests
```
