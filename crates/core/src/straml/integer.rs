//! Lower stateless whole-number expressions to checked register operations.
//! Only a complete plan can run. Unsupported expressions keep the decimal
//! evaluator, as does any tick whose intermediates leave the u64 domain.

use super::expression::{Arithmetic, Calculation, Comparison, Condition, Number, INPUTS};
use crate::Decimal;

// Input registers. All later registers hold constants or operation results.
const SLOT: usize = 0;
const MICROS: usize = 1;
const BID_SIZE: usize = 2;
const ASK_SIZE: usize = 3;
const INPUT_COUNT: usize = 4;

enum Op {
    Add,
    Sub,
    Mul,
    FloorDiv,
    Require(Comparison),
}

struct Instruction {
    op: Op,
    left: usize,
    right: usize,
    output: usize,
}

enum Limit {
    Fixed(Option<Decimal>),
    Bid,
    Ask,
}

pub(super) enum Decision {
    Skip,
    Order(u64, Option<Decimal>),
}

pub(super) struct Plan {
    code: Vec<Instruction>,
    values: Vec<u64>,
    lots: usize,
    limit: Limit,
}

fn whole(n: Decimal) -> Option<u64> {
    u64::try_from(n.coefficient())
        .ok()
        .filter(|_| n.scale() == 0)
}

impl Plan {
    pub fn compile(
        calculations: &[Calculation],
        host_fields: usize,
        trigger: &Condition,
        lots: &Number,
        limit: Option<&Number>,
    ) -> Option<Self> {
        if calculations.iter().any(|c| c.window.is_some()) {
            return None;
        }
        let limit = match limit {
            None => Limit::Fixed(None),
            Some(Number::Constant(x)) => Limit::Fixed(Some(*x)),
            Some(Number::Slot(i)) => match *INPUTS.get(*i)? {
                "bid" => Limit::Bid,
                "ask" => Limit::Ask,
                _ => return None,
            },
            _ => return None,
        };
        let mut builder = Builder {
            code: Vec::with_capacity(calculations.len() + 2),
            values: vec![0; INPUT_COUNT],
            variables: Vec::with_capacity(calculations.len()),
            first_variable: INPUTS.len() + host_fields,
        };
        for calc in calculations {
            let input = builder.number(&calc.input)?;
            builder.variables.push(input);
        }
        builder.require(trigger)?;
        let lots = builder.number(lots)?;
        Some(Self {
            code: builder.code,
            values: builder.values,
            lots,
            limit,
        })
    }

    /// None means retry through the decimal evaluator before committing a decision.
    #[inline]
    pub fn execute(
        &mut self,
        slot: u64,
        elapsed: u64,
        (bid, bids): super::Quote,
        (ask, asks): super::Quote,
        lot_size: u64,
    ) -> Option<Decision> {
        let v = &mut self.values;
        v[SLOT] = slot;
        v[MICROS] = elapsed;
        v[BID_SIZE] = bids;
        v[ASK_SIZE] = asks;
        for op in &self.code {
            let a = v[op.left];
            let b = v[op.right];
            v[op.output] = match op.op {
                Op::Add => a.checked_add(b)?,
                Op::Sub => a.checked_sub(b)?,
                Op::Mul => a.checked_mul(b)?,
                Op::FloorDiv => a.checked_div(b)?,
                Op::Require(test) => {
                    if !test.test(a, b) {
                        return Some(Decision::Skip);
                    }
                    continue;
                }
            };
        }
        let quantity = v[self.lots].checked_mul(lot_size)?;
        if quantity == 0 {
            return None;
        }
        // Fixed limits were checked at binding. Both sides of the quote
        // have already passed the same positivity and spread checks.
        let limit = match self.limit {
            Limit::Fixed(x) => x,
            Limit::Bid => Some(bid),
            Limit::Ask => Some(ask),
        };
        Some(Decision::Order(quantity, limit))
    }
}

struct Builder {
    code: Vec<Instruction>,
    values: Vec<u64>,
    variables: Vec<usize>,
    first_variable: usize,
}

impl Builder {
    fn register(&mut self, value: u64) -> usize {
        let index = self.values.len();
        self.values.push(value);
        index
    }

    fn number(&mut self, expr: &Number) -> Option<usize> {
        let (op, a, b) = match expr {
            Number::Constant(x) => return Some(self.register(whole(*x)?)),
            Number::Slot(i) => {
                return match INPUTS.get(*i).copied() {
                    Some("slot") => Some(SLOT),
                    Some("bid_size") => Some(BID_SIZE),
                    Some("ask_size") => Some(ASK_SIZE),
                    Some(_) => None,
                    None => self
                        .variables
                        .get(i.checked_sub(self.first_variable)?)
                        .copied(),
                }
            }
            Number::Binary(Arithmetic::Add, a, b) => (Op::Add, a, b),
            Number::Binary(Arithmetic::Sub, a, b) => (Op::Sub, a, b),
            Number::Binary(Arithmetic::Mul, a, b) => (Op::Mul, a, b),
            // For nonnegative u64 operands the numerator scaled by 10^12
            // fits i128 and truncating to 12 places cannot change the floor.
            Number::Round(x, false) => match x.as_ref() {
                Number::Binary(Arithmetic::Div, a, b) => {
                    if let Some((factor, x)) = exact_scale(a, b) {
                        let input = self.number(x)?;
                        if factor == 1 {
                            return Some(input);
                        }
                        let scale = self.register(factor);
                        return Some(self.emit(Op::Mul, input, scale));
                    }
                    (Op::FloorDiv, a, b)
                }
                _ => return self.number(x),
            },
            _ => return None,
        };
        let left = self.number(a)?;
        let right = self.number(b)?;
        Some(self.emit(op, left, right))
    }

    fn emit(&mut self, op: Op, left: usize, right: usize) -> usize {
        let output = self.register(0);
        self.code.push(Instruction {
            op,
            left,
            right,
            output,
        });
        output
    }

    fn require(&mut self, trigger: &Condition) -> Option<()> {
        match trigger {
            Condition::Literal(true) => Some(()),
            Condition::And(a, b) => {
                self.require(a)?;
                self.require(b)
            }
            Condition::Compare(test, a, b) => {
                // Elapsed time in the DSL is decimal seconds. Compare in
                // microseconds only for an exactly representable threshold.
                let (left, right) = match (a, b) {
                    (Number::Slot(i), Number::Constant(seconds))
                        if INPUTS.get(*i) == Some(&"elapsed") =>
                    {
                        (
                            MICROS,
                            self.register(whole(seconds.checked_mul_u64(1_000_000).ok()?)?),
                        )
                    }
                    _ => (self.number(a)?, self.number(b)?),
                };
                self.code.push(Instruction {
                    op: Op::Require(*test),
                    left,
                    right,
                    output: 0,
                });
                Some(())
            }
            _ => None,
        }
    }
}

/// Reduce floor(k * x / d) to (k / d) * x for integral scales. The original
/// product must also fit Decimal's i128, even when x is u64::MAX.
fn exact_scale<'a>(numerator: &'a Number, denominator: &Number) -> Option<(u64, &'a Number)> {
    let (Number::Binary(Arithmetic::Mul, a, b), Number::Constant(d)) = (numerator, denominator)
    else {
        return None;
    };
    let (k, x) = match (a.as_ref(), b.as_ref()) {
        (Number::Constant(k), x) | (x, Number::Constant(k)) => (k, x),
        _ => return None,
    };
    let (k, d) = (whole(*k)?, whole(*d)?);
    if k <= i64::MAX as u64 && d != 0 && k.is_multiple_of(d) {
        Some((k / d, x))
    } else {
        None
    }
}
