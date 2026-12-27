use super::*;
use crate::tests::book_of;

fn d(value: &str) -> Decimal {
    value.parse().unwrap()
}

fn order(side: Side, quantity: u64) -> MarketOrder {
    MarketOrder {
        instrument: InstrumentId("TEST".into()),
        side,
        quantity,
    }
}

fn depth(bid: &str, ask: &str, available: u64) -> Book {
    book_of("TEST", &[(bid, available)], &[(ask, available)])
}

#[test]
fn average_basis_carries_residue_and_closes_net_of_fees() {
    let mut p = Portfolio::new(d("1000"));
    let mut cfg = ReplayConfig::default();
    cfg.fee_schedule.rate = d("0.01");
    cfg.impact.per_unit = d("0.4");
    let id = InstrumentId("TEST".into());
    p.execute(&order(Side::Buy, 2), None, &depth("9", "10", 2), &cfg)
        .unwrap();
    assert_eq!(p.average_cost(&id), Some(d("10.1")));
    assert_eq!(p.metrics().unwrap().equity, d("999.8"));
    p.mark(&id, d("20")).unwrap();
    p.execute(&order(Side::Buy, 1), None, &depth("18", "20", 1), &cfg)
        .unwrap();
    assert_eq!(p.average_cost(&id), Some(d("13.466666666666")));
    let report = p
        .execute(
            &order(Side::Sell, 3),
            Some(d("21")),
            &depth("21", "22", 1),
            &cfg,
        )
        .unwrap();
    assert_eq!(report.remainder, 2);
    assert_eq!(report.impact_proxy, d("0"));
    assert!(report.fills.iter().all(|f| f.impact == d("0")));
    assert_eq!(p.positions()[&id], 2);
    let m = p.metrics().unwrap();
    assert_eq!(m.realized_pnl, d("7.323333333334"));
    assert_eq!(m.unrealized_pnl, d("13.066666666666"));
    assert_eq!(m.equity, d("1020.39"));
    p.execute(&order(Side::Sell, 2), None, &depth("18", "20", 2), &cfg)
        .unwrap();
    let m = p.metrics().unwrap();
    assert_eq!(p.average_cost(&id), None);
    assert_eq!(m.unrealized_pnl, d("0"));
    assert_eq!(m.realized_pnl, d("16.03"));
    assert_eq!(m.cash, d("1016.03"));
    assert_eq!(m.cash, m.equity);
    assert_eq!(m.total_return, d("0.01603"));
    assert_eq!(m.turnover, d("97"));
}

#[test]
fn opening_fill_fallback_expires_on_close() {
    let mut p = Portfolio::new(d("100"));
    let cfg = ReplayConfig::default();
    p.execute(&order(Side::Buy, 1), None, &depth("9", "10", 1), &cfg)
        .unwrap();
    p.execute(&order(Side::Sell, 1), None, &depth("10", "11", 1), &cfg)
        .unwrap();
    p.execute(&order(Side::Buy, 1), None, &depth("19", "20", 1), &cfg)
        .unwrap();
    assert_eq!(p.metrics().unwrap().equity, d("100"));
    assert_eq!(p.metrics().unwrap().max_drawdown, d("0"));
}

#[test]
fn peak_and_drawdown_follow_the_marked_portfolio() {
    let mut p = Portfolio::new(d("100"));
    let cfg = ReplayConfig::default();
    let first = order(Side::Buy, 2);
    let second = MarketOrder {
        instrument: InstrumentId("OTHER".into()),
        ..first.clone()
    };
    p.execute(&first, None, &depth("9", "10", 2), &cfg).unwrap();
    p.mark(&second.instrument, d("20")).unwrap();
    p.execute(
        &second,
        None,
        &book_of("OTHER", &[("15", 2)], &[("20", 2)]),
        &cfg,
    )
    .unwrap();
    assert_eq!(p.cash(), d("40"));
    p.mark(&first.instrument, d("20")).unwrap();
    assert_eq!(p.metrics().unwrap().equity, d("120"));
    p.mark(&second.instrument, d("5")).unwrap();
    assert_eq!(p.metrics().unwrap().total_return, d("-0.1"));
    assert_eq!(p.metrics().unwrap().max_drawdown, d("0.25"));
    p.mark(&second.instrument, d("30")).unwrap();
    assert_eq!(p.metrics().unwrap().equity, d("140"));
    assert_eq!(p.metrics().unwrap().max_drawdown, d("0.25"));
}

#[test]
fn rejected_or_overflowed_order_preserves_ledger_and_depth() {
    let mut p = Portfolio::new(d("100"));
    let cfg = ReplayConfig::default();
    let book = depth("10", "20", 10);
    let before = p.metrics().unwrap();
    for (request, reason) in [
        (order(Side::Sell, 1), ExecutionError::InsufficientPosition),
        (order(Side::Buy, 6), ExecutionError::InsufficientCash),
        (order(Side::Buy, 0), ExecutionError::InvalidQuantity),
    ] {
        assert_eq!(p.execute(&request, None, &book, &cfg), Err(reason));
        assert_eq!(book.best_ask().unwrap().visible, 10);
        assert_eq!(p.metrics().unwrap(), before);
        assert!(p.positions().is_empty());
    }
    let huge = Decimal::new(i128::MAX, 0).unwrap();
    let buy = order(Side::Buy, 2);
    p.mark(&buy.instrument, huge).unwrap();
    assert_eq!(
        p.execute(&buy, None, &book, &cfg),
        Err(ExecutionError::Overflow)
    );
    assert_eq!(book.best_ask().unwrap().visible, 10);
    assert_eq!(p.metrics().unwrap(), before);
    p.mark(&buy.instrument, d("20")).unwrap();
    p.execute(&buy, None, &book, &cfg).unwrap();
    let before_mark = p.metrics().unwrap();
    assert_eq!(p.mark(&buy.instrument, huge), Err(ExecutionError::Overflow));
    assert_eq!(p.metrics().unwrap(), before_mark);
    p.mark(&buy.instrument, d("21")).unwrap();
    assert_eq!(p.metrics().unwrap().equity, d("102"));
}

#[test]
fn unchanged_marks_are_idempotent_and_invalid_marks_leave_basis_intact() {
    let mut portfolio = Portfolio::new(d("100"));
    let buy = order(Side::Buy, 2);
    let id = &buy.instrument;
    portfolio
        .execute(&buy, None, &depth("9", "10", 2), &ReplayConfig::default())
        .unwrap();
    portfolio.mark(id, d("8")).unwrap();
    let before = portfolio.metrics().unwrap();
    assert_eq!(before.max_drawdown, d("0.04"));
    portfolio.mark(id, d("8")).unwrap();
    for invalid in [d("0"), d("-1")] {
        assert_eq!(
            portfolio.mark(id, invalid),
            Err(ExecutionError::InvalidPrice)
        );
    }
    assert_eq!(portfolio.metrics().unwrap(), before);
    assert_eq!(portfolio.average_cost(id), Some(d("10")));
    portfolio.mark(id, d("11")).unwrap();
    assert_eq!(portfolio.metrics().unwrap().equity, d("102"));
}

#[test]
fn unfunded_revaluation_has_no_return_denominator_or_drawdown() {
    let p = Portfolio::new(d("0"));
    let mut next = p.metrics().unwrap();
    assert_eq!(p.revalue(&mut next, d("0")).unwrap(), d("0"));
    assert_eq!(next, Metrics::default());
    assert_eq!(p.revalue(&mut next, d("1")).unwrap(), d("1"));
    assert_eq!(next.equity, d("1"));
    assert_eq!(next.unrealized_pnl, d("1"));
    assert_eq!(next.total_return, d("0"));
}
