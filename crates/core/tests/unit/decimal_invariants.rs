use super::dec;
use crate::{Decimal, DecimalError, MAX_DECIMAL_SCALE};

#[test]
fn malformed_scales_are_rejected_at_construction_and_deserialization() {
    // Decimal fields are crate-private. Validate every public way of accepting
    // an out-of-range decimal before an order can reach the book.
    for scale in [MAX_DECIMAL_SCALE + 1, u32::MAX] {
        assert_eq!(Decimal::new(1, scale), Err(DecimalError::Invalid));
        assert_eq!(Decimal::try_new(1, scale), Err(DecimalError::Invalid));
        assert_eq!(
            Decimal::default().checked_div(Decimal::new(1, 0).unwrap(), scale),
            Err(DecimalError::Invalid)
        );
    }
    let too_precise = format!("0.{}1", "0".repeat(MAX_DECIMAL_SCALE as usize));
    assert!(too_precise.parse::<Decimal>().is_err());
    let json = serde_json::to_string(&too_precise).unwrap();
    assert!(serde_json::from_str::<Decimal>(&json).is_err());
    let valid = Decimal::new(1, MAX_DECIMAL_SCALE).unwrap();
    assert_eq!(
        serde_json::from_str::<Decimal>(&serde_json::to_string(&valid).unwrap()).unwrap(),
        valid
    );
}

#[test]
fn decimal_is_exact_and_checked() {
    assert_eq!(dec("1.2300").to_string(), "1.23");
    assert_eq!(
        dec("0.1").checked_add(dec("0.2")).unwrap().to_string(),
        "0.3"
    );
    assert_eq!(dec("0.9").cmp(&dec("1")), std::cmp::Ordering::Less);
    assert!(Decimal::new(i128::MAX, 0)
        .unwrap()
        .checked_mul(Decimal::new(10, 0).unwrap())
        .is_err());
    assert!(Decimal::new(1, MAX_DECIMAL_SCALE + 1).is_err());
    assert!(Decimal::try_new(1, MAX_DECIMAL_SCALE + 1).is_err());
    assert!(format!("1.{}", "0".repeat(MAX_DECIMAL_SCALE as usize + 1))
        .parse::<Decimal>()
        .is_err());
    assert_eq!(
        dec("0.0").cmp(&Decimal::new(0, 0).unwrap()),
        std::cmp::Ordering::Equal
    );
}

#[test]
fn decimal_errors_format_and_checked_operations_reject_invalid_values() {
    assert_eq!(DecimalError::Overflow.to_string(), "Overflow");
    assert_eq!(dec("-0.25").to_string(), "-0.25");
    assert_eq!(dec("+0.5").to_string(), "0.5");
    assert_eq!(dec(".5").to_string(), "0.5");
    assert_eq!(dec("1").to_string(), "1");
    assert!("".parse::<Decimal>().is_err());
    assert!(".".parse::<Decimal>().is_err());
    assert!("1.2.3".parse::<Decimal>().is_err());
    assert!("x".parse::<Decimal>().is_err());
    assert!(format!("1.{}", "0".repeat(39)).parse::<Decimal>().is_err());
    assert!("170141183460469231731687303715884105728"
        .parse::<Decimal>()
        .is_err());

    assert_eq!(dec("1").checked_sub(dec("2")).unwrap(), dec("-1"));
    assert_eq!(
        dec("-0.1").partial_cmp(&dec("0.1")),
        Some(std::cmp::Ordering::Less)
    );
    assert_eq!(
        dec("0.1").partial_cmp(&dec("-0.1")),
        Some(std::cmp::Ordering::Greater)
    );
    assert_eq!(dec("-2").cmp(&dec("-10")), std::cmp::Ordering::Greater);
    assert_eq!(dec("1").checked_div(dec("3"), 2).unwrap(), dec("0.33"));
    assert_eq!(
        dec("1").checked_div(dec("0"), 2),
        Err(DecimalError::DivisionByZero)
    );

    let maximum = Decimal::new(i128::MAX, 0).unwrap();
    let minimum = Decimal::new(i128::MIN, 0).unwrap();
    assert_eq!(maximum.checked_add(dec("1")), Err(DecimalError::Overflow));
    assert_eq!(minimum.checked_sub(dec("1")), Err(DecimalError::Overflow));
    assert_eq!(maximum.checked_add(dec("0.1")), Err(DecimalError::Overflow));
    assert_eq!(maximum.checked_mul(dec("2")), Err(DecimalError::Overflow));
    let finest = dec(&format!("0.{}1", "0".repeat(37)));
    assert_eq!(finest.checked_mul(finest), Err(DecimalError::Overflow));
    // Intermediate scale expansion can exceed i128, but the normalized
    // quotient still fits. Only an unrepresentable result should fail.
    assert_eq!(dec("1").checked_div(dec("0.1"), 38), Ok(dec("10")));
    assert_eq!(
        maximum.checked_div(dec("3"), 1),
        Err(DecimalError::Overflow)
    );
    assert_eq!(dec("0.1").checked_div(maximum, 1), Ok(Decimal::default()));
    assert_eq!(maximum.checked_mul_u64(2), Err(DecimalError::Overflow));
}
