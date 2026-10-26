# Original Plan Conformance Audit

- Workflow: `backteste-rs`
- Iteration: `007`
- Shard: `lead/plan-record`
- Language policy: `STE_BASED`
- Owner: Quantitative Technical Writer
- Scope: Documentation audit only. This document does not approve production behavior.

## Result

The original plan is partially implemented. The repository supports a provider-neutral, Rust-native level-3 replay core with exact decimal arithmetic, bounded trade pairing, multi-instrument state, cash, positions, fees, impact, shadow depth, strategies, and execution reports. The repository does not implement the complete original plan.

The audit does not claim that all risk functionality is missing. It identifies the specific portfolio-risk outputs that are not present in the reviewed interfaces.

## Conformance Matrix

| Original plan item | Status | Evidence and current contract |
| --- | --- | --- |
| Streaming, provider-neutral L3 replay | Implemented | `EventSource` supplies ordered events, and the engine consumes the source incrementally. [core.md](core.md#L1-L2) [engine.rs](../crates/core/src/engine.rs#L234-L276) |
| Rust-native strategies | Implemented | `RustStrategy` is a `Send` trait. The current factory supports `once_after_events`. [strategy.rs](../crates/core/src/strategy.rs#L37-L68) |
| Python-configured strategies | Implemented, bounded | Python validates and copies configured strategies into Rust configuration. [lib.rs](../crates/python/src/lib.rs#L35-L68) [lib.rs](../crates/python/src/lib.rs#L184-L221) |
| GIL-free replay | Implemented | Python releases the GIL around `BacktestEngine::run`. [lib.rs](../crates/python/src/lib.rs#L308-L318) |
| Exact decimal arithmetic | Implemented | Core execution uses checked decimal operations. The product contract excludes binary floating point. [core.md](core.md#L24-L29) [execution.rs](../crates/core/src/execution.rs#L39-L104) |
| Multi-instrument isolation | Implemented | Books, positions, and shadow liquidity are keyed by instrument. [engine.rs](../crates/core/src/engine.rs#L14-L24) [engine.rs](../crates/core/src/engine.rs#L39-L68) |
| Cash and position limits | Implemented | Buy orders use the shared cash ledger. Sell orders require position inventory. Configured position and report limits are enforced. [execution.rs](../crates/core/src/execution.rs#L8-L19) [execution.rs](../crates/core/src/execution.rs#L94-L126) |
| Paper VWAP | Implemented | Execution sweeps visible opposite-side levels and reports VWAP, fills, remainder, fees, and impact proxy. [execution.rs](../crates/core/src/execution.rs#L20-L49) [execution.rs](../crates/core/src/execution.rs#L116-L150) |
| Fees and impact | Implemented | Fees use notional times the configured rate. Impact uses the configured per-unit value times filled quantity. [execution.rs](../crates/core/src/execution.rs#L57-L78) |
| Shadow depth | Implemented | The engine maintains simulated liquidity separately from historical books and refreshes changed price levels. [engine.rs](../crates/core/src/engine.rs#L75-L99) |
| Bounded trade-pair result states | Implemented | Pending and completed trade-pair limits are separate. Unmatched pairs fail at end of input. [engine.rs](../crates/core/src/engine.rs#L113-L185) [engine.rs](../crates/core/src/engine.rs#L267-L274) |
| `ExecutionModel` trait | Not evidenced | The reviewed core exposes `submit_market_order` directly on `BacktestEngine`. No `ExecutionModel` trait is present in the reviewed source. [execution.rs](../crates/core/src/execution.rs#L3-L8) |
| Latency model | Deferred or absent | The product documentation states that latency is absent. [core.md](core.md#L40-L42) |
| Portfolio realized/unrealized PnL | Not implemented in reviewed interface | The strategy context and run report expose cash and positions, but no realized or unrealized PnL field is present. [strategy.rs](../crates/core/src/strategy.rs#L29-L35) [lib.rs](../crates/python/src/lib.rs#L281-L305) |
| Equity, drawdown, and mark-risk outputs | Not implemented in reviewed interface | The run report exposes executions, final cash, and event count. It does not expose equity, drawdown, or mark-risk series. [lib.rs](../crates/python/src/lib.rs#L281-L305) |
| Python snapshots | Partial | Rust exposes a book snapshot, but the reviewed Python class exposes no snapshot method. [engine.rs](../crates/core/src/engine.rs#L71-L77) [lib.rs](../crates/python/src/lib.rs#L306-L337) |
| Python cancellation | Not implemented in reviewed interface | The Python binding exposes run and market-order submission. It exposes no cancellation operation. [lib.rs](../crates/python/src/lib.rs#L306-L337) |
| NumPy integration | Not evidenced | The reviewed Python binding returns Python classes and strings. No NumPy interface is present in the reviewed source. [lib.rs](../crates/python/src/lib.rs#L228-L305) |
| Full-sample RAM benchmark | Not evidenced | Existing validation covers focused Rust and clean-wheel tests. It does not establish a full-sample RAM benchmark. [006-integration.md](agentic-documentation/backteste-rs/006-integration.md#L6-L8) |
| Matching GAN | Explicitly deferred | The original plan marks matching GAN as deferred. The reviewed V1 contract does not claim GAN simulation. [core.md](core.md#L40-L42) |

## Material Correctness Finding

Resolved in Iteration 008. A failed strategy-generated market order now returns `RunError::Execution`. The failed `run` poisons the engine, and later runs return `RunError::Poisoned`. The caller must create a new engine and replay from the required starting state. A focused regression verifies both results.

Evidence: [engine.rs](../crates/core/src/engine.rs#L213-L236) [engine.rs](../crates/core/src/tests/coverage/engine.rs#L94-L117).

## Validation Record

The historical Iteration 006 record reports a fresh wheel build and 30 clean-environment pytest cases. That evidence is historical and does not represent a current re-run in this audit. [006-integration.md](agentic-documentation/backteste-rs/006-integration.md#L6-L8)

Iteration 007 coverage was 739 of 761 lines (97.11%). Iteration 008 initially measured 753 of 761 lines (98.95%). The redundant optional liquidity lookup guard was replaced with an explicit invariant assertion after the successful initial lookup. The final production-core report measures 756 of 763 lines (99.08%), and the aggregate 99% threshold passes. No production source is excluded. [coverage.md](coverage.md#L1-L5) [008-code.md](agentic-documentation/backteste-rs/008-code.md).

## Attributed Decisions

- **Quantitative QA Engineer, plan audit:** The implemented subset is streaming, strategy-capable, exact, bounded, multi-instrument, and execution-report capable. Do not claim completion of the original plan. Treat latency, the execution trait, portfolio-risk outputs, Python snapshots/cancellation/NumPy, and full-sample RAM benchmarking as unresolved or deferred unless new evidence is supplied.
- **Lead, plan decision:** The original plan is not complete. Preserve documented capability gaps and the NVTK overfill limitation. This audit grants no production approval.
- **Quantitative Developer, Iteration 008:** Strategy execution failures now fail replay and poison the engine. The regression passed. This behavior fix does not establish full-log validity or production certification.

## Static Review

- Link targets were checked against the current workspace paths.
- No production code, tests, executable configuration, or quantitative logic was changed.
- No current test or coverage command was reclassified as passed by this document.
