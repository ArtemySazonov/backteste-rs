# StraML strategies in Rust

[core::straml](../crates/core/src/straml/mod.rs) compiles one strategy declaration and its named parameters into a stateful `NativeStrategy`. [rust-peg](https://docs.rs/peg/) generates the [parser](../crates/core/src/straml/syntax.rs) at Rust build time. Compilation resolves names, checks argument types and the boolean trigger, folds constant arithmetic, and allocates rolling calculations. Only the compiled expressions run on quotes. The language has no loops, network access or host callbacks.

The strategy checks its clock before reading the best bid and ask from the book. For eligible stateless expressions, the compiler translates whole-lot arithmetic and time comparisons into checked integer operations. If an intermediate value falls outside the supported range, the decimal evaluator retries the same quote before any order is emitted. Rolling windows and fractional calculations use the decimal evaluator directly.

## Run a TWAP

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

## Bind the configuration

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

## Clock and signals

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

## Route an order intent

`buy(target, lots)` and `sell(target, lots)` emit a market request. A third argument sets an inclusive IOC price limit. A true trigger can produce at most one [Request](../crates/core/src/strategies.rs). The strategy checks whole positive lots, multiplies by the configured lot size exactly once and validates a positive limit. Checked arithmetic errors stop evaluation. Discard a failed instance.

* **Replay** uses `engine.add_strategy(strategy)`. Configure the target instrument and choose the [observation boundary](core.md#l3-book-and-observation-boundaries). The default waits for completed trade pairs. Use `ObservationBoundary::EachRecord` for standalone book updates as well. The global pending-pair barrier, portfolio checks and execution reports apply unchanged. See the [replay tests](../crates/core/tests/straml_replay.rs).
* **Incremental replay** calls `on_quote` only when [`IncrementalReplay::apply_selected`](incremental.md#market-state) returns `Some(boundary)` with `boundary.observe` set. A book can be ready to read before the strategy is allowed to act.
* **Broker hosts** call `strategy.on_quote(&instrument, session, micros, signals)` with validated `DepthSignals` from the current quote and microseconds since midnight. The result is `Result<Option<Request>, String>`. On `Some(request)`, route `request.order.instrument`, `side`, `quantity` in units and `request.limit` through the host's risk and execution adapter. The host owns session identity, data freshness, tick validation, account selection, deduplication and reconciliation. The core performs no broker I/O.
