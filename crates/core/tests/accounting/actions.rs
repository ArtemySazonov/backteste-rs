use super::*;

fn reject(ledger: &mut Ledger, event: LedgerEvent, reason: &str) {
    let before = ledger.clone();
    let error = ledger.record("rejected", event).unwrap_err();
    assert!(error.contains(reason), "{error}");
    assert_eq!(*ledger, before);
}

#[test]
fn corporate_actions_require_a_compatible_active_instrument() {
    let mut ledger = funded();
    let stock = terms("S", Product::Equity);
    ledger
        .record("security", LedgerEvent::Terms(stock.clone()))
        .unwrap();
    let cases = [
        (
            LedgerEvent::Redeem {
                instrument: "S".into(),
                payment_date: D1,
            },
            "expected bond",
        ),
        (
            LedgerEvent::Amortize {
                terms: stock.clone(),
                payment_date: D1,
            },
            "expected bond",
        ),
        (
            LedgerEvent::Distribution {
                instrument: "S".into(),
                units: 1,
                per_unit: d("-1"),
                payment_date: D2,
            },
            "invalid security distribution",
        ),
        (
            LedgerEvent::Clear {
                instrument: "S".into(),
                price: d("100"),
                payment_date: D1,
            },
            "expected margined instrument",
        ),
        (
            LedgerEvent::Expire {
                instrument: "S".into(),
                underlying_price: d("100"),
                payment_date: D1,
            },
            "expected derivative",
        ),
        (
            LedgerEvent::Exercise {
                instrument: "S".into(),
                contracts: 1,
                underlying: stock,
                settlement_date: D1,
            },
            "expected option",
        ),
        (
            LedgerEvent::Split {
                instrument: "missing".into(),
                numerator: 2,
                denominator: 1,
            },
            "unknown or terminated",
        ),
    ];
    for (event, reason) in cases {
        reject(&mut ledger, event, reason);
    }
}

#[test]
fn splits_reject_zero_ratios_and_unrepresentable_short_positions() {
    let mut ledger = funded();
    let stock = terms("S", Product::Equity);
    ledger
        .book(&stock, &fill("borrowed", Side::Sell, "1", 1))
        .unwrap();
    for (numerator, denominator, reason) in [
        (0, 1, "invalid split"),
        (1, 0, "invalid split"),
        (1 << 63, 1, "split overflow"),
        (u64::MAX, 1, "split overflow"),
    ] {
        reject(
            &mut ledger,
            LedgerEvent::Split {
                instrument: "S".into(),
                numerator,
                denominator,
            },
            reason,
        );
    }
}

fn bond(nominal: &str, accrued: &str, version: u64) -> InstrumentTerms {
    let mut asset = terms(
        "B",
        Product::Bond {
            nominal: d(nominal),
            accrued: d(accrued),
        },
    );
    asset.version = version;
    asset
}

#[test]
fn accrued_coupon_updates_are_distinct_from_principal_repayments() {
    let mut ledger = funded();
    let initial = bond("1000", "0", 1);
    ledger
        .book(&initial, &fill("bond", Side::Buy, "100", 3))
        .unwrap();
    let updated = bond("1000", "1.25", 2);
    ledger
        .record("accrued", LedgerEvent::Terms(updated.clone()))
        .unwrap();
    assert_eq!(equity(&ledger, "B", "100"), d("10003.75"));
    for stale in [initial, bond("900", "0", 3)] {
        reject(&mut ledger, LedgerEvent::Terms(stale), "incompatible");
    }
    let mut foreign = bond("900", "0", 3);
    foreign.currency = "USD".into();
    for (terms, reason) in [
        (updated, "nominal must decrease"),
        (foreign, "same-currency"),
        (bond("900", "0", 2), "same-currency"),
    ] {
        reject(
            &mut ledger,
            LedgerEvent::Amortize {
                terms,
                payment_date: D2,
            },
            reason,
        );
    }
}

#[test]
fn exercise_cannot_drop_a_fractional_future_or_invent_an_underlying() {
    let mut ledger = funded();
    let call = option(OptionKind::Call, true);
    ledger
        .book(&call, &fill("call", Side::Buy, "1", 1))
        .unwrap();
    let exercise = |contracts, underlying| LedgerEvent::Exercise {
        instrument: "O".into(),
        contracts,
        underlying,
        settlement_date: D2,
    };
    for (qty, symbol) in [(2, "S"), (1, "OTHER")] {
        reject(
            &mut ledger,
            exercise(qty, terms(symbol, Product::Equity)),
            "invalid underlying or exercise quantity",
        );
    }
    let future = |tick_value| terms("S", Product::Future { tick_value });
    reject(
        &mut ledger,
        exercise(1, future(d("3"))),
        "fractional futures contract",
    );
    reject(
        &mut ledger,
        exercise(1, future(d("0.000000000000000000001"))),
        "exercise overflow",
    );
}

#[test]
fn clearing_and_reporting_reject_the_same_off_grid_quote_without_mutation() {
    let mut ledger = funded();
    let mut contract = terms(
        "F",
        Product::Future {
            tick_value: d("10"),
        },
    );
    contract.tick_size = d("0.5");
    ledger
        .book(&contract, &fill("short", Side::Sell, "100", 2))
        .unwrap();
    let before = ledger.clone();
    let message = ledger.valuation(&quotes("F", "99.99")).unwrap_err();
    assert!(message.contains("tick grid"));
    assert_eq!(ledger, before);
    reject(
        &mut ledger,
        LedgerEvent::Clear {
            instrument: "F".into(),
            price: d("99.99"),
            payment_date: D1,
        },
        &message,
    );
    assert_eq!(equity(&ledger, "F", "99"), d("10040"));
    ledger
        .record(
            "clear",
            LedgerEvent::Clear {
                instrument: "F".into(),
                price: d("99"),
                payment_date: D1,
            },
        )
        .unwrap();
    assert_eq!(ledger.cash("RUB"), d("10040"));
    assert_eq!(equity(&ledger, "F", "99"), d("10040"));
}

#[test]
fn expiring_a_flat_contract_is_terminal_without_cash_or_delivery() {
    let mut ledger = funded();
    let contract = terms("F", Product::Future { tick_value: d("1") });
    ledger
        .record("listed", LedgerEvent::Terms(contract))
        .unwrap();
    let expiry = LedgerEvent::Expire {
        instrument: "F".into(),
        underlying_price: d("10"),
        payment_date: D2,
    };
    ledger.record("expiry", expiry.clone()).unwrap();
    assert!(ledger.holdings()["F"].terminated);
    assert_eq!(ledger.position("F"), 0);
    assert_eq!(ledger.cash("RUB"), d("10000"));
    reject(&mut ledger, expiry, "unknown or terminated");
}
