use super::*;
use crate::decimal::DecimalSum;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Valuation {
    /// Settled cash including restricted collateral plus net pending flows.
    pub cash: Decimal,
    /// Full security market value, or unrealized variation for margined contracts.
    pub securities: Decimal,
    pub realized_pnl: Decimal,
    pub unrealized_pnl: Decimal,
}

impl Valuation {
    pub fn equity(&self) -> Result<Decimal, String> {
        Ok(self.cash.checked_add(self.securities)?)
    }
}

#[derive(Default)]
struct CurrencyTotals {
    cash: Decimal,
    realized_pnl: Decimal,
    securities: DecimalSum,
    unrealized_pnl: DecimalSum,
}

impl CurrencyTotals {
    fn finish(self) -> Result<Valuation, String> {
        Ok(Valuation {
            cash: self.cash,
            realized_pnl: self.realized_pnl,
            securities: self.securities.finish()?,
            unrealized_pnl: self.unrealized_pnl.finish()?,
        })
    }
}

impl Ledger {
    pub fn valuation(
        &self,
        marks: &BTreeMap<String, Decimal>,
    ) -> Result<BTreeMap<String, Valuation>, String> {
        self.totals(marks)?
            .into_iter()
            .map(|(code, totals)| Ok((code.to_owned(), totals.finish()?)))
            .collect()
    }

    fn totals(
        &self,
        marks: &BTreeMap<String, Decimal>,
    ) -> Result<BTreeMap<&str, CurrencyTotals>, String> {
        let mut out = BTreeMap::new();
        for (code, b) in self.balances() {
            out.insert(
                code.as_str(),
                CurrencyTotals {
                    cash: b.total_cash()?,
                    realized_pnl: b.realized_pnl,
                    ..Default::default()
                },
            );
        }
        for (id, p) in self.holdings() {
            if p.quantity == 0 {
                continue;
            }
            let price = *marks
                .get(id)
                .ok_or_else(|| format!("missing mark for {id}"))?;
            let value = signed(
                p.terms.notional(price, p.quantity.unsigned_abs())?,
                p.quantity < 0,
            )?;
            let pnl = value.checked_sub(p.basis)?;
            let v = out.entry(&p.terms.currency).or_default();
            v.unrealized_pnl.add(pnl);
            v.securities
                .add(if p.terms.margined() { pnl } else { value });
        }
        Ok(out)
    }

    /// Convert single-account equity to RUB using direct RUB per currency
    /// rates. No implicit reciprocals, parity assumptions or stale rate fallback.
    pub fn equity(
        &self,
        marks: &BTreeMap<String, Decimal>,
        rates: &BTreeMap<String, Decimal>,
    ) -> Result<Decimal, String> {
        let unit = Decimal::new(1, 0)?;
        if rates.get("RUB").is_some_and(|&rate| rate != unit) {
            return Err("RUB per RUB must be one".into());
        }
        let mut total = DecimalSum::default();
        for (code, balances) in self.totals(marks)? {
            let amount = balances.finish()?.equity()?;
            if amount == ZERO {
                continue;
            }
            if code == "RUB" {
                total.add(amount);
            } else {
                let rate = *rates
                    .get(code)
                    .filter(|r| **r > ZERO)
                    .ok_or_else(|| format!("missing positive RUB rate for {code}"))?;
                total.add_product(amount, rate);
            }
        }
        Ok(total.finish()?)
    }

    /// FX translation sensitivity on current balances with asset marks fixed.
    pub fn fx_translation(
        &self,
        marks: &BTreeMap<String, Decimal>,
        reference: &BTreeMap<String, Decimal>,
        rates: &BTreeMap<String, Decimal>,
    ) -> Result<Decimal, String> {
        Ok(self
            .equity(marks, rates)?
            .checked_sub(self.equity(marks, reference)?)?)
    }
}
