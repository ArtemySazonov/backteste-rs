# backteste-rs Documentation

This package documents the implemented Rust replay engine and its Python binding. Rust source is the behavior source of truth. The documents describe a bounded historical order-log simulator. They do not claim exchange matching, production certification, historical metadata validity, or profit-and-loss accounting.

## Start here

| Need | Guide |
| --- | --- |
| Understand ownership and event flow | [Architecture and replay](architecture.md) |
| Understand fills, cash, fees, impact, and limits | [Execution and accounting](execution.md) |
| Extend or call the Rust API | [Rust API](rust-api.md) |
| Run the Python package offline | [Python usage](python.md) |
| Operate, validate, and troubleshoot | [Operations](operations.md) |

## Canonical references

- [Core contract](core.md) defines replay, arithmetic, execution, and strategy behavior.
- [MOEX format](moex-format.md) defines the ten-column source contract and its limits.
- [MOEX parser](moex-parser.md) defines the streaming adapter.
- [Python testing](python-testing.md) defines the installed-wheel test boundary.
- [Release validation](release.md) separates declared support from tested support.
- [Coverage](coverage.md) records the existing core coverage evidence.

## Scope and status

The engine reads source order and validates event sequence. It pairs trade rows by instrument and trade identifier. It uses exact decimal arithmetic and bounded state. It supports the implemented `once_after_events` Rust strategy and the PyO3 classes listed in [Python usage](python.md).

The engine does not expose PnL, latency, cancel reports, exchange queue priority, FIFO matching, tick or lot conversion, instrument-currency conversion, historical ISS terms, or whole-run rollback after a feed failure. These are explicit product limits, not hidden features.

## Validation

This documentation packet is documentation-only. Validate links with the repository-local command shown in [Operations](operations.md). Use the release recipe for wheel evidence. Do not use the current documentation as evidence that the bundled full log replays successfully: strict replay rejects the documented NVTK overfill.