use crate::{execution::PRECISION, Decimal, MAX_DECIMAL_SCALE};
use num_bigint::BigInt;
use std::collections::VecDeque;

const MAX_LAGS: usize = 4096;
const UNIT: i128 = 10i128.pow(MAX_DECIMAL_SCALE);
const RESCALE: i128 = 10i128.pow(MAX_DECIMAL_SCALE - PRECISION);

// Keep samples and weights on the same integer grid. Even a product of
// two maximum-scale decimals stays exact until the final division.
fn scaled(x: Decimal) -> BigInt {
    BigInt::from(x.coefficient()) * 10i128.pow(MAX_DECIMAL_SCALE - x.scale())
}

enum Filter {
    Uniform { len: usize, sum: BigInt },
    Weighted(Vec<BigInt>),
}

/// Keep exact lag values and a bounded-state exponential mean. The
/// existing exact finite convolution backs SMA, weighted MA and AR.
pub(super) struct Window(Series);

enum Series {
    Convolution(Convolution),
    Lag {
        len: usize,
        queue: VecDeque<Decimal>,
    },
    Ema {
        len: usize,
        count: usize,
        mean: BigInt,
    },
}

impl Window {
    pub(super) fn lag(len: usize) -> Result<Self, String> {
        Self::bounded(len)?;
        Ok(Self(Series::Lag {
            len,
            queue: VecDeque::with_capacity(len),
        }))
    }
    pub(super) fn ema(len: usize) -> Result<Self, String> {
        Self::bounded(len)?;
        Ok(Self(Series::Ema {
            len,
            count: 0,
            mean: BigInt::ZERO,
        }))
    }
    fn bounded(len: usize) -> Result<(), String> {
        if (1..=MAX_LAGS).contains(&len) {
            Ok(())
        } else {
            Err(format!("expected 1..={MAX_LAGS} samples"))
        }
    }
    pub(super) fn ma(len: usize, decay: Decimal) -> Result<Self, String> {
        Ok(Self(Series::Convolution(Convolution::ma(len, decay)?)))
    }
    pub(super) fn ar(coefficients: Vec<Decimal>) -> Result<Self, String> {
        Ok(Self(Series::Convolution(Convolution::ar(coefficients)?)))
    }
    pub(super) fn len(&self) -> usize {
        match &self.0 {
            Series::Convolution(f) => f.len(),
            Series::Lag { len, .. } | Series::Ema { len, .. } => *len,
        }
    }
    pub(super) fn clear(&mut self) {
        match &mut self.0 {
            Series::Convolution(f) => f.clear(),
            Series::Lag { queue, .. } => queue.clear(),
            Series::Ema { count, mean, .. } => {
                *count = 0;
                *mean = BigInt::ZERO;
            }
        }
    }
    pub(super) fn push(&mut self, value: Decimal) -> Result<Option<Decimal>, String> {
        match &mut self.0 {
            Series::Convolution(f) => f.push(value),
            Series::Lag { len, queue } => {
                let prior = if queue.len() == *len {
                    queue.pop_front()
                } else {
                    None
                };
                queue.push_back(value);
                Ok(prior)
            }
            Series::Ema { len, count, mean } => {
                // Warm up on the arithmetic mean, then alpha = 2/(n+1).
                // Accumulate the seed at full input precision. Keep the
                // recursive mean on the same display grid as the other filters.
                if *count < *len {
                    *mean += scaled(value);
                    *count += 1;
                    if *count < *len {
                        return Ok(None);
                    }
                    *mean /= BigInt::from(*len) * RESCALE;
                } else {
                    let numerator = &*mean * (*len - 1) * RESCALE + scaled(value) * 2;
                    *mean = numerator / (BigInt::from(*len + 1) * RESCALE);
                }
                Ok(Some(Decimal::from_wide(mean.clone(), PRECISION)?))
            }
        }
    }
}

struct Convolution {
    filter: Filter,
    divisor: BigInt,
    samples: VecDeque<BigInt>,
}

impl Convolution {
    fn ma(max_lag: usize, decay: Decimal) -> Result<Self, String> {
        if !(1..=MAX_LAGS).contains(&max_lag) {
            return Err(format!("ma requires 1..={MAX_LAGS} samples"));
        }
        let one = Decimal::new(1, 0)?;
        if decay < Decimal::default() || decay > one {
            return Err("ma decay must be in [0, 1]".into());
        }
        let (filter, divisor) = if decay == one {
            let filter = Filter::Uniform {
                len: max_lag,
                sum: BigInt::ZERO,
            };
            (filter, BigInt::from(max_lag) * RESCALE)
        } else {
            // w[0] = 1. Truncate each successive w[k] * decay to 38 places
            // so that long windows never require unbounded precision.
            let decay = scaled(decay);
            let weights: Vec<_> =
                std::iter::successors(Some(BigInt::from(UNIT)), |w| Some(w * &decay / UNIT))
                    .take(max_lag)
                    .collect();
            let divisor = weights.iter().sum::<BigInt>() * RESCALE;
            (Filter::Weighted(weights), divisor)
        };
        Ok(Self {
            filter,
            divisor,
            samples: VecDeque::new(),
        })
    }

    pub(super) fn ar(coefficients: Vec<Decimal>) -> Result<Self, String> {
        if !(1..=MAX_LAGS).contains(&coefficients.len()) {
            return Err(format!("ar requires 1..={MAX_LAGS} coefficients"));
        }
        Ok(Self {
            filter: Filter::Weighted(coefficients.into_iter().map(scaled).collect()),
            divisor: BigInt::from(UNIT) * RESCALE,
            samples: VecDeque::new(),
        })
    }

    pub(super) fn len(&self) -> usize {
        match &self.filter {
            Filter::Uniform { len, .. } => *len,
            Filter::Weighted(weights) => weights.len(),
        }
    }

    pub(super) fn clear(&mut self) {
        self.samples.clear();
        if let Filter::Uniform { sum, .. } = &mut self.filter {
            *sum = BigInt::ZERO;
        }
    }

    /// One sample per eligible observation, newest first. Both filters
    /// wait for a full window and truncate toward zero at 12 places.
    pub(super) fn push(&mut self, value: Decimal) -> Result<Option<Decimal>, String> {
        let len = self.len();
        let value = scaled(value);
        let oldest = if self.samples.len() == len {
            self.samples.pop_back()
        } else {
            None
        };
        if let Filter::Uniform { sum, .. } = &mut self.filter {
            if let Some(oldest) = oldest {
                *sum -= oldest;
            }
            *sum += &value;
        }
        self.samples.push_front(value);
        if self.samples.len() < len {
            return Ok(None);
        }
        let result = match &self.filter {
            Filter::Uniform { sum, .. } => sum / &self.divisor,
            Filter::Weighted(weights) => {
                self.samples
                    .iter()
                    .zip(weights)
                    .map(|(x, w)| x * w)
                    .sum::<BigInt>()
                    / &self.divisor
            }
        };
        Ok(Some(Decimal::from_wide(result, PRECISION)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(value: &str) -> Decimal {
        value.parse().unwrap()
    }

    #[test]
    fn ma_warms_up_slides_and_resets() {
        for (decay, first, second) in [
            ("1", "3.5", "5"),
            ("0.5", "3.666666666666", "5.333333333333"),
            ("0", "4", "6"),
        ] {
            let mut ma = Window::ma(2, d(decay)).unwrap();
            assert_eq!(ma.push(d("3")), Ok(None));
            assert_eq!(ma.push(d("4")), Ok(Some(d(first))));
            assert_eq!(ma.push(d("6")), Ok(Some(d(second))));
            ma.clear();
            assert_eq!(ma.push(d("1.2")), Ok(None));
            assert_eq!(ma.push(d("1.2")), Ok(Some(d("1.2"))));
        }
    }

    #[test]
    fn ar_predicts_with_newest_coefficient_first() {
        let mut ar = Window::ar(vec![d("1.5"), d("-0.5")]).unwrap();
        assert_eq!(ar.push(d("1")), Ok(None));
        assert_eq!(ar.push(d("2")), Ok(Some(d("2.5"))));
        assert_eq!(
            ar.push(d("-0.000000000001")),
            Ok(Some(d("-1.000000000001")))
        );
    }

    #[test]
    fn long_decay_and_wide_values_only_fail_on_final_overflow() {
        let max = Decimal::new(i128::MAX, 0).unwrap();
        let mut ema = Window::ema(2).unwrap();
        assert_eq!(ema.push(max), Ok(None));
        assert_eq!(ema.push(max), Ok(Some(max)));
        assert_eq!(ema.push(max), Ok(Some(max)));
        let mut ma = Window::ma(MAX_LAGS, d("0.98765")).unwrap();
        for _ in 1..MAX_LAGS {
            assert_eq!(ma.push(max), Ok(None));
        }
        assert_eq!(ma.push(max), Ok(Some(max)));
        assert!(Window::ar(vec![d("2")]).unwrap().push(max).is_err());
    }

    #[test]
    fn validates_lags_and_decay() {
        for len in [0, MAX_LAGS + 1] {
            assert!(Window::ma(len, d("1")).is_err());
            assert!(Window::ar(vec![d("1"); len]).is_err());
        }
        for decay in ["-0.01", "1.01"] {
            assert!(Window::ma(1, d(decay)).is_err());
        }
    }
}
