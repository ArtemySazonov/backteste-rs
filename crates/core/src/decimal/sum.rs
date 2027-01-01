//! Order-independent totals for settlements and portfolio valuation.
use super::{BigInt, Decimal, DecimalError, MAX_DECIMAL_SCALE};

// Products of two input decimals may need twice the scale until netted.
const WIDE_SCALE: u32 = 2 * MAX_DECIMAL_SCALE;

fn wide(value: Decimal) -> BigInt {
    BigInt::from(value.coefficient) * BigInt::from(10).pow(WIDE_SCALE - value.scale)
}

/// No allocation while the running balance fits. If it does not, keep
/// the exact residual through every remaining offset and narrow once.
pub(crate) enum DecimalSum {
    Native(Decimal),
    Wide(BigInt),
}

impl Default for DecimalSum {
    fn default() -> Self {
        Self::new(Decimal::default())
    }
}

impl DecimalSum {
    pub(super) fn new(value: Decimal) -> Self {
        Self::Native(value)
    }

    pub(crate) fn add(&mut self, value: Decimal) {
        self.apply(value, false)
    }

    pub(super) fn subtract(&mut self, value: Decimal) {
        self.apply(value, true)
    }

    fn apply(&mut self, value: Decimal, subtract: bool) {
        if value.coefficient == 0 {
            return;
        }
        if let Self::Native(sum) = self {
            if let Ok(next) = sum.sum(value, subtract) {
                *sum = next;
                return;
            }
        }
        let n = wide(value);
        self.add_wide(if subtract { -n } else { n });
    }

    pub(crate) fn add_product(&mut self, amount: Decimal, rate: Decimal) {
        if let Ok(product) = amount.checked_mul(rate) {
            self.add(product);
        } else {
            let shift = WIDE_SCALE - amount.scale - rate.scale;
            self.add_wide(
                BigInt::from(amount.coefficient) * rate.coefficient * BigInt::from(10).pow(shift),
            );
        }
    }

    fn add_wide(&mut self, value: BigInt) {
        match self {
            Self::Native(sum) => *self = Self::Wide(wide(*sum) + value),
            Self::Wide(sum) => *sum += value,
        }
    }

    pub(crate) fn finish(self) -> Result<Decimal, DecimalError> {
        match self {
            Self::Native(value) => Ok(value),
            Self::Wide(value) => Decimal::from_wide(value, WIDE_SCALE),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn only_a_representable_net_fx_amount_can_be_reported() {
        let smallest = Decimal::new(1, MAX_DECIMAL_SCALE).unwrap();
        let positive = Decimal::new(i128::MAX, 0).unwrap();
        let negative = Decimal::new(-i128::MAX, 0).unwrap();
        let mut sum = DecimalSum::default();
        sum.add_product(positive, positive);
        sum.add_product(smallest, smallest);
        sum.add_product(negative, positive);
        assert_eq!(sum.finish(), Err(DecimalError::Overflow));

        let mut sum = DecimalSum::new(smallest);
        sum.add_product(smallest, smallest);
        sum.add_product(Decimal::new(-1, MAX_DECIMAL_SCALE).unwrap(), smallest);
        assert_eq!(sum.finish(), Ok(smallest));
    }

    proptest! {
        #[test]
        fn offsetting_legs_do_not_change_the_balance(
            initial in any::<i128>(),
            scale in 0..=MAX_DECIMAL_SCALE,
            legs in prop::collection::vec((any::<i128>(), 0..=MAX_DECIMAL_SCALE), 0..12),
        ) {
            let start=Decimal::new(initial,scale).unwrap();
            let amounts:Vec<_>=legs.into_iter().map(|(n,k)| Decimal::new(n,k).unwrap()).collect();
            let mut sum=DecimalSum::new(start);
            for &amount in &amounts {
                sum.add(amount);
            }
            for &amount in &amounts {
                sum.subtract(amount);
            }
            prop_assert_eq!(sum.finish(),Ok(start));
        }
    }
}
