//! One account or clearing pool. An atomic, idempotent journal is the source of
//! truth. Trade-date positions include pending deliveries. Risk authorization
//! happens outside this module, before dispatch, never by dropping a real fill.
use crate::contracts::currency;
use crate::{date_from_ymd, Decimal, InstrumentTerms, OptionKind, Product, Side};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

mod actions;
mod valuation;
pub use valuation::*;

const ZERO: Decimal = Decimal {
    coefficient: 0,
    scale: 0,
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Booking {
    /// A unique execution ID within this account. Include venue and trading
    /// day if the upstream identifier is reused.
    pub id: String,
    pub side: Side,
    pub price: Decimal,
    pub quantity: u64,
    pub fee: Decimal,
    pub fee_currency: String,
    pub settlement_date: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum LedgerEvent {
    Fill {
        terms: InstrumentTerms,
        fill: Booking,
    },
    Transfer {
        currency: String,
        amount: Decimal,
    },
    /// Total blocked cash. Without a verified breakdown no part is
    /// assumed to back the current initial margin requirement.
    Restrict {
        currency: String,
        amount: Decimal,
    },
    /// Absolute restriction and the amount already posted as initial
    /// margin within it. A later `Restrict` clears this attribution.
    Collateral {
        currency: String,
        restricted: Decimal,
        initial_margin: Decimal,
    },
    Settle {
        through: u32,
    },
    /// Update the quote convention, e.g. a new accrued interest figure.
    Terms(InstrumentTerms),
    /// Signed entitlement in units on the record date, independent of holdings today.
    Distribution {
        instrument: String,
        units: i64,
        per_unit: Decimal,
        payment_date: u32,
    },
    BorrowCost {
        currency: String,
        amount: Decimal,
        payment_date: u32,
    },
    Split {
        instrument: String,
        numerator: u64,
        denominator: u64,
    },
    /// Principal repayment per bond and the next effective terms.
    Amortize {
        terms: InstrumentTerms,
        payment_date: u32,
    },
    Redeem {
        instrument: String,
        payment_date: u32,
    },
    /// Variation margin. Reset the position's reference to this clearing price.
    Clear {
        instrument: String,
        price: Decimal,
        payment_date: u32,
    },
    /// Cash-settled option expiry using intrinsic value, or final futures clearing.
    Expire {
        instrument: String,
        underlying_price: Decimal,
        payment_date: u32,
    },
    /// Broker-confirmed physical exercise for longs or assignment for shorts.
    Exercise {
        instrument: String,
        contracts: u64,
        underlying: InstrumentTerms,
        settlement_date: u32,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Account {
    Cash,
    Restricted,
    Unsettled(u32),
    Cost(String),
    Realized(String),
    Fees,
    Distributions(String),
    Borrow,
    FxClearing,
    Capital,
}

/// A positive amount in one currency on both sides of each posting.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Posting {
    pub currency: String,
    pub amount: Decimal,
    pub debit: Account,
    pub credit: Account,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct JournalEntry {
    pub id: String,
    pub event: LedgerEvent,
    #[serde(skip)]
    pub postings: Vec<Posting>,
}

/// Gross obligations are kept separate until their value date.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Obligations {
    pub receivable: Decimal,
    pub payable: Decimal,
}

impl Obligations {
    fn add(&mut self, amount: Decimal) -> Result<(), String> {
        if amount < ZERO {
            self.payable = self.payable.checked_sub(amount)?;
        } else {
            self.receivable = self.receivable.checked_add(amount)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Balance {
    pub settled: Decimal,
    pub restricted: Decimal,
    /// Included in `restricted`, never an additional cash balance.
    pub initial_margin: Decimal,
    pub pending: BTreeMap<u32, Obligations>,
    pub realized_pnl: Decimal,
    available: Decimal,
}

impl Balance {
    pub fn total_cash(&self) -> Result<Decimal, String> {
        Ok(self.settled.checked_net(
            self.pending
                .values()
                .map(|due| (due.receivable, due.payable)),
        )?)
    }

    fn refresh(&mut self) -> Result<(), String> {
        let blocked = std::iter::once((ZERO, self.restricted))
            .chain(self.pending.values().map(|due| (ZERO, due.payable)));
        self.available = self.settled.checked_net(blocked)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Holding {
    pub terms: InstrumentTerms,
    pub quantity: i64,
    pub settled: i64,
    pub deliveries: BTreeMap<u32, i64>,
    /// Signed tax-independent book basis. A short position has negative basis.
    pub basis: Decimal,
    pub terminated: bool,
}

impl Holding {
    fn new(terms: InstrumentTerms) -> Self {
        Self {
            terms,
            quantity: 0,
            settled: 0,
            deliveries: BTreeMap::new(),
            basis: ZERO,
            terminated: false,
        }
    }

    fn deliver(&mut self, units: i64, due: u32, through: u32) -> Result<(), String> {
        let quantity = if due <= through {
            &mut self.settled
        } else {
            self.deliveries.entry(due).or_default()
        };
        *quantity = quantity.checked_add(units).ok_or("delivery overflow")?;
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct State {
    balances: BTreeMap<String, Balance>,
    holdings: BTreeMap<String, Holding>,
    through: u32,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct Ledger {
    #[serde(skip)]
    state: State,
    #[serde(skip)]
    seen: BTreeMap<String, usize>,
    journal: Vec<JournalEntry>,
}

// Never trust checkpoints to supply a computed balance or order identity.
// Derive projections and journal postings from the ordered inputs.
impl<'de> Deserialize<'de> for Ledger {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Entry {
            id: String,
            event: LedgerEvent,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Checkpoint {
            journal: Vec<Entry>,
        }
        let checkpoint = Checkpoint::deserialize(deserializer)?;
        let mut ledger = Self::default();
        for entry in checkpoint.journal {
            if !ledger
                .record(&entry.id, entry.event)
                .map_err(serde::de::Error::custom)?
            {
                return Err(serde::de::Error::custom("duplicate ledger event"));
            }
        }
        Ok(ledger)
    }
}

impl Ledger {
    pub fn journal(&self) -> &[JournalEntry] {
        &self.journal
    }
    pub fn balances(&self) -> &BTreeMap<String, Balance> {
        &self.state.balances
    }
    pub fn holdings(&self) -> &BTreeMap<String, Holding> {
        &self.state.holdings
    }
    pub fn cash(&self, currency: &str) -> Decimal {
        self.balances().get(currency).map_or(ZERO, |b| b.settled)
    }
    /// Settled cash minus restricted amounts and all pending payables.
    /// Pending receipts and any unconfirmed order reservations are excluded.
    pub fn available(&self, currency: &str) -> Decimal {
        self.balances().get(currency).map_or(ZERO, |b| b.available)
    }
    pub fn position(&self, id: &str) -> i64 {
        self.holdings().get(id).map_or(0, |p| p.quantity)
    }

    /// Convenience for initial funding. Use record with an external ID for
    /// deposits or withdrawals that may be redelivered.
    pub fn deposit(&mut self, currency: &str, amount: Decimal) -> Result<(), String> {
        if amount <= ZERO {
            return Err("deposit must be positive".into());
        }
        // External events can use any ID, including the next funding ID.
        // Each convenience deposit is new money, never a redelivery.
        let id = (self.journal.len()..=usize::MAX)
            .map(|index| format!("funding:{index}"))
            .find(|candidate| !self.seen.contains_key(candidate))
            .ok_or("funding ID overflow")?;
        self.record(
            &id,
            LedgerEvent::Transfer {
                currency: currency.into(),
                amount,
            },
        )?;
        Ok(())
    }

    pub fn settle(&mut self, through: u32) -> Result<(), String> {
        self.record(
            &format!("settle:{through}"),
            LedgerEvent::Settle { through },
        )?;
        Ok(())
    }

    pub fn book(&mut self, terms: &InstrumentTerms, fill: &Booking) -> Result<bool, String> {
        self.record(
            &fill.id,
            LedgerEvent::Fill {
                terms: terms.clone(),
                fill: fill.clone(),
            },
        )
    }

    /// True on commit, false for an identical decoded event. A reused ID with
    /// changed terms or amounts is rejected. No mutation survives a failure.
    pub fn record(&mut self, id: &str, event: LedgerEvent) -> Result<bool, String> {
        if id.trim().is_empty() {
            return Err("missing ledger event ID".into());
        }
        if let Some(&index) = self.seen.get(id) {
            return if self.journal[index].event == event {
                Ok(false)
            } else {
                Err(format!("conflicting ledger event {id}"))
            };
        }
        if let LedgerEvent::Fill { fill, .. } = &event {
            if fill.id != id {
                return Err("execution ID differs from journal ID".into());
            }
        }
        // Only active projections are staged. Never clone prior journal entries.
        let mut transaction = Transaction {
            state: self.state.clone(),
            postings: Vec::new(),
        };
        transaction.apply(&event)?;
        for balance in transaction.state.balances.values_mut() {
            balance.refresh()?;
        }
        self.state = transaction.state;
        self.seen.insert(id.into(), self.journal.len());
        self.journal.push(JournalEntry {
            id: id.into(),
            event,
            postings: transaction.postings,
        });
        Ok(true)
    }
}

struct Transaction {
    state: State,
    postings: Vec<Posting>,
}

fn signed(value: Decimal, negative: bool) -> Result<Decimal, String> {
    if negative {
        Ok(ZERO.checked_sub(value)?)
    } else {
        Ok(value)
    }
}

fn signed_units(quantity: u64, side: Side) -> Result<i64, String> {
    let n = i64::try_from(quantity).map_err(|_| "quantity overflow")?;
    if n == 0 {
        return Err("zero quantity".into());
    }
    Ok(if side == Side::Buy { n } else { -n })
}

impl Transaction {
    fn post(
        &mut self,
        code: &str,
        amount: Decimal,
        mut debit: Account,
        mut credit: Account,
    ) -> Result<(), String> {
        if amount == ZERO {
            return Ok(());
        }
        if amount < ZERO {
            std::mem::swap(&mut debit, &mut credit);
        }
        let amount = signed(amount, amount < ZERO)?;
        self.postings.push(Posting {
            currency: code.into(),
            amount,
            debit,
            credit,
        });
        Ok(())
    }

    fn wallet(&mut self, code: &str) -> Result<&mut Balance, String> {
        currency(code)?;
        Ok(self.state.balances.entry(code.into()).or_default())
    }

    fn cash(&mut self, code: &str, amount: Decimal, due: Option<u32>) -> Result<Account, String> {
        if let Some(day) = due {
            date_from_ymd(day)?;
            if day > self.state.through {
                if amount != ZERO {
                    self.wallet(code)?
                        .pending
                        .entry(day)
                        .or_default()
                        .add(amount)?;
                }
                return Ok(Account::Unsettled(day));
            }
        }
        let b = self.wallet(code)?;
        b.settled = b.settled.checked_add(amount)?;
        Ok(Account::Cash)
    }

    fn realize(&mut self, code: &str, amount: Decimal) -> Result<(), String> {
        let b = self.wallet(code)?;
        b.realized_pnl = b.realized_pnl.checked_add(amount)?;
        Ok(())
    }

    fn income(
        &mut self,
        code: &str,
        amount: Decimal,
        due: Option<u32>,
        account: Account,
    ) -> Result<(), String> {
        let asset = self.cash(code, amount, due)?;
        self.realize(code, amount)?;
        self.post(code, amount, asset, account)
    }

    fn register(&mut self, terms: &InstrumentTerms) -> Result<(), String> {
        terms.validate()?;
        let p = self
            .state
            .holdings
            .entry(terms.id.clone())
            .or_insert_with(|| Holding::new(terms.clone()));
        if p.terminated || !p.terms.compatible(terms) {
            return Err(format!("stale or incompatible terms for {}", terms.id));
        }
        p.terms = terms.clone();
        Ok(())
    }

    fn trade(
        &mut self,
        terms: &InstrumentTerms,
        units: i64,
        price: Decimal,
        due: u32,
    ) -> Result<(), String> {
        self.register(terms)?;
        let code = &terms.currency;
        let delta = signed(terms.notional(price, units.unsigned_abs())?, units < 0)?;
        if let Product::Fx { base } = &terms.product {
            let quote = self.cash(code, ZERO.checked_sub(delta)?, Some(due))?;
            self.post(code, delta, Account::FxClearing, quote)?;
            let amount = Decimal::new(units.into(), 0)?;
            let asset = self.cash(base, amount, Some(due))?;
            return self.post(base, amount, asset, Account::FxClearing);
        }
        let p = self
            .state
            .holdings
            .get_mut(&terms.id)
            .ok_or("missing position")?;
        let held = p.quantity;
        let close = if (held > 0) != (units > 0) {
            held.unsigned_abs().min(units.unsigned_abs())
        } else {
            0
        };
        let released = if close == 0 {
            ZERO
        } else if close == held.unsigned_abs() {
            p.basis
        } else {
            // Keep the allocation residue in the remaining basis until close.
            p.basis
                .checked_mul_div_u64(close, held.unsigned_abs(), 18)?
        };
        let open = signed(
            terms.notional(price, units.unsigned_abs() - close)?,
            units < 0,
        )?;
        let basis_change = open.checked_sub(released)?;
        p.basis = p.basis.checked_add(basis_change)?;
        p.quantity = held.checked_add(units).ok_or("position overflow")?;
        if p.quantity == i64::MIN {
            return Err("position overflow".into());
        }
        p.deliver(units, due, self.state.through)?;
        let realized = basis_change.checked_sub(delta)?;
        self.realize(code, realized)?;
        let flow = if terms.margined() {
            realized
        } else {
            ZERO.checked_sub(delta)?
        };
        let asset = self.cash(code, flow, Some(due))?;
        if !terms.margined() {
            self.post(
                code,
                basis_change,
                Account::Cost(terms.id.clone()),
                asset.clone(),
            )?;
        }
        self.post(code, realized, asset, Account::Realized(terms.id.clone()))
    }
}
