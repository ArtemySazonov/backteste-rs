//! Parse one complete declaration. Names borrow the source only during compilation.
use crate::{Decimal, Side};

pub(super) struct Declaration<'a> {
    pub name: &'a str,
    pub parameters: Vec<(&'a str, &'a str)>,
    pub frequency: Frequency<'a>,
    pub variables: Vec<(&'a str, Expr<'a>)>,
    pub trigger: Expr<'a>,
    pub action: Action<'a>,
}

pub(super) enum Frequency<'a> {
    Micros(u64),
    Parameter(&'a str),
}

pub(super) struct Action<'a> {
    pub side: Side,
    pub ticker: &'a str,
    pub lots: Expr<'a>,
    pub limit: Option<Expr<'a>>,
}

pub(super) enum Expr<'a> {
    Literal(Decimal),
    Name(&'a str),
    Binary(&'a str, Box<Self>, Box<Self>),
    Call(&'a str, Vec<Self>),
}

peg::parser! {
    grammar grammar() for str {
        rule _() = quiet!{([' ' | '\t' | '\r' | '\n'] / "//" [^'\n']*)*}
        rule word() = ['a'..='z' | 'A'..='Z' | '_' | '0'..='9']
        rule name() -> &'input str
            = s:$(['a'..='z' | 'A'..='Z' | '_'] word()*) { s }
        rule comma() = _ "," _
        rule param() -> (&'input str, &'input str)
            = n:name() _ ":" _ t:name() { (n, t) }
        rule unit() -> u64
            = "us" { 1 } / "ms" { 1_000 } / "s" { 1_000_000 }
            / "m" { 60_000_000 } / "h" { 3_600_000_000 }
        rule frequency() -> Frequency<'input>
            = n:$(['0'..='9']+) u:unit()
                {? n.parse::<u64>().ok().and_then(|v| v.checked_mul(u))
                    .map(Frequency::Micros).ok_or("duration in range") }
            / n:name() { Frequency::Parameter(n) }
        rule literal() -> Expr<'input>
            = n:$("-"? ['0'..='9']+ ("." ['0'..='9']+)?)
                {? n.parse().map(Expr::Literal).map_err(|_| "decimal in range") }
        rule expr() -> Expr<'input> = precedence!{
            a:(@) _ "||" _ b:@ { Expr::Binary("||", Box::new(a), Box::new(b)) }
            --
            a:(@) _ "&&" _ b:@ { Expr::Binary("&&", Box::new(a), Box::new(b)) }
            --
            a:(@) _ op:$("<=" / ">=" / "==" / "!=" / "<" / ">") _ b:@
                { Expr::Binary(op, Box::new(a), Box::new(b)) }
            --
            a:(@) _ op:$("+" / "-") _ b:@ { Expr::Binary(op, Box::new(a), Box::new(b)) }
            --
            a:(@) _ op:$("*" / "/") _ b:@ { Expr::Binary(op, Box::new(a), Box::new(b)) }
            --
            x:literal() { x }
            f:name() _ "(" _ args:(expr() ** comma()) _ ")" { Expr::Call(f, args) }
            n:name() { Expr::Name(n) }
            "(" _ e:expr() _ ")" { e }
        }
        rule var() -> (&'input str, Expr<'input>)
            = "var" !word() _ n:name() _ "=" _ e:expr() _ ";" _ { (n, e) }
        rule start() = "fn" !word() _
        rule body() = _ "(" _ ")" _ "{" _ ("return" !word() _)?
        rule end() = _ ";"? _ "}" _
        rule trigger() -> Expr<'input>
            = start() "check_trigger" body() e:expr() end() { e }
        rule side() -> Side = "buy" { Side::Buy } / "sell" { Side::Sell }
        rule action() -> Action<'input>
            = start() "action" body() side:side() _ "(" _ ticker:name() comma() lots:expr()
              limit:(comma() e:expr() { e })? _ ")" end()
              { Action { side, ticker, lots, limit } }
        rule functions() -> (Expr<'input>, Action<'input>)
            = t:trigger() a:action() { (t, a) }
            / a:action() t:trigger() { (t, a) }
        pub rule declaration() -> Declaration<'input>
            = _ "strategy" !word() _ name:name() _ "(" _ parameters:(param() ** comma())
              _ ")" _ "{" _ "frequency" _ "=" _ frequency:frequency() _ ";" _
              variables:var()* functions:functions() "}" _
              { Declaration { name, parameters, frequency, variables,
                  trigger: functions.0, action: functions.1 } }
    }
}

pub(super) fn parse(source: &str) -> Result<Declaration<'_>, String> {
    // Limit recursion before entering the generated parser or building boxed expressions.
    if source.len() > 16 * 1024 {
        return Err("strategy exceeds 16 KiB".into());
    }
    let mut depth = 0usize;
    let mut operators = 0;
    for line in source.lines() {
        for byte in line.split("//").next().unwrap_or_default().bytes() {
            match byte {
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                b'+' | b'-' | b'*' | b'/' | b'<' | b'>' | b'=' | b'&' | b'|' => operators += 1,
                b';' | b'}' => operators = 0,
                _ => {}
            }
            if depth > 24 || operators > 128 {
                return Err("expression exceeds nesting or operator limit".into());
            }
        }
    }
    grammar::declaration(source).map_err(|e| format!("StraML {e}"))
}
