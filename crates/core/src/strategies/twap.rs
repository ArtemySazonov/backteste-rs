//! Time-weighted slicing with no wall clock, background timer or heap allocation.
//! Windows are half-open. Unobserved windows expire. A delayed observation
//! cannot cause a burst of missed orders at a later price.

use super::{
    ConfigError, Decimal, InstrumentId, MarketOrder, NativeStrategy, Observation, Request, Side,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct TwapSchedule {
    start_micros: u64,
    end_micros: u64,
    slices: u64,
    quantity: u64,
    lot_size: u64,
}

/// A single instruction in instrument units. Indices start at zero.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimeSlice {
    pub index: u64,
    pub quantity: u64,
}

impl TwapSchedule {
    /// The end may be midnight at the end of the session. Every slice must
    /// contain at least one microsecond and one whole lot.
    pub fn new(
        start_micros: u64,
        end_micros: u64,
        slices: u64,
        quantity: u64,
        lot_size: u64,
    ) -> Result<Self, ConfigError> {
        if start_micros >= end_micros
            || end_micros > 86_400_000_000
            || slices == 0
            || slices > end_micros - start_micros
        {
            return Err(ConfigError("invalid intraday window or slice count".into()));
        }
        if lot_size == 0 || !quantity.is_multiple_of(lot_size) || quantity / lot_size < slices {
            return Err(ConfigError(
                "quantity must cover every slice in whole lots".into(),
            ));
        }
        Ok(Self {
            start_micros,
            end_micros,
            slices,
            quantity,
            lot_size,
        })
    }

    /// The cumulative target after k slices is floor(lots * k / slices).
    /// Taking differences distributes extra lots without rounding drift.
    pub fn slice_at(&self, micros: u64) -> Option<TimeSlice> {
        if !(self.start_micros..self.end_micros).contains(&micros) {
            return None;
        }
        let elapsed = u128::from(micros - self.start_micros);
        let duration = u128::from(self.end_micros - self.start_micros);
        let index = (elapsed * u128::from(self.slices) / duration) as u64;
        let lots = self.quantity / self.lot_size;
        let target = |k| (u128::from(lots) * u128::from(k) / u128::from(self.slices)) as u64;
        Some(TimeSlice {
            index,
            quantity: (target(index + 1) - target(index)) * self.lot_size,
        })
    }
}

/// Checkpoint this cursor alongside the order journal. Advance only after
/// checking the quote, session and any other eligibility rules. Each new
/// session key starts a fresh schedule, and old keys can never rearm it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TwapCursor(Option<(u64, u64)>);

impl TwapCursor {
    pub fn take(
        &mut self,
        schedule: &TwapSchedule,
        session: u64,
        micros: u64,
    ) -> Option<TimeSlice> {
        let slice = schedule.slice_at(micros)?;
        let key = (session, slice.index);
        if self.0.is_some_and(|last| key <= last) {
            return None;
        }
        self.0 = Some(key);
        Some(slice)
    }
}

/// A minimal paper execution example. Only a fresh update for this instrument
/// can release a slice. An optional limit caps each IOC sweep. Partial fills
/// and rejections expire with the child. No quantity is carried into a later
/// window or another session.
#[derive(Clone)]
pub struct Twap {
    instrument: InstrumentId,
    side: Side,
    schedule: TwapSchedule,
    limit: Option<Decimal>,
    repeat_daily: bool,
    cursor: TwapCursor,
}

impl Twap {
    pub fn new(
        instrument: InstrumentId,
        side: Side,
        schedule: TwapSchedule,
        limit: Option<Decimal>,
        repeat_daily: bool,
    ) -> Result<Self, ConfigError> {
        if instrument.0.trim().is_empty() || limit.is_some_and(|p| p <= Decimal::default()) {
            return Err(ConfigError("invalid TWAP instrument or price limit".into()));
        }
        Ok(Self {
            instrument,
            side,
            schedule,
            limit,
            repeat_daily,
            cursor: TwapCursor::default(),
        })
    }
}

impl NativeStrategy for Twap {
    fn decide(&mut self, view: &Observation<'_>) -> Result<Option<Request>, String> {
        if view.updated != &self.instrument || (!self.repeat_daily && view.session != 1) {
            return Ok(None);
        }
        let book = view
            .books
            .get(&self.instrument)
            .ok_or("unconfigured instrument")?;
        let (Some(bid), Some(ask)) = (book.best_bid(), book.best_ask()) else {
            return Ok(None);
        };
        if bid.price >= ask.price
            || self.limit.is_some_and(|p| match self.side {
                Side::Buy => ask.price > p,
                Side::Sell => bid.price < p,
            })
        {
            return Ok(None);
        }
        Ok(self
            .cursor
            .take(&self.schedule, view.session, view.micros)
            .map(|slice| Request {
                order: MarketOrder {
                    instrument: self.instrument.clone(),
                    side: self.side,
                    quantity: slice.quantity,
                },
                limit: self.limit,
            }))
    }
}
