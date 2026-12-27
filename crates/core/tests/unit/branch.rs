use super::*;

const OPEN: u64 = 36_000_000_000;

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
        |_| Ok(()),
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
        |_| Ok(()),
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
            |_| Ok(()),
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
    assert!(branch.submit(&buy("Y", 1), |_| Ok(())).is_err());
    let mut branch = scenario(vec![], 1);
    assert!(branch
        .advance(&mut Source(vec![]), OPEN, |_| Ok(()))
        .is_err());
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
            |_| Ok(()),
        )
        .unwrap()
    };
    let mut scenario = load();
    assert!(scenario.submit(&buy("X", 1), |_| Ok(())).is_err());
    let mut scenario = load();
    let mut rows = Source(vec![ask(2, "Y"), ask(3, "X")]);
    scenario.advance(&mut rows, OPEN, |_| Ok(())).unwrap();
    assert_eq!(scenario.event_count(), 1);
    let mut stale = Source(vec![ask(4, "X")]);
    let error = scenario
        .advance(&mut stale, OPEN + 1, |_| Ok(()))
        .unwrap_err();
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
