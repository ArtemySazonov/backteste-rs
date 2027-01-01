//! Exact quote conventions and immutable, versioned instrument definitions.
//! Actual exchange and settlement calendars belong to the venue adapter.
mod restore;

use crate::{date_from_ymd, Decimal, DecimalError};
use num_bigint::BigInt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) fn currency(code: &str) -> Result<(), String> {
    if code.len() != 3 || !code.bytes().all(|c| c.is_ascii_uppercase()) {
        return Err(format!("invalid currency {code:?}"));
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
                    && !underlying.is_empty()
                    && underlying.trim() == underlying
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

    /// Check a displayed price or public print on an already validated
    /// instrument. Displayed remainders can be smaller than a trading lot.
    /// Use `validate_order` for orders and never apply this to midpoints.
    #[inline]
    pub fn validate_price(&self, price: Decimal) -> Result<(), String> {
        if price.coefficient() <= 0 || self.tick_size.coefficient() <= 0 {
            return Err("nonpositive price or tick size".into());
        }
        self.ticks(price).map(drop)
    }

    fn ticks(&self, price: Decimal) -> Result<TickCount, String> {
        let off_grid = || format!("{price} is off the {} tick grid", self.tick_size);
        // Canonical decimals have no trailing zeroes. A whole number of
        // ticks cannot have a finer scale than the tick itself.
        let extra = self
            .tick_size
            .scale()
            .checked_sub(price.scale())
            .ok_or_else(off_grid)?;
        let factor = 10i128.pow(extra);
        let step = self.tick_size.coefficient();
        if let Some(units) = price.coefficient().checked_mul(factor) {
            if step == 1 {
                return Ok(TickCount::Native(units));
            }
            if units % step != 0 {
                return Err(off_grid());
            }
            return Ok(TickCount::Native(units / step));
        }
        // The aligned price can overflow while the quotient still fits.
        let units = BigInt::from(price.coefficient()) * factor;
        if &units % step != BigInt::ZERO {
            return Err(off_grid());
        }
        Ok(TickCount::Wide(units / step))
    }

    /// Economic value including accrued coupon and derivative multipliers.
    /// Use validate_order separately. Partial fills and post-split quantities
    /// need not be multiples of the current lot size.
    pub fn notional(&self, price: Decimal, quantity: u64) -> Result<Decimal, String> {
        self.validate()?;
        if price.coefficient() < 0 {
            return Err("negative quote".into());
        }
        Ok(match self.product {
            Product::Bond { nominal, accrued } => bond_value(price, nominal, accrued, quantity)?,
            Product::Future { tick_value } => self.ticks(price)?.amount(tick_value, quantity)?,
            Product::Option { multiplier, .. } => {
                TickCount::Native(multiplier.into()).amount(price, quantity)?
            }
            Product::Fx { .. } | Product::Equity => price.checked_mul_u64(quantity)?,
        })
    }

    pub fn intrinsic(&self, underlying_price: Decimal) -> Result<Decimal, String> {
        self.validate()?;
        let Product::Option { kind, strike, .. } = self.product else {
            return Err("expected option".into());
        };
        if underlying_price.coefficient() < 0 {
            return Err("negative underlying price".into());
        }
        let (long, short) = match kind {
            OptionKind::Call => (underlying_price, strike),
            OptionKind::Put => (strike, underlying_price),
        };
        if long <= short {
            return Ok(Decimal::default());
        }
        Ok(long.checked_sub(short)?)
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

/// The integer number of ticks can exceed Decimal's coefficient range
/// even when both the quoted price and the cash amount fit.
enum TickCount {
    Native(i128),
    Wide(BigInt),
}

impl TickCount {
    fn amount(self, value: Decimal, quantity: u64) -> Result<Decimal, DecimalError> {
        let count = match self {
            Self::Native(n) => {
                if let Some(total) = n
                    .checked_mul(value.coefficient())
                    .and_then(|unit| unit.checked_mul(quantity.into()))
                {
                    return Decimal::new(total, value.scale());
                }
                BigInt::from(n)
            }
            Self::Wide(n) => n,
        };
        Decimal::from_wide(count * value.coefficient() * quantity, value.scale())
    }
}

/// The clean quote is a percentage of face. Divide by 100 exactly and
/// add accrued interest per bond before applying the position quantity.
fn bond_value(
    price: Decimal,
    nominal: Decimal,
    accrued: Decimal,
    quantity: u64,
) -> Result<Decimal, DecimalError> {
    let ordinary = price
        .checked_mul(nominal)
        .and_then(|v| v.checked_mul(Decimal::new(1, 2)?))
        .and_then(|v| v.checked_add(accrued))
        .and_then(|v| v.checked_mul_u64(quantity));
    if ordinary.is_ok() {
        return ordinary;
    }

    // Only the final amount must fit. Neither the unscaled percentage
    // product nor a fractional per-bond value needs its own Decimal.
    let clean_scale = price.scale() + nominal.scale() + 2;
    let scale = clean_scale.max(accrued.scale());
    let factor = |from| BigInt::from(10).pow(scale - from);
    let clean = BigInt::from(price.coefficient()) * nominal.coefficient() * factor(clean_scale);
    let interest = BigInt::from(accrued.coefficient()) * factor(accrued.scale());
    Decimal::from_wide((clean + interest) * quantity, scale)
}

/// Append-only effective dates. A missing historical version never falls back
/// to the newest version. Dates must come from the exchange session calendar.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ContractSchedule {
    versions: BTreeMap<String, BTreeMap<u32, InstrumentTerms>>,
}

impl ContractSchedule {
    pub fn insert(&mut self, effective: u32, terms: InstrumentTerms) -> Result<(), String> {
        date_from_ymd(effective)?;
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
        date_from_ymd(session_date)?;
        self.versions
            .get(id)
            .and_then(|versions| versions.range(..=session_date).next_back())
            .map(|(_, terms)| terms)
            .ok_or_else(|| format!("no terms for {id} on {session_date}"))
    }
}
