//! An externally clocked program. Scheduling, quote freshness and inventory
//! belong to the host. This evaluator never reads a clock or issues an order.
use super::integer;
use super::{
    calculate, clear_windows, price, syntax, units, Calculation, Compiler, Condition, Number,
    INPUTS,
};
use crate::{ConfigError, Decimal, DepthSignals, Side};

/// Type of a host field supplied by position at each clock boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field {
    Number,
    Flag,
}

/// Point-in-time evidence. A missing referenced field invalidates this sample.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sample {
    Number(Decimal),
    Flag(bool),
    Missing,
}

/// A single outcome from a decision boundary. No outcome implies execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    /// Explicit `return none;`. Leave any open position unchanged.
    Hold,
    /// The selected expression or a higher-priority guard needs more samples.
    Warming,
    /// A quote or required field was unavailable. History was cleared.
    Unavailable,
    /// An incremental order in whole lots. A missing price specifies market.
    Order {
        side: Side,
        lots: u64,
        limit: Option<Decimal>,
    },
    /// A signed goal in instrument units. The host resolves lot rounding,
    /// outstanding orders, exposure bounds and the difference to trade.
    Target {
        units: Decimal,
        limit: Option<Decimal>,
    },
}

enum Action {
    Hold,
    Order(Side, Number, Option<Number>),
    Target(Number, Option<Number>),
}

impl Action {
    fn compile<'a>(
        compiler: &mut Compiler<'a>,
        ticker: &str,
        outcome: syntax::Outcome<'a>,
    ) -> Result<Self, String> {
        let (side, quantity, limit) = match outcome {
            syntax::Outcome::Hold => return Ok(Self::Hold),
            syntax::Outcome::Target(quantity, limit) => (None, quantity, limit),
            syntax::Outcome::Order(order) => {
                if order.ticker != ticker {
                    return Err(format!("action must target ticker '{ticker}'"));
                }
                (Some(order.side), order.lots, order.limit)
            }
        };
        let quantity = compiler.number(quantity)?;
        let limit = limit.map(|e| compiler.number(e)).transpose()?;
        if let Some(Number::Constant(x)) = limit {
            price(x)?;
        }
        Ok(if let Some(side) = side {
            if let Number::Constant(n) = quantity {
                units(n, 1)?;
            }
            Self::Order(side, quantity, limit)
        } else {
            Self::Target(quantity, limit)
        })
    }

    fn evaluate(&self, values: &[Option<Decimal>]) -> Result<Decision, String> {
        let (side, quantity, limit) = match self {
            Self::Hold => return Ok(Decision::Hold),
            Self::Target(x, p) => (None, x, p),
            Self::Order(side, x, p) => (Some(*side), x, p),
        };
        let Some(amount) = quantity.eval(values)? else {
            return Ok(Decision::Warming);
        };
        let limit = match limit {
            None => None,
            Some(expr) => match expr.eval(values)? {
                None => return Ok(Decision::Warming),
                Some(x) => Some(price(x)?),
            },
        };
        Ok(match side {
            Some(side) => Decision::Order {
                side,
                lots: units(amount, 1)?,
                limit,
            },
            None => Decision::Target {
                units: amount,
                limit,
            },
        })
    }
}

/// A standalone StraML program for one instrument. Compile once per
/// deployment. Each instance owns independent, bounded streaming state.
pub struct Program {
    name: String,
    description: String,
    depth: usize,
    frequency: u64,
    fields: Vec<(String, Field)>,
    used: u64,
    branches: Vec<(Condition, Action)>,
    otherwise: Action,
    calculations: Vec<Calculation>,
    values: Vec<Option<Decimal>>,
    integer: Option<(Side, integer::Plan)>,
    last: Option<(u64, u64)>,
    failed: bool,
}

impl Program {
    /// Check the entire declaration and the positional host field schema.
    /// No source strings or host references are retained for evaluation.
    pub fn compile(source: &str, fields: &[(&str, Field)]) -> Result<Self, ConfigError> {
        Self::build(source, fields).map_err(ConfigError)
    }

    fn build<'a>(source: &'a str, fields: &[(&'a str, Field)]) -> Result<Self, String> {
        use syntax::{Binding, Frequency};

        let decl = syntax::program(source)?;
        let description = decl.description.unwrap_or(decl.name);
        if description.trim().is_empty()
            || description.len() > 512
            || description.chars().any(char::is_control)
        {
            return Err("invalid description".into());
        }
        if !(1..=100).contains(&decl.depth)
            || decl.parameters.len() > 32
            || decl.variables.len() > 32
            || decl.branches.len() > 16
        {
            return Err(
                "expected depth 1..=100, at most 32 parameters, 32 variables and 16 conditions"
                    .into(),
            );
        }
        let mut compiler = Compiler::with_fields(fields)?;
        let mut ticker = None;
        let mut frequency = match decl.frequency {
            Frequency::Micros(n) => Some(n),
            Frequency::Parameter(_) => None,
        };
        for (name, binding) in decl.parameters {
            let value = match binding {
                Binding::Ticker => {
                    if ticker.replace(name).is_some() {
                        return Err("expected a single ticker".into());
                    }
                    compiler.ticker(name)?;
                    continue;
                }
                Binding::Number(x) => x,
                Binding::Lots(0) | Binding::Duration(0) => {
                    return Err(format!("'{name}' must be positive"))
                }
                Binding::Lots(n) => Decimal::new(n.into(), 0)?,
                Binding::Duration(n) => {
                    if matches!(decl.frequency,Frequency::Parameter(key) if key == name) {
                        frequency = Some(n);
                    }
                    Decimal::new(n.into(), 6)?
                }
            };
            compiler.define(name, Number::Constant(value))?;
        }
        let ticker = ticker.ok_or("expected a ticker parameter")?;
        let frequency = frequency
            .filter(|&n| n > 0)
            .ok_or("frequency requires a positive duration or timedelta parameter")?;
        compiler.define(
            "frequency",
            Number::Constant(Decimal::new(frequency.into(), 6)?),
        )?;
        for (name, expr) in decl.variables {
            compiler
                .bind(name, expr)
                .map_err(|e| format!("var {name}: {e}"))?;
        }
        let mut branches = Vec::with_capacity(decl.branches.len());
        for (guard, action) in decl.branches {
            let condition = compiler.condition(guard)?;
            branches.push((condition, Action::compile(&mut compiler, ticker, action)?));
        }
        let otherwise = Action::compile(&mut compiler, ticker, decl.otherwise)?;
        // Share the checked whole-lot path with quote programs when a single
        // guard selects an order. Targets and host inputs stay decimal.
        let integer = match (branches.as_slice(), &otherwise) {
            ([(guard, Action::Order(side, lots, limit))], Action::Hold) => integer::Plan::compile(
                &compiler.calculations,
                fields.len(),
                guard,
                lots,
                limit.as_ref(),
            )
            .map(|plan| (*side, plan)),
            _ => None,
        };
        Ok(Self {
            name: decl.name.to_owned(),
            description: description.to_owned(),
            depth: decl.depth,
            frequency,
            fields: fields
                .iter()
                .map(|&(name, kind)| (name.to_owned(), kind))
                .collect(),
            used: compiler.used,
            branches,
            otherwise,
            values: vec![None; INPUTS.len() + fields.len() + compiler.calculations.len()],
            calculations: compiler.calculations,
            integer,
            last: None,
            failed: false,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn description(&self) -> &str {
        &self.description
    }
    pub fn depth(&self) -> usize {
        self.depth
    }
    pub fn frequency_micros(&self) -> u64 {
        self.frequency
    }

    /// Query host dependencies once at deployment, including all branches.
    pub fn requires(&self, name: &str) -> bool {
        self.fields
            .iter()
            .enumerate()
            .any(|(i, (key, _))| key == name && self.used & (1 << i) != 0)
    }

    /// Discard samples after a feed gap without making any boundary eligible twice.
    pub fn reset_samples(&mut self) {
        clear_windows(&mut self.calculations);
    }

    /// Evaluate once at a session-aligned boundary. The host supplies elapsed
    /// microseconds from its session anchor and only evidence available by then.
    /// Pass `None` for a stale or insufficient book. Skipped boundaries and new
    /// sessions restart warm-up. Invalid coordinates or field types do not
    /// consume a slot. Discard the instance after an evaluation error.
    pub fn on_clock(
        &mut self,
        session: u64,
        elapsed_us: u64,
        signals: Option<DepthSignals>,
        inputs: &[Sample],
    ) -> Result<Decision, String> {
        if self.failed {
            return Err("StraML program unavailable after evaluation error".into());
        }
        if !elapsed_us.is_multiple_of(self.frequency)
            || self.last.is_some_and(|last| (session, elapsed_us) <= last)
        {
            return Err("expected a strictly increasing clock on frequency boundaries".into());
        }
        if inputs.len() != self.fields.len() {
            return Err("wrong number of host fields".into());
        }
        let mut available = true;
        for (i, (&(ref name, kind), &input)) in self.fields.iter().zip(inputs).enumerate() {
            self.values[INPUTS.len() + i] = match (kind, input) {
                (Field::Number, Sample::Number(x)) => Some(x),
                (Field::Flag, Sample::Flag(b)) => Some(Decimal::new(i128::from(b), 0)?),
                (_, Sample::Missing) => {
                    available &= self.used & (1 << i) == 0;
                    None
                }
                _ => return Err(format!("wrong type for field '{name}'")),
            };
        }
        let last = self.last.replace((session, elapsed_us));
        let quote = signals.and_then(|s| s.best_bid.zip(s.best_ask)).filter(
            |&((bid, bids), (ask, asks))| {
                available && bid > Decimal::default() && ask > bid && bids > 0 && asks > 0
            },
        );
        let Some((bid, ask)) = quote else {
            self.reset_samples();
            return Ok(Decision::Unavailable);
        };
        if last.is_some_and(|(previous, time)| {
            session != previous || elapsed_us - time != self.frequency
        }) {
            self.reset_samples();
        }
        let slot = elapsed_us / self.frequency;
        if let Some((side, plan)) = &mut self.integer {
            if let Some(result) = plan.execute(slot, elapsed_us, bid, ask, 1) {
                return Ok(match result {
                    integer::Decision::Order(lots, limit) => Decision::Order {
                        side: *side,
                        lots,
                        limit,
                    },
                    integer::Decision::Skip => Decision::Hold,
                });
            }
        }
        self.failed = true;
        calculate(
            &mut self.values,
            &mut self.calculations,
            elapsed_us,
            slot,
            bid,
            ask,
        )?;
        let decision = self.choose()?;
        self.failed = false;
        Ok(decision)
    }

    fn choose(&self) -> Result<Decision, String> {
        for (condition, action) in &self.branches {
            match condition.test(&self.values, None)? {
                None => return Ok(Decision::Warming),
                Some(true) => return action.evaluate(&self.values),
                Some(false) => {}
            }
        }
        self.otherwise.evaluate(&self.values)
    }
}
