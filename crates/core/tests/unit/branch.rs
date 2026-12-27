use super::*;

const OPEN: u64 = 36_000_000_000;

fn discard(_: &OrderEvent) -> Result<(), String> {
    Ok(())
}

fn ask(seq: u64, instrument: &str) -> OrderEvent {
    event(
        seq,
        instrument,
        Side::Sell,
        seq,
        OrderAction::Add,
        "10",
        2,
        None,
    )
}

fn buy(instrument: &str, quantity: u64) -> Command {
    Command {
        instrument: InstrumentId(instrument.into()),
        side: Side::Buy,
        order_id: OrderId(90),
        micros: OPEN,
        action: CommandAction::Market { quantity },
    }
}

fn scenario(rows: Vec<OrderEvent>, limit: usize) -> HistoryBranch {
    let mut cfg = config("0");
    cfg.replay.completed_trade_pair_limit = limit;
    HistoryBranch::load(
        &mut Source(rows),
        &cfg.instruments,
        OPEN,
        cfg.replay,
        20,
        discard,
    )
    .unwrap()
}

#[test]
fn branch_reserves_all_trade_ids_before_first_output() {
    let mut branch = scenario(vec![ask(1, "X"), ask(2, "X")], 1);
    let error = branch
        .submit(&buy("X", 3), |_| panic!("limit exceeded"))
        .unwrap_err();
    assert!(error.contains("SeenTradeLimit"));
    assert_eq!(branch.event_count(), 2);
    assert!(branch.finish().is_err());
}

#[test]
fn branch_counts_only_committed_rows_after_sink_failure() {
    let mut branch = scenario(vec![ask(1, "X"), ask(2, "X")], 2);
    let error = branch
        .submit(&buy("X", 4), |row| {
            if row.sequence == EventSeq(7) {
                return Err("writer failed".into());
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error, "writer failed");
    assert_eq!(branch.event_count(), 2);
    assert!(branch.book(&InstrumentId("X".into())).is_err());
}

#[test]
fn symbols_share_sequence_and_trade_budget_but_keep_independent_books() {
    let mut cfg = config("0");
    let mut other = cfg.instruments[0].clone();
    other.id = InstrumentId("Y".into());
    cfg.instruments.push(other);
    cfg.replay.completed_trade_pair_limit = 2;
    let mut branch = HistoryBranch::load(
        &mut Source(vec![ask(10, "X"), ask(20, "Y")]),
        &cfg.instruments,
        OPEN,
        cfg.replay,
        3,
        discard,
    )
    .unwrap();
    let mut published = vec![];
    for instrument in ["X", "Y"] {
        branch
            .submit(&buy(instrument, 1), |row| {
                published.push(row.sequence.0);
                Ok(())
            })
            .unwrap();
    }
    assert_eq!(published, (3..=8).collect::<Vec<_>>());
    for (name, last) in [("X", 5), ("Y", 8)] {
        let book = branch.book(&InstrumentId(name.into())).unwrap();
        assert_eq!(book.sequence(), EventSeq(last));
        assert_eq!(book.best_ask().unwrap().visible, 1);
    }
    assert!(branch
        .submit(&buy("Y", 1), |_| panic!("budget exhausted"))
        .is_err());
    assert_eq!(branch.event_count(), 8);
}

#[test]
fn prefix_checks_invalid_rows_and_skips_unselected_symbols() {
    let cfg = config("0");
    let load = |rows, cutoff| {
        HistoryBranch::load(
            &mut Source(rows),
            &cfg.instruments,
            cutoff,
            cfg.replay.clone(),
            10,
            discard,
        )
    };
    assert!(load(vec![], 86_400_000_000).is_err());
    let mut bad = ask(4, "X");
    bad.action = OrderAction::Cancel;
    let error = load(vec![bad], OPEN).err().unwrap();
    assert!(error.contains("source sequence 4"));
    assert!(error.contains("UnknownOrder"));
    let mut later = ask(3, "X");
    later.timestamp.micros_since_midnight += 1;
    let mut branch = load(vec![ask(1, "X"), ask(2, "Y"), later], OPEN).unwrap();
    assert_eq!(branch.event_count(), 1);
    assert!(branch.book(&InstrumentId("Y".into())).is_err());
    assert!(branch.submit(&buy("Y", 1), discard).is_err());
    let mut branch = scenario(vec![ask(1, "X")], 1);
    branch.submit(&buy("X", 1), discard).unwrap();
    assert_eq!(branch.event_count(), 4);
    assert!(branch.advance(&mut Source(vec![]), OPEN, discard).is_err());
}

#[test]
fn continuation_advances_source_time_before_accepting_instructions() {
    let cfg = config("0");
    let load = || {
        HistoryBranch::load_continuing(
            &mut Source(vec![]),
            &cfg.instruments,
            0,
            cfg.replay.clone(),
            10,
            discard,
        )
        .unwrap()
    };
    let mut scenario = load();
    assert!(scenario.submit(&buy("X", 1), discard).is_err());
    let mut scenario = load();
    let mut rows = Source(vec![ask(2, "Y"), ask(3, "X")]);
    scenario.advance(&mut rows, OPEN, discard).unwrap();
    assert_eq!(scenario.event_count(), 1);
    let mut regressing = load();
    regressing
        .advance(&mut Source(vec![]), OPEN, discard)
        .unwrap();
    let error = regressing
        .advance(&mut Source(vec![]), OPEN - 1, discard)
        .unwrap_err();
    assert!(error.contains("decreasing scenario time"));
    assert!(regressing.finish().is_err());
    let mut stale = Source(vec![ask(4, "X")]);
    let error = scenario.advance(&mut stale, OPEN + 1, discard).unwrap_err();
    assert!(error.contains("outside replay window"));
}

#[test]
fn invalid_source_or_configuration_never_publishes_a_prefix() {
    struct Offline;
    impl EventSource for Offline {
        fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError> {
            Err(FeedError("no data".into()))
        }
    }

    let mut cfg = config("0");
    let load = |instruments: &[InstrumentConfig]| {
        HistoryBranch::load(
            &mut Offline,
            instruments,
            OPEN,
            cfg.replay.clone(),
            20,
            |_| panic!("unexpected output"),
        )
        .err()
        .unwrap()
    };
    assert_eq!(load(&cfg.instruments), "no data");
    cfg.instruments.push(cfg.instruments[0].clone());
    assert!(load(&cfg.instruments).contains("duplicate instrument"));
}

#[test]
fn continuation_rejects_a_reader_that_would_drop_the_first_future_add() {
    let cfg = config("0");
    let mut unbounded = Source(vec![event(
        1,
        "X",
        Side::Sell,
        1,
        OrderAction::Add,
        "9",
        1,
        None,
    )]);
    let result = HistoryBranch::load_continuing(
        &mut unbounded,
        &cfg.instruments,
        0,
        cfg.replay,
        10,
        discard,
    );
    assert!(matches!(result, Err(e) if e.contains("past prefix cutoff")));
}

#[test]
fn continuation_checks_live_limits_on_both_timelines_and_poisons_failures() {
    let cfg = config("0");
    let time = 36_000_000_000;
    for source_exceeds_limit in [true, false] {
        let mut branch = HistoryBranch::load_continuing(
            &mut Source(vec![]),
            &cfg.instruments,
            0,
            cfg.replay.clone(),
            1,
            discard,
        )
        .unwrap();
        let command = Command {
            instrument: cfg.instruments[0].id.clone(),
            side: Side::Sell,
            order_id: OrderId(1),
            micros: time,
            action: if source_exceeds_limit {
                CommandAction::Cancel
            } else {
                CommandAction::Limit {
                    price: dec("9"),
                    quantity: 1,
                }
            },
        };
        let mut first = Source(vec![]);
        if source_exceeds_limit {
            first
                .0
                .push(event(1, "X", Side::Sell, 1, OrderAction::Add, "9", 1, None));
        }
        branch.advance(&mut first, time, discard).unwrap();
        branch.submit(&command, discard).unwrap();
        let mut next = event(2, "X", Side::Sell, 2, OrderAction::Add, "9", 1, None);
        next.timestamp.micros_since_midnight += 1;
        let err = branch
            .advance(&mut Source(vec![next]), time + 1, discard)
            .unwrap_err();
        assert!(err.contains("LiveOrderLimit"), "{err}");
        assert_eq!(err.contains("original session"), source_exceeds_limit);
        assert!(branch.finish().is_err());
        assert!(branch.book(&command.instrument).is_err());
    }
}

#[test]
fn continuation_cannot_publish_half_a_match_after_a_sink_failure() {
    let cfg = config("0");
    let mut branch = HistoryBranch::load_continuing(
        &mut Source(vec![]),
        &cfg.instruments,
        0,
        cfg.replay,
        10,
        discard,
    )
    .unwrap();
    let mut events = Source(vec![
        event(1, "X", Side::Sell, 1, OrderAction::Add, "10", 2, None),
        event(2, "X", Side::Buy, 2, OrderAction::Add, "10", 2, None),
    ]);
    let error = branch
        .advance(&mut events, 36_000_000_000, |row| {
            if row.action == OrderAction::Trade {
                Err("sink failure".into())
            } else {
                Ok(())
            }
        })
        .unwrap_err();
    assert!(error.contains("sink failure"));
    assert!(branch.finish().is_err());
}

#[test]
fn the_same_validation_applies_to_prefixes_and_continuations() {
    let cfg = config("0");
    let load = |rows, cutoff| {
        HistoryBranch::load_continuing(
            &mut Source(rows),
            &cfg.instruments,
            cutoff,
            cfg.replay.clone(),
            20,
            discard,
        )
    };
    let error = load(vec![ask(7, "X"), ask(7, "X")], OPEN).err().unwrap();
    assert!(error.contains("must increase"));
    let error = load(vec![ask(7, "X"), ask(6, "X")], OPEN).err().unwrap();
    assert!(error.contains("must increase"));

    let mut branch = load(vec![ask(1, "X")], OPEN).unwrap();
    branch.submit(&buy("X", 1), discard).unwrap();
    assert_eq!(branch.event_count(), 4);
    let mut late = buy("X", 1);
    late.micros -= 1;
    let err = branch.submit(&late, discard).unwrap_err();
    assert!(err.contains("precedes cutoff"));
    assert_eq!(branch.event_count(), 4);
}

#[test]
fn source_trades_are_validated_but_do_not_remove_synthetic_replacements() {
    let cfg = config("0");
    let mut branch = HistoryBranch::load_continuing(
        &mut Source(vec![ask(1, "X")]),
        &cfg.instruments,
        OPEN,
        cfg.replay,
        20,
        discard,
    )
    .unwrap();
    branch.submit(&buy("X", 2), discard).unwrap();
    let replacement = Command {
        instrument: InstrumentId("X".into()),
        micros: OPEN,
        side: Side::Sell,
        order_id: OrderId(1),
        action: CommandAction::Limit {
            price: dec("11"),
            quantity: 3,
        },
    };
    branch.submit(&replacement, discard).unwrap();
    let mut rows = vec![
        ask(2, "OTHER"),
        event(3, "X", Side::Buy, 2, OrderAction::Add, "0", 1, None),
        event(4, "X", Side::Sell, 1, OrderAction::Trade, "10", 1, Some(7)),
        event(5, "X", Side::Buy, 2, OrderAction::Trade, "0", 1, Some(7)),
        event(6, "X", Side::Sell, 1, OrderAction::Cancel, "10", 1, None),
        ask(7, "X"),
        event(8, "X", Side::Sell, 7, OrderAction::Cancel, "10", 2, None),
    ];
    rows[3].trade_price = Some(dec("10"));
    for row in &mut rows {
        row.timestamp.micros_since_midnight += 1;
    }
    branch
        .advance(&mut Source(rows), OPEN + 1, discard)
        .unwrap();
    branch.finish().unwrap();
    assert_eq!(branch.skipped_cancels(), 1);
    let book = branch.book(&replacement.instrument).unwrap();
    assert_eq!(book.order_count(), 1);
    assert_eq!(book.best_ask().unwrap().price, dec("11"));
    assert_eq!(book.remaining(Side::Sell, OrderId(1)), Some(2));
}
