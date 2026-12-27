//! A paper parent on validated, best-first L2 snapshots.
//! Run with `cargo run -p backteste-rs-core --example twap`.
use backteste_rs_core::{sweep_levels, Decimal, DepthSignals, Side, TwapCursor, TwapSchedule};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    const MINUTE: u64 = 60_000_000;
    const OPEN: u64 = 600 * MINUTE;
    let parent = TwapSchedule::new(OPEN, OPEN + 60 * MINUTE, 3, 70, 10)?;
    let mut cursor = TwapCursor::default();
    let limit: Decimal = "101".parse()?;
    let bids = [("99".parse()?, 50)];
    let mut executed = 0;
    let mut value = Decimal::default();

    // The second snapshot is in the same window. No quote arrives during
    // the middle window. Neither event causes a second or catch-up order.
    for (minute, volume) in [(0, 10), (1, 50), (41, 20)] {
        let asks = [("100".parse()?, volume), ("102".parse()?, 100)];
        let view = DepthSignals::from_levels(bids, asks, 1)?;
        let (Some((bid, _)), Some((ask, _))) = (view.best_bid, view.best_ask) else {
            continue;
        };
        if ask <= bid || ask > limit {
            continue;
        }
        let Some(child) = cursor.take(&parent, 1, OPEN + minute * MINUTE) else {
            continue;
        };
        let mut filled = 0;
        for (price, size) in sweep_levels(Side::Buy, child.quantity, Some(limit), asks)? {
            filled += size;
            value = value.checked_add(price.checked_mul_u64(size)?)?;
        }
        executed += filled;
        println!(
            "Window {} requested {} units and filled {filled}",
            child.index + 1,
            child.quantity
        );
    }
    assert_eq!(executed, 30);
    let vwap = value.checked_div(Decimal::new(executed.into(), 0)?, 12)?;
    println!("Bought {executed} of 70 units at a VWAP of {vwap}");
    Ok(())
}
