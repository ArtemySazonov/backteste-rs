use std::fmt;
use std::str::FromStr;

pub(super) const MAX_DECIMAL_SCALE: u32 = 38;
pub(super) const DEFAULT_MAX_EXECUTION_REPORTS: usize = 1_000_000;
pub(super) const DEFAULT_MAX_POSITION: u64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Decimal {
    coefficient: i128,
    scale: u32,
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
        let mut value = Self { coefficient, scale };
        value.normalize();
        Ok(value)
    }
    pub fn try_new(coefficient: i128, scale: u32) -> Result<Self, DecimalError> {
        Self::new(coefficient, scale)
    }
    fn normalize(&mut self) {
        while self.scale > 0 && self.coefficient % 10 == 0 {
            self.coefficient /= 10;
            self.scale -= 1;
        }
    }
    fn aligned(self, other: Self) -> Result<(i128, i128, u32), DecimalError> {
        if self.scale > MAX_DECIMAL_SCALE || other.scale > MAX_DECIMAL_SCALE {
            return Err(DecimalError::Invalid);
        }
        let scale = self.scale.max(other.scale);
        let left = self
            .coefficient
            .checked_mul(pow10(scale - self.scale)?)
            .ok_or(DecimalError::Overflow)?;
        let right = other
            .coefficient
            .checked_mul(pow10(scale - other.scale)?)
            .ok_or(DecimalError::Overflow)?;
        Ok((left, right, scale))
    }
    pub fn checked_add(self, other: Self) -> Result<Self, DecimalError> {
        let (a, b, scale) = self.aligned(other)?;
        Self::new(a.checked_add(b).ok_or(DecimalError::Overflow)?, scale)
    }
    pub fn checked_sub(self, other: Self) -> Result<Self, DecimalError> {
        let (a, b, scale) = self.aligned(other)?;
        Self::new(a.checked_sub(b).ok_or(DecimalError::Overflow)?, scale)
    }
    pub fn checked_mul(self, other: Self) -> Result<Self, DecimalError> {
        if self.scale > MAX_DECIMAL_SCALE || other.scale > MAX_DECIMAL_SCALE {
            return Err(DecimalError::Invalid);
        }
        Self::new(
            self.coefficient
                .checked_mul(other.coefficient)
                .ok_or(DecimalError::Overflow)?,
            self.scale
                .checked_add(other.scale)
                .ok_or(DecimalError::Overflow)?,
        )
    }
    pub fn checked_div(self, other: Self, precision: u32) -> Result<Self, DecimalError> {
        if self.scale > MAX_DECIMAL_SCALE
            || other.scale > MAX_DECIMAL_SCALE
            || precision > MAX_DECIMAL_SCALE
        {
            return Err(DecimalError::Invalid);
        }
        if other.coefficient == 0 {
            return Err(DecimalError::DivisionByZero);
        }
        let numerator = self
            .coefficient
            .checked_mul(pow10(
                precision
                    .checked_add(other.scale)
                    .ok_or(DecimalError::Overflow)?,
            )?)
            .ok_or(DecimalError::Overflow)?;
        let denominator = pow10(self.scale)?
            .checked_mul(other.coefficient)
            .ok_or(DecimalError::Overflow)?;
        Self::new(
            numerator
                .checked_div(denominator)
                .ok_or(DecimalError::Overflow)?,
            precision,
        )
    }
    pub fn checked_mul_u64(self, value: u64) -> Result<Self, DecimalError> {
        if self.scale > MAX_DECIMAL_SCALE {
            return Err(DecimalError::Invalid);
        }
        Self::new(
            self.coefficient
                .checked_mul(i128::from(value))
                .ok_or(DecimalError::Overflow)?,
            self.scale,
        )
    }
}
fn pow10(scale: u32) -> Result<i128, DecimalError> {
    (0..scale).try_fold(1i128, |v, _| {
        v.checked_mul(10).ok_or(DecimalError::Overflow)
    })
}

#[cfg(test)]
#[path = "tests/decimal_invariants.rs"]
mod invariant_tests;

impl FromStr for Decimal {
    type Err = DecimalError;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        if text.is_empty() {
            return Err(DecimalError::Invalid);
        }
        let negative = text.starts_with('-');
        let unsigned = text
            .strip_prefix('-')
            .or_else(|| text.strip_prefix('+'))
            .unwrap_or(text);
        let mut parts = unsigned.split('.');
        let whole = parts.next().ok_or(DecimalError::Invalid)?;
        let fraction = parts.next().unwrap_or("");
        if parts.next().is_some()
            || (whole.is_empty() && fraction.is_empty())
            || !whole.bytes().all(|b| b.is_ascii_digit())
            || !fraction.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(DecimalError::Invalid);
        }
        if fraction.len() > MAX_DECIMAL_SCALE as usize {
            return Err(DecimalError::Invalid);
        }
        let digits = format!("{}{}", if whole.is_empty() { "0" } else { whole }, fraction);
        let mut coefficient = digits.parse::<i128>().map_err(|_| DecimalError::Overflow)?;
        if negative {
            coefficient = coefficient.checked_neg().ok_or(DecimalError::Overflow)?;
        }
        Self::new(
            coefficient,
            fraction
                .len()
                .try_into()
                .map_err(|_| DecimalError::Overflow)?,
        )
    }
}
impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.scale > MAX_DECIMAL_SCALE {
            return Err(fmt::Error);
        }
        let negative = self.coefficient < 0;
        let digits = self.coefficient.unsigned_abs().to_string();
        if negative {
            write!(f, "-")?;
        }
        if self.scale == 0 {
            return write!(f, "{digits}");
        }
        let scale = self.scale as usize;
        if digits.len() <= scale {
            write!(f, "0.{}{}", "0".repeat(scale - digits.len()), digits)
        } else {
            write!(
                f,
                "{}.{}",
                &digits[..digits.len() - scale],
                &digits[digits.len() - scale..]
            )
        }
    }
}
impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        if self.scale > MAX_DECIMAL_SCALE || other.scale > MAX_DECIMAL_SCALE {
            return self
                .coefficient
                .cmp(&other.coefficient)
                .then(self.scale.cmp(&other.scale));
        }
        let left_negative = self.coefficient < 0;
        let right_negative = other.coefficient < 0;
        if left_negative != right_negative {
            return if left_negative {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        let left = self.coefficient.unsigned_abs().to_string();
        let right = other.coefficient.unsigned_abs().to_string();
        let left_integer_digits = left.len() as i64 - i64::from(self.scale);
        let right_integer_digits = right.len() as i64 - i64::from(other.scale);
        let magnitude = left_integer_digits
            .cmp(&right_integer_digits)
            .then_with(|| {
                let length = left
                    .len()
                    .max(right.len())
                    .max(self.scale as usize)
                    .max(other.scale as usize);
                let left = format!("{}{}", left, "0".repeat(length.saturating_sub(left.len())));
                let right = format!(
                    "{}{}",
                    right,
                    "0".repeat(length.saturating_sub(right.len()))
                );
                left.cmp(&right)
            });
        if left_negative {
            magnitude.reverse()
        } else {
            magnitude
        }
    }
}
