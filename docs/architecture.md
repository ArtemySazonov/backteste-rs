# Architecture and replay

The core owns the book, strategy observations, paper fills and portfolio. The file adapter supplies ordered events. Storage orchestrates dated sessions and publishes results. Python configures the pipeline and receives a summary or batches of analytical columns.

```mermaid
flowchart TD
    Python[Python configuration] --> Job[Archive job]
    Rust[Rust caller] --> Job
    Job --> Reader[MOEX or scenario reader]
    Reader --> Replay[Sequence and trade pair checks]
    Replay --> Book[L3 tree or ring]
    Book --> Barrier{All pairs complete?}
    Barrier -- No --> Reader
    Barrier -- Yes --> Observation[Eligible observations]
    Observation --> Feature[Sampled features]
    Observation --> Plans[Native strategy requests]
    Plans --> Paper[Independent depth sweep]
    Paper --> Account[Paper ledger]
    Feature --> Tables[Staged Parquet output]
    Account --> Tables
```

## Visibility

The [MOEX decoder](../crates/moex/src/lib.rs) assigns an increasing physical sequence to data rows. The [replay state](../crates/core/src/replay.rs) pairs trades by instrument and trade number. Each source row updates its own historical order. A pending pair blocks observations, snapshots and simulated fills across the universe. A completion slot is reserved before applying the first leg.

With `each_record`, the engine may observe each record after all open pairs settle. With `completed_trade_pair`, it additionally requires a completed trade. Feature sampling follows its own cadence behind the same barrier. The engine collects strategy requests from one observation before executing any of them.

## Atomic updates

A [single L3 update](../crates/core/src/orderbook/update.rs) validates the order lifetime, computes both level totals and reserves an exclusive borrow of the book. Dropping that preparation leaves the book untouched. Replay checks its event counter and any closing-leg portfolio mark before committing the row, pairing indexes and clock. Separate trades can be interleaved, so a first leg still changes its own order immediately behind the visibility barrier.

Use `Book::apply_batch` when a feed supplies a group that must succeed together. An overlay records changed orders and levels and reads unchanged entries from the original book. A validation error discards the overlay. The commit step contains no fallible validation, arithmetic or external calls. Tree and ring storage follow the same rules.

These guarantees cover returned errors while the caller owns the book. They do not provide crash recovery or a transaction over arbitrary callbacks. Replay stops after a failed source or sink. Rebuild it from trusted input. An aggregate L2 feed follows the separate [resnapshot protocol](incremental.md).

## Lifetimes

A [dated session](../crates/core/src/backtest.rs) starts with empty books, fresh order identities and pair tracking. The account and strategy objects survive. An order left in a historical file cannot supply liquidity the next day. Native signals use the current borrowed view. Python batch callbacks receive already sampled observations and cannot trade on later rows in the batch.

[Historical input](moex-parser.md) remains read-only. A [fork](alternative-history.md) explicitly starts a separate matching timeline. Its trades never change the historical replay used by a paper study.
