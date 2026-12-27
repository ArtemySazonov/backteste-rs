use crate::{
    Decimal, InstrumentId, MarketOrder, Side, StrategyContext, StrategyFactory, StrategySpec,
};
use std::collections::HashMap;

#[test]
fn once_after_events_fires_once_and_factory_rejects_invalid_specs() {
    let spec = StrategySpec {
        kind: "once_after_events".into(),
        after_events: 2,
        instrument: InstrumentId("X".into()),
        side: Side::Sell,
        quantity: 3,
    };
    let mut strategy = StrategyFactory::build(spec).unwrap();
    let context = |event_count| StrategyContext {
        books: Vec::new(),
        cash_rub: Decimal::new(0, 0).unwrap(),
        positions: HashMap::new(),
        event_count,
    };
    assert!(strategy
        .on_observation(&context(1))
        .market_orders
        .is_empty());
    assert_eq!(
        strategy.on_observation(&context(2)).market_orders,
        [MarketOrder {
            instrument: InstrumentId("X".into()),
            side: Side::Sell,
            quantity: 3,
        }]
    );
    assert!(strategy
        .on_observation(&context(3))
        .market_orders
        .is_empty());

    assert!(StrategyFactory::build(StrategySpec {
        kind: "unknown".into(),
        after_events: 1,
        instrument: InstrumentId("X".into()),
        side: Side::Buy,
        quantity: 1,
    })
    .is_err());
    assert!(StrategyFactory::build(StrategySpec {
        kind: "once_after_events".into(),
        after_events: 1,
        instrument: InstrumentId("X".into()),
        side: Side::Buy,
        quantity: 0,
    })
    .is_err());
}

#[test]
fn invalid_strategy_parameters_report_actionable_errors() {
    use crate::{ImbalanceStrategy, Twap, TwapSchedule};
    let symbol = InstrumentId("TEST".into());
    let zero = Decimal::default();
    let one = Decimal::new(1, 0).unwrap();
    for (depth, threshold, qty) in [(0, one, 1), (1, zero, 1), (1, one, 0)] {
        let error = ImbalanceStrategy::new(symbol.clone(), depth, threshold, qty)
            .err()
            .unwrap();
        assert!(error.to_string().contains("depth and quantity"));
    }
    let schedule = TwapSchedule::new(0, 1000, 2, 4, 1).unwrap();
    for (instrument, limit) in [(symbol, Some(zero)), (InstrumentId(" ".into()), None)] {
        let error = Twap::new(instrument, Side::Sell, schedule, limit, false)
            .err()
            .unwrap();
        assert!(error.to_string().contains("instrument or price limit"));
    }
}

#[test]
fn neutral_imbalance_rearms_the_next_entry() {
    use crate::{ImbalanceStrategy, NativeStrategy, Observation};
    let id = InstrumentId("X".into());
    let mut strategy = ImbalanceStrategy::new(id.clone(), 1, "0.5".parse().unwrap(), 1).unwrap();
    for (bids, asks, expected) in [(3, 1, true), (4, 1, false), (1, 1, false), (3, 1, true)] {
        let book = crate::tests::book_of("X", &[("9", bids)], &[("10", asks)]);
        let view = Observation {
            session: 1,
            updated: &id,
            quote_only: false,
            books: &HashMap::from([(id.clone(), book)]),
            positions: &HashMap::new(),
            cash: "100".parse().unwrap(),
            event_count: 1,
            micros: 1,
        };
        let request = strategy.decide(&view).unwrap();
        assert_eq!(request.map(|r| r.order.side), expected.then_some(Side::Buy));
    }
}

#[test]
fn imbalance_does_not_sell_more_than_inventory_and_allows_stateless_quotes() {
    use crate::{ImbalanceStrategy, NativeStrategy, Observation};
    let id = InstrumentId("X".into());
    let book = crate::tests::book_of("X", &[("9", 1)], &[("10", 4)]);
    let books = HashMap::from([(id.clone(), book)]);
    for (held, quote_only, expected) in [(0, false, None), (2, false, Some(2)), (0, true, Some(3))]
    {
        let mut strategy =
            ImbalanceStrategy::new(id.clone(), 1, "0.5".parse().unwrap(), 3).unwrap();
        let positions = HashMap::from([(id.clone(), held)]);
        let mut view = Observation {
            session: 1,
            updated: &id,
            quote_only,
            books: &books,
            positions: &positions,
            cash: Decimal::default(),
            event_count: 1,
            micros: 1,
        };
        let request = strategy.decide(&view).unwrap();
        assert_eq!(
            request.map(|r| (r.order.side, r.order.quantity)),
            expected.map(|n| (Side::Sell, n))
        );
        assert!(strategy.decide(&view).unwrap().is_none());
        let empty = HashMap::from([(id.clone(), crate::Book::default())]);
        view.books = &empty;
        assert!(strategy.decide(&view).unwrap().is_none());
    }
}
