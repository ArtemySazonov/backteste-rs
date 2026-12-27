use crate::{Decimal, DecimalError};

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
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
