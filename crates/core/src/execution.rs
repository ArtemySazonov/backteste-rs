//! Independent paper sweeps of the current immutable historical book.
//! Only a new market-data event can change the depth visible to the next order.

use crate::{
    Book, Decimal, DecimalError, ExecutionError, ExecutionReport, Fill, MarketOrder, Side,
};

impl std::fmt::Display for ExecutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownInstrument => "unknown instrument",
            Self::InvalidPrice => "invalid price",
            Self::Unavailable => "execution unavailable",
            Self::InvalidQuantity => "invalid order quantity",
            Self::InsufficientCash => "insufficient cash",
            Self::InsufficientPosition => "insufficient inventory",
            Self::Overflow => "execution arithmetic overflow",
            Self::ReportLimit => "execution report limit reached",
            Self::PositionLimit => "position limit exceeded",
        })
    }
}

impl std::error::Error for ExecutionError {}

impl From<DecimalError> for ExecutionError {
    fn from(_: DecimalError) -> Self {
        Self::Overflow
    }
}

impl ExecutionReport {
    /// The sum of partial fills is bounded by the submitted quantity.
    pub fn executed_volume(&self) -> u64 {
        self.fills.iter().map(|fill| fill.quantity).sum()
    }
}

/// Display precision for VWAP, average cost and ratios. Never round cash or fees.
pub(crate) const PRECISION: u32 = 12;

/// Round an inclusive protection price **towards** the reference so an IOC
/// never crosses the configured fractional tolerance. Returning an error when
/// the interval contains no valid tick prevents an accidental market fallback.
/// This is price arithmetic only. The caller supplies a trusted, current
/// reference and separately checks the marketability of the resulting limit.
pub fn protective_limit(
    side: Side,
    reference: Decimal,
    fraction: Decimal,
    tick: Decimal,
) -> Result<Decimal, ExecutionError> {
    let zero = Decimal::default();
    let one = Decimal::new(1, 0)?;
    if reference <= zero || tick <= zero || fraction < zero || fraction >= one {
        return Err(ExecutionError::InvalidPrice);
    }
    let price = match rounded_boundary(side, reference, fraction, tick) {
        Err(DecimalError::Overflow) => wide_boundary(side, reference, fraction, tick)?,
        result => result?,
    };
    if (side == Side::Buy && price < reference) || (side == Side::Sell && price > reference) {
        return Err(ExecutionError::InvalidPrice);
    }
    Ok(price)
}

fn rounded_boundary(
    side: Side,
    reference: Decimal,
    fraction: Decimal,
    tick: Decimal,
) -> Result<Decimal, DecimalError> {
    let distance = reference.checked_mul(fraction)?;
    let boundary = match side {
        Side::Buy => reference.checked_add(distance)?,
        Side::Sell => reference.checked_sub(distance)?,
    };
    let rounded = boundary.checked_div(tick, 0)?.checked_mul(tick)?;
    if side == Side::Sell && rounded < boundary {
        rounded.checked_add(tick)
    } else {
        Ok(rounded)
    }
}

/// A sub-tick distance or a very large tick count can exceed Decimal
/// even when the final limit fits. Keep the ratio exact until rounding.
#[cold]
fn wide_boundary(
    side: Side,
    reference: Decimal,
    fraction: Decimal,
    tick: Decimal,
) -> Result<Decimal, DecimalError> {
    use num_bigint::BigInt;

    let power = |scale| BigInt::from(10u8).pow(scale);
    let factor = match side {
        Side::Buy => power(fraction.scale()) + fraction.coefficient(),
        Side::Sell => power(fraction.scale()) - fraction.coefficient(),
    };
    let numerator = factor * reference.coefficient() * power(tick.scale());
    let denominator = power(reference.scale() + fraction.scale()) * tick.coefficient();
    let count = match side {
        Side::Buy => numerator / denominator,
        Side::Sell => (numerator + &denominator - 1u8) / denominator,
    };
    Decimal::from_wide(count * tick.coefficient(), tick.scale())
}

/// Quote a market or inclusive IOC order without a portfolio. No inventory or
/// cash checks apply, and fees and impact are always zero.
pub fn quote(
    order: &MarketOrder,
    limit: Option<Decimal>,
    book: &Book,
) -> Result<ExecutionReport, ExecutionError> {
    sweep(order, limit, book, Decimal::default()).map(|(report, _)| report)
}

/// Walk validated, best-first liquidity without allocating or modifying it.
/// Supply asks for a buy and bids for a sell. The caller validates positive
/// prices, positive sizes, side and price priority at the feed boundary.
/// Yields (price, executable units) until the request is satisfied, the next
/// price exceeds the inclusive limit, or the supplied book runs out.
///
/// ```
/// use backteste_rs_core::{sweep_levels, Decimal, Side};
/// let p = |n| Decimal::new(n, 0).unwrap();
/// let asks = [(p(10), 30), (p(11), 50), (p(12), 10)];
/// let fills = sweep_levels(Side::Buy, 70, Some(p(11)), asks.iter().copied()).unwrap();
/// assert_eq!(fills.collect::<Vec<_>>(), [(p(10), 30), (p(11), 40)]);
/// ```
pub fn sweep_levels(
    side: Side,
    quantity: u64,
    limit: Option<Decimal>,
    opposite: impl IntoIterator<Item = (Decimal, u64)>,
) -> Result<impl Iterator<Item = (Decimal, u64)>, ExecutionError> {
    if quantity == 0 {
        return Err(ExecutionError::InvalidQuantity);
    }
    if limit.is_some_and(|p| p.coefficient() <= 0) {
        return Err(ExecutionError::InvalidPrice);
    }
    let mut remaining = quantity;
    let mut levels = opposite.into_iter();
    Ok(std::iter::from_fn(move || {
        if remaining == 0 {
            return None;
        }
        let (price, available) = levels.next()?;
        if limit.is_some_and(|bound| match side {
            Side::Buy => price > bound,
            Side::Sell => price < bound,
        }) {
            return None;
        }
        let take = remaining.min(available);
        remaining -= take;
        Some((price, take))
    })
    .fuse())
}

/// Compute paper fills and exact notional without copying or mutating depth.
/// A limit is inclusive. Unfilled units are cancelled at the end of the sweep.
pub(crate) fn sweep(
    order: &MarketOrder,
    limit: Option<Decimal>,
    book: &Book,
    fee_rate: Decimal,
) -> Result<(ExecutionReport, Decimal), ExecutionError> {
    let opposite = match order.side {
        Side::Buy => Side::Sell,
        Side::Sell => Side::Buy,
    };
    let fills = sweep_levels(order.side, order.quantity, limit, book.quotes(opposite))?;
    if book.instrument().is_some_and(|id| id != &order.instrument) {
        return Err(ExecutionError::UnknownInstrument);
    }
    let mut report = ExecutionReport {
        fills: Vec::new(),
        vwap: None,
        remainder: order.quantity,
        fees: Decimal::default(),
        impact_proxy: Decimal::default(),
    };
    let mut notional = Decimal::default();
    for (price, quantity) in fills {
        let value = price.checked_mul_u64(quantity)?;
        let fee = value.checked_mul(fee_rate)?;
        notional = notional.checked_add(value)?;
        report.fees = report.fees.checked_add(fee)?;
        report.fills.push(Fill {
            price,
            quantity,
            fee,
            impact: Decimal::default(),
        });
        report.remainder -= quantity;
    }
    let filled = order.quantity - report.remainder;
    if filled > 0 {
        report.vwap = Some(notional.checked_div(Decimal::new(filled.into(), 0)?, PRECISION)?);
    }
    Ok((report, notional))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{tests::book_of, InstrumentId};

    fn d(value: &str) -> Decimal {
        value.parse().unwrap()
    }

    fn order(side: Side, quantity: u64) -> MarketOrder {
        MarketOrder {
            instrument: InstrumentId("TEST".into()),
            side,
            quantity,
        }
    }

    #[test]
    fn repeatable_fee_free_ioc_quotes_in_both_directions() {
        let levels = [("0", 9), ("10", 1), ("11", 2), ("12", 3)];
        let book = book_of("TEST", &levels, &levels);
        for (side, prices, remaining) in [
            (Side::Buy, [d("10"), d("11")], 5),
            (Side::Sell, [d("12"), d("11")], 3),
        ] {
            let request = order(side, 8);
            let report = quote(&request, Some(d("11")), &book).unwrap();
            assert_eq!(
                report.fills.iter().map(|f| f.price).collect::<Vec<_>>(),
                prices
            );
            assert_eq!(report.remainder, remaining);
            assert_eq!(report.executed_volume(), request.quantity - remaining);
            assert_eq!(report.fees, d("0"));
            assert_eq!(report.impact_proxy, d("0"));
            assert!(report
                .fills
                .iter()
                .all(|f| f.impact == d("0") && f.fee == d("0")));
            assert_eq!(quote(&request, Some(d("11")), &book), Ok(report));
            assert_eq!(quote(&request, None, &book).unwrap().remainder, 2);
        }
    }

    #[test]
    fn invalid_requests_and_non_marketable_ioc_do_not_trade() {
        let book = book_of("TEST", &[], &[("9.01", 10)]);
        for limit in [d("0"), d("-1")] {
            assert_eq!(
                quote(&order(Side::Buy, 1), Some(limit), &book),
                Err(ExecutionError::InvalidPrice)
            );
        }
        assert_eq!(
            quote(&order(Side::Buy, 0), None, &book),
            Err(ExecutionError::InvalidQuantity)
        );
        let mut other = order(Side::Buy, 1);
        other.instrument = InstrumentId("OTHER".into());
        assert_eq!(
            quote(&other, None, &book),
            Err(ExecutionError::UnknownInstrument)
        );
        let r = quote(&order(Side::Buy, 1), Some(d("9")), &book).unwrap();
        assert_eq!(r.remainder, 1);
        assert!(r.fills.is_empty());
        assert_eq!(r.executed_volume(), 0);
        assert_eq!(r.vwap, None);
    }

    #[test]
    fn exact_sweep_notional_is_independent_of_vwap_rounding() {
        let book = book_of("TEST", &[], &[("10.1", 1), ("11.2", 5)]);
        let (r, notional) = sweep(&order(Side::Buy, 3), None, &book, d("0.007")).unwrap();
        assert_eq!(notional, d("32.5"));
        assert_eq!(r.vwap, Some(d("10.833333333333")));
        assert_eq!(r.fees, d("0.2275"));
        assert_eq!(r.impact_proxy, d("0"));
    }
}
