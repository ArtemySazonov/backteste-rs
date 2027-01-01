# Project Guidelines

## Scope

- Treat Rust source as the behavior source of truth. Treat older proposals as potentially stale.
- Keep pending work from other iterations intact. Do not reset, stash, stage, commit, push, or run destructive hooks automatically.
- Change only files owned by the current task. Human authorization and host policies control delegation and Git actions.

## Task tracking

Use [GitHub Issues](https://github.com/ArtemySazonov/backteste-rs/issues) as the project’s task tracker. Check for an existing issue before opening a new one. Keep the issue up to date and link it from related pull requests.

## Architecture

- `crates/core` owns exact-decimal values, replay state, limits, fees, impact, strategies, and reports.
- `crates/moex` streams the ten-column MOEX CSV contract. It preserves file order and validates row-dependent fields.
- `crates/storage` coordinates daily sessions, compressed Parquet, Arrow batches and transactional publication.
- `crates/python` exposes the Rust engine through PyO3. Keep Python calls at the binding boundary and avoid per-event Python callbacks.
- Use [docs/core.md](docs/core.md), [docs/moex-format.md](docs/moex-format.md), and [docs/moex-parser.md](docs/moex-parser.md) for canonical contracts.
- `Cargo.lock` is committed for reproducible CI and wheel builds. It does not pin downstream Rust consumers.

## Documentation index

- Start with [docs/README.md](docs/README.md) for the documentation map and scope.
- Use [docs/architecture.md](docs/architecture.md) for ownership, replay flow, and event boundaries.
- Use [docs/execution.md](docs/execution.md) for fills, cash, fees, paper liquidity and limits.
- Use [docs/rust-api.md](docs/rust-api.md) for the Rust API and [docs/python.md](docs/python.md) for Python usage.
- Use [docs/operations.md](docs/operations.md) for operation, validation, and troubleshooting guidance.
- Use [docs/core.md](docs/core.md), [docs/moex-format.md](docs/moex-format.md), and [docs/moex-parser.md](docs/moex-parser.md) for canonical contracts.
- Use [docs/release.md](docs/release.md), [docs/coverage.md](docs/coverage.md), [docs/plan-conformance.md](docs/plan-conformance.md), and [docs/ai-development.md](docs/ai-development.md) for release, evidence, conformance, and development records.

## Correctness

- Use checked exact arithmetic. Do not replace decimal values with binary floating point.
- Preserve event order, sequence identity, instrument isolation, and configured position and report limits.
- Do not infer future state during replay. Strategy decisions must use only the observation boundary that the configuration selects.
- Keep paper executions independent of historical depth. Use a separate scenario for rematching.
- Keep pending and completed trade-pair limits distinct. Do not claim exchange priority, historical metadata, fees, or impact unless the source and configuration provide them.

## Validation

- Rust checks: `cargo test --workspace --locked` and `cargo check --workspace --locked`.
- Python checks: build a wheel with `python -m maturin build --locked --out target/wheels`, install it with the test dependencies in a clean environment, then run `python -I -m pytest -v tests`. See [wheel validation](docs/python-testing.md).
- Use mocked ISS responses in tests. Do not require network access for the test suite.
- Read the focused skill under `.github/skills/` before work that matches its trigger. Record limitations when a command cannot run.

## Worktree

- Inspect `git status --short --branch` before edits. Preserve unrelated user changes.
- Do not add production behavior, tests, CI changes, or dependency churn to documentation-only work.
