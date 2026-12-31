//! Canonical base-ten values. Native checked arithmetic handles ordinary prices.
//! Wider intermediates are used only when an exact result might otherwise be lost.
use num_bigint::BigInt;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

pub const MAX_DECIMAL_SCALE: u32 = 38;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct Decimal {
    pub(crate) coefficient: i128,
    pub(crate) scale: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecimalError {
    Invalid,
    Overflow,
    DivisionByZero,
}
impl fmt::Display for DecimalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for DecimalError {}
impl From<DecimalError> for String {
    fn from(error: DecimalError) -> Self {
        error.to_string()
    }
}

impl Decimal {
    pub fn coefficient(self) -> i128 {
        self.coefficient
    }
    pub fn scale(self) -> u32 {
        self.scale
    }
    pub fn new(coefficient: i128, scale: u32) -> Result<Self, DecimalError> {
        if scale > MAX_DECIMAL_SCALE {
            return Err(DecimalError::Invalid);
        }
        Ok(Self::normalized(coefficient, scale))
    }
    pub fn try_new(coefficient: i128, scale: u32) -> Result<Self, DecimalError> {
        Self::new(coefficient, scale)
    }
    fn normalized(mut coefficient: i128, mut scale: u32) -> Self {
        if coefficient == 0 {
            return Self::default();
        }
        while scale > 0 && coefficient % 10 == 0 {
            coefficient /= 10;
            scale -= 1;
        }
        Self { coefficient, scale }
    }

    pub(crate) fn from_wide(mut coefficient: BigInt, mut scale: u32) -> Result<Self, DecimalError> {
        while scale > 0 && &coefficient % 10u8 == BigInt::ZERO {
            coefficient /= 10u8;
            scale -= 1;
        }
        if scale > MAX_DECIMAL_SCALE {
            return Err(DecimalError::Overflow);
        }
        Ok(Self {
            coefficient: i128::try_from(coefficient).map_err(|_| DecimalError::Overflow)?,
            scale,
        })
    }

    fn sum(self, other: Self, subtract: bool) -> Result<Self, DecimalError> {
        let scale = self.scale.max(other.scale);
        let lhs = 10i128.pow(scale - self.scale);
        let rhs = 10i128.pow(scale - other.scale);
        let combine = if subtract {
            i128::checked_sub
        } else {
            i128::checked_add
        };
        if let Some(result) = self
            .coefficient
            .checked_mul(lhs)
            .zip(other.coefficient.checked_mul(rhs))
            .and_then(|(a, b)| combine(a, b))
        {
            return Ok(Self::normalized(result, scale));
        }
        let a = BigInt::from(self.coefficient) * lhs;
        let b = BigInt::from(other.coefficient) * rhs;
        Self::from_wide(if subtract { a - b } else { a + b }, scale)
    }

    pub fn checked_add(self, other: Self) -> Result<Self, DecimalError> {
        self.sum(other, false)
    }
    pub fn checked_sub(self, other: Self) -> Result<Self, DecimalError> {
        self.sum(other, true)
    }

    /// Apply (incoming, outgoing) amounts without forcing any intermediate
    /// balance or the net of an individual pair to fit in a Decimal.
    pub(crate) fn checked_net(
        mut self,
        mut flows: impl Iterator<Item = (Self, Self)>,
    ) -> Result<Self, DecimalError> {
        while let Some((incoming, outgoing)) = flows.next() {
            let next = if incoming.coefficient == 0 {
                self.checked_sub(outgoing)
            } else {
                self.checked_add(incoming)
                    .and_then(|v| v.checked_sub(outgoing))
            };
            if let Ok(value) = next {
                self = value;
            } else {
                let scaled = |v: Self| {
                    BigInt::from(v.coefficient) * BigInt::from(10).pow(MAX_DECIMAL_SCALE - v.scale)
                };
                let initial = scaled(self) + scaled(incoming) - scaled(outgoing);
                let total = flows.fold(initial, |value, (plus, minus)| {
                    value + scaled(plus) - scaled(minus)
                });
                return Self::from_wide(total, MAX_DECIMAL_SCALE);
            }
        }
        Ok(self)
    }

    pub fn checked_mul(self, other: Self) -> Result<Self, DecimalError> {
        let scale = self.scale + other.scale;
        if let Some(product) = self.coefficient.checked_mul(other.coefficient) {
            let result = Self::normalized(product, scale);
            if result.scale > MAX_DECIMAL_SCALE {
                return Err(DecimalError::Overflow);
            }
            return Ok(result);
        }
        Self::from_wide(BigInt::from(self.coefficient) * other.coefficient, scale)
    }

    /// Divide, truncating toward zero to at most `precision` places after the point.
    pub fn checked_div(self, other: Self, precision: u32) -> Result<Self, DecimalError> {
        if precision > MAX_DECIMAL_SCALE {
            return Err(DecimalError::Invalid);
        }
        if other.coefficient == 0 {
            return Err(DecimalError::DivisionByZero);
        }
        let numerator_scale = (precision + other.scale).saturating_sub(self.scale);
        let denominator_scale = self.scale.saturating_sub(precision + other.scale);
        let expand = |n: i128, power| n.checked_mul(10i128.checked_pow(power)?);
        if let Some(quotient) = expand(self.coefficient, numerator_scale)
            .zip(expand(other.coefficient, denominator_scale))
            .and_then(|(a, b)| a.checked_div(b))
        {
            return Ok(Self::normalized(quotient, precision));
        }
        let numerator = BigInt::from(self.coefficient) * BigInt::from(10).pow(numerator_scale);
        let denominator = BigInt::from(other.coefficient) * BigInt::from(10).pow(denominator_scale);
        Self::from_wide(numerator / denominator, precision)
    }

    /// Compute `self * numerator / denominator` with one truncation toward
    /// zero. Only the final coefficient must fit in i128. This avoids
    /// overflowing a temporary basis when closing part of a large position.
    pub fn checked_mul_div_u64(
        self,
        numerator: u64,
        denominator: u64,
        precision: u32,
    ) -> Result<Self, DecimalError> {
        self.checked_mul_div(
            Self::new(numerator.into(), 0)?,
            Self::new(denominator.into(), 0)?,
            precision,
        )
    }

    pub(crate) fn checked_mul_div(
        self,
        numerator: Self,
        denominator: Self,
        precision: u32,
    ) -> Result<Self, DecimalError> {
        if precision > MAX_DECIMAL_SCALE {
            return Err(DecimalError::Invalid);
        }
        if denominator.coefficient == 0 {
            return Err(DecimalError::DivisionByZero);
        }
        let scale = self.scale + numerator.scale;
        if let Some(product) = self.coefficient.checked_mul(numerator.coefficient) {
            let value = Self::normalized(product, scale);
            if value.scale <= MAX_DECIMAL_SCALE {
                return value.checked_div(denominator, precision);
            }
        }
        let target = precision + denominator.scale;
        let scaled = BigInt::from(self.coefficient)
            * numerator.coefficient
            * BigInt::from(10).pow(target.saturating_sub(scale));
        let divisor = BigInt::from(denominator.coefficient)
            * BigInt::from(10).pow(scale.saturating_sub(target));
        Self::from_wide(scaled / divisor, precision)
    }

    pub fn checked_mul_u64(self, value: u64) -> Result<Self, DecimalError> {
        self.checked_mul(Self {
            coefficient: value.into(),
            scale: 0,
        })
    }
}

// Decimal values cross all wire and journal boundaries as strings. JSON
// numbers would silently lose precision in common non-Rust consumers.
impl Serialize for Decimal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Decimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl FromStr for Decimal {
    type Err = DecimalError;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        let negative = text.starts_with('-');
        let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
        let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
        if (whole.is_empty() && fraction.is_empty()) || fraction.len() > MAX_DECIMAL_SCALE as usize
        {
            return Err(DecimalError::Invalid);
        }
        // Accumulate with the final sign so that the minimum i128 also round trips.
        let fraction = fraction.trim_end_matches('0');
        let mut coefficient = 0i128;
        for byte in whole.bytes().chain(fraction.bytes()) {
            if !byte.is_ascii_digit() {
                return Err(DecimalError::Invalid);
            }
            let digit = i128::from(byte - b'0');
            coefficient = coefficient
                .checked_mul(10)
                .and_then(|v| v.checked_add(if negative { -digit } else { digit }))
                .ok_or(DecimalError::Overflow)?;
        }
        Ok(Self {
            coefficient,
            scale: fraction.len() as u32,
        })
    }
}
impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.scale == 0 {
            return write!(f, "{}", self.coefficient);
        }
        if self.coefficient < 0 {
            f.write_str("-")?;
        }
        let magnitude = self.coefficient.unsigned_abs();
        let factor = 10u128.pow(self.scale);
        write!(
            f,
            "{}.{:0width$}",
            magnitude / factor,
            magnitude % factor,
            width = self.scale as usize
        )
    }
}
impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.scale.cmp(&other.scale) {
            Ordering::Equal => self.coefficient.cmp(&other.coefficient),
            Ordering::Greater => other.cmp(self).reverse(),
            Ordering::Less => {
                // Overflow places the expanded coefficient strictly outside the
                // representable range of the right-hand coefficient.
                match self
                    .coefficient
                    .checked_mul(10i128.pow(other.scale - self.scale))
                {
                    Some(left) => left.cmp(&other.coefficient),
                    None => self.coefficient.cmp(&0),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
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
        fn proration_and_offsetting_flows_use_the_final_range(
            a in any::<i128>(), b in any::<i128>(), c in any::<i128>(),
            x in 0..=38u32, y in 0..=38u32, z in 0..=38u32, precision in 0..=38u32,
        ) {
            let amount = Decimal::new(a, x).unwrap();
            let numerator = Decimal::new(b, y).unwrap();
            let denominator = Decimal::new(c, z).unwrap();
            let expected = if c == 0 {
                Err(DecimalError::DivisionByZero)
            } else {
                let dividend = BigInt::from(a) * b * BigInt::from(10).pow(precision + z);
                let divisor = BigInt::from(c) * BigInt::from(10).pow(x + y);
                Decimal::from_wide(dividend / divisor, precision)
            };
            prop_assert_eq!(amount.checked_mul_div(numerator, denominator, precision), expected);
            let flows = [(numerator, denominator), (denominator, numerator)];
            prop_assert_eq!(amount.checked_net(flows.into_iter()), Ok(amount));
        }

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
}
