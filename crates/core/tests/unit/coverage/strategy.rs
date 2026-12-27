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
