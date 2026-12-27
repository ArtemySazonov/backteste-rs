use super::*;

#[test]
fn product_and_grid_validation_precede_order_acceptance() {
    let mut invalid = terms("S", Product::Equity);
    invalid.lot_size = 0;
    assert!(invalid.validate_order(d("1"), 1).is_err());
    for product in [
        Product::Fx { base: "RUB".into() },
        Product::Future { tick_value: d("0") },
        Product::Bond {
            nominal: d("100"),
            accrued: d("-1"),
        },
        Product::Option {
            kind: OptionKind::Call,
            strike: d("1"),
            underlying: "S".into(),
            multiplier: 1,
            margined: false,
        },
    ] {
        assert!(terms("S", product).validate().is_err());
    }
    let stock = terms("S", Product::Equity);
    assert_eq!(stock.notional(d("-1"), 1).unwrap_err(), "negative quote");
    assert_eq!(stock.intrinsic(d("1")).unwrap_err(), "expected option");
    let max = Decimal::new(i128::MAX, 0).unwrap();
    assert_eq!(stock.validate_order(max, 1).unwrap_err(), "Overflow");
    assert_eq!(stock.notional(max, 2).unwrap_err(), "Overflow");
}

#[test]
fn option_payoff_has_a_floor_and_rejects_bad_marks() {
    let call = option(OptionKind::Call, false);
    assert_eq!(call.intrinsic(d("110")).unwrap(), d("10"));
    assert_eq!(call.intrinsic(d("90")).unwrap(), d("0"));
    assert!(call.intrinsic(d("-1")).is_err());
    let max = Decimal::new(i128::MAX, 0).unwrap();
    let mut tiny_strike = call;
    if let Product::Option { strike, .. } = &mut tiny_strike.product {
        *strike = d("0.01");
    }
    assert_eq!(tiny_strike.intrinsic(max).unwrap_err(), "Overflow");
}

#[test]
fn a_new_version_may_not_reprice_existing_margined_positions() {
    let mut ledger = funded();
    let mut future = terms("F", Product::Future { tick_value: d("1") });
    ledger
        .book(&future, &fill("long", Side::Buy, "10", 2))
        .unwrap();
    future.version += 1;
    future.tick_size = d("0.02");
    assert!(ledger.record("tick", LedgerEvent::Terms(future)).is_err());
    assert_eq!(ledger.holdings()["F"].terms.tick_size, d("0.01"));
    assert_eq!(equity(&ledger, "F", "10.01"), d("10002"));
}
