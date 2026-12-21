//! Price-priority sweeps of the simulator's consumable liquidity.
//! The sweep is read-only until the portfolio accepts the entire execution.

use crate::{
    Decimal, DecimalError, ExecutionError, ExecutionReport, Fill, MarketOrder, PriceLevels,
    ReplayConfig, Side,
};

impl From<DecimalError> for ExecutionError {
    fn from(_: DecimalError) -> Self {
        Self::Overflow
    }
}

/// Display precision for VWAP, average cost and ratios. Never round cash or fees.
pub(crate) const PRECISION: u32 = 12;

/// Return the report and exact notional without copying the book or mutating depth.
/// A limit is inclusive. Unfilled units are cancelled at the end of the sweep.
pub(crate) fn sweep(
    order: &MarketOrder,
    limit: Option<Decimal>,
    levels: &PriceLevels,
    config: &ReplayConfig,
) -> Result<(ExecutionReport, Decimal), ExecutionError> {
    if limit.is_some_and(|p| p.coefficient() <= 0) {
        return Err(ExecutionError::InvalidPrice);
    }
    let mut report = ExecutionReport {
        fills: Vec::new(),
        vwap: None,
        remainder: order.quantity,
        fees: Decimal::default(),
        impact_proxy: Decimal::default(),
    };
    let mut notional = Decimal::default();
    let mut iter = levels.iter();
    while report.remainder > 0 {
        let next = match order.side {
            Side::Buy => iter.next(),
            Side::Sell => iter.next_back(),
        };
        let Some((&price, &available)) = next else {
            break;
        };
        // MOEX encodes market orders with price zero. They cannot provide liquidity.
        if price.coefficient() == 0 || available == 0 {
            continue;
        }
        if price.coefficient() < 0 {
            return Err(ExecutionError::InvalidPrice);
        }
        if limit.is_some_and(|bound| match order.side {
            Side::Buy => price > bound,
            Side::Sell => price < bound,
        }) {
            break;
        }
        let quantity = report.remainder.min(available);
        let value = price.checked_mul_u64(quantity)?;
        let fee = value.checked_mul(config.fee_schedule.rate)?;
        let impact = config.impact.per_unit.checked_mul_u64(quantity)?;
        notional = notional.checked_add(value)?;
        report.fees = report.fees.checked_add(fee)?;
        report.impact_proxy = report.impact_proxy.checked_add(impact)?;
        report.fills.push(Fill {
            price,
            quantity,
            fee,
            impact,
        });
        report.remainder -= quantity;
    }
    let filled = order.quantity - report.remainder;
    if filled > 0 {
        report.vwap = Some(notional.checked_div(Decimal::new(filled.into(), 0)?, PRECISION)?);
    }
    Ok((report, notional))
}

/// Called under the same exclusive borrow as the successful sweep. Each touched
/// level appears exactly once, with quantity bounded by its available depth.
pub(crate) fn consume(levels: &mut PriceLevels, fills: &[Fill]) {
    for fill in fills {
        let available = levels.get_mut(&fill.price).expect("swept price must exist");
        *available -= fill.quantity;
        if *available == 0 {
            levels.remove(&fill.price);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InstrumentId;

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
    fn ioc_stops_at_inclusive_limit_in_both_directions() {
        let levels = PriceLevels::from([(d("0"), 9), (d("10"), 1), (d("11"), 2), (d("12"), 3)]);
        for (side, prices, remaining, value) in [
            (Side::Buy, [d("10"), d("11")], 5, d("32")),
            (Side::Sell, [d("12"), d("11")], 3, d("58")),
        ] {
            let (r, notional) = sweep(
                &order(side, 8),
                Some(d("11")),
                &levels,
                &ReplayConfig::default(),
            )
            .unwrap();
            assert_eq!(notional, value);
            assert_eq!(r.fills.iter().map(|f| f.price).collect::<Vec<_>>(), prices);
            assert_eq!(r.remainder, remaining);
            let mut depth = levels.clone();
            consume(&mut depth, &r.fills);
            assert_eq!(depth.len(), 2);
            assert_eq!(depth.get(&d("0")), Some(&9));
        }
    }

    #[test]
    fn invalid_limit_and_non_marketable_ioc_do_not_trade() {
        let levels = PriceLevels::from([(d("9.01"), 10)]);
        let cfg = ReplayConfig::default();
        for limit in [d("0"), d("-1")] {
            assert_eq!(
                sweep(&order(Side::Buy, 1), Some(limit), &levels, &cfg),
                Err(ExecutionError::InvalidPrice)
            );
        }
        let (r, notional) = sweep(&order(Side::Buy, 1), Some(d("9")), &levels, &cfg).unwrap();
        assert_eq!(r.remainder, 1);
        assert!(r.fills.is_empty());
        assert_eq!(r.vwap, None);
        assert_eq!(notional, d("0"));
    }

    #[test]
    fn exact_sweep_notional_is_independent_of_vwap_rounding() {
        let mut cfg = ReplayConfig::default();
        cfg.fee_schedule.rate = d("0.007");
        cfg.impact.per_unit = d("0.05");
        let mut levels = PriceLevels::from([(d("10.1"), 1), (d("11.2"), 5)]);
        let (r, notional) = sweep(&order(Side::Buy, 3), None, &levels, &cfg).unwrap();
        assert_eq!(notional, d("32.5"));
        assert_eq!(r.vwap, Some(d("10.833333333333")));
        assert_eq!(r.fees, d("0.2275"));
        assert_eq!(r.impact_proxy, d("0.15"));
        consume(&mut levels, &r.fills);
        assert_eq!(levels, PriceLevels::from([(d("11.2"), 3)]));
    }
}
