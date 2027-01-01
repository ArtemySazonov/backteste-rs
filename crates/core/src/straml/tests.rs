use super::*;

fn compile(trigger: &str, action: &str) -> Strategy {
    let source = format!(
        "strategy test(t: ticker) {{
            frequency = 1us;
            fn check_trigger() {{ {trigger} }}
            fn action() {{ {action} }}
        }}"
    );
    Strategy::compile(
        &source,
        [(
            "t",
            Value::Ticker {
                instrument: InstrumentId("TEST".into()),
                lot_size: 1,
            },
        )],
    )
    .unwrap()
}

fn quote() -> DepthSignals {
    DepthSignals::from_levels(
        [("99".parse().unwrap(), 9)],
        [("101".parse().unwrap(), 5)],
        1,
    )
    .unwrap()
}

#[test]
fn integer_and_decimal_decisions_and_errors_match() {
    for (trigger, action) in [
        ("elapsed < 0.000003 && slot >= 1", "buy(t, floor(8 * slot / 4), ask)"),
        ("slot > 0 && floor(2 / slot) > 0", "sell(t, floor(slot * 3 / 2), bid)"),
        ("bid_size > ask_size", "sell(t, floor(bid_size - ask_size), 100)"),
        ("true", "buy(t, (slot - 1) + 2)"), // negative intermediate on the first tick
        ("true", "buy(t, floor(3 / slot))"), // division by zero poisons this instance
        ("true", "buy(t, slot)"), // zero lots
        ("true", "buy(t, 18446744073709551615 + slot)"),
        // Cancelling these equal factors could hide a Decimal multiplication overflow.
        ("true", "buy(t, floor(18446744073709551615 * (18446744073709551615 - slot) / 18446744073709551615))"),
    ] {
        let mut fast = compile(trigger, action);
        let mut decimal = compile(trigger, action);
        assert!(fast.integer.is_some(), "{action}");
        decimal.integer = None;
        let id = fast.instrument.clone();
        let intent = |request: Request| (request.order, request.limit);
        for micros in 0..5 {
            let step = |s: &mut Strategy| s.on_quote(&id, 1, micros, quote()).map(|r| r.map(intent));
            assert_eq!(step(&mut fast), step(&mut decimal), "{action} at {micros}");
        }
    }
}

#[test]
fn fractional_thresholds_and_stateful_expressions_stay_decimal() {
    for (trigger, action) in [
        ("elapsed < 0.0000005", "buy(t, 1)"),
        ("true", "buy(t, ma(ask_size, 2))"),
        ("true", "buy(t, floor(slot * 0.5) + 1, midprice)"),
    ] {
        assert!(compile(trigger, action).integer.is_none());
    }
}

#[test]
fn wide_parent_retries_with_decimal_math_without_consuming_an_extra_slot() {
    let id = InstrumentId("TEST".into());
    let mut strategy = Strategy::compile(
        include_str!("../../examples/twap.straml"),
        [
            (
                "target",
                Value::Ticker {
                    instrument: id.clone(),
                    lot_size: 1,
                },
            ),
            ("position", Value::Lots(u64::MAX)),
            ("horizon", Value::Timedelta(Duration::from_secs(3))),
        ],
    )
    .unwrap();
    assert!(strategy.integer.is_some());
    for micros in [0, 1_000_000, 2_000_000] {
        let request = strategy.on_quote(&id, 1, micros, quote()).unwrap().unwrap();
        assert_eq!(request.order.quantity, u64::MAX / 3);
        assert!(strategy
            .on_quote(&id, 1, micros + 1, quote())
            .unwrap()
            .is_none());
    }
}
