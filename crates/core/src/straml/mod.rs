//! StraML strategies compile to checked decimal expressions and bounded windows.
//!
//! For independent decision clocks, feed [Program::on_clock] exactly one
//! as-of sample per due boundary. A [Decision] is an intent, never a fill.
//!
//! Register a compiled [Strategy] with [crate::BacktestEngine::add_strategy] or
//! supply validated snapshots to [Strategy::on_quote]. Both paths produce the
//! core [Request] in instrument units. The host owns risk and order submission.

mod decision;
mod expression;
mod integer;
mod syntax;
#[cfg(test)]
mod tests;
mod window;

use crate::{
    ConfigError, Decimal, DepthSignals, InstrumentId, MarketOrder, NativeStrategy, Observation,
    Request, Side,
};
pub use decision::{Decision, Field, Program, Sample};
use expression::{Calculation, Compiler, Condition, Number, INPUTS};
use std::collections::HashMap;
use std::time::Duration;
use syntax::Frequency;

/// One externally supplied parameter. Durations have microsecond resolution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Value {
    /// Explicit feed units per lot. Use 1 for a feed already quoted in lots.
    Ticker {
        instrument: InstrumentId,
        lot_size: u64,
    },
    /// A positive count of whole lots. The action determines the side.
    Lots(u64),
    Timedelta(Duration),
    Number(Decimal),
}

struct Session {
    id: u64,
    origin: u64,
    next: u64,
}

type Quote = (Decimal, u64);

/// A single-instrument strategy instance with its own clock and feature state.
pub struct Strategy {
    name: String,
    instrument: InstrumentId,
    lot_size: u64,
    frequency: u64,
    integer: Option<integer::Plan>,
    calculations: Vec<Calculation>,
    values: Vec<Option<Decimal>>,
    trigger: Condition,
    side: Side,
    lots: Number,
    limit: Option<Number>,
    session: Option<Session>,
    failed: bool,
}

fn units(lots: Decimal, lot_size: u64) -> Result<u64, String> {
    u64::try_from(lots.coefficient())
        .ok()
        .filter(|&n| n > 0 && lots.scale() == 0)
        .ok_or("order requires positive whole lots")?
        .checked_mul(lot_size)
        .ok_or_else(|| "order quantity overflow".into())
}

fn price(limit: Decimal) -> Result<Decimal, String> {
    if limit <= Decimal::default() {
        return Err("IOC limit must be positive".into());
    }
    Ok(limit)
}

fn clear_windows(calculations: &mut [Calculation]) {
    for calc in calculations {
        if let Some(window) = &mut calc.window {
            window.clear();
        }
    }
}

fn calculate(
    values: &mut [Option<Decimal>],
    calculations: &mut [Calculation],
    elapsed: u64,
    slot: u64,
    (bid, bid_size): Quote,
    (ask, ask_size): Quote,
) -> Result<(), String> {
    let first = values.len() - calculations.len();
    // Keep this order in sync with INPUTS. No book or history is copied.
    let inputs = [
        bid,
        ask,
        Decimal::new(bid_size.into(), 0)?,
        Decimal::new(ask_size.into(), 0)?,
        Decimal::new(elapsed.into(), 6)?,
        Decimal::new(slot.into(), 0)?,
    ];
    values[..INPUTS.len()].copy_from_slice(&inputs.map(Some));
    for (i, calc) in calculations.iter_mut().enumerate() {
        let sample = calc.input.eval(values)?;
        values[first + i] = match (&mut calc.window, sample) {
            (Some(window), Some(value)) => window.push(value)?,
            _ => sample,
        };
    }
    Ok(())
}

impl Strategy {
    /// Parse the entire source, bind exactly the declared parameters and
    /// validate the trigger, action and window settings before taking data.
    pub fn compile<'a>(
        source: &str,
        parameters: impl IntoIterator<Item = (&'a str, Value)>,
    ) -> Result<Self, ConfigError> {
        Self::build(source, parameters).map_err(ConfigError)
    }

    fn build<'a>(
        source: &str,
        parameters: impl IntoIterator<Item = (&'a str, Value)>,
    ) -> Result<Self, String> {
        let decl = syntax::parse(source)?;
        let mut args = HashMap::new();
        for (key, value) in parameters {
            if args.insert(key, value).is_some() {
                return Err(format!("duplicate argument '{key}'"));
            }
        }
        let mut compiler = Compiler::new();
        let mut target = None;
        let mut frequency = match decl.frequency {
            Frequency::Micros(n) => Some(n),
            Frequency::Parameter(_) => None,
        };
        for (name, kind) in decl.parameters {
            let argument = args
                .remove(name)
                .ok_or_else(|| format!("missing parameter '{name}'"))?;
            let value = match (kind, argument) {
                (
                    "ticker",
                    Value::Ticker {
                        instrument,
                        lot_size,
                    },
                ) => {
                    if instrument.0.trim().is_empty() || lot_size == 0 || target.is_some() {
                        return Err("expected one nonempty ticker with positive lot size".into());
                    }
                    compiler.ticker(name)?;
                    target = Some((name, instrument, lot_size));
                    continue;
                }
                ("timedelta", Value::Timedelta(d))
                    if !d.is_zero() && d.subsec_nanos().is_multiple_of(1000) =>
                {
                    let micros = u64::try_from(d.as_micros()).map_err(|_| "timedelta overflow")?;
                    if matches!(decl.frequency, Frequency::Parameter(n) if n == name) {
                        frequency = Some(micros);
                    }
                    Decimal::new(micros.into(), 6)?
                }
                ("lots", Value::Lots(n)) if n > 0 => Decimal::new(n.into(), 0)?,
                ("lots", _) => return Err(format!("'{name}' requires positive whole lots")),
                ("number", Value::Number(x)) => x,
                _ => return Err(format!("invalid value or type for '{name}: {kind}'")),
            };
            compiler.define(name, Number::Constant(value))?;
        }
        if let Some(key) = args.keys().next() {
            return Err(format!("unexpected argument '{key}'"));
        }
        let frequency = frequency
            .filter(|&n| n > 0)
            .ok_or("frequency requires a positive duration or timedelta parameter")?;
        compiler.define(
            "frequency",
            Number::Constant(Decimal::new(frequency.into(), 6)?),
        )?;
        let (ticker, instrument, lot_size) = target.ok_or("expected a ticker parameter")?;
        if decl.action.ticker != ticker {
            return Err(format!("action must target ticker '{ticker}'"));
        }
        for (name, expr) in decl.variables {
            let value = compiler
                .number(expr)
                .map_err(|e| format!("var {name}: {e}"))?;
            compiler.define(name, value)?;
        }
        let trigger = compiler.condition(decl.trigger)?;
        let lots = compiler.number(decl.action.lots)?;
        let limit = decl.action.limit.map(|e| compiler.number(e)).transpose()?;
        if let Number::Constant(n) = lots {
            units(n, lot_size)?;
        }
        if let Some(Number::Constant(x)) = limit {
            price(x)?;
        }
        let integer =
            integer::Plan::compile(&compiler.calculations, 0, &trigger, &lots, limit.as_ref());
        Ok(Self {
            name: decl.name.into(),
            instrument,
            lot_size,
            frequency,
            integer,
            values: vec![None; INPUTS.len() + compiler.calculations.len()],
            calculations: compiler.calculations,
            trigger,
            side: decl.action.side,
            lots,
            limit,
            session: None,
            failed: false,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn instrument(&self) -> &InstrumentId {
        &self.instrument
    }

    /// Supply safe, ordered observations with exchange microseconds since
    /// midnight. The first uncrossed, two-sided target quote starts slot zero.
    /// Later sessions restart all windows. Gaps never generate catch-up orders.
    /// After an evaluation error discard the instance.
    #[inline]
    pub fn on_quote(
        &mut self,
        updated: &InstrumentId,
        session: u64,
        micros: u64,
        signals: DepthSignals,
    ) -> Result<Option<Request>, String> {
        self.step(updated, session, micros, || {
            signals.best_bid.zip(signals.best_ask)
        })
    }

    #[inline]
    fn step(
        &mut self,
        updated: &InstrumentId,
        session: u64,
        micros: u64,
        quotes: impl FnOnce() -> Option<(Quote, Quote)>,
    ) -> Result<Option<Request>, String> {
        if self.failed {
            return Err("StraML strategy unavailable after evaluation error".into());
        }
        if updated != &self.instrument {
            return Ok(None);
        }
        if micros >= 86_400_000_000 {
            return Err("expected exchange microseconds since midnight".into());
        }
        if self
            .session
            .as_ref()
            .is_some_and(|s| session < s.id || (session == s.id && micros < s.next))
        {
            return Ok(None);
        }
        let Some((bid_level, ask_level)) = quotes() else {
            return Ok(None);
        };
        let (bid, bid_size) = bid_level;
        let (ask, ask_size) = ask_level;
        if bid.coefficient() <= 0 || bid >= ask || bid_size == 0 || ask_size == 0 {
            return Ok(None);
        }

        // A missing or crossed quote must not consume the window. Keep
        // boundaries anchored at the first valid quote even after a gap.
        let (elapsed, slot) = match &mut self.session {
            Some(s) if session == s.id => {
                let elapsed = micros - s.origin;
                let slot = elapsed / self.frequency;
                s.next = micros.saturating_add(self.frequency - elapsed % self.frequency);
                (elapsed, slot)
            }
            _ => {
                self.session = Some(Session {
                    id: session,
                    origin: micros,
                    next: micros.saturating_add(self.frequency),
                });
                clear_windows(&mut self.calculations);
                (0, 0)
            }
        };
        if let Some(plan) = &mut self.integer {
            match plan.execute(slot, elapsed, bid_level, ask_level, self.lot_size) {
                Some(integer::Decision::Skip) => return Ok(None),
                Some(integer::Decision::Order(quantity, limit)) => {
                    return Ok(Some(self.request(quantity, limit)));
                }
                None => {}
            }
        }
        self.evaluate(elapsed, slot, bid_level, ask_level)
    }

    fn evaluate(
        &mut self,
        elapsed: u64,
        slot: u64,
        (bid, bid_size): Quote,
        (ask, ask_size): Quote,
    ) -> Result<Option<Request>, String> {
        self.failed = true;
        calculate(
            &mut self.values,
            &mut self.calculations,
            elapsed,
            slot,
            (bid, bid_size),
            (ask, ask_size),
        )?;
        let request = self.action()?;
        self.failed = false;
        Ok(request)
    }

    fn action(&self) -> Result<Option<Request>, String> {
        if !self.trigger.eval(&self.values)? {
            return Ok(None);
        }
        let Some(lots) = self.lots.eval(&self.values)? else {
            return Ok(None);
        };
        let limit = match &self.limit {
            None => None,
            Some(expr) => match expr.eval(&self.values)? {
                Some(x) => Some(price(x)?),
                None => return Ok(None), // Never turn a warming IOC into a market order.
            },
        };
        Ok(Some(self.request(units(lots, self.lot_size)?, limit)))
    }

    fn request(&self, quantity: u64, limit: Option<Decimal>) -> Request {
        Request {
            order: MarketOrder {
                instrument: self.instrument.clone(),
                side: self.side,
                quantity,
            },
            limit,
        }
    }
}

impl NativeStrategy for Strategy {
    fn decide(&mut self, view: &Observation<'_>) -> Result<Option<Request>, String> {
        let book = view
            .books
            .get(&self.instrument)
            .ok_or("unconfigured instrument")?;
        self.step(view.updated, view.session, view.micros, || {
            book.best_quote(Side::Buy).zip(book.best_quote(Side::Sell))
        })
    }
}
