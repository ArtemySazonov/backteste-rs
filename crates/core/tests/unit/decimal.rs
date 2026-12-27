use super::*;
use proptest::prelude::*;

#[test]
fn normalize_wide_intermediates_before_checking_final_range() {
    let large = Decimal::new(i128::MAX, 1).unwrap();
    let lattice = Decimal::new(i128::MAX / 10 + 1, 0).unwrap();
    assert_eq!(lattice.checked_sub(large), Decimal::new(3, 1));
    assert_eq!(large.checked_add(Decimal::new(3, 1).unwrap()), Ok(lattice));
    assert_eq!(large.checked_mul_u64(10), Decimal::new(i128::MAX, 0));
}

#[test]
fn decimal_extremes() {
    let tiny = Decimal::new(1, 38).unwrap();
    let large = Decimal::new(i128::MAX, 0).unwrap();
    let minimum = Decimal::new(i128::MIN, 0).unwrap();
    assert!(minimum < Decimal::default() && Decimal::default() < tiny && tiny < large);
    assert_eq!(minimum.to_string().parse::<Decimal>(), Ok(minimum));
    assert_eq!(format!("{}.00", i128::MAX).parse::<Decimal>(), Ok(large));
    assert_eq!(large.checked_div(large, 38), Decimal::new(1, 0));
    assert_eq!(tiny.checked_div(tiny, 38), Decimal::new(1, 0));
    assert_eq!(
        minimum.checked_div(Decimal::new(-1, 0).unwrap(), 1),
        Err(DecimalError::Overflow)
    );
    assert_eq!(large.checked_mul_u64(2), Err(DecimalError::Overflow));
    assert_eq!(tiny.checked_mul(tiny), Err(DecimalError::Overflow));
    assert_eq!(
        tiny.checked_div(Decimal::default(), 0),
        Err(DecimalError::DivisionByZero)
    );
    assert_eq!(
        Decimal::new(-1, 0)
            .unwrap()
            .checked_div(Decimal::new(3, 0).unwrap(), 3),
        Decimal::new(-333, 3)
    );
}

proptest! {
    #[test]
    fn round_trip_and_compare_against_wide_arithmetic(a in any::<i128>(), b in any::<i128>(), x in 0..=38u32, y in 0..=38u32) {
        let left = Decimal::new(a,x).unwrap();
        let right = Decimal::new(b,y).unwrap();
        prop_assert_eq!(left.to_string().parse::<Decimal>(), Ok(left));
        let scaled_a = BigInt::from(a) * BigInt::from(10).pow(y);
        let scaled_b = BigInt::from(b) * BigInt::from(10).pow(x);
        prop_assert_eq!(left.cmp(&right), scaled_a.cmp(&scaled_b));
    }
}

#[test]
fn a_wide_product_still_has_to_fit_the_supported_scale() {
    let tiny = Decimal::new(i128::MAX, 38).unwrap();
    let error = tiny.checked_mul(tiny).unwrap_err();
    assert_eq!(error, DecimalError::Overflow);
    assert_eq!(String::from(error), "Overflow");
}
