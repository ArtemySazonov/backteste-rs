use super::*;
use crate::{replay::Replay, InstrumentConfig, ReplayConfig};

const TIME: u64 = 36_061_000_007;
fn price(n: i128) -> Decimal {
    Decimal::new(n, 0).unwrap()
}

fn command(side: Side, id: u64, action: CommandAction) -> Command {
    Command {
        instrument: InstrumentId("TEST".into()),
        micros: TIME,
        side,
        order_id: OrderId(id),
        action,
    }
}

fn add(seq: u64, side: Side, id: u64, p: i128, volume: u64) -> OrderEvent {
    OrderEvent {
        sequence: EventSeq(seq),
        instrument: InstrumentId("TEST".into()),
        timestamp: Timestamp {
            raw: "100000000000".into(),
            micros_since_midnight: 36_000_000_000,
        },
        side,
        order_id: OrderId(id),
        action: OrderAction::Add,
        price: price(p),
        volume,
        trade_id: None,
        trade_price: None,
    }
}

fn submit(m: &mut Matcher, cmd: Command) -> Vec<OrderEvent> {
    let mut rows = vec![];
    m.submit(&cmd, &mut |e| {
        rows.push(e);
        Ok(())
    })
    .unwrap();
    rows
}

#[test]
fn market_respects_price_then_arrival_and_emits_replayable_pairs() {
    let mut matcher = Matcher::default();
    let symbol = InstrumentId("TEST".into());
    let mut replay = Replay::new(
        &[InstrumentConfig {
            id: symbol.clone(),
            price_scale: 2,
            quantity_scale: 0,
        }],
        OrderBookBackend::Tree,
    )
    .unwrap();
    let config = ReplayConfig::default();
    let mut history = vec![
        add(1, Side::Sell, 1, 101, 1),
        add(2, Side::Sell, 2, 0, 9),
        add(3, Side::Sell, 99, 100, 3),
        add(4, Side::Sell, 90, 100, 9),
        add(5, Side::Sell, 8, 100, 1),
        add(6, Side::Buy, 5, 100, 1),
    ];
    let mut cancel = history[3].clone();
    cancel.sequence = EventSeq(7);
    cancel.action = OrderAction::Cancel;
    history.push(cancel);
    for i in [2, 5] {
        let mut trade = history[i].clone();
        trade.sequence = EventSeq(history.len() as u64 + 1);
        trade.action = OrderAction::Trade;
        trade.trade_price = Some(price(100));
        trade.trade_id = Some(TradeId(123));
        trade.volume = 1;
        history.push(trade);
    }
    for event in &history {
        replay.apply(event, &config, 100).unwrap();
        matcher.ingest(event).unwrap();
    }
    let rows = submit(
        &mut matcher,
        command(Side::Buy, 99, CommandAction::Market { quantity: 10 }),
    );
    assert_eq!(rows.len(), 8);
    assert_eq!(rows[0].action, OrderAction::Add);
    assert_eq!(rows[0].volume, 10);
    for (i, (id, volume, p)) in [(99, 2, 100), (8, 1, 100), (1, 1, 101)]
        .into_iter()
        .enumerate()
    {
        let maker = &rows[1 + 2 * i];
        let taker = &rows[2 + 2 * i];
        assert_eq!(maker.side, Side::Sell);
        assert_eq!(maker.order_id, OrderId(id));
        assert_eq!(maker.price, price(p));
        assert_eq!(taker.side, Side::Buy);
        assert_eq!(taker.price, price(0));
        for leg in [maker, taker] {
            assert_eq!(leg.action, OrderAction::Trade);
            assert_eq!(leg.volume, volume);
            assert_eq!(leg.trade_id, Some(TradeId(124 + i as u64)));
            assert_eq!(leg.trade_price, Some(price(p)));
        }
    }
    assert_eq!(rows[7].action, OrderAction::Cancel);
    assert_eq!(rows[7].volume, 6);
    for (i, mut event) in rows.into_iter().enumerate() {
        assert_eq!(event.sequence, EventSeq(0));
        assert_eq!(event.timestamp.raw, "100101000007");
        event.sequence = EventSeq(history.len() as u64 + i as u64 + 1);
        replay.apply(&event, &config, 100).unwrap();
    }
    replay.finish().unwrap();
    assert_eq!(replay.books[&symbol].order_count(), 1);
    assert_eq!(
        replay.books[&symbol].remaining(Side::Sell, OrderId(2)),
        Some(9)
    );
    assert!(matcher.book.best_ask().is_none());
    assert!(matcher.queues.is_empty());
    assert!(matcher.arrival.is_empty());
}

#[test]
fn crossing_limits_rest_then_keep_priority_through_partial_fills() {
    let mut matcher = Matcher::default();
    for (id, p) in [(1, 99), (2, 100)] {
        submit(
            &mut matcher,
            command(
                Side::Buy,
                id,
                CommandAction::Limit {
                    price: price(p),
                    quantity: 2,
                },
            ),
        );
    }
    let sell = CommandAction::Limit {
        price: price(100),
        quantity: 5,
    };
    let rows = submit(&mut matcher, command(Side::Sell, 3, sell));
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].order_id, OrderId(2));
    assert_eq!(rows[1].volume, 2);
    assert_eq!(matcher.book.remaining(Side::Buy, OrderId(1)), Some(2));
    submit(&mut matcher, command(Side::Sell, 4, sell));
    let rows = submit(
        &mut matcher,
        command(
            Side::Buy,
            5,
            CommandAction::Limit {
                price: price(105),
                quantity: 1,
            },
        ),
    );
    assert_eq!(rows[1].order_id, OrderId(3));
    assert_eq!(rows[2].price, price(105));
    assert_eq!(rows[2].trade_price, Some(price(100)));
    let rows = submit(&mut matcher, command(Side::Sell, 3, CommandAction::Cancel));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].action, OrderAction::Cancel);
    assert_eq!(rows[0].volume, 2);
    assert_eq!(rows[0].price, price(100));
    assert_eq!(matcher.book.best_ask().unwrap().visible, 5);
}

#[test]
fn invalid_commands_and_id_exhaustion_produce_no_rows() {
    let mut matcher = Matcher::default();
    for seq in 1..=2 {
        matcher.ingest(&add(seq, Side::Sell, seq, 100, 1)).unwrap();
    }
    matcher.last_trade = u64::MAX - 1;
    for cmd in [
        command(Side::Buy, 3, CommandAction::Market { quantity: 2 }),
        command(Side::Buy, 3, CommandAction::Cancel),
        command(Side::Buy, 3, CommandAction::Market { quantity: 0 }),
        command(
            Side::Sell,
            1,
            CommandAction::Limit {
                price: price(1),
                quantity: 2,
            },
        ),
        command(
            Side::Buy,
            3,
            CommandAction::Limit {
                price: price(0),
                quantity: 2,
            },
        ),
        Command {
            micros: 1,
            ..command(Side::Buy, 3, CommandAction::Market { quantity: 1 })
        },
        Command {
            micros: 86_400_000_000,
            ..command(Side::Buy, 3, CommandAction::Market { quantity: 1 })
        },
        Command {
            instrument: InstrumentId("OTHER".into()),
            ..command(Side::Buy, 3, CommandAction::Market { quantity: 1 })
        },
    ] {
        assert!(matcher
            .submit(&cmd, &mut |_| panic!("unexpected row"))
            .is_err());
        assert_eq!(matcher.book.order_count(), 2);
    }
    let cmd = command(Side::Buy, 3, CommandAction::Market { quantity: 1 });
    let rows = submit(&mut matcher, cmd.clone());
    assert_eq!(rows[1].trade_id, Some(TradeId(u64::MAX)));
    assert!(matcher
        .submit(&cmd, &mut |_| panic!("unexpected row"))
        .is_err());
}

#[test]
fn stopped_sink_invalidates_matcher() {
    let mut matcher = Matcher::default();
    let cmd = command(Side::Buy, 3, CommandAction::Market { quantity: 1 });
    assert_eq!(
        matcher.submit(&cmd, &mut |_| Err("sink failure".into())),
        Err("sink failure".into())
    );
    assert!(matcher
        .submit(&cmd, &mut |_| panic!("unexpected row"))
        .is_err());
}

#[test]
fn sink_failure_at_each_row_preserves_both_queues_and_market_state() {
    for backend in [
        OrderBookBackend::Tree,
        OrderBookBackend::Ring {
            capacity: 1,
            price_scale: 0,
        },
    ] {
        // Add, two maker/taker pairs, then the unfilled market cancellation.
        for fail_at in 1..=6 {
            let mut matcher = Matcher::with_backend(backend).unwrap();
            matcher.ingest(&add(1, Side::Sell, 7, 101, 2)).unwrap();
            matcher.ingest(&add(2, Side::Sell, 8, 100, 1)).unwrap();
            let original = matcher.book.clone();
            let arrivals = matcher.arrival.clone();
            let queues = matcher.queues.clone();
            let clock = matcher.micros;
            let cmd = command(Side::Buy, 1, CommandAction::Market { quantity: 5 });
            let mut calls = 0;
            let error = matcher
                .submit(&cmd, &mut |_| {
                    calls += 1;
                    if calls == fail_at {
                        return Err("output lost".into());
                    }
                    Ok(())
                })
                .unwrap_err();
            assert_eq!(error, "output lost");
            assert_eq!(calls, fail_at);
            assert_eq!(matcher.book.sequence(), original.sequence());
            assert!(matcher
                .book
                .levels(Side::Sell)
                .eq(original.levels(Side::Sell)));
            assert_eq!(matcher.book.order_count(), 2);
            assert_eq!(matcher.book.remaining(Side::Sell, OrderId(7)), Some(2));
            assert_eq!(matcher.book.remaining(Side::Sell, OrderId(8)), Some(1));
            assert_eq!(matcher.book.remaining(Side::Buy, OrderId(1)), None);
            assert_eq!(matcher.arrival, arrivals);
            assert_eq!(matcher.queues, queues);
            assert_eq!((matcher.last_trade, matcher.micros), (0, clock));
            assert!(matcher.ingest(&add(3, Side::Sell, 9, 100, 1)).is_err());
            assert!(matcher.submit(&cmd, &mut |_| Ok(())).is_err());
        }
    }
}

#[test]
fn exhaustion_reserves_the_full_match_before_any_output() {
    for (prior, quantity) in [(u64::MAX, 1), (u64::MAX - 2, 1), (u64::MAX - 3, 2)] {
        let mut matcher = Matcher::default();
        matcher.ingest(&add(prior, Side::Sell, 7, 101, 1)).unwrap();
        let cmd = command(Side::Buy, 2, CommandAction::Market { quantity });
        let error = matcher
            .submit(&cmd, &mut |_| panic!("unexpected output"))
            .unwrap_err();
        assert_eq!(error, "matching sequence overflow");
        assert_eq!(matcher.book.remaining(Side::Sell, OrderId(7)), Some(1));
        assert_eq!(matcher.book.sequence(), EventSeq(prior));
    }
}

#[test]
fn bad_prefix_time_or_duplicate_add_never_changes_priority() {
    let mut matcher = Matcher::default();
    let first = add(1, Side::Sell, 5, 101, 1);
    matcher.ingest(&first).unwrap();
    let mut invalid = add(2, Side::Sell, 2, 101, 1);
    invalid.timestamp.micros_since_midnight -= 1;
    assert!(matcher.ingest(&invalid).is_err());
    assert!(matcher.ingest(&first).is_err());
    matcher.ingest(&add(2, Side::Sell, 2, 101, 1)).unwrap();
    let rows = submit(
        &mut matcher,
        command(Side::Buy, 9, CommandAction::Market { quantity: 1 }),
    );
    assert_eq!(rows[1].order_id, first.order_id);
    assert_eq!(matcher.book.remaining(Side::Sell, OrderId(2)), Some(1));
    assert!(matcher.ingest(&add(3, Side::Sell, 3, 101, 1)).is_err());
}

#[test]
fn failed_single_row_output_preserves_binding_and_fifo() {
    for cmd in [
        command(Side::Sell, 1, CommandAction::Cancel),
        command(
            Side::Sell,
            2,
            CommandAction::Limit {
                price: price(100),
                quantity: 3,
            },
        ),
    ] {
        let mut matcher = Matcher::default();
        matcher.ingest(&add(1, Side::Sell, 1, 100, 2)).unwrap();
        let original = matcher.book.clone();
        let arrivals = matcher.arrival.clone();
        let queues = matcher.queues.clone();
        let result = matcher.submit(&cmd, &mut |_| Err("output lost".into()));
        assert_eq!(result, Err("output lost".into()));
        assert_eq!(matcher.book.sequence(), original.sequence());
        assert_eq!(matcher.book.order_count(), original.order_count());
        assert_eq!(matcher.book.remaining(Side::Sell, OrderId(1)), Some(2));
        assert_eq!(matcher.book.remaining(Side::Sell, OrderId(2)), None);
        assert!(matcher
            .book
            .levels(Side::Sell)
            .eq(original.levels(Side::Sell)));
        assert_eq!(matcher.arrival, arrivals);
        assert_eq!(matcher.queues, queues);
        assert!(matcher.failed);
    }
}

#[test]
fn duplicate_crossing_order_is_rejected_before_the_first_generated_row() {
    let mut matcher = Matcher::default();
    matcher.ingest(&add(1, Side::Buy, 1, 100, 1)).unwrap();
    matcher.ingest(&add(2, Side::Sell, 2, 101, 2)).unwrap();
    let action = CommandAction::Limit {
        price: price(101),
        quantity: 1,
    };
    let clash = command(Side::Buy, 1, action);
    let error = matcher
        .submit(&clash, &mut |_| panic!("unexpected output"))
        .unwrap_err();
    assert!(error.contains("ConflictingAdd"), "{error}");
    assert_eq!(matcher.book.sequence(), EventSeq(2));
    assert_eq!(matcher.book.remaining(Side::Buy, OrderId(1)), Some(1));
    assert_eq!(matcher.book.remaining(Side::Sell, OrderId(2)), Some(2));
    let rows = submit(&mut matcher, command(Side::Buy, 3, action));
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].order_id, OrderId(2));
    assert_eq!(rows[1].trade_id, Some(TradeId(1)));
}
