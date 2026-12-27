use super::*;

#[test]
fn rejected_events_leave_no_postings_and_do_not_reserve_ids() {
    let mut ledger = funded();
    let before = ledger.clone();
    let invalid = [
        LedgerEvent::Settle { through: 20240531 },
        LedgerEvent::Restrict {
            currency: "RUB".into(),
            amount: d("-1"),
        },
        LedgerEvent::BorrowCost {
            currency: "RUB".into(),
            amount: d("-1"),
            payment_date: D1,
        },
        LedgerEvent::Fill {
            terms: terms("S", Product::Equity),
            fill: fill("different-id", Side::Buy, "10", 2),
        },
    ];
    for event in invalid {
        assert!(ledger.record("retry", event).is_err());
        assert_eq!(ledger, before);
    }
    assert!(ledger.deposit("RUB", d("0")).is_err());
    assert!(ledger
        .record(" ", LedgerEvent::Settle { through: D2 })
        .is_err());
    assert_eq!(ledger, before);
    assert!(ledger
        .record("retry", LedgerEvent::Settle { through: D2 })
        .unwrap());
    assert_eq!(ledger.journal().len(), before.journal().len() + 1);
}

#[test]
fn checkpoint_replay_rejects_duplicate_events_and_forged_balances() {
    let checkpoint = serde_json::to_value(funded()).unwrap();
    assert_eq!(
        serde_json::from_value::<Ledger>(checkpoint.clone()).unwrap(),
        funded()
    );
    let mut duplicate = checkpoint.clone();
    let entries = duplicate["journal"].as_array_mut().unwrap();
    entries.push(entries[0].clone());
    let error = serde_json::from_value::<Ledger>(duplicate).unwrap_err();
    assert!(error.to_string().contains("duplicate ledger event"));

    let mut forged = checkpoint.clone();
    forged["balances"] = serde_json::json!({"RUB": "10000000"});
    assert!(serde_json::from_value::<Ledger>(forged).is_err());
    let mut missing_id = checkpoint;
    missing_id["journal"][0]["id"] = "".into();
    assert!(serde_json::from_value::<Ledger>(missing_id).is_err());
}

#[test]
fn zero_fx_exposure_needs_no_rate_but_open_holdings_need_marks() {
    let mut ledger = funded();
    ledger.deposit("USD", d("12")).unwrap();
    let empty = BTreeMap::new();
    assert!(ledger.equity(&empty, &quotes("USD", "0")).is_err());
    ledger
        .record(
            "withdraw",
            LedgerEvent::Transfer {
                currency: "USD".into(),
                amount: d("-12"),
            },
        )
        .unwrap();
    assert_eq!(ledger.equity(&empty, &empty).unwrap(), d("10000"));
    let mut today = fill("spot", Side::Buy, "4", 3);
    today.settlement_date = D1;
    ledger.book(&terms("S", Product::Equity), &today).unwrap();
    assert_eq!(ledger.cash("RUB"), d("9988"));
    assert_eq!(ledger.holdings()["S"].settled, 3);
    assert_eq!(ledger.valuation(&empty).unwrap_err(), "missing mark for S");
}

#[test]
fn position_and_delivery_overflow_roll_back_the_whole_transaction() {
    let mut ledger = funded();
    let stock = terms("S", Product::Equity);
    for quantity in [0, u64::MAX] {
        assert!(ledger
            .book(&stock, &fill("short", Side::Sell, "1", quantity))
            .is_err());
    }
    ledger
        .book(&stock, &fill("short", Side::Sell, "1", i64::MAX as u64))
        .unwrap();
    let before = ledger.clone();
    for quantity in [1, 2] {
        let error = ledger
            .book(&stock, &fill("excess", Side::Sell, "1", quantity))
            .unwrap_err();
        assert_eq!(error, "position overflow");
        assert_eq!(ledger, before);
    }
    // Offset trade-date risk today. Tomorrow's pending deliveries can still overflow.
    let mut offset = fill("offset", Side::Buy, "1", 3);
    offset.settlement_date = D1;
    ledger.book(&stock, &offset).unwrap();
    let before = ledger.clone();
    let error = ledger
        .book(&stock, &fill("late", Side::Sell, "1", 2))
        .unwrap_err();
    assert_eq!(error, "delivery overflow");
    assert_eq!(ledger, before);
}
