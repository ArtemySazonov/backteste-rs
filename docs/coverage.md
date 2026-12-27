# Core coverage

Use the current source layout when measuring coverage. The legacy report covered the earlier single-book implementation. The streaming engine also has incremental books, a multi-asset ledger, rematching, price rings and strategy blocks. Results across the two layouts have different denominators.

## Reproduce

Install the `llvm-tools-preview` component for the active stable Rust toolchain and `cargo-llvm-cov`. Run from the repository root.

```sh
rustup component add llvm-tools-preview
cargo install cargo-llvm-cov --locked --version 0.9.4
cargo llvm-cov --locked -p backteste-rs-core \
  --ignore-filename-regex '(^|/)tests(/|\.rs$)|/(examples|benches)/' \
  --json --output-path target/core-coverage.json
```

The report selects the core crate. It excludes dedicated test files, examples and benchmarks. Inline unit tests share their production source files. LLVM line and region counters measure different things and neither provides a branch coverage percentage.

The [workspace checks](../CONTRIBUTING.md) exercise the other Rust crates. The [wheel checks](python-testing.md) exercise the Python bindings and validate installed package versions separately.
