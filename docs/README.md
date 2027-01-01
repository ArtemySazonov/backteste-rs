# backteste-rs documentation

The [quick start](../README.md) runs two synthetic sessions. Use the same release of the Rust crates and Python wheel when exchanging histories or Arrow data.

| Task | Guide |
| --- | --- |
| Understand event order and ownership | [Architecture](architecture.md) and [engine contract](core.md) |
| Select and validate historical inputs | [MOEX fields](moex-format.md) and [archive limits](moex-parser.md) |
| Configure a study or obtain current ISS metadata | [Python guide](python.md) and [type signatures](../backteste_rs.pyi) |
| Implement a native strategy | [Rust API](rust-api.md) and [building blocks](blocks.md) |
| Compile clocked or quote-driven strategies and interpret decisions | [StraML](straml.md) |
| Integrate a feed or settlement ledger | [Incremental API](incremental.md) |
| Interpret paper fills and rejections | [Execution](execution.md) |
| Fork a history and rematch orders | [Alternative history](alternative-history.md) |
| Diagnose failed runs | [Operations](operations.md) |
| Upgrade an existing client | [Migration](migration.md) and [scope](plan-conformance.md) |
| Verify a build | [Release](release.md), [Python checks](python-testing.md) and [coverage](coverage.md) |

See [contributing](../CONTRIBUTING.md) for the public API scope and [repository guidance](ai-development.md) for focused validation procedures.
