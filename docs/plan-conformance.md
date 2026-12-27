# Capability and validation map

| Capability | Contract | Example or test |
| --- | --- | --- |
| Historical L3 replay and exact prices | [Core](core.md) | [Tree and ring parity](../crates/core/tests/ring.rs) |
| Atomic order groups and matcher commits | [Update guarantees](architecture.md#atomic-updates) | [Rollback](../crates/core/tests/ring/atomic.rs) and [independent replay](../crates/core/tests/ring/scenario.rs) |
| Streaming sessions and archive integrity | [Input limits](moex-parser.md) | [Archive checks](../tests/test_archives.py) |
| Non-impact market and IOC fills | [Execution](execution.md) | [Repeated orders](../tests/test_paper_isolation.py) |
| Native order scheduling | [Building blocks](blocks.md) | [TWAP](../crates/core/examples/twap.rs) |
| Rejection handling | [Migration](migration.md) | [Strict and reporting modes](../tests/test_rejections.py) |
| Separate rematched scenarios | [Alternative history](alternative-history.md) | [Rematching tests](../tests/test_rematch.py) |
| Current instrument metadata | [ISS setup](python.md#current-moex-iss-metadata) | [Offline fixtures](../tests/test_iss.py) |
| Feed clocks, L2/L3 and contract accounting | [Incremental API](incremental.md) | [Ledger events](../crates/core/tests/accounting.rs) |

The built-in paper engine has a long-only RUB account. The separate ledger supports additional products, currencies and explicit settlement events for Rust consumers. Users must supply dated terms and events. Exchange connectivity, account permissions, live risk policy and trained models belong to consuming applications.

No test in this repository establishes opening completeness for an arbitrary exchange session, market impact caused by a trade, a queue position at a broker or throughput on an unmeasured dataset.
