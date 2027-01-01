# Replay and export benchmarks

Run these commands from the repository root on an idle machine. Record the Git revision, CPU, filesystem, Rust and Python versions, and repeat each measurement before comparing changes.

## Rust engine

```sh
cargo bench --locked -p backteste-rs-core --bench replay
```

The `streaming_replay` group measures 32,768 generated source records per iteration, including event construction, engine setup and teardown. Each block opens 128 orders before cancelling them across 128 price levels or filling them in pairs at a single price. Each benchmark checks the processed row count. The paired-trade case includes retention of completed trade IDs. These cases isolate replay from CSV parsing, ZIP, disk output and Python. Criterion stores reports under `target/criterion`.

The `l3_depth` group compares the tree and a 128-slot ring on identical prebuilt records. Each iteration adds 128 orders on 64 levels per side in each of 128 blocks and cancels the previous block after the new one arrives. That gives 32,640 events, with both inside quotes read after every update. The `local` case moves by one cent per block. The `jumps` case alternates between a price near 100 and a price of 1,000,000 while older orders are still active. Timing includes book construction and teardown. It excludes input generation.

```sh
cargo bench --locked -p backteste-rs-core --bench replay -- l3_depth
```

Use `-- --test` for one smoke iteration. To measure allocation counts separately on Linux with Heaptrack installed, obtain the benchmark executable from Cargo.

```sh
bench=$(cargo bench --locked -p backteste-rs-core --bench replay --no-run --message-format json |
    python -c 'import json, sys; print(next(m["executable"] for m in map(json.loads, sys.stdin) if m.get("executable")))')
heaptrack "$bench" --test
```

Inspect the allocation calls and peak heap in Heaptrack, including the stacks under the engine's replay methods. Running under a profiler adds timing overhead.

## StraML

`cargo test --locked -p backteste-rs-core --test straml` runs the [same workloads](../crates/core/benches/straml/mod.rs) once and checks order counts and total units. CI also runs the entire Criterion suite in smoke mode. Neither check imposes timing thresholds.

```sh
cargo bench --locked -p backteste-rs-core --bench replay -- --test
cargo bench --locked -p backteste-rs-core --bench replay -- straml
```

`straml/compile_twap` measures parsing, binding and dropping a fresh instance of the [sample strategy](../crates/core/examples/twap.straml). `straml/setup_native_twap` measures construction and teardown of the Rust quote handler. The other cases time 1,024 prebuilt quotes per iteration, with fresh strategy setup outside the timer. Each quote raises the midpoint by one cent. Measurements end at order intent generation and exclude replay, risk checks and fills.

| Case | Interval between quotes | Expected result at 10 units per lot |
| --- | --- | --- |
| `twap` | 1 second | 1,024 orders, one per window |
| `throttled` | 1 millisecond | 2 orders across two one-second windows |
| `ma_ar` | 1 second | 993 orders after warming a 32-sample weighted average and a two-coefficient forecast |

`straml/clock_twap` supplies a fresh snapshot at each of 1,024 one-second decision boundaries. The [clock example](../crates/core/examples/clock.straml) runs with a 1,024-lot parent over 1,024 seconds. The parity test verifies one lot at the current ask on every check. This case ends at the lot-denominated decision, before a host converts to units.

### Compare TWAP implementations

The [parity test](../crates/core/tests/straml.rs) checks every decision, including skipped quotes, instrument, side, quantity and limit. Both implementations start at time zero with 1,024 lots and 1,024 one-second windows. Run the same tests and timed workloads with the commands below.

```sh
cargo test --locked -p backteste-rs-core --test straml twap_benchmark_pairs
cargo bench --locked -p backteste-rs-core --bench replay -- \
  '^straml/(setup_native_twap|compile_twap|twap|throttled|native_twap|native_throttled|decide/.*)$'
```

* **Book observations** use `straml/decide/{twap,throttled}/{rust,straml}`. Both strategies receive the same prebuilt L3 snapshots through `dyn NativeStrategy::decide`. The built-in Rust `Twap` takes a fixed IOC limit, so both versions use 200, above every ask. Timing includes each strategy's book reads and signal calculations.
* **Direct quotes** pair `straml/{twap,throttled}` with `straml/{native_twap,native_throttled}`. Both receive the same precomputed `DepthSignals` and use the current ask as the IOC limit. The Rust handler uses the core `TwapSchedule` and `TwapCursor`. This pair measures the unmodified example without book reads.

Divide the difference in batch times by 1,024 for the extra time per input quote. Compare timings within each pair. The two millisecond-feed orders are spread across the entire batch, so dividing its timing by two would also charge each order for many skipped updates.

## ZIP to Parquet

Build and install the release wheel in a virtual environment on Linux, macOS or Windows.

```sh
python -m pip install 'maturin>=1.12,<2' pyarrow numpy
maturin develop --release --locked
python benchmarks/feature_pipeline.py --rows 1000000 --batch-size 65536
python benchmarks/feature_pipeline.py --rows 1000000 --batch-size 1024
```

The driver generates one compressed MOEX fixture with at most three active orders. Each mode runs in a fresh process against the same ZIP. The timer covers decompression through publication of the Parquet output, excluding fixture generation and Python imports. Peak resident memory covers the worker from process startup through export, including Python and PyArrow. On Windows and other systems without Python's `resource` module, `peak_rss_mib` is `null`. Both modes still validate row counts, and custom mode checks that the callback ran. The JSON lines also report input throughput, callback count and total Parquet bytes.

Both modes compute native spread, midprice and imbalance. The custom mode additionally transfers Arrow batches into Python, computes relative spread with PyArrow, and writes the extra column. The difference measures the combined callback, computation and storage costs. Compare batch sizes at a fixed row count to inspect how frequently the runtime crosses the language boundary. The synthetic workload does not establish performance on a real trading day.
