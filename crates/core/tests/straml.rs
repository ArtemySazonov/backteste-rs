use backteste_rs_core::{
    straml::{Strategy, Value},
    Decimal, DepthSignals, InstrumentId, NativeStrategy, Request, Side,
};
use std::time::Duration;

#[path = "../benches/straml/mod.rs"]
mod workloads;

#[test]
fn benchmark_workloads_emit_expected_orders_and_units() {
    let instrument = id();
    let quotes = workloads::quotes();
    for (_, case) in workloads::CASES {
        let mut strategy = case.compile(&instrument);
        case.run(|i, t| strategy.on_quote(&instrument, 1, t, quotes[i]));
    }
}

#[test]
fn explicit_clock_requests_one_lot_per_boundary_in_the_benchmark() {
    use backteste_rs_core::straml::{Decision, Program};
    let mut p = Program::compile(&workloads::clock_source(), &[]).unwrap();
    for (slot, quote) in workloads::quotes().into_iter().enumerate() {
        let expected = Decision::Order {
            side: Side::Buy,
            lots: 1,
            limit: Some(quote.best_ask.unwrap().0),
        };
        assert_eq!(
            p.on_clock(1, slot as u64 * 1_000_000, Some(quote), &[])
                .unwrap(),
            expected
        );
    }
}

#[test]
fn twap_benchmark_pairs_agree_on_every_order_and_skipped_quote() {
    let instrument = id();
    let quotes = workloads::quotes();
    let books = workloads::Snapshots::new(&instrument, &quotes);
    let intent = |request: Request| (request.order, request.limit);
    for (name, case) in workloads::TWAP_CASES {
        let mut direct = case.compile(&instrument);
        let mut native = workloads::native_quotes(&instrument);
        let mut compiled_book = workloads::straml_book(&instrument);
        let mut native_book = workloads::native_book(&instrument);
        case.run(|i, t| {
            let request = direct.on_quote(&instrument, 1, t, quotes[i])?;
            let expected = native(&instrument, t, quotes[i])?;
            let view = books.view(&instrument, i, t);
            let compiled = compiled_book.decide(&view)?;
            let builtin = native_book.decide(&view)?;
            assert_eq!(
                request.as_ref().map(|r| &r.order),
                compiled.as_ref().map(|r| &r.order)
            );
            assert_eq!(
                request.map(intent),
                expected.as_ref().map(|r| (r.order.clone(), r.limit)),
                "{name} quote {i}"
            );
            assert_eq!(compiled.map(intent), builtin.map(intent), "{name} book {i}");
            Ok(expected)
        });
    }
}

fn id() -> InstrumentId {
    InstrumentId("TEST".into())
}

fn target() -> (&'static str, Value) {
    (
        "target",
        Value::Ticker {
            instrument: id(),
            lot_size: 10,
        },
    )
}

fn quote(bid: &str, ask: &str) -> DepthSignals {
    DepthSignals::from_levels([(bid.parse().unwrap(), 10)], [(ask.parse().unwrap(), 7)], 1).unwrap()
}

const TWAP: &str = include_str!("../examples/twap.straml");

fn twap(lots: u64, millis: u64) -> Strategy {
    Strategy::compile(
        TWAP,
        [
            target(),
            ("position", Value::Lots(lots)),
            ("horizon", Value::Timedelta(Duration::from_millis(millis))),
        ],
    )
    .unwrap()
}

#[test]
fn lots_requires_a_positive_whole_count_and_no_second_type() {
    let compile = |source: &str, position| {
        Strategy::compile(
            source,
            [
                target(),
                ("position", position),
                ("horizon", Value::Timedelta(Duration::from_secs(1))),
            ],
        )
    };
    assert!(compile(TWAP, Value::Lots(1)).is_ok());
    for bad in [
        Value::Lots(0),
        Value::Number("-1".parse().unwrap()),
        Value::Number("0.5".parse().unwrap()),
    ] {
        let error = compile(TWAP, bad).err().unwrap();
        assert!(error.0.contains("'position' requires positive whole lots"));
    }
    let redundant = TWAP.replace("position: lots", "position: lots (int)");
    assert!(compile(&redundant, Value::Lots(1)).is_err());
}

#[test]
fn twap_expires_missed_slots_and_conserves_whole_lots() {
    let q = quote("99", "101");
    let mut strategy = twap(7, 2500);
    assert_eq!(strategy.name(), "twap");
    assert_eq!(strategy.instrument(), &id());
    let mut step = |session, t| {
        strategy
            .on_quote(&id(), session, t, q)
            .unwrap()
            .map(|r| (r.order.quantity, r.limit.unwrap()))
    };
    let limit = "101".parse::<Decimal>().unwrap();
    assert_eq!(step(1, 50), Some((20, limit)));
    assert_eq!(step(1, 50), None);
    assert_eq!(step(1, 1_000_049), None);
    assert_eq!(step(1, 2_000_050), Some((30, limit)));
    assert_eq!(step(1, 1_000_050), None);
    assert_eq!(step(2, 0), Some((20, limit)));
    assert_eq!(step(1, 3_000_000), None);
    assert_eq!(step(2, 1_000_000), Some((20, limit)));
    assert_eq!(step(2, 2_500_000), None);

    for lots in [1, 3, 7, 25] {
        let mut strategy = twap(lots, 3000);
        let total: u64 = (0..=4)
            .filter_map(|s| {
                strategy
                    .on_quote(&id(), 1, s * 1_000_000, q)
                    .unwrap()
                    .map(|r| r.order.quantity)
            })
            .sum();
        assert_eq!(total, lots * 10);
    }
}

#[test]
fn feature_windows_follow_target_cadence_and_reset_each_session() {
    let mut strategy = Strategy::compile(
        r#"strategy signal(target: ticker, step: timedelta, decay: number) {
            frequency = step;
            var ts = midprice;
            var mean = ma(ts, ceil(1.3), decay);
            // Predict the next mid from the last two samples.
            var forecast = ar(ts, 1.5, -0.5);
            fn action() { return sell(target, bid_size - ask_size, forecast); }
            fn check_trigger() {
                return slot > 0 && mean == 102 && forecast > ask && spread == 2;
            }
        }"#,
        [
            target(),
            ("step", Value::Timedelta(Duration::from_millis(250))),
            ("decay", Value::Number("0.5".parse().unwrap())),
        ],
    )
    .unwrap();
    let first = quote("99", "101");
    let second = quote("102", "104");
    let other = InstrumentId("OTHER".into());
    let mut missing = first;
    missing.best_bid = None;
    for session in [1, 2] {
        for (t, q) in [
            (0, missing),
            (10, quote("102", "102")),
            (100, first),
            (250_099, second),
        ] {
            assert!(strategy.on_quote(&id(), session, t, q).unwrap().is_none());
        }
        assert!(strategy
            .on_quote(&other, session, 250_100, first)
            .unwrap()
            .is_none());
        let request = strategy
            .on_quote(&id(), session, 250_100, second)
            .unwrap()
            .unwrap();
        assert_eq!(request.order.instrument, id());
        assert_eq!(request.order.side, Side::Sell);
        assert_eq!(request.order.quantity, 30);
        assert_eq!(request.limit, Some("104.5".parse().unwrap()));
    }
}

const SOURCE: &str = r#"strategy demo(target: ticker) {
    frequency = 1ms;
    var qty = 1 + 6 / 3 * 2;
    fn check_trigger() { true }
    fn action() { buy(target, qty) }
}"#;

#[test]
fn evaluates_action_only_when_triggered_and_preserves_ioc_during_warmup() {
    let q = quote("99", "101");
    let program = SOURCE
        .replace("true", "false || slot > 0 && 1 / slot > 0")
        .replace("qty)", "qty, ma(ask, 3))");
    let mut strategy = Strategy::compile(&program, [target()]).unwrap();
    for t in [0, 1000] {
        assert!(strategy.on_quote(&id(), 1, t, q).unwrap().is_none());
    }
    let intent = strategy.on_quote(&id(), 1, 2000, q).unwrap().unwrap();
    assert_eq!(intent.order.quantity, 50);
    assert_eq!(intent.limit, Some("101".parse().unwrap()));
    let mut market = Strategy::compile(SOURCE, [target()]).unwrap();
    let request = market.on_quote(&id(), 1, 100, q).unwrap().unwrap();
    assert!(request.limit.is_none());
    assert_eq!(request.order.side, Side::Buy);
}

#[test]
fn computed_lots_wait_for_all_samples_and_convert_to_units_once() {
    let program = SOURCE.replace("qty)", "ma(ar(2 * slot + 1, 1, 0), 2))");
    let mut strategy = Strategy::compile(&program, [target()]).unwrap();
    let q = quote("99", "101");
    for t in [0, 1000] {
        assert!(strategy.on_quote(&id(), 1, t, q).unwrap().is_none());
    }
    let intent = strategy.on_quote(&id(), 1, 2000, q).unwrap().unwrap();
    // At slot two the latest two forecasts are 3 and 5 lots.
    assert_eq!(intent.order.quantity, 40);
}

#[test]
fn dynamic_invalid_orders_and_arithmetic_fail_closed() {
    for expr in [
        "slot - 1",
        "ask / 2",
        "bid / slot",
        "ask * 18446744073709551615",
        "1, bid - ask",
    ] {
        let program = SOURCE.replace("qty)", &format!("{expr})"));
        let mut strategy = Strategy::compile(&program, [target()]).unwrap();
        assert!(strategy.on_quote(&id(), 1, 0, quote("99", "101")).is_err());
        assert!(strategy
            .on_quote(&id(), 1, 5000, quote("99", "102"))
            .is_err());
    }
}

#[test]
fn clock_accepts_the_last_microsecond_but_never_midnight_in_the_same_day() {
    let q = quote("99", "101");
    const DAY: u64 = 86_400_000_000;
    for (period, micros) in [("1us", 1), ("1m", 60_000_000), ("1h", 3_600_000_000)] {
        let source = SOURCE
            .replace("1ms", period)
            .replace("true", "slot != 0 && elapsed <= frequency");
        let mut strategy = Strategy::compile(&source, [target()]).unwrap();
        assert!(strategy
            .on_quote(&id(), 1, DAY - 1 - micros, q)
            .unwrap()
            .is_none());
        assert!(strategy.on_quote(&id(), 1, DAY - 1, q).unwrap().is_some());
        assert!(strategy.on_quote(&id(), 1, DAY, q).is_err());
    }
}

#[test]
fn history_limit_is_shared_across_calls() {
    let variables: String = (0..16)
        .map(|i| format!("var w{i} = ma(bid, 4096);\n"))
        .collect();
    let source = SOURCE.replace("var qty", &format!("{variables}var qty"));
    assert!(Strategy::compile(&source, [target()]).is_ok());
    let over = source.replace("var qty", "var extra = ar(ask, 1); var qty");
    let error = Strategy::compile(&over, [target()]).err().unwrap();
    assert!(error.0.contains("65536 history samples"));
}

#[test]
fn rejects_bad_syntax_names_and_types_before_trading() {
    for (before, after) in [
        ("1ms", "0s"),
        ("1ms", "1day"),
        ("1ms", "target"),
        ("1ms", "18446744073709551615h"),
        ("target: ticker", "target: lots"),
        ("var qty", "var bid"),
        ("var qty", "var target"),
        ("1 + 6", "missing + 6"),
        ("true", "qty"),
        ("true", "bid + ask"),
        ("true", "unknown > 0"),
        ("true", "ask > target"),
        ("qty)", "ask, 0)"),
        ("qty)", "0.5)"),
        ("qty)", "floor(0.1))"),
        ("qty)", "18446744073709551615)"),
        ("qty)", "bid / (1 - 1))"),
        ("qty)", "ask > bid)"),
        ("qty)", "ma())"),
        ("qty)", "ma(ask, 0))"),
        ("qty)", "ma(ask, 4097))"),
        ("qty)", "ma(ask, 2, 1.1))"),
        ("qty)", "ma(ask, bid))"),
        ("qty)", "ar(ask))"),
        ("qty)", "foo(ask))"),
        ("buy(target", "buy(qty"),
        ("fn action", "fn check_trigger"),
    ] {
        let s = SOURCE.replace(before, after);
        assert!(Strategy::compile(&s, [target()]).is_err(), "{s}");
    }
    assert!(Strategy::compile(SOURCE, []).is_err());
    assert!(Strategy::compile(SOURCE, [target(), target()]).is_err());
    assert!(Strategy::compile(SOURCE, [target(), ("extra", Value::Lots(1))]).is_err());
    assert!(Strategy::compile(
        SOURCE,
        [(
            "target",
            Value::Ticker {
                instrument: id(),
                lot_size: 0
            }
        )]
    )
    .is_err());
    for d in [Duration::ZERO, Duration::from_nanos(1), Duration::MAX] {
        assert!(Strategy::compile(
            TWAP,
            [
                target(),
                ("position", Value::Lots(1)),
                ("horizon", Value::Timedelta(d))
            ]
        )
        .is_err());
    }
    let trailing = format!("{SOURCE}\ntrailing");
    let err = Strategy::compile(&trailing, [target()])
        .err()
        .unwrap()
        .to_string();
    assert!(
        err.contains(&format!("{}:1", SOURCE.lines().count() + 1)),
        "{err}"
    );
    for s in ["(".repeat(3000), "1+".repeat(2000), " ".repeat(16385)] {
        assert!(Strategy::compile(&SOURCE.replace("true", &s), [target()]).is_err());
    }
}
