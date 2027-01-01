//! Resolve names and function calls once. Each window becomes a separate
//! calculation so short-circuiting the trigger can never skip a sample.
use super::{decision::Field, syntax::Expr, window::Window};
use crate::{execution::PRECISION, Decimal, DecimalError};
use std::collections::HashMap;

#[derive(Clone, Copy)]
enum Operand {
    Ticker,
    Constant(Decimal),
    Slot(usize),
    Quote(Arithmetic),
    Input(usize, Field),
    Flag(usize),
}

#[derive(Clone, Copy)]
pub(super) enum Arithmetic {
    Add,
    Sub,
    Mul,
    Div,
    Spread,
    Midpoint,
    Min,
    Max,
}

impl Arithmetic {
    fn apply(self, a: Decimal, b: Decimal) -> Result<Decimal, DecimalError> {
        match self {
            Self::Add => a.checked_add(b),
            Self::Sub => a.checked_sub(b),
            Self::Mul => a.checked_mul(b),
            Self::Div => a.checked_div(b, PRECISION),
            Self::Min => Ok(a.min(b)),
            Self::Max => Ok(a.max(b)),
            Self::Spread => b.checked_sub(a),
            Self::Midpoint => a.checked_add(b.checked_sub(a)?.checked_mul(Decimal::new(5, 1)?)?),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Comparison {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

impl Comparison {
    pub fn test<T: Ord>(self, a: T, b: T) -> bool {
        match self {
            Self::Lt => a < b,
            Self::Le => a <= b,
            Self::Gt => a > b,
            Self::Ge => a >= b,
            Self::Eq => a == b,
            Self::Ne => a != b,
        }
    }
}

fn round_integer(x: Decimal, up: bool) -> Result<Decimal, DecimalError> {
    let whole = x.coefficient().div_euclid(10i128.pow(x.scale()));
    // Non-integers always have positive scale after normalization.
    Decimal::new(whole + i128::from(up && x.scale() != 0), 0)
}

pub(super) enum Number {
    Constant(Decimal),
    Slot(usize),
    Binary(Arithmetic, Box<Self>, Box<Self>),
    Round(Box<Self>, bool),
    Abs(Box<Self>),
    Predicate(Box<Condition>),
}

impl Number {
    pub fn eval(&self, values: &[Option<Decimal>]) -> Result<Option<Decimal>, String> {
        Ok(match self {
            Self::Predicate(condition) => condition
                .test(values, None)?
                .map(|x| Decimal::new(i128::from(x), 0))
                .transpose()?,
            Self::Constant(x) => Some(*x),
            Self::Slot(i) => values[*i],
            Self::Binary(op, a, b) => a
                .eval(values)?
                .zip(b.eval(values)?)
                .map(|(x, y)| op.apply(x, y))
                .transpose()?,
            Self::Abs(expr) => expr
                .eval(values)?
                .map(|x| {
                    if x.coefficient() < 0 {
                        Decimal::default().checked_sub(x)
                    } else {
                        Ok(x)
                    }
                })
                .transpose()?,
            Self::Round(expr, up) => expr
                .eval(values)?
                .map(|x| round_integer(x, *up))
                .transpose()?,
        })
    }

    fn constant(self) -> Result<Decimal, String> {
        match self {
            Self::Constant(x) => Ok(x),
            _ => Err("window settings must be constant".into()),
        }
    }
}

pub(super) enum Condition {
    Literal(bool),
    Flag(usize),
    Not(Box<Self>),
    Compare(Comparison, Number, Number),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

impl Condition {
    pub fn eval(&self, values: &[Option<Decimal>]) -> Result<bool, String> {
        // Quote strategies historically treat an unready comparison as false.
        Ok(self.test(values, Some(false))?.unwrap_or(false))
    }

    /// In decision programs an unready higher-priority condition must
    /// block fall-through. Keep ordinary boolean short-circuiting.
    pub fn test(
        &self,
        values: &[Option<Decimal>],
        unready: Option<bool>,
    ) -> Result<Option<bool>, String> {
        Ok(match self {
            Self::Literal(x) => Some(*x),
            Self::Flag(i) => values[*i].map(|v| v != Decimal::default()),
            Self::Not(c) => c.test(values, unready)?.map(|x| !x),
            Self::Compare(test, a, b) => a
                .eval(values)?
                .zip(b.eval(values)?)
                .map(|(x, y)| test.test(x, y))
                .or(unready),
            Self::And(a, b) => match a.test(values, unready)? {
                Some(true) => b.test(values, unready)?,
                result => result,
            },
            Self::Or(a, b) => match a.test(values, unready)? {
                Some(false) => b.test(values, unready)?,
                result => result,
            },
        })
    }
}

pub(super) struct Calculation {
    pub input: Number,
    pub window: Option<Window>,
}

pub(super) const INPUTS: [&str; 6] = ["bid", "ask", "bid_size", "ask_size", "elapsed", "slot"];

pub(super) struct Compiler<'a> {
    names: HashMap<&'a str, Operand>,
    pub calculations: Vec<Calculation>,
    history: usize,
    extra: usize,
    pub used: u64,
    clocked: bool,
}

impl<'a> Compiler<'a> {
    pub fn new() -> Self {
        let mut names: HashMap<_, _> = INPUTS
            .iter()
            .enumerate()
            .map(|(i, &name)| (name, Operand::Slot(i)))
            .collect();
        names.insert("spread", Operand::Quote(Arithmetic::Spread));
        names.insert("midprice", Operand::Quote(Arithmetic::Midpoint));
        Self {
            names,
            calculations: vec![],
            history: 0,
            extra: 0,
            used: 0,
            clocked: false,
        }
    }

    pub fn with_fields(fields: &[(&'a str, Field)]) -> Result<Self, String> {
        if fields.len() > u64::BITS as usize {
            return Err("at most 64 host fields".into());
        }
        let mut compiler = Self::new();
        compiler.clocked = true;
        compiler.extra = fields.len();
        compiler.insert("mid", Operand::Quote(Arithmetic::Midpoint))?;
        for (i, &(name, kind)) in fields.iter().enumerate() {
            if name.is_empty()
                || !name.bytes().enumerate().all(|(i, b)| {
                    b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit())
                })
            {
                return Err("invalid field name".into());
            }
            compiler.insert(name, Operand::Input(i, kind))?;
        }
        Ok(compiler)
    }

    fn insert(&mut self, name: &'a str, operand: Operand) -> Result<(), String> {
        if matches!(
            name,
            "true" | "false" | "return" | "var" | "fn" | "strategy"
        ) || (self.clocked && matches!(name, "none" | "if" | "else" | "decide"))
            || self.names.insert(name, operand).is_some()
        {
            return Err(format!("duplicate or reserved name '{name}'"));
        }
        Ok(())
    }

    pub fn ticker(&mut self, name: &'a str) -> Result<(), String> {
        self.insert(name, Operand::Ticker)
    }

    pub fn define(&mut self, name: &'a str, value: Number) -> Result<(), String> {
        let operand = match value {
            Number::Constant(x) => Operand::Constant(x),
            Number::Slot(i) => Operand::Slot(i),
            input => Operand::Slot(self.append(input, None)),
        };
        self.insert(name, operand)
    }

    /// Named expressions are evaluated once, in declaration order. Keep
    /// boolean registers distinct so they cannot become order quantities.
    pub fn bind(&mut self, name: &'a str, value: Expr<'a>) -> Result<(), String> {
        let predicate = match &value {
            Expr::Name("true" | "false") | Expr::Call("!", _) => true,
            Expr::Name(n) => matches!(
                self.names.get(n),
                Some(Operand::Input(_, Field::Flag) | Operand::Flag(_))
            ),
            Expr::Binary(op, _, _) => {
                matches!(*op, "&&" | "||" | "<" | ">" | ">=" | "<=" | "==" | "!=")
            }
            _ => false,
        };
        if predicate {
            let condition = self.condition(value)?;
            let index = self.append(Number::Predicate(Box::new(condition)), None);
            self.insert(name, Operand::Flag(index))
        } else {
            let number = self.number(value)?;
            self.define(name, number)
        }
    }

    fn append(&mut self, input: Number, window: Option<Window>) -> usize {
        let slot = INPUTS.len() + self.extra + self.calculations.len();
        self.calculations.push(Calculation { input, window });
        slot
    }

    pub fn number(&mut self, expr: Expr<'a>) -> Result<Number, String> {
        Ok(match expr {
            Expr::Literal(x) => Number::Constant(x),
            Expr::Name(n) => match self.names.get(n) {
                Some(&Operand::Input(i, Field::Number)) => {
                    self.used |= 1 << i;
                    Number::Slot(INPUTS.len() + i)
                }
                Some(Operand::Input(_, Field::Flag) | Operand::Flag(_)) => {
                    return Err(format!("flag '{n}' is not a number"))
                }
                Some(Operand::Ticker) => return Err(format!("ticker '{n}' is not a number")),
                Some(Operand::Constant(x)) => Number::Constant(*x),
                Some(Operand::Slot(i)) => Number::Slot(*i),
                Some(Operand::Quote(op)) => {
                    // Materialize derived quotes once and only when referenced.
                    let input =
                        Number::Binary(*op, Box::new(Number::Slot(0)), Box::new(Number::Slot(1)));
                    let slot = self.append(input, None);
                    self.names.insert(n, Operand::Slot(slot));
                    Number::Slot(slot)
                }
                None => return Err(format!("unknown numeric name '{n}'")),
            },
            Expr::Binary(op, a, b) => {
                let arithmetic: Arithmetic = match op {
                    "+" => Arithmetic::Add,
                    "-" => Arithmetic::Sub,
                    "*" => Arithmetic::Mul,
                    "/" => Arithmetic::Div,
                    _ => return Err("expected arithmetic, found a comparison or boolean".into()),
                };
                let a = self.number(*a)?;
                let b = self.number(*b)?;
                if op == "/" && matches!(b, Number::Constant(x) if x == Decimal::default()) {
                    return Err("division by zero".into());
                }
                match (a, b) {
                    (Number::Constant(x), Number::Constant(y)) => {
                        Number::Constant(arithmetic.apply(x, y)?)
                    }
                    (a, b) => Number::Binary(arithmetic, Box::new(a), Box::new(b)),
                }
            }
            Expr::Call(name, args) => {
                if self.clocked && matches!(name, "ma" | "MA") && args.len() == 1 {
                    return self.number(Expr::Call(
                        "ma",
                        vec![Expr::Name("mid"), args.into_iter().next().unwrap()],
                    ));
                }
                let mut args = args.into_iter();
                let input = self.number(
                    args.next()
                        .ok_or_else(|| format!("{name} needs an argument"))?,
                )?;
                if matches!(name, "ceil" | "floor") && args.len() == 0 {
                    let up = name == "ceil";
                    return Ok(match input {
                        Number::Constant(x) => Number::Constant(round_integer(x, up)?),
                        _ => Number::Round(Box::new(input), up),
                    });
                }
                if self.clocked {
                    match (name, args.len()) {
                        ("abs", 0) => return Ok(Number::Abs(Box::new(input))),
                        ("min" | "max", 1) => {
                            let op = if name == "min" {
                                Arithmetic::Min
                            } else {
                                Arithmetic::Max
                            };
                            let b = self.number(args.next().unwrap())?;
                            return Ok(Number::Binary(op, Box::new(input), Box::new(b)));
                        }
                        _ => {}
                    }
                }
                let clocked = self.clocked;
                let mut params = args.map(|arg| self.number(arg)?.constant());
                let window = match name {
                    "ma" | "sma" | "MA" | "ema" | "lag"
                        if (name == "ma" && (1..=2).contains(&params.len()))
                            || (clocked && params.len() == 1) =>
                    {
                        let n = params.next().unwrap()?;
                        let len = usize::try_from(n.coefficient())
                            .ok()
                            .filter(|_| n.scale() == 0)
                            .ok_or("ma length must be a positive integer")?;
                        match name {
                            "lag" => Window::lag(len)?,
                            "ema" => Window::ema(len)?,
                            _ => {
                                let decay =
                                    params.next().transpose()?.unwrap_or(Decimal::new(1, 0)?);
                                Window::ma(len, decay)?
                            }
                        }
                    }
                    "ar" => Window::ar(params.collect::<Result<_, _>>()?)?,
                    _ => {
                        return Err(format!(
                            "unknown function or wrong argument count for '{name}'"
                        ))
                    }
                };
                self.history += window.len();
                if self.history > 65_536 {
                    return Err("strategy exceeds 65536 history samples".into());
                }
                Number::Slot(self.append(input, Some(window)))
            }
        })
    }

    pub fn condition(&mut self, expr: Expr<'a>) -> Result<Condition, String> {
        Ok(match expr {
            Expr::Name("true") => Condition::Literal(true),
            Expr::Name("false") => Condition::Literal(false),
            Expr::Name(n) if self.clocked => {
                if let Some(&Operand::Flag(index)) = self.names.get(n) {
                    return Ok(Condition::Flag(index));
                }
                let Some(&Operand::Input(i, Field::Flag)) = self.names.get(n) else {
                    return Err(format!("expected boolean field, found '{n}'"));
                };
                self.used |= 1 << i;
                Condition::Flag(INPUTS.len() + i)
            }
            Expr::Call("!", mut args) if self.clocked => {
                Condition::Not(Box::new(self.condition(args.pop().unwrap())?))
            }
            Expr::Binary(op, a, b) => {
                let test = match op {
                    "&&" => {
                        return Ok(Condition::And(
                            Box::new(self.condition(*a)?),
                            Box::new(self.condition(*b)?),
                        ))
                    }
                    "||" => {
                        return Ok(Condition::Or(
                            Box::new(self.condition(*a)?),
                            Box::new(self.condition(*b)?),
                        ))
                    }
                    "<" => Comparison::Lt,
                    "<=" => Comparison::Le,
                    ">" => Comparison::Gt,
                    ">=" => Comparison::Ge,
                    "==" => Comparison::Eq,
                    "!=" => Comparison::Ne,
                    _ => return Err("expected a boolean expression".into()),
                };
                Condition::Compare(test, self.number(*a)?, self.number(*b)?)
            }
            _ => return Err("expected a boolean expression".into()),
        })
    }
}
