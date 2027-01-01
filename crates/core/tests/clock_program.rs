//! The caller advances exchange time independently of feed arrival.
use backteste_rs_core::{
    straml::{Decision, Field, Program, Sample},
    Decimal, DepthSignals, Side,
};

fn d(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn quote(mid: u64) -> DepthSignals {
    let n = |x: u64| Decimal::new(x.into(), 0).unwrap();
    DepthSignals::from_levels([(n(mid - 1), 12)], [(n(mid + 1), 8)], 1).unwrap()
}

fn program(body: &str) -> String {
    format!(
        r#"strategy example(t: ticker) {{
        description = "Clock example";
        depth = 1;
        frequency = 1s;
        fn decide() {{ {body} }}
    }}"#
    )
}

#[test]
fn no_action_is_distinct_from_warming_and_missing_evidence() {
    let mut p = Program::compile(
        &program("if ma(mid, 2) > 100 { return buy(t, 2, ask); } return none;"),
        &[],
    )
    .unwrap();
    let mut check =
        |n: u64, mid: Option<u64>| p.on_clock(1, n * 1_000_000, mid.map(quote), &[]).unwrap();
    assert_eq!(check(0, Some(100)), Decision::Warming);
    assert_eq!(check(1, Some(100)), Decision::Hold);
    assert_eq!(
        check(2, Some(102)),
        Decision::Order {
            side: Side::Buy,
            lots: 2,
            limit: Some(d("103"))
        }
    );
    assert_eq!(check(3, None), Decision::Unavailable);
    assert_eq!(check(4, Some(102)), Decision::Warming);
    assert_eq!(check(6, Some(104)), Decision::Warming);
}

#[test]
fn materializes_only_selected_actions_and_keeps_host_inputs_typed() {
    let src = program(
        "if blocked { return target(0); } if cap > 0 { return target(cap, bid); } return none;",
    );
    let schema = [
        ("blocked", Field::Flag),
        ("cap", Field::Number),
        ("unused", Field::Number),
    ];
    let mut p = Program::compile(&src, &schema).unwrap();
    assert!(p.requires("blocked") && p.requires("cap") && !p.requires("unused"));
    let fields = [
        Sample::Flag(false),
        Sample::Number(d("10")),
        Sample::Missing,
    ];
    assert_eq!(
        p.on_clock(1, 0, Some(quote(100)), &fields).unwrap(),
        Decision::Target {
            units: d("10"),
            limit: Some(d("99"))
        }
    );
    assert!(p.on_clock(1, 0, Some(quote(100)), &fields).is_err());
    assert!(p.on_clock(1, 1_000_001, Some(quote(100)), &fields).is_err());
    assert_eq!(
        p.on_clock(
            1,
            1_000_000,
            Some(quote(100)),
            &[Sample::Flag(true), fields[1], fields[2]]
        )
        .unwrap(),
        Decision::Target {
            units: d("0"),
            limit: None
        }
    );
    assert_eq!(
        p.on_clock(
            1,
            2_000_000,
            Some(quote(100)),
            &[Sample::Flag(true), Sample::Missing, fields[2]]
        )
        .unwrap(),
        Decision::Unavailable
    );
}

fn target(amount: &str) -> Decision {
    Decision::Target {
        units: d(amount),
        limit: None,
    }
}

#[test]
fn one_minute_checks_count_clock_samples_and_a_missing_bar_clears_all_averages() {
    let source = r#"
    strategy example-clock(symbol: ticker, step: timedelta = 1m, slow: number = 60) {
        depth = 2;
        frequency = step;
        var rising = MA(20) > ma(mid,slow);
        fn decide() {
            if rising { return target(2); }
            return none;
        }
    }"#;
    let mut p = Program::compile(source, &[]).unwrap();
    assert_eq!(p.name(), "example-clock");
    assert_eq!(p.description(), p.name());
    assert_eq!(p.depth(), 2);
    assert_eq!(p.frequency_micros(), 60_000_000);
    let mut at = |s, t, mid| p.on_clock(s, t * 60_000_000u64, Some(quote(mid)), &[]);
    for i in 0..59u64 {
        assert_eq!(at(10, i, 100).unwrap(), Decision::Warming);
        assert!(at(10, i, 999).is_err());
    }
    assert_eq!(at(10, 59, 100).unwrap(), Decision::Hold);
    assert_eq!(at(10, 60, 101).unwrap(), target("2"));
    assert_eq!(at(10, 62, 102).unwrap(), Decision::Warming);
    assert_eq!(at(11, 0, 103).unwrap(), Decision::Warming);
    assert!(at(10, 63, 104).is_err());
}

#[test]
fn session_reset_and_gaps_do_not_replay_incremental_orders() {
    let mut p = Program::compile(include_str!("../examples/clock.straml"), &[]).unwrap();
    assert_eq!(p.description(), "Seven lots over three one-second checks");
    let child = |lots| Decision::Order {
        side: Side::Buy,
        lots,
        limit: Some(d("101")),
    };
    let mut at = |s, t| p.on_clock(s, t * 1_000_000u64, Some(quote(100)), &[]);
    assert_eq!(at(1, 0).unwrap(), child(2));
    assert_eq!(at(1, 2).unwrap(), child(3));
    assert_eq!(at(1, 3).unwrap(), Decision::Hold);
    assert_eq!(at(2, 0).unwrap(), child(2));
    assert_eq!(at(2, 1).unwrap(), child(2));
    assert!(at(2, 1).is_err());
}

#[test]
fn signed_targets_boolean_variables_and_priority_are_explicit() {
    let src = r#"
        strategy sample(t: ticker, n: lots = 3, initial: number = -1.5) {
            frequency = 250ms;
            var enabled = !halted && (ask_size < bid_size || spread > 5);
            var active = enabled;
            var clip = max(initial, -min(abs(-n), 2));
            fn decide() {
                if !active { return none; }
                if slot == 0 { return target(clip); }
                if slot == 1 { return sell(t, n, bid); }
                if elapsed == frequency * 2 { return buy(t, n); }
                return target(0);
            }
        }
    "#;
    let mut p = Program::compile(src, &[("halted", Field::Flag)]).unwrap();
    let mut check = |i: u64, flag| {
        p.on_clock(0, i * 250_000, Some(quote(100)), &[Sample::Flag(flag)])
            .unwrap()
    };
    assert_eq!(check(0, false), target("-1.5"));
    assert_eq!(
        check(1, false),
        Decision::Order {
            side: Side::Sell,
            lots: 3,
            limit: Some(d("99"))
        }
    );
    assert_eq!(
        check(2, false),
        Decision::Order {
            side: Side::Buy,
            lots: 3,
            limit: None
        }
    );
    assert_eq!(check(3, true), Decision::Hold);
    assert_eq!(check(4, false), target("0"));
}

#[test]
fn ema_sma_and_lag_use_a_full_seed_and_warm_again_after_explicit_reset() {
    for (expression, expected) in [
        ("ema(mid, 3)", [Some("4"), Some("7"), Some("9")]),
        (
            "sma(mid, 3)",
            [Some("4"), Some("6.666666666666"), Some("9")],
        ),
        ("lag(mid, 3)", [None, Some("2"), Some("4")]),
    ] {
        let mut p =
            Program::compile(&program(&format!("return target({expression});")), &[]).unwrap();
        for session in 1..=2 {
            for (i, mid) in [2, 4, 6, 10, 11].into_iter().enumerate() {
                let want = if i < 2 { None } else { expected[i - 2] };
                assert_eq!(
                    p.on_clock(session, i as u64 * 1_000_000, Some(quote(mid)), &[])
                        .unwrap(),
                    want.map(target).unwrap_or(Decision::Warming),
                    "{expression} at {i}"
                );
            }
        }
        p.reset_samples();
        assert!(p.on_clock(2, 4_000_000, Some(quote(100)), &[]).is_err());
        assert_eq!(
            p.on_clock(2, 5_000_000, Some(quote(100)), &[]).unwrap(),
            Decision::Warming
        );
    }
}

#[test]
fn short_circuiting_skips_invalid_runtime_math_but_advances_all_windows() {
    let src = program(
        "if slot == 0 || 1 / slot == 8 { return none; }
        if false && ma(mid, 3) > 0 { return sell(t, 1); }
        if slot < 2 { return buy(t, 1, ma(ask, 3)); }
        return target(ma(mid, 3));",
    );
    let mut p = Program::compile(&src, &[]).unwrap();
    let mut at = |i: u64| {
        p.on_clock(1, i * 1_000_000, Some(quote(100 + i)), &[])
            .unwrap()
    };
    assert_eq!(at(0), Decision::Hold);
    assert_eq!(at(1), Decision::Warming);
    assert_eq!(at(2), target("101"));
    let mut p = Program::compile(
        &program("if sma(mid,2) > 100 { return target(5); } return sell(t,2);"),
        &[],
    )
    .unwrap();
    assert_eq!(
        p.on_clock(1, 0, Some(quote(99)), &[]).unwrap(),
        Decision::Warming
    );
    assert_eq!(
        p.on_clock(1, 1_000_000, Some(quote(99)), &[]).unwrap(),
        Decision::Order {
            side: Side::Sell,
            lots: 2,
            limit: None
        }
    );
}

#[test]
fn invalid_quote_is_never_an_order_or_a_neutral_sample() {
    let mut p = Program::compile(&program("return buy(t,ma(ask_size,2));"), &[]).unwrap();
    for (i, bad) in [
        DepthSignals {
            best_bid: None,
            ..quote(100)
        },
        DepthSignals {
            best_ask: None,
            ..quote(100)
        },
        DepthSignals {
            best_bid: Some((d("0"), 1)),
            ..quote(100)
        },
        DepthSignals {
            best_bid: Some((d("101"), 1)),
            ..quote(100)
        },
        DepthSignals {
            best_bid: Some((d("102"), 1)),
            ..quote(100)
        },
        DepthSignals {
            best_ask: Some((d("101"), 0)),
            ..quote(100)
        },
        DepthSignals {
            best_bid: Some((d("99"), 0)),
            ..quote(100)
        },
    ]
    .into_iter()
    .enumerate()
    {
        let t = i as u64 * 2_000_000;
        assert_eq!(
            p.on_clock(1, t, Some(quote(100)), &[]).unwrap(),
            Decision::Warming
        );
        assert_eq!(
            p.on_clock(1, t + 1_000_000, Some(bad), &[]).unwrap(),
            Decision::Unavailable
        );
    }
}

#[test]
fn schema_errors_do_not_consume_a_slot_or_partial_window() {
    let source = program("if flag { return target(ema(value,2)); } return none;");
    let mut p =
        Program::compile(&source, &[("value", Field::Number), ("flag", Field::Flag)]).unwrap();
    let mut check =
        |i: u64, fields: &[Sample]| p.on_clock(0, i * 1_000_000, Some(quote(100)), fields);
    let flag = Sample::Flag(true);
    assert_eq!(
        check(0, &[Sample::Number(d("4")), flag]).unwrap(),
        Decision::Warming
    );
    assert!(check(1, &[]).is_err());
    assert!(check(1, &[flag, flag]).is_err());
    assert!(check(1, &[Sample::Number(d("50")), Sample::Number(d("0"))]).is_err());
    assert_eq!(
        check(1, &[Sample::Number(d("6")), flag]).unwrap(),
        target("5")
    );
    assert_eq!(
        check(2, &[Sample::Missing, flag]).unwrap(),
        Decision::Unavailable
    );
    assert_eq!(
        check(3, &[Sample::Number(d("6")), flag]).unwrap(),
        Decision::Warming
    );
}

#[test]
fn terminal_errors_do_not_turn_a_bad_price_into_market_or_reuse_damaged_state() {
    for body in [
        "return target(1,ask - ask);",
        "return buy(t,bid / 10);",
        "return sell(t, slot);",
        "if 1 / slot > 0 {return none;} return target(0);",
        "return target(lag(1 / slot,2));",
    ] {
        let mut p = Program::compile(&program(body), &[]).unwrap();
        assert!(p.on_clock(1, 0, Some(quote(100)), &[]).is_err(), "{body}");
        p.reset_samples();
        let err = p.on_clock(2, 1_000_000, Some(quote(101)), &[]).unwrap_err();
        assert!(
            err.contains("unavailable after evaluation error"),
            "{body} {err}"
        );
    }
    let mut p = Program::compile(
        &program("if true {return none;} return target(10 / slot);"),
        &[],
    )
    .unwrap();
    assert_eq!(
        p.on_clock(1, 0, Some(quote(100)), &[]).unwrap(),
        Decision::Hold
    );
}

#[test]
fn malformed_or_ambiguous_intents_and_excessive_resources_are_rejected_at_compile_time() {
    for body in [
        "return buy();",
        "return buy(other,1);",
        "return buy(t,-1);",
        "return buy(t,0.5);",
        "return sell(t,1,0);",
        "return target(0,-1);",
        "return buy(t,true);",
        "return target(t);",
        "return target(flag);",
        "return target(value > 0);",
        "return target(unknown);",
        "return target(ema(mid,0));",
        "return target(lag(ask,4097));",
        "return target(MA(-1));",
        "return target(sma(mid,0.5));",
        "return target(ma(mid,bid));",
        "return target(abs(1,2));",
        "return target(min(bid));",
        "return target(ema(mid,2,1));",
        "if 2 {return none;} return target(0);",
        "if value {return none;} return none;",
        "if flag {return target(0);}",
        "return none; return buy(t, 3);",
        "if !flag { return none; } return buy(t, 1/0);",
    ] {
        assert!(
            Program::compile(
                &program(body),
                &[("flag", Field::Flag), ("value", Field::Number)]
            )
            .is_err(),
            "{body}"
        );
    }
    let base = program("return none;");
    for (old, new) in [
        ("t: ticker", ""),
        ("t: ticker", "x: ticker, t: ticker"),
        ("t: ticker", "t: ticker, x: lots = 0"),
        ("t: ticker", "t: ticker, h: timedelta = 0ms"),
        ("t: ticker", "t: ticker, mid: number = 1"),
        ("t: ticker", "t: ticker, t: number = 1"),
        ("1s;", "0m;"),
        ("1s;", "t;"),
        ("1s;", "18446744073709551615h;"),
        ("depth = 1", "depth = 0"),
        ("depth = 1", "depth = 101"),
        ("Clock example", "   "),
        ("Clock example", "x\ty"),
        ("fn decide", "var x = flag; var y = x + 1; fn decide"),
        ("fn decide", "var x = true; var x = 1; fn decide"),
    ] {
        assert!(base.contains(old));
        assert!(
            Program::compile(&base.replace(old, new), &[("flag", Field::Flag)]).is_err(),
            "{new}"
        );
    }
    for source in [
        base.replace("Clock example", &"ö".repeat(257)),
        base.replace(
            "t: ticker",
            &format!(
                "t: ticker{}",
                (0..32)
                    .map(|i| format!(",a{i}: lots = 1"))
                    .collect::<String>()
            ),
        ),
        base.replace(
            "fn decide",
            &format!(
                "{}fn decide",
                (0..33)
                    .map(|i| format!("var a{i} = {i};"))
                    .collect::<String>()
            ),
        ),
        base.replace(
            "return none;",
            &format!("{}return none;", "if true { return none; }".repeat(17)),
        ),
        base.replace(
            "return none;",
            &format!("return target({}1);", "ma(4096)+".repeat(17)),
        ),
        program(&format!(
            "if {}true {{return none;}} return none;",
            "!".repeat(2000)
        )),
        program(&format!(
            "return target({}1{});",
            "(".repeat(25),
            ")".repeat(25)
        )),
        " ".repeat(16385),
    ] {
        assert!(Program::compile(&source, &[]).is_err());
    }
}

#[test]
fn field_layout_supports_the_last_bit_without_collisions() {
    let keys = (0..64).map(|i| format!("field_{i}")).collect::<Vec<_>>();
    let schema: Vec<_> = keys.iter().map(|s| (s.as_str(), Field::Number)).collect();
    let source = program("return target(field_63 - field_0);");
    let mut p = Program::compile(&source, &schema).unwrap();
    assert!(p.requires("field_63") && p.requires("field_0"));
    assert!(!p.requires("field_1") && !p.requires("other"));
    let mut fields = [Sample::Missing; 64];
    fields[0] = Sample::Number(d("8"));
    fields[63] = Sample::Number(d("5"));
    assert_eq!(
        p.on_clock(1, 0, Some(quote(100)), &fields).unwrap(),
        target("-3")
    );
    for key in ["1bad", "bad-key", "", "bid", "true", "none", "frequency"] {
        assert!(Program::compile(&program("return none;"), &[(key, Field::Number)]).is_err());
    }
    for n in [2, 65] {
        assert!(
            Program::compile(&program("return none;"), &vec![("test", Field::Flag); n]).is_err()
        );
    }
}

#[test]
fn integer_schedule_cannot_alias_a_host_field_to_a_prior_calculation() {
    let source = r#"
    strategy check(t: ticker) {
        frequency = 1s;
        var local = slot + 1;
        fn decide() {
            if local >= 1 { return buy(t,amount); }
            return none;
        }
    }"#;
    let mut p = Program::compile(source, &[("amount", Field::Number)]).unwrap();
    let result = p
        .on_clock(1, 0, Some(quote(100)), &[Sample::Number(d("7"))])
        .unwrap();
    assert_eq!(
        result,
        Decision::Order {
            side: Side::Buy,
            lots: 7,
            limit: None
        }
    );

    let mut p = Program::compile(
        include_str!("../examples/clock.straml"),
        &[("unused", Field::Number)],
    )
    .unwrap();
    for (i, lots) in [2, 2, 3].into_iter().enumerate() {
        let result = p
            .on_clock(
                1,
                i as u64 * 1_000_000,
                Some(quote(100)),
                &[Sample::Missing],
            )
            .unwrap();
        assert_eq!(
            result,
            Decision::Order {
                side: Side::Buy,
                lots,
                limit: Some(d("101"))
            }
        );
    }
}

#[test]
fn parser_resources_include_comments_literals_and_prefix_operators() {
    // Strings and comments are data. Only the actual expression consumes
    // the nesting and operator budgets.
    let src = program(&format!(
        "if {}true {{ return none; }} return target(0);",
        "!".repeat(128)
    ))
    .replace("Clock example", &"//((".repeat(45));
    let mut p = Program::compile(&format!("// {}\n{src}", "!".repeat(1200)), &[]).unwrap();
    assert_eq!(
        p.on_clock(0, 0, Some(quote(100)), &[]).unwrap(),
        Decision::Hold
    );
    let nested = program(&format!(
        "if {}true{} {{ return none; }} return none;",
        "(".repeat(24),
        ")".repeat(24)
    ));
    assert!(Program::compile(&nested, &[]).is_ok());
}

proptest::proptest! {
    #[test]
    fn clocked_window_matches_a_reference_over_random_gaps(
        samples in proptest::collection::vec((1..4u64,proptest::option::of(2..100_000u64)), 1..128),
        width in 1usize..7
    ) {
        let source=program(&format!("if MA({width}) > 30000 {{ return target(1); }} return none;"));
        let mut p=Program::compile(&source,&[]).unwrap();
        let mut history=Vec::new();
        let mut elapsed=0;
        for (advance,mid) in samples {
            elapsed+=advance*1_000_000;
            if advance!=1 || mid.is_none() { history.clear(); }
            let expected=if let Some(value)=mid {
                history.push(value);
                if history.len()<width {
                    Decision::Warming
                } else if history[history.len()-width..].iter().sum::<u64>()>30_000*width as u64 {
                    target("1")
                } else {
                    Decision::Hold
                }
            } else { Decision::Unavailable };
            let decision=p.on_clock(0,elapsed,mid.map(quote),&[]).unwrap();
            proptest::prop_assert_eq!(decision,expected);
        }
    }

    #[test]
    fn clocked_twap_keeps_the_parent_sum_for_short_and_long_schedules(parent in 1u64..10000, periods in 1u64..90) {
        let src=include_str!("../examples/clock.straml")
          .replace("lots = 7",&format!("lots = {parent}"))
          .replace("timedelta = 3s",&format!("timedelta = {periods}s"));
        let mut p=Program::compile(&src,&[]).unwrap();
        let mut total=0;
        for i in 0..=periods {
            let actual=p.on_clock(1,i*1_000_000,Some(quote(100)),&[]).unwrap();
            let delta=parent*(i+1).min(periods)/periods-total;
            let expected=if delta==0 {Decision::Hold} else {Decision::Order{side:Side::Buy,lots:delta,limit:Some(d("101"))}};
            proptest::prop_assert_eq!(actual,expected);
            total+=delta;
        }
        proptest::prop_assert_eq!(total,parent);
    }
}
