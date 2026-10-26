# Core Coverage

## Result

The core suite covers 756 of 763 instrumented production lines (99.08%). `engine.rs` covers 236 of 237 lines (99.58%). The aggregate 99% threshold passes. The current core suite passes 35 tests.

The report includes every production source file under `crates/core/src`; it excludes only `tests.rs`. The seven files with executable lines appear below. `lib.rs` and `model.rs` are included in the source scope but have no executable lines in this build.

| Production file | Covered lines | Total lines | Line coverage |
| --- | ---: | ---: | ---: |
| `book.rs` | 133 | 133 | 100.00% |
| `config.rs` | 15 | 15 | 100.00% |
| `decimal.rs` | 206 | 207 | 99.52% |
| `engine.rs` | 236 | 237 | 99.58% |
| `events.rs` | 6 | 6 | 100.00% |
| `execution.rs` | 142 | 147 | 96.60% |
| `strategy.rs` | 18 | 18 | 100.00% |
| **Total** | **756** | **763** | **99.08%** |

The generated source-level exports are [core-coverage.json](coverage/core-coverage.json) and [core-coverage.lcov](coverage/core-coverage.lcov). [core-summary.json](coverage/core-summary.json) records the counts, tool versions, commands, and source/test digest. Raw profiles remain under `target/`.

## Reproduce

Use Rust 1.79.0, `llvm-tools-preview` 18.1.7, and `cargo-llvm-cov` 0.6.15. Set `PYO3_PYTHON` to a Python 3.12 interpreter because the workspace's PyO3 version does not support the default Python 3.14 interpreter. Run these commands from the repository root:

```sh
PYO3_PYTHON=python3.12 cargo llvm-cov -p backteste-rs-core --locked --summary-only --ignore-filename-regex 'tests\.rs'
PYO3_PYTHON=python3.12 cargo llvm-cov -p backteste-rs-core --locked --json --output-path docs/coverage/core-coverage.json --ignore-filename-regex 'tests\.rs'
PYO3_PYTHON=python3.12 cargo llvm-cov -p backteste-rs-core --locked --lcov --output-path docs/coverage/core-coverage.lcov --ignore-filename-regex 'tests\.rs'
PYO3_PYTHON=python3.12 cargo llvm-cov -p backteste-rs-core --locked --summary-only --fail-under-lines 99 --ignore-filename-regex 'tests\.rs'
jq -e '[.data[].files[] | select(.filename | endswith("/engine.rs")) | .summary.lines.percent][0] >= 99' docs/coverage/core-coverage.json
```

The first command reports each production module and the total. The fourth command enforces the aggregate 99% threshold. The final command independently checks the `engine.rs` threshold. The filter matches the unit-test root only; it does not match production modules. This environment uses `python3.12` from `PATH`; replace it with another Python 3.12 executable when needed.

The exports report zero branch counters on this stable toolchain. Zero counters mean branch coverage is unavailable; they do not mean every branch passed. Test-only invariant modules and `tests/coverage/*.rs` remain under `cfg(test)` and are not production source files. No production source is excluded.

## Remaining Gaps

Focused execution regressions exercise fee accumulation overflow, sell-fee subtraction overflow, and VWAP rescaling overflow through valid public market-order submissions. The redundant optional branch after the successful liquidity lookup is now an explicit invariant assertion. The mutable lookup cannot fail because no operation mutates the liquidity map between the initial lookup and depth update. The remaining uncovered production lines are defensive decimal and engine paths; no production source is excluded. Do not add invalid-state constructors, suppress coverage, or exclude production files to increase the percentage. Add tests when valid public inputs reach the behavior.

Do not add invalid-state constructors, suppress coverage, or exclude production files to increase the percentage. Reassess these limits if the data model or public API changes.