# Contributing to backteste-rs

The Rust crates provide exchange data adapters, replay, accounting and small reusable computations. Python configures a native run and receives analytics in batches. A change should work without a specific trading application.

## Contribution terms

Submit only material you have the right to contribute under the [project license](LICENSE). Keep the original credit and identify the authors of changes. Section 3 applies to the whole contribution workflow, including reading and reviewing source, preparing patches and opening issues. Disable Anthropic integrations before giving any tool access to the project. Send only synthetic examples and logs free of credentials or private trading data.

## Scope

- Keep trading policy in downstream crates. Examples in this project should isolate one mechanism, such as a [time schedule](crates/core/examples/twap.rs), with synthetic inputs and a verifiable result. Keep calibrated parameters, portfolio decisions, execution credentials, trained models and real account data outside the repository.
- Prefer a focused function over a new abstraction when the computation has no state. Use borrowed views for depth and observations. Reuse the [existing blocks](docs/blocks.md) across data sources.
- Keep replay deterministic. Market depth changes only on feed activity. Changes to alternative history go through a separate matching scenario. Preserve input data and report errors with enough context to identify the failing row.
- A public API change should include a minimal example, regression tests and an update to [migration notes](docs/migration.md). Update the Python signatures in [backteste_rs.pyi](backteste_rs.pyi) if the bindings change.

## Verify a change

Use stable Rust and the [Python development environment](README.md#get-started). Build the extension again after changing Rust.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo run --locked -p backteste-rs-core --example twap
maturin develop --release --locked
python -m pip install 'pytest>=8,<10'
python -m pytest -q tests
```

For book changes, compare ordered tree and ring results on the same input. Exercise cancellations, partial executions, large price jumps and failed updates. For changes to the hot path, report the hardware, workload and [benchmark](benchmarks/README.md) before and after the change. Include both normal and adverse cases.

When dependencies change, run `python tools/notices.py` from the Git checkout and review the diff. The script collects license texts for normal Rust dependencies across all wheel targets. Check the upstream terms of new dependencies and bundled native code separately. CI compares the notices and the license files inside the packages with the repository.

Use synthetic, redistributable fixtures. A small sequence that fails before the change makes an issue reproducible without uploading market data.

## Check a release

Use a clean checkout and a fresh Python 3.12 environment with maturin 1.12 or later, pytest, NumPy and PyArrow. Choose a new output directory. With the locked Cargo dependencies cached, run the following from the repository root.

```sh
python tools/notices.py --check
python -m unittest discover -s tools
python tools/build_distribution.py --offline dist
python tools/verify_distribution.py dist
python -m pip install --no-index --no-cache-dir --no-deps --force-reinstall dist/*.whl
python -I -m pytest -v tests
python -I examples/two_days.py
python -I examples/alternative_history.py
python -I benchmarks/feature_pipeline.py --rows 2049 --batch-size 512
```

The builder compares the sdist sources, tests, manifests, type stubs and Cargo.lock with the checkout before compiling the extracted tree. It accounts for maturin relocating each crate license. Each build uses fresh Cargo target and build directories. Deterministic archive timestamps can otherwise let Cargo reuse an older extension. The verifier checks the source archive, attribution and packaged stub. Exercise the installed wheel to verify its native behavior.
