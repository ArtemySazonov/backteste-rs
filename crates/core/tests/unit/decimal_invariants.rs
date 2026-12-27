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
