# Integration Checkpoint: Implemented Gates, Blocked Full-Data Acceptance

- Workflow/batch: `backteste-rs`
- Iteration: `002`
- Shard: `lead/integration`
- Status: `BLOCKED` for the original production-scale target; synthetic integration scope accepted.
- Owner: Quantitative Technical Writer. Exclusive artifact: this record.

## Checkpoint

Checkpoint: `backteste-rs-iteration002-lead-integration`

Owner documentation and the frozen contract are consistent on the implemented gates: exact decimal handling, paired-trade reconciliation, the global observation barrier, separate pending and completed-trade bounds, Rust-native `Send` strategies, and Python GIL release during replay. The exact README synthetic example passed in a clean CPython 3.12 wheel environment. Workspace Rust tests (17), format, and strict Clippy passed. Python tests (4) passed. Full bundled-log replay remains blocked by the unexplained first strict overfill at physical CSV line 58,214. No 1 TB certification, latency result, matching result, GAN result, or model-risk approval exists. Next action: the Lead must obtain source semantics and complete a full replay before production acceptance.

## Attributed decisions

### Lead

- Problem: Pending and completed trade state can create cross-instrument lookahead or unbounded retained state.
- Decision: Approve one global observation barrier while any trade pair is pending. Keep distinct finite caps for pending pairs and completed trade identifiers.
- Reason and trade-off: The barrier prevents partial pair leakage across instruments. The separate lifetime cap preserves duplicate detection with bounded memory. A cap breach fails the run instead of evicting state.
- Evidence and validation: Core documentation and multi-instrument regression cover the barrier and caps. Workspace tests and strict Clippy passed. This is an engine policy, not an exchange guarantee.

### Lead

- Problem: Python-owned engine state must remain safe while replay runs without holding the Python Global Interpreter Lock (GIL).
- Decision: Require Rust-native strategies to be `Send` and release the GIL during `BacktestEngine.run`.
- Reason and trade-off: The engine can move safely through the PyO3 boundary while Rust performs replay. Python remains a configuration and report interface; it does not receive per-event callbacks.
- Evidence and validation: The compile-time `Send` assertions, workspace tests, clean installed CPython 3.12 wheel, and four Python tests passed.

### Quantitative Integration QA Engineer

- Review disposition: `PASS` for the repaired synthetic integration scope, with production acceptance blocked.
- Earlier findings: README mixed symbols in the example, the documented barrier did not match the approved contract, and the completed-trade bound did not cover the full run.
- Resolution: Owner documentation, API exposure, and tests now use the synthetic two-row example, the global barrier, and the separate completed-trade cap. The exact README example passed in the clean wheel smoke test.
- Residual uncertainty: The real source semantics do not explain the observed overfill. No full Rust dataset replay, 1 TB certification, latency measurement, exchange-matching validation, or GAN validation was performed.

## Evidence and scope

- Frozen source contract: [001-contract.md](001-contract.md) and [../../moex-format.md](../../moex-format.md).
- Core owner record: [002-core.md](002-core.md); product behavior: [../../core.md](../../core.md).
- MOEX owner record: [002-moex.md](002-moex.md); product behavior: [../../moex-parser.md](../../moex-parser.md).
- Python owner record: [002-python.md](002-python.md); public example and limits: [../../../README.md](../../../README.md).
- Exact strict mismatch: line 58,214 (`NO=58213`), NVTK sell order 57752. The order was added for 100 at line 58,111 and traded for 4 at line 58,149. The later trade reports 996. The opposite-side row is line 58,213, trade `3097383901`, price `1098.8`. The tracked remainder is 96.
- Latest validation: `cargo test --workspace` passed 17 tests; workspace format and strict Clippy passed; the clean CPython 3.12 wheel test suite passed 4 tests; the exact README synthetic example passed.

## Final QA consistency review

- The historical discrepancy in `002-python.md` is resolved. The current owner record reflects the passing `cargo fmt --all -- --check` result. The exact README example, owner records, and validation claims are consistent.
- `002-core.md` preserves the historical formatter finding and explicitly marks it superseded. No correction is required there.
- `README.md`, `docs/core.md`, `docs/moex-parser.md`, and `docs/moex-format.md` do not claim successful full replay or production readiness. No product-document correction is required.

### Quantitative Integration QA Lead

- Review disposition: `PASS_WITH_CONDITIONS` for iteration `002`, scoped to the implemented integration documentation and synthetic validation.
- Condition resolved: The moderate stale sentence in `002-python.md` was corrected. No documentation consistency condition remains.
- Final checks passed: workspace format; 17 Rust tests; strict Clippy; a fresh current CPython 3.12 wheel build and installation; 4 Python tests; the exact README example output `2 1000000`; the seven classes and cap stub match; and `git diff --check`.
- Production disposition: `BLOCKED`. The unexplained overfill at physical CSV line 58,214 remains. Full-log replay and scale validation are absent. No model-risk approval was given.

## Decision-record status

This record consolidates the Lead decisions and the read-only Integration QA disposition. It does not replace the implementer records or grant production acceptance. The original user target remains `BLOCKED` by unresolved MOEX source semantics, lack of full sample replay, and lack of production-scale measurements. Model-risk approval was not given. No commit or staging action was performed.
