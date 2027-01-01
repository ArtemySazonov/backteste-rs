use backteste_rs_core::*;
use std::collections::BTreeMap;

const D1: u32 = 20240603;
const D2: u32 = 20240604;
fn d(value: &str) -> Decimal {
    value.parse().unwrap()
}
fn terms(id: &str, product: Product) -> InstrumentTerms {
    InstrumentTerms {
        id: id.into(),
        version: 1,
        currency: "RUB".into(),
        lot_size: 1,
        tick_size: d("0.01"),
        settlement_days: 1,
        product,
    }
}
fn fill(id: &str, side: Side, price: &str, quantity: u64) -> Booking {
    Booking {
        id: id.into(),
        price: d(price),
        quantity,
        side,
        fee: d("0"),
        fee_currency: "RUB".into(),
        settlement_date: D2,
    }
}
fn funded() -> Ledger {
    let mut l = Ledger::default();
    l.deposit("RUB", d("10000")).unwrap();
    l.settle(D1).unwrap();
    l
}
fn quotes(id: &str, price: &str) -> BTreeMap<String, Decimal> {
    BTreeMap::from([(id.into(), d(price))])
}
fn equity(l: &Ledger, id: &str, price: &str) -> Decimal {
    l.equity(&quotes(id, price), &BTreeMap::new()).unwrap()
}

#[test]
fn contracts_are_effective_dated_and_decimal_wire_values_are_exact() {
    let mut t = terms("S", Product::Equity);
    t.lot_size = 10;
    t.validate_order(d("10.21"), 20).unwrap();
    assert!(t.validate_order(d("10.211"), 10).is_err());
    assert!(t.validate_order(d("10"), 19).is_err());
    let mut schedule = ContractSchedule::default();
    schedule.insert(D1, t.clone()).unwrap();
    assert!(schedule.insert(D2, t.clone()).is_err());
    t.version += 1;
    t.lot_size = 1;
    schedule.insert(D2, t.clone()).unwrap();
    assert!(schedule.at("S", 20240531).is_err());
    assert_eq!(schedule.at("S", D1).unwrap().lot_size, 10);
    assert_eq!(schedule.at("S", D2).unwrap(), &t);
    assert!(schedule.at("S", 20240631).is_err());
    let wide = d("9007199254740993.00000000000000001");
    assert_eq!(
        serde_json::to_string(&wide).unwrap(),
        "\"9007199254740993.00000000000000001\""
    );
    assert!(serde_json::from_str::<Decimal>("9007199254740993").is_err());
}

#[test]
fn settlement_restrictions_idempotency_and_checkpoint_rebuild() {
    let mut l = funded();
    let t = terms("S", Product::Equity);
    let mut buy = fill("buy", Side::Buy, "10", 10);
    buy.fee = d("1");
    assert!(l.book(&t, &buy).unwrap());
    assert!(!l.book(&t, &buy).unwrap());
    l.book(&t, &fill("sell", Side::Sell, "12", 3)).unwrap();
    l.record(
        "collateral",
        LedgerEvent::Restrict {
            currency: "RUB".into(),
            amount: d("30"),
        },
    )
    .unwrap();
    assert_eq!((l.cash("RUB"), l.available("RUB")), (d("9999"), d("9869")));
    assert_eq!(l.position("S"), 7);
    assert_eq!(l.holdings()["S"].settled, 0);
    assert_eq!(equity(&l, "S", "11"), d("10012"));
    let v = l.valuation(&quotes("S", "11")).unwrap()["RUB"];
    assert_eq!((v.realized_pnl, v.unrealized_pnl), (d("5"), d("7")));
    let checkpoint = serde_json::to_string(&l).unwrap();
    assert_eq!(serde_json::from_str::<Ledger>(&checkpoint).unwrap(), l);
    let original = l.clone();
    buy.fee = d("2");
    assert!(l.book(&t, &buy).is_err());
    let mut partial = fill("late-fail", Side::Sell, "12", 1);
    partial.fee_currency = "??".into();
    assert!(l.book(&t, &partial).is_err());
    assert_eq!(l, original);
    l.settle(D2).unwrap();
    l.settle(D2).unwrap();
    assert_eq!((l.cash("RUB"), l.available("RUB")), (d("9935"), d("9905")));
    assert_eq!(l.holdings()["S"].settled, 7);
    assert_eq!(equity(&l, "S", "11"), d("10012"));
    for row in l.journal().iter().flat_map(|entry| &entry.postings) {
        assert!(row.amount > d("0"));
        assert_ne!(row.debit, row.credit);
    }
}

#[test]
fn short_split_dividend_borrow_and_flip() {
    let mut l = funded();
    let t = terms("S", Product::Equity);
    l.book(&t, &fill("short", Side::Sell, "40", 3)).unwrap();
    l.record(
        "split",
        LedgerEvent::Split {
            instrument: "S".into(),
            numerator: 2,
            denominator: 1,
        },
    )
    .unwrap();
    assert_eq!(l.position("S"), -6);
    assert_eq!(l.holdings()["S"].deliveries[&D2], -6);
    assert!(l
        .record(
            "fraction",
            LedgerEvent::Split {
                instrument: "S".into(),
                numerator: 1,
                denominator: 4
            }
        )
        .is_err());
    l.record(
        "div",
        LedgerEvent::Distribution {
            instrument: "S".into(),
            units: -6,
            per_unit: d("2"),
            payment_date: D2,
        },
    )
    .unwrap();
    l.record(
        "borrow",
        LedgerEvent::BorrowCost {
            currency: "RUB".into(),
            amount: d("1"),
            payment_date: D2,
        },
    )
    .unwrap();
    l.book(&t, &fill("flip", Side::Buy, "17", 7)).unwrap();
    assert_eq!(l.position("S"), 1);
    assert_eq!(l.holdings()["S"].basis, d("17"));
    assert_eq!(l.balances()["RUB"].realized_pnl, d("5"));
    assert_eq!(equity(&l, "S", "18"), d("10006"));
}

#[test]
fn bond_dirty_price_coupon_amortization_and_redemption() {
    let mut l = funded();
    let mut bond = terms(
        "B",
        Product::Bond {
            nominal: d("1000"),
            accrued: d("5"),
        },
    );
    l.book(&bond, &fill("buy", Side::Buy, "99", 2)).unwrap();
    assert_eq!(l.available("RUB"), d("8010"));
    l.record(
        "coupon",
        LedgerEvent::Distribution {
            instrument: "B".into(),
            units: 2,
            per_unit: d("10"),
            payment_date: D2,
        },
    )
    .unwrap();
    bond.product = Product::Bond {
        nominal: d("750"),
        accrued: d("0"),
    };
    bond.version = 2;
    assert!(l
        .record("bypass", LedgerEvent::Terms(bond.clone()))
        .is_err());
    l.record(
        "amortize",
        LedgerEvent::Amortize {
            terms: bond.clone(),
            payment_date: D2,
        },
    )
    .unwrap();
    assert_eq!(l.holdings()["B"].basis, d("1492.5"));
    assert_eq!(equity(&l, "B", "100"), d("10030"));
    l.record(
        "redeem",
        LedgerEvent::Redeem {
            instrument: "B".into(),
            payment_date: D2,
        },
    )
    .unwrap();
    l.settle(D2).unwrap();
    assert_eq!(l.position("B"), 0);
    assert_eq!(l.cash("RUB"), d("10030"));
    assert_eq!(l.balances()["RUB"].realized_pnl, d("30"));
    assert!(l.book(&bond, &fill("late", Side::Buy, "100", 1)).is_err());
}

#[test]
fn fx_two_legs_distinct_value_dates_and_translation() {
    let mut l = funded();
    let fx = terms("USD_TOM", Product::Fx { base: "USD".into() });
    l.book(&fx, &fill("buy", Side::Buy, "91", 50)).unwrap();
    assert_eq!(l.position("USD_TOM"), 0);
    assert_eq!(
        (l.available("RUB"), l.available("USD")),
        (d("5450"), d("0"))
    );
    let marks = BTreeMap::new();
    assert!(l.equity(&marks, &marks).is_err());
    assert_eq!(l.equity(&marks, &quotes("USD", "92")).unwrap(), d("10050"));
    assert_eq!(
        l.fx_translation(&marks, &quotes("USD", "91"), &quotes("USD", "92"))
            .unwrap(),
        d("50")
    );
    l.settle(D2).unwrap();
    assert_eq!((l.cash("RUB"), l.cash("USD")), (d("5450"), d("50")));
    let mut same_day = fill("sell", Side::Sell, "93", 10);
    same_day.fee_currency = "USD".into();
    same_day.fee = d("0.1");
    l.book(&terms("USD_TOD", fx.product), &same_day).unwrap();
    assert_eq!(
        (l.available("RUB"), l.available("USD")),
        (d("6380"), d("39.9"))
    );
}

#[test]
fn later_fx_receipts_cannot_fund_an_earlier_delivery() {
    let mut l = funded();
    l.deposit("USD", d("20")).unwrap();
    let fx = terms("USD", Product::Fx { base: "USD".into() });
    let mut buy = fill("later", Side::Buy, "90", 50);
    buy.settlement_date = 20240605;
    buy.fee_currency = "USD".into();
    buy.fee = d("1");
    l.book(&fx, &buy).unwrap();
    let mut sell = fill("earlier", Side::Sell, "92", 40);
    sell.fee = d("2");
    l.book(&fx, &sell).unwrap();
    let equity = |l: &Ledger| l.equity(&BTreeMap::new(), &quotes("USD", "92")).unwrap();
    assert_eq!((l.cash("USD"), l.available("USD")), (d("19"), d("-21")));
    assert_eq!(l.available("RUB"), d("5498"));
    assert_eq!(equity(&l), d("11846"));
    l.settle(D2).unwrap();
    assert_eq!((l.cash("USD"), l.available("USD")), (d("-21"), d("-21")));
    assert_eq!(l.available("RUB"), d("9178"));
    assert_eq!(equity(&l), d("11846"));
    l.settle(buy.settlement_date).unwrap();
    assert_eq!((l.cash("USD"), l.available("USD")), (d("29"), d("29")));
    assert_eq!(l.cash("RUB"), d("9178"));
    assert_eq!(equity(&l), d("11846"));
}

#[test]
fn futures_clearing_does_not_double_count_variation_margin() {
    let mut l = funded();
    let mut t = terms(
        "F",
        Product::Future {
            tick_value: d("10"),
        },
    );
    t.tick_size = d("0.5");
    assert!(t.notional(d("100.01"), 1).is_err());
    l.book(&t, &fill("buy", Side::Buy, "100", 2)).unwrap();
    assert_eq!(l.available("RUB"), d("10000"));
    assert_eq!(equity(&l, "F", "103"), d("10120"));
    l.record(
        "clear",
        LedgerEvent::Clear {
            instrument: "F".into(),
            price: d("103"),
            payment_date: D1,
        },
    )
    .unwrap();
    assert_eq!(l.cash("RUB"), d("10120"));
    assert_eq!(equity(&l, "F", "103"), d("10120"));
    l.book(&t, &fill("sell", Side::Sell, "102", 1)).unwrap();
    assert_eq!(equity(&l, "F", "102"), d("10080"));
    l.record(
        "close",
        LedgerEvent::Expire {
            instrument: "F".into(),
            underlying_price: d("102"),
            payment_date: D2,
        },
    )
    .unwrap();
    l.settle(D2).unwrap();
    assert_eq!(l.position("F"), 0);
    assert_eq!(l.cash("RUB"), d("10080"));
}

fn option(kind: OptionKind, margined: bool) -> InstrumentTerms {
    terms(
        "O",
        Product::Option {
            kind,
            strike: d("100"),
            underlying: "S".into(),
            multiplier: 10,
            margined,
        },
    )
}

#[test]
fn option_premium_and_variation_settle_to_the_same_intrinsic_payoff() {
    for margined in [false, true] {
        let mut l = funded();
        let t = option(OptionKind::Put, margined);
        l.book(&t, &fill("buy", Side::Buy, "2", 2)).unwrap();
        assert_eq!(
            l.available("RUB"),
            if margined { d("10000") } else { d("9960") }
        );
        if margined {
            l.record(
                "vm",
                LedgerEvent::Clear {
                    instrument: "O".into(),
                    price: d("4"),
                    payment_date: D1,
                },
            )
            .unwrap();
            assert_eq!(l.cash("RUB"), d("10040"));
        }
        l.record(
            "expire",
            LedgerEvent::Expire {
                instrument: "O".into(),
                underlying_price: d("90"),
                payment_date: D2,
            },
        )
        .unwrap();
        l.settle(D2).unwrap();
        assert_eq!(l.cash("RUB"), d("10160"));
        assert_eq!(l.balances()["RUB"].realized_pnl, d("160"));
    }
}

#[test]
fn physical_calls_and_puts_cover_exercise_and_assignment() {
    for (kind, side, units) in [
        (OptionKind::Call, Side::Buy, 10),
        (OptionKind::Call, Side::Sell, -10),
        (OptionKind::Put, Side::Buy, -10),
        (OptionKind::Put, Side::Sell, 10),
    ] {
        let mut l = funded();
        l.book(&option(kind, false), &fill("open", side, "1", 1))
            .unwrap();
        l.record(
            "exercise",
            LedgerEvent::Exercise {
                instrument: "O".into(),
                contracts: 1,
                underlying: terms("S", Product::Equity),
                settlement_date: D2,
            },
        )
        .unwrap();
        assert_eq!(l.position("O"), 0);
        assert_eq!(l.position("S"), units);
        let price = if kind == OptionKind::Call {
            "110"
        } else {
            "90"
        };
        assert_eq!(
            equity(&l, "S", price),
            if side == Side::Buy {
                d("10090")
            } else {
                d("9910")
            }
        );
    }
}

#[test]
fn futures_option_exercise_converts_the_underlying_multiplier() {
    let mut l = funded();
    let t = option(OptionKind::Call, true);
    let mut underlying = terms("S", Product::Future { tick_value: d("5") });
    underlying.tick_size = d("0.5");
    l.book(&t, &fill("buy", Side::Buy, "2", 2)).unwrap();
    l.record(
        "exercise",
        LedgerEvent::Exercise {
            instrument: "O".into(),
            contracts: 2,
            underlying,
            settlement_date: D2,
        },
    )
    .unwrap();
    assert_eq!(l.position("S"), 2);
    assert_eq!(equity(&l, "S", "110"), d("10160"));
}

#[test]
fn margined_put_assignment_reverses_futures_only_after_both_legs_validate() {
    let mut l = funded();
    let mut future = terms("S", Product::Future { tick_value: d("5") });
    future.version = 2;
    future.tick_size = d("0.5");
    l.book(&future, &fill("short", Side::Sell, "105", 1))
        .unwrap();
    l.book(
        &option(OptionKind::Put, true),
        &fill("write", Side::Sell, "2", 2),
    )
    .unwrap();
    l.record(
        "vm",
        LedgerEvent::Clear {
            instrument: "O".into(),
            price: d("4"),
            payment_date: D1,
        },
    )
    .unwrap();
    let assignment = |underlying| LedgerEvent::Exercise {
        instrument: "O".into(),
        contracts: 2,
        underlying,
        settlement_date: D2,
    };
    let before = l.clone();
    let mut stale = future.clone();
    stale.version = 1;
    assert!(l.record("assignment", assignment(stale)).is_err());
    assert_eq!(l, before);
    l.record("assignment", assignment(future)).unwrap();
    assert_eq!((l.position("O"), l.position("S")), (0, 1));
    assert_eq!(l.holdings()["S"].basis, d("1000"));
    assert_eq!(l.available("RUB"), d("9960"));
    assert_eq!(equity(&l, "S", "90"), d("9990"));
    l.settle(D2).unwrap();
    assert_eq!(l.holdings()["S"].settled, 1);
    assert_eq!(l.cash("RUB"), d("10090"));
    assert_eq!(l.balances()["RUB"].realized_pnl, d("90"));
    assert_eq!(equity(&l, "S", "90"), d("9990"));
}

#[test]
fn partial_sales_allocate_all_basis_on_final_close_and_are_settlement_neutral() {
    let mut l = funded();
    let t = terms("S", Product::Equity);
    l.book(&t, &fill("buy", Side::Buy, "7", 2)).unwrap();
    l.book(&t, &fill("buy-more", Side::Buy, "9", 1)).unwrap();
    for index in 0..3 {
        l.book(&t, &fill(&format!("sell-{index}"), Side::Sell, "11", 1))
            .unwrap();
        assert_eq!(equity(&l, "S", "11"), d("10010"));
    }
    assert_eq!(l.holdings()["S"].basis, d("0"));
    assert_eq!(l.balances()["RUB"].realized_pnl, d("10"));
    l.settle(D2).unwrap();
    assert_eq!(l.cash("RUB"), d("10010"));
}

#[test]
fn broker_margin_is_a_component_of_blocked_cash_and_is_reset_by_an_unclassified_report() {
    let mut l = funded();
    let report = |amount: &str| LedgerEvent::Collateral {
        currency: "RUB".into(),
        restricted: d("600"),
        initial_margin: d(amount),
    };
    for bad in ["-1", "600.01"] {
        assert!(l.record("hold", report(bad)).is_err());
        assert_eq!(l.available("RUB"), d("10000"));
    }
    assert!(l.record("hold", report("500")).unwrap());
    assert_eq!(l.available("RUB"), d("9400"));
    assert_eq!(l.balances()["RUB"].initial_margin, d("500"));
    assert!(!l.record("hold", report("500")).unwrap());
    assert!(l.record("hold", report("501")).is_err());
    let mut l: Ledger = serde_json::from_slice(&serde_json::to_vec(&l).unwrap()).unwrap();
    assert_eq!(l.balances()["RUB"].initial_margin, d("500"));
    l.record(
        "replacement",
        LedgerEvent::Restrict {
            currency: "RUB".into(),
            amount: d("600"),
        },
    )
    .unwrap();
    assert_eq!(l.balances()["RUB"].initial_margin, d("0"));
    assert_eq!(l.available("RUB"), d("9400"));
}

#[test]
fn signed_basis_is_prorated_before_narrowing_large_products() {
    let mut t = terms("S", Product::Equity);
    t.tick_size = Decimal::new(1, 26).unwrap();
    let opening = "234.56789123456789123456789123";
    for (open, close, remaining) in [
        (Side::Buy, Side::Sell, "469.13578246913578246979789123"),
        (Side::Sell, Side::Buy, "-469.13578246913578246979789123"),
    ] {
        let mut l = funded();
        l.deposit("RUB", d("300000000")).unwrap();
        l.book(&t, &fill("open", open, opening, 1_000_001)).unwrap();
        l.book(&t, &fill("partial", close, "234", 999_999)).unwrap();
        assert_eq!(l.holdings()["S"].basis, d(remaining));
        l.book(&t, &fill("close", close, "234", 2)).unwrap();
        assert_eq!(l.holdings()["S"].basis, d("0"));
    }
}

#[test]
fn convenience_deposit_never_reuses_an_external_journal_id() {
    let mut l = Ledger::default();
    let transfer = LedgerEvent::Transfer {
        currency: "RUB".into(),
        amount: d("100"),
    };
    l.record("funding:1", transfer.clone()).unwrap();
    l.deposit("RUB", d("100")).unwrap();
    assert_eq!(l.cash("RUB"), d("200"));
    assert!(!l.record("funding:1", transfer).unwrap());
    l.deposit("USD", d("50")).unwrap();
    assert_eq!(l.cash("USD"), d("50"));
    assert_eq!(l.journal().len(), 3);
    assert_eq!(
        serde_json::from_slice::<Ledger>(&serde_json::to_vec(&l).unwrap()).unwrap(),
        l
    );
}

#[test]
fn valuation_nets_large_offsetting_obligations_without_releasing_gross_payables() {
    let mut l = Ledger::default();
    l.deposit("RUB", d("1")).unwrap();
    let mut t = terms("S", Product::Equity);
    t.tick_size = d("1");
    let price = i128::MAX.to_string();
    l.book(&t, &fill("buy", Side::Buy, &price, 1)).unwrap();
    l.book(&t, &fill("sell", Side::Sell, &price, 1)).unwrap();
    let due = l.balances()["RUB"].pending[&D2];
    assert_eq!((due.receivable, due.payable), (d(&price), d(&price)));
    assert_eq!(l.available("RUB"), d("1").checked_sub(d(&price)).unwrap());
    assert_eq!(equity(&l, "S", "1"), d("1"));
    l.settle(D2).unwrap();
    assert_eq!(l.available("RUB"), d("1"));
    assert_eq!(equity(&l, "S", "1"), d("1"));
}

#[test]
fn settlement_only_narrows_the_final_cash_balance() {
    let mut l = Ledger::default();
    let mut t = terms("S", Product::Equity);
    t.tick_size = d("1");
    let price = i128::MAX.to_string();
    l.deposit("RUB", d(&price)).unwrap();
    l.book(&t, &fill("buy", Side::Buy, &price, 1)).unwrap();
    l.record(
        "income",
        LedgerEvent::Distribution {
            instrument: "S".into(),
            units: 1,
            per_unit: d("0.1"),
            payment_date: D2,
        },
    )
    .unwrap();
    assert_eq!(l.available("RUB"), d("0"));
    assert_eq!(l.balances()["RUB"].total_cash().unwrap(), d("0.1"));
    l.record(
        "collateral",
        LedgerEvent::Restrict {
            currency: "RUB".into(),
            amount: d("0.1"),
        },
    )
    .unwrap();
    assert_eq!(l.available("RUB"), d("-0.1"));
    l.settle(D2).unwrap();
    assert_eq!(l.cash("RUB"), d("0.1"));
    assert_eq!(l.available("RUB"), d("0"));
}

#[test]
fn settlement_overflow_rolls_back_deliveries_and_all_currencies() {
    let mut l = Ledger::default();
    let mut t = terms("S", Product::Equity);
    t.tick_size = d("1");
    let price = i128::MAX.to_string();
    l.deposit("RUB", d("1")).unwrap();
    l.book(&t, &fill("short", Side::Sell, &price, 1)).unwrap();
    let mut eur = terms("E", Product::Equity);
    eur.currency = "EUR".into();
    l.book(&eur, &fill("buy", Side::Buy, "10", 2)).unwrap();
    let before = l.clone();
    assert!(l.settle(D2).is_err());
    assert_eq!(l, before);
    l.record(
        "withdraw",
        LedgerEvent::Transfer {
            currency: "RUB".into(),
            amount: d("-1"),
        },
    )
    .unwrap();
    l.settle(D2).unwrap();
    assert_eq!(l.cash("RUB"), d(&price));
    assert_eq!(l.cash("EUR"), d("-20"));
    assert_eq!(l.holdings()["S"].settled, -1);
    assert_eq!(l.holdings()["E"].settled, 2);
}

#[test]
fn amortization_prorates_signed_decimal_basis_before_narrowing() {
    for (side, remaining) in [
        (Side::Buy, "500.00000000000000005"),
        (Side::Sell, "-500.00000000000000005"),
    ] {
        let mut l = funded();
        let mut t = terms(
            "B",
            Product::Bond {
                nominal: d("1000.0000000000000001"),
                accrued: d("0"),
            },
        );
        l.book(&t, &fill("open", side, "100", 1)).unwrap();
        t.version += 1;
        t.product = Product::Bond {
            nominal: d("500.00000000000000005"),
            accrued: d("0"),
        };
        l.record(
            "amortize",
            LedgerEvent::Amortize {
                terms: t,
                payment_date: D2,
            },
        )
        .unwrap();
        assert_eq!(l.holdings()["B"].basis, d(remaining));
        assert_eq!(l.balances()["RUB"].realized_pnl, d("0"));
        assert_eq!(equity(&l, "B", "100"), d("10000"));
    }
}

#[test]
fn invalid_final_futures_mark_cannot_terminate_a_flat_instrument() {
    let mut l = funded();
    l.record(
        "register",
        LedgerEvent::Terms(terms("F", Product::Future { tick_value: d("1") })),
    )
    .unwrap();
    let before = l.clone();
    let expire = |price| LedgerEvent::Expire {
        instrument: "F".into(),
        underlying_price: d(price),
        payment_date: D2,
    };
    for invalid in ["-1", "1.001"] {
        assert!(l.record("expiry", expire(invalid)).is_err());
        assert_eq!(l, before);
    }
    assert!(l.record("expiry", expire("1")).unwrap());
    assert!(l.holdings()["F"].terminated);
}

#[path = "accounting/validation.rs"]
mod validation;
