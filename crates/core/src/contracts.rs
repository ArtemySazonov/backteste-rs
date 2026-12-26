//! Exact quote conventions and immutable, versioned instrument definitions.
//! Actual exchange and settlement calendars belong to the venue adapter.
use crate::Decimal;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) fn currency(code: &str) -> Result<(), String> {
    if code.len() != 3 || !code.bytes().all(|c| c.is_ascii_uppercase()) {
        return Err(format!("invalid currency {code:?}"));
    }
    Ok(())
}

pub(crate) fn date(value: u32) -> Result<(), String> {
    if !(10_000_000..=99_999_999).contains(&value)
        || NaiveDate::parse_from_str(&value.to_string(), "%Y%m%d").is_err()
    {
        return Err(format!("invalid YYYYMMDD date {value}"));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum OptionKind {
    Call,
    Put,
}

/// Currency is the quote and settlement currency. An FX base quantity is
/// measured in base-currency units. Other quantities are units or contracts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Product {
    Equity,
    Bond {
        nominal: Decimal,
        accrued: Decimal,
    },
    Fx {
        base: String,
    },
    Future {
        tick_value: Decimal,
    },
    Option {
        kind: OptionKind,
        strike: Decimal,
        underlying: String,
        multiplier: u64,
        margined: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstrumentTerms {
    pub id: String,
    pub version: u64,
    pub currency: String,
    pub lot_size: u64,
    pub tick_size: Decimal,
    pub settlement_days: u32,
    pub product: Product,
}

impl InstrumentTerms {
    pub fn validate(&self) -> Result<(), String> {
        currency(&self.currency)?;
        if self.id.is_empty()
            || self.id.trim() != self.id
            || self.version == 0
            || self.tick_size.coefficient() <= 0
            || self.lot_size == 0
        {
            return Err("invalid instrument, version, tick size or lot size".into());
        }
        let valid = match &self.product {
            Product::Equity => true,
            Product::Bond { nominal, accrued } => {
                nominal.coefficient() > 0 && accrued.coefficient() >= 0
            }
            Product::Fx { base } => {
                currency(base)?;
                base != &self.currency
            }
            Product::Future { tick_value } => tick_value.coefficient() > 0,
            Product::Option {
                strike,
                underlying,
                multiplier,
                ..
            } => {
                strike.coefficient() > 0
                    && !underlying.trim().is_empty()
                    && underlying != &self.id
                    && *multiplier > 0
            }
        };
        if !valid {
            return Err(format!("invalid product terms for {}", self.id));
        }
        Ok(())
    }

    pub fn margined(&self) -> bool {
        matches!(
            self.product,
            Product::Future { .. } | Product::Option { margined: true, .. }
        )
    }

    pub fn validate_order(&self, price: Decimal, quantity: u64) -> Result<(), String> {
        self.validate()?;
        if price.coefficient() <= 0 || quantity == 0 || !quantity.is_multiple_of(self.lot_size) {
            return Err("nonpositive price or invalid lot quantity".into());
        }
        self.ticks(price)?;
        Ok(())
    }

    fn ticks(&self, price: Decimal) -> Result<Decimal, String> {
        let ticks = price
            .checked_div(self.tick_size, 0)
            .map_err(|e| e.to_string())?;
        if ticks
            .checked_mul(self.tick_size)
            .map_err(|e| e.to_string())?
            != price
        {
            return Err(format!("{price} is off the {} tick grid", self.tick_size));
        }
        Ok(ticks)
    }

    /// Economic value including accrued coupon and derivative multipliers.
    /// Use validate_order separately. Partial fills and post-split quantities
    /// need not be multiples of the current lot size.
    pub fn notional(&self, price: Decimal, quantity: u64) -> Result<Decimal, String> {
        self.validate()?;
        if price.coefficient() < 0 {
            return Err("negative quote".into());
        }
        let unit = match self.product {
            Product::Bond { nominal, accrued } => price
                .checked_mul(nominal)
                .and_then(|v| v.checked_mul(Decimal::new(1, 2)?))
                .and_then(|v| v.checked_add(accrued)),
            Product::Future { tick_value } => self.ticks(price)?.checked_mul(tick_value),
            Product::Option { multiplier, .. } => price.checked_mul_u64(multiplier),
            Product::Fx { .. } | Product::Equity => Ok(price),
        };
        unit.and_then(|v| v.checked_mul_u64(quantity))
            .map_err(|e| e.to_string())
    }

    pub fn intrinsic(&self, underlying_price: Decimal) -> Result<Decimal, String> {
        let Product::Option { kind, strike, .. } = self.product else {
            return Err("expected option".into());
        };
        if underlying_price.coefficient() < 0 {
            return Err("negative underlying price".into());
        }
        let difference = match kind {
            OptionKind::Call => underlying_price.checked_sub(strike),
            OptionKind::Put => strike.checked_sub(underlying_price),
        };
        difference
            .map(|v| v.max(Decimal::default()))
            .map_err(|e| e.to_string())
    }

    pub(crate) fn compatible(&self, next: &Self) -> bool {
        let same_contract = match (&self.product, &next.product) {
            (Product::Bond { nominal: old, .. }, Product::Bond { nominal: new, .. }) => old == new,
            _ => self.product == next.product,
        };
        self == next
            || (self.id == next.id
                && self.currency == next.currency
                && self.version < next.version
                && same_contract
                && (!self.margined() || self.tick_size == next.tick_size))
    }
}

/// Append-only effective dates. A missing historical version never falls back
/// to the newest version. Dates must come from the exchange session calendar.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ContractSchedule {
    versions: BTreeMap<String, BTreeMap<u32, InstrumentTerms>>,
}

impl ContractSchedule {
    pub fn insert(&mut self, effective: u32, terms: InstrumentTerms) -> Result<(), String> {
        date(effective)?;
        terms.validate()?;
        let timeline = self.versions.entry(terms.id.clone()).or_default();
        if let Some((&previous, prior)) = timeline.last_key_value() {
            if effective <= previous || terms.version <= prior.version {
                return Err("non-increasing contract date or version".into());
            }
        }
        timeline.insert(effective, terms);
        Ok(())
    }

    pub fn at(&self, id: &str, session_date: u32) -> Result<&InstrumentTerms, String> {
        date(session_date)?;
        self.versions
            .get(id)
            .and_then(|versions| versions.range(..=session_date).next_back())
            .map(|(_, terms)| terms)
            .ok_or_else(|| format!("no terms for {id} on {session_date}"))
    }
}
