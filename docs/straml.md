# StraML strategies in Rust

[core::straml](../crates/core/src/straml/mod.rs) offers two Rust entry points. Use `Program::on_clock` for a standalone strategy whose host drives time. Use `Strategy::on_quote` for a parameterized quote callback or a `NativeStrategy`. Both use the same [parser](../crates/core/src/straml/syntax.rs), checked decimal expressions and bounded windows. Neither runs user callbacks or provides I/O.

## Standalone decision clock

A boundary is an opportunity to evaluate a condition. A decision can leave the position unchanged. An order intent still needs the host's approval, routing and an execution report. This [runnable schedule](../crates/core/examples/clock.straml) requests 2, 2 and 3 lots on the first three boundaries, then holds.

```text
// One synthetic three-second parent. The host chooses the ticker and lot size.
strategy clock_twap(symbol: ticker, parent: lots = 7, horizon: timedelta = 3s) {
    description = "Seven lots over three one-second checks";
    frequency = 1s;
    var slices = ceil(horizon / frequency);
    var before = floor(parent * slot / slices);
    var after = floor(parent * (slot + 1) / slices);
    var child = after - before;

    fn decide() {
        if elapsed < horizon && child > 0 { return buy(symbol, child, ask); }
        return none;
    }
}
```

```rust
use backteste_rs_core::{DepthSignals, straml::{Decision, Field, Program, Sample}};

fn first_check(source: &str, fresh_quote: DepthSignals) -> Result<Decision, String> {
    let schema = [("ready", Field::Flag)];
    let mut program = Program::compile(source, &schema).map_err(|e| e.to_string())?;
    program.on_clock(1, 0, Some(fresh_quote), &[Sample::Flag(true)])
}
```

Keep the compiled instance for later checks. Supply an increasing session ID and elapsed microseconds since a fixed session anchor. Slot zero is at the anchor. Every later call must land on a multiple of `frequency_micros()` and be strictly newer. A host should sample the most recent eligible quote as of each boundary, even during a quiet market. Exclude future quotes and incomplete trade pairs. Pass `None` for an expired snapshot, missing depth or unavailable trading session. The host checks age and depth because a `DepthSignals` summary carries neither a timestamp nor a count of supplied levels. Skipping a boundary discards prior samples. Never replay a batch of missed orders at a later price.

One ticker parameter binds to the host instrument. Give every other parameter a constant inline value (`number`, positive `lots` or positive `timedelta`). Optional `description` and `depth`, in that order, precede the required `frequency`. They default to the strategy name and one level. Supply numeric or boolean `var` definitions in dependency order. A program allows 32 parameters, 32 variables, depth 1–100, and up to 16 ordered `if` clauses. Each clause returns exactly once. End `fn decide()` with an explicit unconditional return.

| Result | Meaning |
| --- | --- |
| `return none;` | `Hold`. No change, including when a position is open. |
| `return buy(symbol, 2);` | Request two additional whole lots at market. The same true condition can request more on a later check. |
| `return sell(symbol, 1, bid);` | Request one lot with a positive IOC price limit. Buy and sell support either form. |
| `return target(x);` or `return target(x, price);` | A signed desired position in instrument **units**, optionally with an IOC price. The host computes the difference from projected inventory and applies lot, exposure and outstanding-order controls. Zero requests a flat position. |
| `Warming` | A tested guard or a selected size or price needs history. No lower-priority rule is taken. |
| `Unavailable` | Invalid top levels or missing required input. All windows reset. |

Supply up to 64 typed host fields in schema order. `requires(name)` includes dependencies of all branches, including named variables. A referenced `Sample::Missing` invalidates the whole observation. A wrong type or a duplicate or off-grid timestamp is a caller error and leaves the boundary unused. On arithmetic failure or an invalid dynamic order, discard the instance.

Both dialects have the numeric primitives described below. The standalone form also accepts `mid` for `midprice`, `ma(n)` or `MA(n)` for `ma(mid, n)`, `sma(x, n)`, `ema(x, n)`, `lag(x, n)`, `min(x, y)`, `max(x, y)`, `abs(x)`, unary minus and boolean negation (`!`). Lag reads exactly `n` checks back. EMA seeds with the first `n` observations' average and uses weight `2 / (n + 1)` from the next observation. Each mean truncates toward zero to 12 decimal places. Every window advances once per valid check, including windows in skipped branches. Conditions short-circuit from left to right. Only the first matching return computes its final size and price.

For example, `if MA(20) > MA(60) { return target(10); } return none;` on a minute clock needs 60 consecutive valid samples. Until then the result is `Warming`. An equal or lower fast mean leaves the position alone. Changing the fallback to `return target(0);` requests an exit instead.

## Quote-driven compatibility API

The strategy checks its clock before reading the best bid and ask from the book. For eligible stateless expressions, the compiler translates whole-lot arithmetic and time comparisons into checked integer operations. If an intermediate value falls outside the supported range, the decimal evaluator retries the same quote before any order is emitted. Rolling windows and fractional calculations use the decimal evaluator directly.

### Run a TWAP

```sh
cargo run --locked -p backteste-rs-core --example straml
```

The [example](../crates/core/examples/straml.rs) loads [twap.straml](../crates/core/examples/twap.straml) and checks the emitted requests. With seven lots, ten units per lot and three one-second windows, the child quantities are 20, 20 and 30 units.

```text
strategy twap(target: ticker, position: lots, horizon: timedelta) {
    frequency = 1s;
    var slices = ceil(horizon / frequency);
    var before = floor(position * slot / slices);
    var after = floor(position * (slot + 1) / slices);
    var twap_size = after - before;

    fn check_trigger() { elapsed < horizon && twap_size > 0 }
    fn action() { buy(target, twap_size, ask) }
}
```

Subtracting cumulative targets distributes leftover lots and skips zero-sized orders. `position` is the requested parent size. This example schedules submissions, so a gap, rejection or partial fill can leave the parent incomplete. Each new session starts a **new parent**. For a single parent, run this instance for one session.

### Bind the configuration

```rust
use backteste_rs_core::{straml::{Strategy, Value}, BacktestEngine, ConfigError, InstrumentId};
use std::time::Duration;

fn register(engine: &mut BacktestEngine, source: &str) -> Result<(), ConfigError> {
    let strategy = Strategy::compile(source, [
        ("target", Value::Ticker {
            instrument: InstrumentId("TEST".into()),
            lot_size: 10,
        }),
        ("position", Value::Lots(7)),
        ("horizon", Value::Timedelta(Duration::from_secs(3))),
    ])?;
    engine.add_strategy(strategy);
    Ok(())
}
```

Supply each declared argument once. Compilation rejects unknown or missing arguments and names that shadow existing values. A syntax error includes a line and column.

| Declaration | Rust value | Meaning |
| --- | --- | --- |
| `ticker` | `Value::Ticker { instrument, lot_size }` | Exactly one instrument and its positive number of feed units per lot |
| `lots` | `Value::Lots(u64)` | Positive whole lots. The action specifies buy or sell. |
| `timedelta` | `Value::Timedelta(Duration)` | Positive whole microseconds, expressed in decimal seconds in formulas |
| `number` | `Value::Number(Decimal)` | Exact signed decimal input, for example a coefficient |

### Quote windows and signals

`frequency` is a positive integer followed by `us`, `ms`, `s`, `m` or `h`, or the name of a `timedelta` parameter. It is also available in expressions as seconds. For a configurable 250 ms step, declare `step: timedelta`, write `frequency = step;` and pass `Value::Timedelta(Duration::from_millis(250))`.

The first valid two-sided target quote in a session starts window zero. Only positive sizes and prices with bid below ask qualify. `elapsed` is exchange time since that quote in decimal seconds. `slot` is the zero-based window index. The first eligible target update in each half-open interval samples features and checks the trigger once, even when it returns false. Missing intervals expire. The host supplies observations in order. Other tickers, previously visited slots and older sessions cannot advance the strategy. A higher session ID clears history and restarts the clock.

```text
strategy signal(target: ticker, step: timedelta, decay: number) {
    frequency = step;
    var ts = midprice;
    var mean = ma(ts, 8, decay);
    var forecast = ar(ts, 1.5, -0.5);

    fn check_trigger() { ts > mean && forecast > ask }
    fn action() { buy(target, 1, ask) }
}
```

* `bid`, `ask`, `bid_size`, `ask_size`, `midprice` and `spread` come from the current best levels. Sizes are in feed units. A series can be any numeric expression.
* `ma(ts, n, decay)` averages the latest `n` samples, including the current one. The newest weight is 1. Each older weight multiplies the preceding one by `decay` in [0, 1], truncating to 38 decimal places. Divide the weighted sum by the sum of weights. Omitting decay gives a simple moving average.
* `ar(ts, c1, ..., cn)` predicts the next value using `c1 * current + c2 * previous + ...`. Supply fixed coefficients, newest first. Add a constant separately for an intercept.
* Window settings must be constant after binding. Each call samples independently, including calls inside short-circuited conditions or actions. A window needs all its samples. During warm-up, a comparison using the missing value is false and a missing order size or limit suppresses the request.
* Declare numeric variables in dependency order. Use `+ - * /`, parentheses, `floor` and `ceil`. Division, MA and AR truncate toward zero to 12 decimal places. Triggers support `true`, `false`, comparisons (`< <= == != >= >`), `&&` and `||`. The two functions may appear in either order. Function bodies accept an optional `return` and trailing semicolon. Use `//` for line comments.

Limits are 16 KiB of source, 24 nested parentheses, 128 operator characters per statement, 4,096 samples per window and 65,536 samples across windows.

### Route an order intent

`buy(target, lots)` and `sell(target, lots)` emit a market request. A third argument sets an inclusive IOC price limit. A true trigger can produce at most one [Request](../crates/core/src/strategies.rs). The strategy checks whole positive lots, multiplies by the configured lot size exactly once and validates a positive limit. Checked arithmetic errors stop evaluation. Discard a failed instance.

* **Replay** uses `engine.add_strategy(strategy)`. Configure the target instrument and choose the [observation boundary](core.md#l3-book-and-observation-boundaries). The default waits for completed trade pairs. Use `ObservationBoundary::EachRecord` for standalone book updates as well. The global pending-pair barrier, portfolio checks and execution reports apply unchanged. See the [replay tests](../crates/core/tests/straml_replay.rs).
* **Incremental replay** calls `on_quote` only when [`IncrementalReplay::apply_selected`](incremental.md#market-state) returns `Some(boundary)` with `boundary.observe` set. A book can be ready to read before the strategy is allowed to act.
* **Broker hosts** call `strategy.on_quote(&instrument, session, micros, signals)` with validated `DepthSignals` from the current quote and microseconds since midnight. The result is `Result<Option<Request>, String>`. On `Some(request)`, route `request.order.instrument`, `side`, `quantity` in units and `request.limit` through the host's risk and execution adapter. The host owns session identity, data freshness, tick validation, account selection, deduplication and reconciliation. The core performs no broker I/O.
