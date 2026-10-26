use super::{Decimal, MAX_DECIMAL_SCALE};

#[test]
fn malformed_internal_scales_take_defensive_decimal_paths() {
    let malformed = Decimal {
        coefficient: 12,
        scale: MAX_DECIMAL_SCALE + 1,
    };
    let valid = Decimal {
        coefficient: 3,
        scale: 0,
    };

    assert_eq!(
        std::fmt::write(&mut String::new(), format_args!("{malformed}")),
        Err(std::fmt::Error)
    );
    assert_eq!(malformed.cmp(&valid), std::cmp::Ordering::Greater);
    assert_eq!(valid.cmp(&malformed), std::cmp::Ordering::Less);
    assert_eq!(
        malformed.checked_add(valid),
        Err(super::DecimalError::Invalid)
    );
    assert_eq!(
        malformed.checked_sub(valid),
        Err(super::DecimalError::Invalid)
    );
    assert_eq!(
        malformed.checked_mul(valid),
        Err(super::DecimalError::Invalid)
    );
    assert_eq!(
        malformed.checked_div(valid, 0),
        Err(super::DecimalError::Invalid)
    );
    assert_eq!(
        malformed.checked_mul_u64(1),
        Err(super::DecimalError::Invalid)
    );

    let mut output = String::new();
    assert_eq!(
        std::fmt::write(&mut output, format_args!("{valid}")),
        Ok(())
    );
    assert_eq!(output, "3");
}

#[test]
fn engine_rejects_an_event_with_a_malformed_internal_decimal_scale() {
    let mut engine = crate::BacktestEngine::new(crate::tests::config("100")).unwrap();
    let event = crate::OrderEvent {
        sequence: crate::EventSeq(1),
        instrument: crate::InstrumentId("X".into()),
        side: crate::Side::Buy,
        timestamp: crate::Timestamp {
            raw: "100000000000".into(),
            micros_since_midnight: 36_000_000_000,
        },
        order_id: crate::OrderId(1),
        action: crate::OrderAction::Add,
        price: Decimal {
            coefficient: 1,
            scale: MAX_DECIMAL_SCALE + 1,
        },
        volume: 1,
        trade_id: None,
        trade_price: None,
    };

    assert_eq!(
        engine.apply_event(event),
        Err(crate::RunError::Book(crate::BookError::InvalidEvent))
    );
}
