use super::*;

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

impl Ledger {
    pub fn valuation(
        &self,
        marks: &BTreeMap<String, Decimal>,
    ) -> Result<BTreeMap<String, Valuation>, String> {
        let mut out = BTreeMap::new();
        for (code, b) in self.balances() {
            out.insert(
                code.clone(),
                Valuation {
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
            let v = out.entry(p.terms.currency.clone()).or_default();
            v.unrealized_pnl = v.unrealized_pnl.checked_add(pnl)?;
            v.securities =
                v.securities
                    .checked_add(if p.terms.margined() { pnl } else { value })?;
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
        let mut total = ZERO;
        for (code, v) in self.valuation(marks)? {
            let amount = v.equity()?;
            if amount == ZERO {
                continue;
            }
            let rate = if code == "RUB" {
                Decimal::new(1, 0)?
            } else {
                *rates
                    .get(&code)
                    .filter(|r| **r > ZERO)
                    .ok_or_else(|| format!("missing positive RUB rate for {code}"))?
            };
            total = total.checked_add(amount.checked_mul(rate)?)?;
        }
        Ok(total)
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
