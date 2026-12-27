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

## ZIP to Parquet

Build and install the release wheel in a virtual environment on Linux or macOS.

```sh
python -m pip install 'maturin>=1.9.4,<2' pyarrow numpy
maturin develop --release --locked
python benchmarks/feature_pipeline.py --rows 1000000 --batch-size 65536
python benchmarks/feature_pipeline.py --rows 1000000 --batch-size 1024
```

The driver generates one compressed MOEX fixture with at most three active orders. Each mode runs in a fresh process against the same ZIP. The timer covers decompression through publication of the Parquet output, excluding fixture generation and Python imports. Peak resident memory covers the worker from process startup through export, including Python and PyArrow. The JSON lines also report input throughput, callback count and total Parquet bytes.

Both modes compute native spread, midprice and imbalance. The custom mode additionally transfers Arrow batches into Python, computes relative spread with PyArrow, and writes the extra column. The difference measures the combined callback, computation and storage costs. Compare batch sizes at a fixed row count to inspect how frequently the runtime crosses the language boundary. The synthetic workload does not establish performance on a real trading day.
