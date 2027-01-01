//! Run with cargo run --locked -p backteste-rs-core --example straml.
use backteste_rs_core::{
    straml::{Decision, Program, Strategy, Value},
    DepthSignals, InstrumentId, Side,
};
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let instrument = InstrumentId("TEST".into());
    let mut strategy = Strategy::compile(
        include_str!("twap.straml"),
        [
            (
                "target",
                Value::Ticker {
                    instrument: instrument.clone(),
                    lot_size: 10,
                },
            ),
            ("position", Value::Lots(7)),
            ("horizon", Value::Timedelta(Duration::from_secs(3))),
        ],
    )?;

    // A broker adapter can use the same Request as the paper engine.
    // Here we only inspect the intents, without routing any orders.
    let quote = DepthSignals::from_levels([("99".parse()?, 50)], [("101".parse()?, 50)], 1)?;
    let mut sizes = Vec::new();
    for micros in [0, 1, 1_000_000, 2_500_000, 3_000_000] {
        if let Some(request) = strategy.on_quote(&instrument, 1, micros, quote)? {
            assert_eq!(request.order.side, Side::Buy);
            assert_eq!(request.limit, Some("101".parse()?));
            sizes.push(request.order.quantity);
        }
    }
    assert_eq!(sizes, [20, 20, 30]);
    println!(
        "{} emitted {sizes:?} units for {}",
        strategy.name(),
        instrument.0
    );
    // The host can also run a program on explicit boundaries. It provides
    // fresh evidence at each boundary, even when prices do not move.
    let mut clock = Program::compile(include_str!("clock.straml"), &[])?;
    for (slot, lots) in [2, 2, 3, 0].into_iter().enumerate() {
        let decision =
            clock.on_clock(1, slot as u64 * clock.frequency_micros(), Some(quote), &[])?;
        assert_eq!(
            decision,
            if lots == 0 {
                Decision::Hold
            } else {
                Decision::Order {
                    side: Side::Buy,
                    lots,
                    limit: Some("101".parse()?),
                }
            }
        );
    }
    Ok(())
}
