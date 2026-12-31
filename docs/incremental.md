# Incremental Rust API

The core exports the types below from `backteste_rs_core`. Existing Python calls and the historical RUB paper account keep their previous behavior. The new Rust interfaces run without Python callbacks, broker connections or order routing. Use separate instances per run and per live account.

## Market state

- Use `backteste_rs_storage::session::days(paths)` to discover sessions in calendar order. Within `day.read(None, ...)`, pass every physical `OrderEvent` to `IncrementalReplay::apply_selected`. Every row must advance the positive sequence and carry a nondecreasing session timestamp. Gaps are allowed. An unselected symbol returns `None` and cannot release an observation or complete a pending trade. Use `apply` for a prevalidated single universe where any unexpected symbol is an error. Both entry points enforce the historical resource limits and trade-pair barrier.
- Feed each accepted event to that instrument's `FeatureState::ingest` with `Boundary.completed_trade`. Only read counters, books or signals when `ready` is true. The strategy callback belongs at `observe`. The two flags can differ when a completed pair remains behind another pair or when observing completed trades only.
- End the session with `finish()`, or `reset_day()` to verify all outstanding pairs and start with empty books. A failed replay requires reconstruction. Recreate feature states daily. Keep account and strategy state across sessions.
- For aggregate data use `L2Book` per instrument. `snapshot` replaces the depth. `update_batch` accepts consecutive packet sequences and absolute quantities with zero for deletions. A stale packet, missing level, gap or invalid batch clears visible depth. A replacement snapshot must advance past the last applied sequence and cover every missed packet. Call `invalidate()` when starting a new sequence on reconnect. Default capacity is 100,000 levels across both sides. A full snapshot can jump forward. Upstream feeds without incremental sequence guarantees should supply independently validated full snapshots.
- `signals(depth)` on either book gives top prices and volumes, cumulative depth and exact decimal imbalance truncated to 12 places. One-sided markets have no imbalance. Check trading phase and crossing policy separately. Aggregate levels contain no L3 queue information.
- `Clock::now` exposes Unix and monotonic microseconds via `LiveClock` or `SimClock`. Compare monotonic readings only within the same clock lifetime. Exchange time, receive time and the trading calendar remain separate inputs.

## Contracts and accounting

`InstrumentTerms` accepts positive tick and lot grids, version numbers starting at one and three-letter uppercase currency codes. `ContractSchedule` selects the latest effective terms through the session date. Restoring a schedule rechecks dates, identities and increasing version numbers. Duplicate symbols and duplicate effective dates fail the load. Validate instrument terms once before using `validate_price` on public quotes or prints, including odd lots. Use `validate_order` for trading instructions. Analytical midpoints can be off the exchange grid.

The adapter supplies the venue calendar, cutoff, currency holidays, settlement date and expiry events. Use distinct instrument IDs for boards and contract expiries. Map TOD and TOM to their actual value dates. Dates use YYYYMMDD.

```rust
use backteste_rs_core::{Booking, Decimal, InstrumentTerms, Ledger, Product, Side};

fn account() -> Result<Ledger, String> {
    let money = |v| Decimal::new(v, 0).unwrap();
    let instrument = InstrumentTerms {
        id: "SBER".into(), version: 1, currency: "RUB".into(),
        lot_size: 10, tick_size: Decimal::new(1, 2)?, settlement_days: 1,
        product: Product::Equity,
    };
    let mut account = Ledger::default();
    account.deposit("RUB", money(10_000))?;
    account.settle(20240603)?;
    instrument.validate_order(money(300), 10)?;
    account.book(&instrument, &Booking {
        id: "venue/20240603/8123".into(), side: Side::Buy,
        price: money(300), quantity: 10, fee: money(1),
        fee_currency: "RUB".into(), settlement_date: 20240604,
    })?;
    assert_eq!(account.position("SBER"), 10);
    assert_eq!(account.cash("RUB"), money(9_999));
    assert_eq!(account.available("RUB"), money(6_999));
    account.settle(20240604)?;
    Ok(account)
}
```

All order and execution quantities are units or contracts. Convert broker lots once. Validate whole-lot instructions with `validate_order`. Individual fills can be partial lots. Fees post immediately in their own currency. Position basis is signed and fee-exclusive. Each partial close releases a proportion of basis truncated toward zero to 18 places and keeps the residue on open units through final close.

Each `Ledger` represents one independently settled account. Record broker events under unique, stable IDs. Identical redeliveries return `false`, conflicting events fail and arithmetic errors leave the ledger unchanged. `Ledger::journal` exposes balanced postings per currency, signed deliveries and basis are reflected in `holdings()`. Serde encodes decimals as strings and restores the ledger by replaying the ordered events. A snapshot contains the entire event history. Retention and durable journal storage belong to the application. Do not copy or serialize the ledger on each market tick.

| Operation | Effect |
| --- | --- |
| `book` | Apply an actual or simulated execution, with signed long or short inventory. Realized P&L includes fees. FX trades deliver both currencies without creating a second inventory asset. |
| `settle` | Release due cash and deliveries through a date. Settled cash includes restricted amounts. Available cash excludes restrictions and gross pending payables. Pending proceeds cannot fund another order. |
| `Restrict` | Set absolute blocked collateral for a currency, including initial margin. The adapter supplies the requirement and accounts for broker-side blocks. |
| `Split`, `Distribution`, `BorrowCost` | Adjust shares and pending deliveries, book dated dividends or coupons for explicit record-date units, or book financing charges. Fractional splits require external resolution. |
| `Terms`, `Amortize`, `Redeem` | Update accrued interest, repay principal with proportional basis release or redeem at par plus current accrued. Bond quotes are clean percentages of outstanding face value. Avoid duplicating a coupon included in redemption. |
| `Clear` | Settle variation for futures or margined options and reset the reference basis. Futures price divided by tick size times tick value gives contract value. |
| `Expire` | Cash settle options at intrinsic value or futures at final clearing and close the instrument. |
| `Exercise` | Apply confirmed physical exercise or short assignment at strike. The option closes at zero and the underlying opens at strike. The multiplier is currency per quoted point. Delivery into a future converts through the future's tick value and tick size. |

Premium options exchange premium on settlement. Margined options exchange variation. Supply authoritative exercise, margin, assignment, collateral and corporate-action inputs. This ledger never authorizes orders. Check limits, short availability, outstanding reservations, stale marks and account reconciliation in the caller.

Use `valuation` for native-currency cash and P&L. `equity` requires open-position marks and direct positive RUB conversion rates. An explicit RUB rate must equal one. Position totals and converted balances retain exact intermediate offsets, so their order cannot turn a representable sum into an overflow. A final total outside the decimal range or precision still fails. It includes pending cash and only unrealized variation on margined contracts. `fx_translation` isolates the currency effect on today's balances by repricing them at reference rates. It does not reconstruct historical conversion rates for prior cash flows.

See [market state tests](../crates/core/tests/incremental.rs) and [accounting tests](../crates/core/tests/accounting.rs) for runnable examples.
