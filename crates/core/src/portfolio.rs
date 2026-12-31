//! Shared long-only cash account. Revalue only the affected instrument on
//! each fill or historical trade. No full-portfolio scan is needed for metrics.

use std::collections::HashMap;

use crate::execution::{sweep, PRECISION};
use crate::{
    Book, Decimal, ExecutionError, ExecutionReport, InstrumentId, MarketOrder, ReplayConfig, Side,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Metrics {
    pub cash: Decimal,
    pub equity: Decimal,
    pub realized_pnl: Decimal,
    pub unrealized_pnl: Decimal,
    /// Sum of traded notionals in both directions, excluding fees.
    pub turnover: Decimal,
    /// Largest peak-to-trough loss as a nonnegative fraction of peak equity.
    pub max_drawdown: Decimal,
    /// Fractional return on initial cash, or zero for an unfunded account.
    pub total_return: Decimal,
}

#[derive(Clone, Copy)]
struct Basis {
    total: Decimal,
    average: Decimal,
    opening_mark: Decimal,
}

impl Basis {
    fn new(total: Decimal, quantity: u64, opening_mark: Decimal) -> Result<Self, ExecutionError> {
        let average = total.checked_div(Decimal::new(quantity.into(), 0)?, PRECISION)?;
        Ok(Self {
            total,
            average,
            opening_mark,
        })
    }

    /// Keep any cost allocation residue on the open shares. Liquidation takes
    /// the entire outstanding basis, including fractions below display precision.
    fn sold_cost(self, sold: u64, held: u64) -> Result<Decimal, ExecutionError> {
        if sold == held {
            return Ok(self.total);
        }
        Ok(self.total.checked_mul_div_u64(sold, held, PRECISION)?)
    }
}

pub struct Portfolio {
    initial: Decimal,
    peak: Decimal,
    metrics: Metrics,
    positions: HashMap<InstrumentId, u64>,
    bases: HashMap<InstrumentId, Basis>,
    marks: HashMap<InstrumentId, Decimal>,
}

impl Portfolio {
    pub fn new(starting_cash: Decimal) -> Self {
        Self {
            initial: starting_cash,
            peak: starting_cash,
            metrics: Metrics {
                cash: starting_cash,
                equity: starting_cash,
                ..Metrics::default()
            },
            positions: HashMap::new(),
            bases: HashMap::new(),
            marks: HashMap::new(),
        }
    }

    pub fn positions(&self) -> &HashMap<InstrumentId, u64> {
        &self.positions
    }

    pub fn average_cost(&self, id: &InstrumentId) -> Option<Decimal> {
        self.bases.get(id).map(|b| b.average)
    }

    pub fn cash(&self) -> Decimal {
        self.metrics.cash
    }

    pub fn metrics(&self) -> Result<Metrics, ExecutionError> {
        Ok(self.metrics)
    }

    /// Update a local copy first so an arithmetic error cannot partially change
    /// the account.
    fn revalue(&self, next: &mut Metrics, delta: Decimal) -> Result<Decimal, ExecutionError> {
        next.equity = self.metrics.equity.checked_add(delta)?;
        let pnl = next.equity.checked_sub(self.initial)?;
        next.unrealized_pnl = pnl.checked_sub(next.realized_pnl)?;
        if self.initial.coefficient() > 0 {
            next.total_return = pnl.checked_div(self.initial, PRECISION)?;
        }
        let peak = self.peak.max(next.equity);
        if peak.coefficient() > 0 && next.equity < peak {
            let drawdown = peak
                .checked_sub(next.equity)?
                .checked_div(peak, PRECISION)?;
            next.max_drawdown = next.max_drawdown.max(drawdown);
        }
        Ok(peak)
    }

    /// Before the first historical trade, use the opening order's final fill.
    /// This fallback expires when the position closes.
    fn valuation_price(&self, id: &InstrumentId) -> Option<Decimal> {
        self.marks
            .get(id)
            .copied()
            .or_else(|| self.bases.get(id).map(|b| b.opening_mark))
    }

    /// Set the last completed historical trade price, even for an instrument
    /// not currently held. Retain the latest mark across daily book resets.
    pub fn mark(&mut self, id: &InstrumentId, price: Decimal) -> Result<(), ExecutionError> {
        if price.coefficient() <= 0 {
            return Err(ExecutionError::InvalidPrice);
        }
        let held = self.positions.get(id).copied().unwrap_or_default();
        if held > 0 {
            if let Some(old) = self.valuation_price(id).filter(|p| *p != price) {
                let delta = price.checked_sub(old)?.checked_mul_u64(held)?;
                let mut next = self.metrics;
                self.peak = self.revalue(&mut next, delta)?;
                self.metrics = next;
            }
        }
        if let Some(old) = self.marks.get_mut(id) {
            *old = price;
        } else {
            self.marks.insert(id.clone(), price);
        }
        Ok(())
    }

    /// Execute a market order or an inclusive IOC limit. All risk and decimal
    /// checks complete before updating the portfolio. The book stays read-only.
    pub fn execute(
        &mut self,
        order: &MarketOrder,
        limit: Option<Decimal>,
        book: &Book,
        config: &ReplayConfig,
    ) -> Result<ExecutionReport, ExecutionError> {
        if order.quantity == 0 {
            return Err(ExecutionError::InvalidQuantity);
        }
        // Callers can execute directly without BacktestEngine's config checks.
        if config.fee_schedule.rate.coefficient() < 0 {
            return Err(ExecutionError::InvalidPrice);
        }
        let id = &order.instrument;
        let held = self.positions.get(id).copied().unwrap_or_default();
        if order.side == Side::Sell && order.quantity > held {
            return Err(ExecutionError::InsufficientPosition);
        }
        let (report, notional) = sweep(order, limit, book, config.fee_schedule.rate)?;
        let Some(last) = report.fills.last() else {
            return Ok(report);
        };
        // At opening there may have been no historical trades yet.
        let price = self.valuation_price(id).unwrap_or(last.price);
        let filled = order.quantity - report.remainder;
        let marked = price.checked_mul_u64(filled)?;
        let mut next = self.metrics;
        let (quantity, basis, equity_delta) = match order.side {
            Side::Buy => {
                let quantity = held.checked_add(filled).ok_or(ExecutionError::Overflow)?;
                if quantity > config.max_position {
                    return Err(ExecutionError::PositionLimit);
                }
                let debit = notional.checked_add(report.fees)?;
                next.cash = next.cash.checked_sub(debit)?;
                let cost = self
                    .bases
                    .get(id)
                    .map(|b| b.total)
                    .unwrap_or_default()
                    .checked_add(debit)?;
                (quantity, cost, marked.checked_sub(debit)?)
            }
            Side::Sell => {
                let credit = notional.checked_sub(report.fees)?;
                next.cash = next.cash.checked_add(credit)?;
                let prior = self.bases[id];
                let sold_cost = prior.sold_cost(filled, held)?;
                next.realized_pnl = next
                    .realized_pnl
                    .checked_add(credit.checked_sub(sold_cost)?)?;
                (
                    held - filled,
                    prior.total.checked_sub(sold_cost)?,
                    credit.checked_sub(marked)?,
                )
            }
        };
        if next.cash.coefficient() < 0 {
            return Err(ExecutionError::InsufficientCash);
        }
        next.turnover = next.turnover.checked_add(notional)?;
        let peak = self.revalue(&mut next, equity_delta)?;
        if quantity == 0 {
            self.bases.remove(id);
        } else {
            self.bases
                .insert(id.clone(), Basis::new(basis, quantity, price)?);
        }
        self.peak = peak;
        self.metrics = next;
        self.positions.insert(id.clone(), quantity);
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::book_of;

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

    fn depth(bid: &str, ask: &str, available: u64) -> Book {
        book_of("TEST", &[(bid, available)], &[(ask, available)])
    }

    #[test]
    fn large_fractional_fee_basis_survives_partial_and_full_liquidation() {
        let mut cfg = ReplayConfig::default();
        cfg.fee_schedule.rate = d("0.000123456789012345");
        let depth = depth("234", "234.567891", 1_000_001);
        let id = InstrumentId("TEST".into());
        for (sold, basis, cash) in [
            (
                999_999,
                "469.193699997256872134614395",
                "299373792.544781743531016595385605",
            ),
            (
                1_000_000,
                "234.596849998628872134614395",
                "299374026.515892854902127865385605",
            ),
            (1_000_001, "0", "299374260.487003966273239135385605"),
        ] {
            let mut p = Portfolio::new(d("300000000"));
            p.execute(&order(Side::Buy, 1_000_001), None, &depth, &cfg)
                .unwrap();
            p.execute(&order(Side::Sell, sold), None, &depth, &cfg)
                .unwrap();
            assert_eq!(
                p.bases.get(&id).map_or_else(Decimal::default, |b| b.total),
                d(basis)
            );
            assert_eq!(p.cash(), d(cash));
        }
    }

    #[test]
    fn average_basis_carries_residue_and_closes_net_of_fees() {
        let mut p = Portfolio::new(d("1000"));
        let mut cfg = ReplayConfig::default();
        cfg.fee_schedule.rate = d("0.01");
        cfg.impact.per_unit = d("0.4");
        let id = InstrumentId("TEST".into());
        p.execute(&order(Side::Buy, 2), None, &depth("9", "10", 2), &cfg)
            .unwrap();
        assert_eq!(p.average_cost(&id), Some(d("10.1")));
        assert_eq!(p.metrics().unwrap().equity, d("999.8"));
        p.mark(&id, d("20")).unwrap();
        p.execute(&order(Side::Buy, 1), None, &depth("18", "20", 1), &cfg)
            .unwrap();
        assert_eq!(p.average_cost(&id), Some(d("13.466666666666")));
        let report = p
            .execute(
                &order(Side::Sell, 3),
                Some(d("21")),
                &depth("21", "22", 1),
                &cfg,
            )
            .unwrap();
        assert_eq!(report.remainder, 2);
        assert_eq!(report.impact_proxy, d("0"));
        assert!(report.fills.iter().all(|f| f.impact == d("0")));
        assert_eq!(p.positions()[&id], 2);
        let m = p.metrics().unwrap();
        assert_eq!(m.realized_pnl, d("7.323333333334"));
        assert_eq!(m.unrealized_pnl, d("13.066666666666"));
        assert_eq!(m.equity, d("1020.39"));
        p.execute(&order(Side::Sell, 2), None, &depth("18", "20", 2), &cfg)
            .unwrap();
        let m = p.metrics().unwrap();
        assert_eq!(p.average_cost(&id), None);
        assert_eq!(m.unrealized_pnl, d("0"));
        assert_eq!(m.realized_pnl, d("16.03"));
        assert_eq!(m.cash, d("1016.03"));
        assert_eq!(m.cash, m.equity);
        assert_eq!(m.total_return, d("0.01603"));
        assert_eq!(m.turnover, d("97"));
    }

    #[test]
    fn opening_fill_fallback_expires_on_close() {
        let mut p = Portfolio::new(d("100"));
        let cfg = ReplayConfig::default();
        p.execute(&order(Side::Buy, 1), None, &depth("9", "10", 1), &cfg)
            .unwrap();
        p.execute(&order(Side::Sell, 1), None, &depth("10", "11", 1), &cfg)
            .unwrap();
        p.execute(&order(Side::Buy, 1), None, &depth("19", "20", 1), &cfg)
            .unwrap();
        assert_eq!(p.metrics().unwrap().equity, d("100"));
        assert_eq!(p.metrics().unwrap().max_drawdown, d("0"));
    }

    #[test]
    fn peak_and_drawdown_follow_the_marked_portfolio() {
        let mut p = Portfolio::new(d("100"));
        let cfg = ReplayConfig::default();
        let first = order(Side::Buy, 2);
        let second = MarketOrder {
            instrument: InstrumentId("OTHER".into()),
            ..first.clone()
        };
        p.execute(&first, None, &depth("9", "10", 2), &cfg).unwrap();
        p.mark(&second.instrument, d("20")).unwrap();
        p.execute(
            &second,
            None,
            &book_of("OTHER", &[("15", 2)], &[("20", 2)]),
            &cfg,
        )
        .unwrap();
        assert_eq!(p.cash(), d("40"));
        p.mark(&first.instrument, d("20")).unwrap();
        assert_eq!(p.metrics().unwrap().equity, d("120"));
        p.mark(&second.instrument, d("5")).unwrap();
        assert_eq!(p.metrics().unwrap().total_return, d("-0.1"));
        assert_eq!(p.metrics().unwrap().max_drawdown, d("0.25"));
        p.mark(&second.instrument, d("30")).unwrap();
        assert_eq!(p.metrics().unwrap().equity, d("140"));
        assert_eq!(p.metrics().unwrap().max_drawdown, d("0.25"));
    }

    #[test]
    fn negative_configured_fee_cannot_fund_an_unfunded_buy() {
        let mut p = Portfolio::new(d("0"));
        let mut cfg = ReplayConfig::default();
        let book = depth("9", "10", 2);
        for rate in ["-2", "-0.01"] {
            cfg.fee_schedule.rate = d(rate);
            assert_eq!(
                p.execute(&order(Side::Buy, 1), None, &book, &cfg),
                Err(ExecutionError::InvalidPrice)
            );
            assert_eq!(p.metrics().unwrap(), Metrics::default());
            assert!(p.positions().is_empty());
        }
    }

    #[test]
    fn rejected_or_overflowed_order_preserves_ledger_and_depth() {
        let mut p = Portfolio::new(d("100"));
        let cfg = ReplayConfig::default();
        let book = depth("10", "20", 10);
        let before = p.metrics().unwrap();
        for (request, reason) in [
            (order(Side::Sell, 1), ExecutionError::InsufficientPosition),
            (order(Side::Buy, 6), ExecutionError::InsufficientCash),
            (order(Side::Buy, 0), ExecutionError::InvalidQuantity),
        ] {
            assert_eq!(p.execute(&request, None, &book, &cfg), Err(reason));
            assert_eq!(book.best_ask().unwrap().visible, 10);
            assert_eq!(p.metrics().unwrap(), before);
            assert!(p.positions().is_empty());
        }
        let huge = Decimal::new(i128::MAX, 0).unwrap();
        let buy = order(Side::Buy, 2);
        p.mark(&buy.instrument, huge).unwrap();
        assert_eq!(
            p.execute(&buy, None, &book, &cfg),
            Err(ExecutionError::Overflow)
        );
        assert_eq!(book.best_ask().unwrap().visible, 10);
        assert_eq!(p.metrics().unwrap(), before);
        p.mark(&buy.instrument, d("20")).unwrap();
        p.execute(&buy, None, &book, &cfg).unwrap();
        let before_mark = p.metrics().unwrap();
        assert_eq!(p.mark(&buy.instrument, huge), Err(ExecutionError::Overflow));
        assert_eq!(p.metrics().unwrap(), before_mark);
        p.mark(&buy.instrument, d("21")).unwrap();
        assert_eq!(p.metrics().unwrap().equity, d("102"));
    }
}
