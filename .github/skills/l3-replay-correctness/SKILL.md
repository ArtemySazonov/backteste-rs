---
name: l3-replay-correctness
description: "Use when reviewing or changing level-3 replay correctness, event ordering, trade pairing, no-lookahead behavior, exact arithmetic, position limits, fees, impact, or execution reports."
---

# L3 Replay Correctness

Use this skill for replay logic, parser-to-engine boundaries, and execution accounting.

## Procedure

1. Read `docs/moex-format.md`, `docs/moex-parser.md`, and the relevant Rust source.
2. State the observation boundary. A strategy must not read an event before that boundary.
3. Verify file order and `EventSeq` order. Check instrument and order identity separately.
4. Check trade-pair state. Test incomplete, duplicate, adjacent, and over-limit pairs.
5. Use exact decimal inputs. Test scale alignment, overflow, division by zero, and fee and VWAP rounding.
6. Test zero, one, maximum, and maximum-plus-one values for quantity, position, reports, and pair limits.
7. Check fees, VWAP, inventory and the immutable depth seen by a second paper order. Nonzero simulated impact must be rejected.

## Cheap checks

Run `cargo test --workspace --locked`. Add a focused Rust test before changing shared replay behavior. Use synthetic rows and assert event count, cash, fills, remainder, and report count.

Do not claim exchange priority, opening state, historical depth, or market behavior that the contract does not define.