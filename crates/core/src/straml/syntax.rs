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

/// Standalone decision programs own their constant bindings. The host
/// supplies the instrument, market evidence and typed per-sample inputs.
pub(super) struct Program<'a> {
    pub name: &'a str,
    pub description: Option<&'a str>,
    pub depth: usize,
    pub parameters: Vec<(&'a str, Binding)>,
    pub frequency: Frequency<'a>,
    pub variables: Vec<(&'a str, Expr<'a>)>,
    pub branches: Vec<(Expr<'a>, Outcome<'a>)>,
    pub otherwise: Outcome<'a>,
}

pub(super) enum Outcome<'a> {
    Hold,
    Target(Expr<'a>, Option<Expr<'a>>),
    Order(Action<'a>),
}

pub(super) enum Binding {
    Ticker,
    Lots(u64),
    Number(Decimal),
    Duration(u64),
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
        rule duration() -> u64
            = n:$(['0'..='9']+) u:unit()
                {? n.parse::<u64>().ok().and_then(|v| v.checked_mul(u))
                    .ok_or("duration in range") }
        rule frequency() -> Frequency<'input>
            = n:duration() { Frequency::Micros(n) }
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
            "!" _ a:@ { Expr::Call("!",vec![a]) }
            "-" !['0'..='9'] _ a:@ { Expr::Binary("-", Box::new(Expr::Literal(Decimal::default())), Box::new(a)) }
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
        rule order() -> Action<'input>
            = side:side() _ "(" _ ticker:name() comma() lots:expr()
              limit:(comma() e:expr() { e })? _ ")"
              { Action { side, ticker, lots, limit } }
        rule action() -> Action<'input>
            = start() "action" body() a:order() end() { a }

        rule binding() -> Binding
            = "ticker" !word() { Binding::Ticker }
            / "lots" _ "=" _ n:$(['0'..='9']+)
                {? n.parse().map(Binding::Lots).map_err(|_| "whole lots") }
            / "number" _ "=" _ n:$("-"? ['0'..='9']+ ("." ['0'..='9']+)?)
                {? n.parse().map(Binding::Number).map_err(|_| "decimal in range") }
            / "timedelta" _ "=" _ n:duration() { Binding::Duration(n) }
        rule bound() -> (&'input str, Binding)
            = n:name() _ ":" _ b:binding() { (n,b) }
        rule description() -> &'input str
            = "description" _ "=" _ "\"" s:$([^'"' | '\n' | '\r']*) "\"" _ ";" _ { s }
        rule depth() -> usize
            = "depth" _ "=" _ n:$(['0'..='9']+) _ ";" _
                {? n.parse().map_err(|_| "book depth") }
        rule outcome() -> Outcome<'input>
            = "none" !word() { Outcome::Hold }
            / "target" _ "(" _ x:expr() limit:(comma() e:expr() { e })? _ ")"
                { Outcome::Target(x,limit) }
            / a:order() { Outcome::Order(a) }
        rule result() -> Outcome<'input>
            = "return" !word() _ x:outcome() _ ";" _ { x }
        rule branch() -> (Expr<'input>, Outcome<'input>)
            = "if" !word() _ c:expr() _ "{" _ x:result() "}" _ { (c,x) }
        pub rule program() -> Program<'input>
            = _ "strategy" !word() _ name:$(['a'..='z' | 'A'..='Z' | '_'] (word() / "-")*) _ "(" _ parameters:(bound() ** comma())
              _ ")" _ "{" _ description:description()? depth:depth()?
              "frequency" _ "=" _ frequency:frequency() _ ";" _
              variables:var()* start() "decide" _ "(" _ ")" _ "{" _
              branches:branch()* otherwise:result() "}" _ "}" _
              { Program { name, description, depth:depth.unwrap_or(1), parameters,
                  frequency, variables, branches, otherwise } }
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
    limits(source)?;
    grammar::declaration(source).map_err(|e| format!("StraML {e}"))
}

pub(super) fn program(source: &str) -> Result<Program<'_>, String> {
    limits(source)?;
    grammar::program(source).map_err(|e| format!("StraML {e}"))
}

fn limits(source: &str) -> Result<(), String> {
    // Limit recursion before entering the generated parser or building boxed expressions.
    if source.len() > 16 * 1024 {
        return Err("strategy exceeds 16 KiB".into());
    }
    let mut depth = 0usize;
    let mut operators = 0;
    for line in source.lines() {
        let mut quoted = false;
        let mut bytes = line.bytes().peekable();
        while let Some(byte) = bytes.next() {
            if byte == b'"' {
                quoted = !quoted;
                continue;
            }
            if quoted {
                continue;
            }
            if byte == b'/' && bytes.peek() == Some(&b'/') {
                break;
            }
            match byte {
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                b'+' | b'-' | b'*' | b'/' | b'<' | b'>' | b'=' | b'&' | b'|' | b'!' => {
                    operators += 1
                }
                b';' | b'}' => operators = 0,
                _ => {}
            }
            if depth > 24 || operators > 128 {
                return Err("expression exceeds nesting or operator limit".into());
            }
        }
    }
    Ok(())
}
