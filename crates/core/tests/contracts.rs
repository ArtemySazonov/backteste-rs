//! Prices are exact percentages for bonds. A restored term schedule must
//! enforce the same identity and effective dates as a newly built one.
use backteste_rs_core::{ContractSchedule, Decimal, InstrumentTerms, Product};
use serde_json::{json, Value};

fn terms(version: u64) -> InstrumentTerms {
    InstrumentTerms {
        id: "A".into(),
        version,
        currency: "RUB".into(),
        lot_size: 10,
        tick_size: "0.05".parse().unwrap(),
        settlement_days: 1,
        product: Product::Equity,
    }
}

#[test]
fn restored_contracts_cannot_relabel_backdate_or_replace_a_version() {
    let a = terms(1);
    let b = terms(2);
    let mut schedule = ContractSchedule::default();
    schedule.insert(20240101, a.clone()).unwrap();
    schedule.insert(20240201, b.clone()).unwrap();
    let restored: ContractSchedule =
        serde_json::from_slice(&serde_json::to_vec(&schedule).unwrap()).unwrap();
    assert_eq!(restored.at("A", 20240131).unwrap(), &a);
    assert_eq!(restored.at("A", 20240201).unwrap(), &b);
    assert!(restored.at("A", 20231231).is_err());
    for versions in [
        json!({"B":{"20240101":a}}),
        json!({"A":{"20240230":a}}),
        json!({"A":{"20240101":a,"20240201":a}}),
        json!({"A":{"20240101":b,"20240201":a}}),
        json!({"A":{"20240101":terms(0)}}),
        json!({"A":{}}),
    ] {
        let wire = json!({"versions":versions});
        assert!(
            serde_json::from_value::<ContractSchedule>(wire.clone()).is_err(),
            "{wire}"
        );
    }
    let mut invalid = serde_json::to_value(&schedule).unwrap();
    invalid["versions"]["A"]["20240201"]["lot_size"] = Value::from(0);
    assert!(serde_json::from_value::<ContractSchedule>(invalid).is_err());
}

#[test]
fn duplicate_schedule_keys_are_not_silently_overwritten() {
    let a = serde_json::to_string(&terms(1)).unwrap();
    let b = serde_json::to_string(&terms(2)).unwrap();
    let dates = format!(r#"{{"20240101":{a},"20240101":{b}}}"#);
    let duplicate_date = format!(r#"{{"versions":{{"A":{dates}}}}}"#);
    let duplicate_symbol =
        format!(r#"{{"versions":{{"A":{{"20240101":{a}}},"A":{{"20240201":{b}}}}}}}"#);
    for wire in [duplicate_date, duplicate_symbol] {
        assert!(
            serde_json::from_str::<ContractSchedule>(&wire).is_err(),
            "{wire}"
        );
    }
}

#[test]
fn bond_quote_scales_before_checking_final_precision() {
    let max = Decimal::new(i128::MAX, 0).unwrap();
    let mut bond = terms(1);
    bond.product = Product::Bond {
        nominal: max,
        accrued: Decimal::default(),
    };
    assert_eq!(bond.notional("100".parse().unwrap(), 1), Ok(max));
    assert!(bond.notional("100".parse().unwrap(), 2).is_err());
    bond.product = Product::Bond {
        nominal: Decimal::new(i128::MAX, 1).unwrap(),
        accrued: "0.01".parse().unwrap(),
    };
    // A one-cent coupon can still make the final 38-digit coefficient too wide.
    assert!(bond.notional("10".parse().unwrap(), 1).is_err());
    bond.product = Product::Bond {
        nominal: Decimal::new(i128::MAX - 1, 1).unwrap(),
        accrued: "0.01".parse().unwrap(),
    };
    assert_eq!(
        bond.notional("10".parse().unwrap(), 1),
        Ok(Decimal::new(i128::MAX, 2).unwrap())
    );
}

#[test]
fn public_prices_share_the_order_grid_without_a_lot_constraint() {
    let mut t = terms(1);
    assert!(t.validate_price("101.05".parse().unwrap()).is_ok());
    assert!(t.validate_order("101.05".parse().unwrap(), 1).is_err());
    for price in ["101.025", "101.01", "-1", "0"] {
        assert!(t.validate_price(price.parse().unwrap()).is_err());
    }
    t.tick_size = Decimal::default();
    assert!(t.validate_price("101".parse().unwrap()).is_err());
    t.tick_size = "0.5".parse().unwrap();
    // The aligned numerator exceeds i128 but the tick count fits.
    assert!(t
        .validate_price(Decimal::new(i128::MAX / 2, 0).unwrap())
        .is_ok());
    assert!(t
        .validate_price(Decimal::new(i128::MAX, 0).unwrap())
        .is_ok());

    t.product = Product::Bond {
        nominal: "1".parse().unwrap(),
        accrued: Decimal::default(),
    };
    let tiny = Decimal::new(1, 38).unwrap();
    assert_eq!(t.notional(tiny, 100), Ok(tiny));
    assert!(t.notional(tiny, 1).is_err());
}

proptest::proptest! {
    #[test]
    fn grid_matches_wide_integer_remainder(
        price in proptest::prelude::any::<i128>(), scale in 0..=38u32,
        tick in 1..=i128::MAX, decimals in 0..=38u32,
    ) {
        let mut t = terms(1);
        t.tick_size = Decimal::new(tick, decimals).unwrap();
        let price = Decimal::new(price, scale).unwrap();
        let exact = |n: Decimal, exponent| num_bigint::BigInt::from(n.coefficient())
            * num_bigint::BigInt::from(10).pow(exponent);
        let reference = price > Decimal::default()
            && exact(price, t.tick_size.scale()) % exact(t.tick_size, price.scale())
                == num_bigint::BigInt::ZERO;
        proptest::prop_assert_eq!(t.validate_price(price).is_ok(), reference);
        proptest::prop_assert_eq!(t.validate_order(price, t.lot_size).is_ok(), reference);
    }
}

#[test]
fn extreme_price_ratios_need_only_a_representable_economic_value() {
    let mut t = terms(1);
    t.tick_size = Decimal::new(1, 38).unwrap();
    t.product = Product::Future {
        tick_value: t.tick_size,
    };
    let price = Decimal::new(2, 0).unwrap();
    assert!(t.validate_order(price, 10).is_ok());
    assert_eq!(t.notional(price, 10), Ok(Decimal::new(20, 0).unwrap()));
    t.product = Product::Future {
        tick_value: "1".parse().unwrap(),
    };
    assert!(t.notional(price, 10).is_err());
}

#[test]
fn deeply_out_of_the_money_contracts_expire_at_zero() {
    use backteste_rs_core::OptionKind::{Call, Put};
    let huge = Decimal::new(i128::MAX, 0).unwrap();
    let small = Decimal::new(1, 1).unwrap();
    for (kind, strike, spot) in [(Call, huge, small), (Put, small, huge)] {
        let mut t = terms(1);
        t.product = Product::Option {
            kind,
            strike,
            underlying: "B".into(),
            multiplier: 1,
            margined: false,
        };
        assert_eq!(t.intrinsic(spot), Ok(Decimal::default()));
        assert!(t.intrinsic("-1".parse().unwrap()).is_err());
    }
}
