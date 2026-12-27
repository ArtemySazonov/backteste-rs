use super::*;
use crate::{tests::book_of, InstrumentId};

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

#[test]
fn repeatable_fee_free_ioc_quotes_in_both_directions() {
    let levels = [("0", 9), ("10", 1), ("11", 2), ("12", 3)];
    let book = book_of("TEST", &levels, &levels);
    for (side, prices, remaining) in [
        (Side::Buy, [d("10"), d("11")], 5),
        (Side::Sell, [d("12"), d("11")], 3),
    ] {
        let request = order(side, 8);
        let report = quote(&request, Some(d("11")), &book).unwrap();
        assert_eq!(
            report.fills.iter().map(|f| f.price).collect::<Vec<_>>(),
            prices
        );
        assert_eq!(report.remainder, remaining);
        assert_eq!(report.executed_volume(), request.quantity - remaining);
        assert_eq!(report.fees, d("0"));
        assert_eq!(report.impact_proxy, d("0"));
        assert!(report
            .fills
            .iter()
            .all(|f| f.impact == d("0") && f.fee == d("0")));
        assert_eq!(quote(&request, Some(d("11")), &book), Ok(report));
        assert_eq!(quote(&request, None, &book).unwrap().remainder, 2);
    }
}

#[test]
fn invalid_requests_and_non_marketable_ioc_do_not_trade() {
    let book = book_of("TEST", &[], &[("9.01", 10)]);
    for limit in [d("0"), d("-1")] {
        assert_eq!(
            quote(&order(Side::Buy, 1), Some(limit), &book),
            Err(ExecutionError::InvalidPrice)
        );
    }
    assert_eq!(
        quote(&order(Side::Buy, 0), None, &book),
        Err(ExecutionError::InvalidQuantity)
    );
    let mut other = order(Side::Buy, 1);
    other.instrument = InstrumentId("OTHER".into());
    assert_eq!(
        quote(&other, None, &book),
        Err(ExecutionError::UnknownInstrument)
    );
    let r = quote(&order(Side::Buy, 1), Some(d("9")), &book).unwrap();
    assert_eq!(r.remainder, 1);
    assert!(r.fills.is_empty());
    assert_eq!(r.executed_volume(), 0);
    assert_eq!(r.vwap, None);
}

#[test]
fn exact_sweep_notional_is_independent_of_vwap_rounding() {
    let book = book_of("TEST", &[], &[("10.1", 1), ("11.2", 5)]);
    let (r, notional) = sweep(&order(Side::Buy, 3), None, &book, d("0.007")).unwrap();
    assert_eq!(notional, d("32.5"));
    assert_eq!(r.vwap, Some(d("10.833333333333")));
    assert_eq!(r.fees, d("0.2275"));
    assert_eq!(r.impact_proxy, d("0"));
}
