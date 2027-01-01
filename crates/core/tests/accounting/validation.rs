//! A rejected lifecycle event must leave both the portfolio and its ID reusable.
use super::*;

fn bond(nominal: &str, version: u64) -> InstrumentTerms {
    let mut t = terms(
        "B",
        Product::Bond {
            nominal: d(nominal),
            accrued: d("0"),
        },
    );
    t.version = version;
    t
}

fn must_reject(ledger: &mut Ledger, events: impl IntoIterator<Item = LedgerEvent>) {
    let before = ledger.clone();
    for change in events {
        let diagnostic = format!("{change:?}");
        assert!(ledger.record("correction", change).is_err(), "{diagnostic}");
        assert_eq!(*ledger, before, "{diagnostic}");
    }
}

#[test]
fn rejected_corporate_actions_leave_all_existing_claims_intact() {
    use LedgerEvent::*;
    let mut l = funded();
    l.book(
        &terms("E", Product::Equity),
        &fill("short", Side::Sell, "10", 2),
    )
    .unwrap();
    l.book(&bond("1000", 2), &fill("long", Side::Buy, "99", 1))
        .unwrap();
    l.book(
        &option(OptionKind::Call, false),
        &fill("premium", Side::Buy, "2", 1),
    )
    .unwrap();
    let mut wrong_currency = bond("700", 3);
    wrong_currency.currency = "EUR".into();
    let distribution = |id: &str, per_unit: &str| Distribution {
        instrument: id.into(),
        units: -2,
        per_unit: d(per_unit),
        payment_date: D2,
    };
    let split = |id: &str, numerator, denominator| Split {
        instrument: id.into(),
        numerator,
        denominator,
    };
    let amortize = |terms| Amortize {
        terms,
        payment_date: D2,
    };
    must_reject(
        &mut l,
        [
            distribution("O", "1"),
            distribution("E", "-1"),
            BorrowCost {
                currency: "RUB".into(),
                amount: d("-1"),
                payment_date: D2,
            },
            Restrict {
                currency: "RUB".into(),
                amount: d("-10"),
            },
            Settle { through: 20240531 },
            Redeem {
                instrument: "E".into(),
                payment_date: D2,
            },
            Clear {
                instrument: "B".into(),
                price: d("101"),
                payment_date: D2,
            },
            split("B", 2, 1),
            split("E", 0, 2),
            split("E", 1, 0),
            split("E", 1 << 62, 1),
            amortize(terms("E", Product::Equity)),
            amortize(bond("1000", 3)),
            amortize(bond("700", 2)),
            amortize(wrong_currency),
        ],
    );
    assert!(l.record("correction", amortize(bond("700", 3))).unwrap());
    assert_eq!(l.holdings()["B"].basis, d("693"));
    assert_eq!(l.balances()["RUB"].realized_pnl, d("3"));
    l.settle(D2).unwrap();
    // Opening cash + stock proceeds - bond cost - premium + principal repayment.
    assert_eq!(l.cash("RUB"), d("9310"));
    assert_eq!(
        serde_json::from_slice::<Ledger>(&serde_json::to_vec(&l).unwrap()).unwrap(),
        l
    );
}

#[test]
fn assignment_validates_identity_size_and_delivery_instrument_before_commit() {
    let mut l = funded();
    let asset = terms("S", Product::Equity);
    l.book(
        &option(OptionKind::Call, false),
        &fill("written", Side::Sell, "1", 2),
    )
    .unwrap();
    l.book(&asset, &fill("stock", Side::Buy, "95", 10)).unwrap();
    let mut foreign = asset.clone();
    foreign.currency = "USD".into();
    let exercise = |id: &str, contracts, underlying| LedgerEvent::Exercise {
        instrument: id.into(),
        contracts,
        underlying,
        settlement_date: D2,
    };
    must_reject(
        &mut l,
        [
            exercise("S", 1, asset.clone()),
            exercise("O", 1, terms("Z", Product::Equity)),
            exercise("O", 1, foreign),
            exercise("O", 1, terms("S", bond("100", 1).product)),
            exercise("O", 0, asset.clone()),
            exercise("O", 3, asset.clone()),
            exercise("O", 1, terms("S", Product::Future { tick_value: d("3") })),
        ],
    );
    l.record("correction", exercise("O", 1, asset)).unwrap();
    assert_eq!(l.position("S"), 0);
    assert_eq!(l.position("O"), -1);
    assert_eq!(l.balances()["RUB"].realized_pnl, d("60"));
}

#[test]
fn invalid_option_terms_cannot_supply_a_settlement_value() {
    for underlying in ["", "S ", "O"] {
        let mut t = option(OptionKind::Put, false);
        if let Product::Option {
            underlying: ref mut target,
            ..
        } = t.product
        {
            *target = underlying.into();
        }
        assert!(t.validate().is_err(), "{underlying:?}");
        assert!(t.intrinsic(d("80")).is_err());
    }
}

#[test]
fn base_currency_cannot_be_repriced_as_a_foreign_balance() {
    let l = funded();
    for value in ["0", "-1", "1.01"] {
        assert!(l.equity(&BTreeMap::new(), &quotes("RUB", value)).is_err());
    }
    assert_eq!(
        l.equity(&BTreeMap::new(), &quotes("RUB", "1")).unwrap(),
        d("10000")
    );
}

#[test]
fn offsetting_futures_marks_do_not_depend_on_the_instrument_sort_order() {
    let high = Decimal::new(i128::MAX, 0).unwrap();
    let mut l = Ledger::default();
    let mut marks = BTreeMap::new();
    for (id, side) in [("A", Side::Buy), ("B", Side::Buy), ("C", Side::Sell)] {
        let mut t = terms(id, Product::Future { tick_value: d("1") });
        t.tick_size = d("1");
        l.book(&t, &fill(id, side, "1", 1)).unwrap();
        marks.insert(id.into(), high);
    }
    let valuation = l.valuation(&marks).unwrap()["RUB"];
    assert_eq!(valuation.unrealized_pnl, high.checked_sub(d("1")).unwrap());
    assert_eq!(valuation.equity().unwrap(), valuation.unrealized_pnl);
    marks.insert("C".into(), d("1"));
    assert!(
        l.valuation(&marks).is_err(),
        "an unrepresentable result must still fail"
    );
}

#[test]
fn converted_balances_can_offset_before_the_total_is_narrowed() {
    let high = Decimal::new(i128::MAX, 0).unwrap();
    let mut l = Ledger::default();
    let mut rates = BTreeMap::new();
    for (code, amount) in [
        ("CNY", high),
        ("EUR", high),
        ("USD", Decimal::default().checked_sub(high).unwrap()),
    ] {
        l.record(
            code,
            LedgerEvent::Transfer {
                currency: code.into(),
                amount,
            },
        )
        .unwrap();
        rates.insert(code.into(), d("1"));
    }
    assert_eq!(l.equity(&BTreeMap::new(), &rates).unwrap(), high);
    rates.insert("USD".into(), d("0.5"));
    assert!(l.equity(&BTreeMap::new(), &rates).is_err());
}
