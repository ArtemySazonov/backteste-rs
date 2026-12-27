use super::*;
use crate::{EventSeq, InstrumentId, OrderId, Timestamp};

fn add(n: u64, side: Side, price: &str, volume: u64) -> OrderEvent {
    OrderEvent {
        sequence: EventSeq(n),
        instrument: InstrumentId("TEST".into()),
        timestamp: Timestamp {
            raw: "100000000".into(),
            micros_since_midnight: 36_000_000_000,
        },
        side,
        order_id: OrderId(n),
        action: OrderAction::Add,
        price: price.parse().unwrap(),
        volume,
        trade_id: None,
        trade_price: None,
    }
}

#[test]
fn two_sided_feature_values_and_exact_native_signal() {
    let mut book = Book::default();
    let mut state = FeatureState::default();
    for row in [
        add(1, Side::Sell, "103", 3),
        add(2, Side::Buy, "98", 5),
        add(3, Side::Buy, "99", 3),
        add(4, Side::Sell, "101", 1),
        add(5, Side::Sell, "0", 10),
    ] {
        book.apply(&row).unwrap();
        state.ingest(&row, false).unwrap();
    }
    let cfg = FeatureConfig::default();
    let row = state.sample(&cfg, &book, 1).unwrap().unwrap();
    assert_eq!(
        row.values,
        [
            ("best_bid", Some(99.)),
            ("best_ask", Some(101.)),
            ("bid_size", Some(3.)),
            ("ask_size", Some(1.)),
            ("bid_depth", Some(8.)),
            ("ask_depth", Some(4.)),
            ("spread", Some(2.)),
            ("midprice", Some(100.)),
            ("microprice", Some(100.5)),
            ("imbalance", Some(0.333333333333)),
            ("order_flow", Some(-6.)),
            ("trade_volume", Some(0.)),
        ]
    );
    assert_eq!(
        imbalance(&book, 2).unwrap().unwrap().to_string(),
        "0.333333333333"
    );
    assert_eq!(imbalance(&book, 1).unwrap().unwrap().to_string(), "0.5");
}

#[test]
fn missing_side_exposes_nulls_and_depth_zero() {
    let mut book = Book::default();
    book.apply(&add(1, Side::Buy, "80", 10)).unwrap();
    let cfg = FeatureConfig {
        features: ["spread", "imbalance", "ask_depth", "best_bid"]
            .map(String::from)
            .to_vec(),
        ..Default::default()
    };
    let row = FeatureState::default()
        .sample(&cfg, &book, 1)
        .unwrap()
        .unwrap();
    assert_eq!(
        row.values,
        [
            ("spread", None),
            ("imbalance", None),
            ("ask_depth", Some(0.)),
            ("best_bid", Some(80.))
        ]
    );
}

#[test]
fn event_and_clock_gates_preserve_cumulative_statistics() {
    let cfg = FeatureConfig {
        features: vec!["order_flow".into(), "trade_volume".into()],
        every: 2,
        interval_micros: Some(5),
        ..Default::default()
    };
    let mut state = FeatureState::default();
    let book = Book::default();
    let mut event = add(1, Side::Buy, "1", 10);
    state.ingest(&event, false).unwrap();
    assert!(state.sample(&cfg, &book, 1).unwrap().is_none());
    event.side = Side::Sell;
    event.volume = 4;
    state.ingest(&event, false).unwrap();
    let first = state.sample(&cfg, &book, 2).unwrap().unwrap();
    assert_eq!(
        first.values,
        [("order_flow", Some(6.)), ("trade_volume", Some(0.))]
    );
    event.action = OrderAction::Trade;
    state.ingest(&event, false).unwrap();
    event.side = Side::Buy;
    state.ingest(&event, true).unwrap();
    event.action = OrderAction::Cancel;
    event.volume = 6;
    state.ingest(&event, false).unwrap();
    for micros in [3, 6, 7] {
        assert!(state.sample(&cfg, &book, micros).unwrap().is_none());
    }
    let last = state.sample(&cfg, &book, 7).unwrap().unwrap();
    assert_eq!(
        last.values,
        [("order_flow", Some(0.)), ("trade_volume", Some(4.))]
    );
}

#[test]
fn spread_subtracts_before_narrowing_and_depth_handles_wide_totals() {
    let mut book = Book::default();
    for row in [
        add(1, Side::Buy, "9999999999999999.99", u64::MAX),
        add(2, Side::Buy, "9999999999999999.98", u64::MAX),
        add(3, Side::Sell, "10000000000000000.00", u64::MAX),
    ] {
        book.apply(&row).unwrap();
    }
    let cfg = FeatureConfig {
        features: vec!["spread".into()],
        ..Default::default()
    };
    let row = FeatureState::default()
        .sample(&cfg, &book, 1)
        .unwrap()
        .unwrap();
    assert_eq!(row.values, [("spread", Some(0.01))]);
    assert_eq!(
        imbalance(&book, 2).unwrap().unwrap().to_string(),
        "0.333333333333"
    );
}

#[test]
fn configuration_rejects_bad_schema_and_cadence() {
    for names in [vec![], vec!["not_a_feature"], vec!["bid_depth", "depth"]] {
        let cfg = FeatureConfig {
            features: names.into_iter().map(String::from).collect(),
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
    }
    assert!(FeatureConfig {
        every: 0,
        ..Default::default()
    }
    .validate()
    .is_err());
    assert!(FeatureConfig {
        interval_micros: Some(0),
        ..Default::default()
    }
    .validate()
    .is_err());
    assert!(FeatureConfig {
        depth: 0,
        ..Default::default()
    }
    .validate()
    .is_err());
}

#[test]
fn invalid_depth_and_unrepresentable_spreads_return_errors() {
    let mut book = Book::new();
    assert_eq!(imbalance(&book, 0).unwrap_err(), "depth must be positive");
    book.apply(&add(1, Side::Buy, "0.01", 1)).unwrap();
    book.apply(&add(2, Side::Sell, &i128::MAX.to_string(), 1))
        .unwrap();
    let mut state = FeatureState::default();
    let cfg = FeatureConfig::default();
    let error = state.sample(&cfg, &book, 1).unwrap_err();
    assert_eq!(error, "spread: Overflow");
    assert_eq!(state.last_sample, None);
}

#[test]
fn unexpected_cached_feature_never_returns_a_truncated_row() {
    let cfg = FeatureConfig::default();
    let mut state = FeatureState {
        schema: Some((cfg.clone(), vec!["best_bid", "removed"])),
        ..FeatureState::default()
    };
    let error = state.sample(&cfg, &Book::new(), 0).unwrap_err();
    assert_eq!(error, "unknown feature column 'removed'");
    assert!(state.last_sample.is_none());
}
