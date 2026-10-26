use super::{BacktestEngine, Side};
use crate::InstrumentId;

#[test]
fn refresh_liquidity_tolerates_a_missing_internal_book() {
    let mut engine = BacktestEngine::new(crate::tests::config("100")).unwrap();
    let instrument = InstrumentId("X".into());
    engine.books.remove(&instrument);

    engine.refresh_liquidity(&instrument, Side::Buy, "1".parse().unwrap());

    assert!(!engine.liquidity.contains_key(&instrument));
}
