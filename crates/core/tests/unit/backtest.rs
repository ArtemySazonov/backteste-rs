use super::*;
use crate::tests::{config, event, Source};

impl BacktestEngine {
    pub(crate) fn apply_event(&mut self, e: OrderEvent) -> Result<bool, RunError> {
        self.apply(&e)
    }
}

#[test]
fn counter_exhaustion_happens_before_the_first_market_write() {
    let mut engine = BacktestEngine::new(config("100")).unwrap();
    let row = event(1, "X", Side::Sell, 1, OrderAction::Add, "10", 2, None);
    let id = &row.instrument;
    let before = engine.snapshot(id).unwrap();
    engine.stats.event_count = u64::MAX;
    assert_eq!(engine.apply(&row), Err(RunError::Book(BookError::Overflow)));
    assert_eq!(engine.snapshot(id).unwrap(), before);
    assert_eq!(engine.stats.event_count, u64::MAX);
    assert_eq!(engine.replay.live_order_count(), 0);
}

#[test]
fn an_overflowing_mark_cannot_commit_the_closing_trade_leg() {
    for backend in [
        OrderBookBackend::Tree,
        OrderBookBackend::Ring {
            capacity: 4,
            price_scale: 2,
        },
    ] {
        let mut cfg = config("100");
        cfg.replay.book_backend = backend;
        let mut engine = BacktestEngine::new(cfg).unwrap();
        let symbol = InstrumentId("X".into());
        let buy = event(1, "X", Side::Buy, 1, OrderAction::Add, "10", 2, None);
        let sell = event(2, "X", Side::Sell, 2, OrderAction::Add, "10", 2, None);
        engine.apply(&buy).unwrap();
        engine.apply(&sell).unwrap();
        engine
            .submit_market_order(MarketOrder {
                instrument: symbol.clone(),
                side: Side::Buy,
                quantity: 2,
            })
            .unwrap();
        let extreme = Decimal::new(i128::MAX, 0).unwrap();
        let mut first = event(3, "X", Side::Buy, 1, OrderAction::Trade, "10", 2, Some(1));
        first.trade_price = Some(extreme);
        assert!(!engine.apply(&first).unwrap());
        let before = engine.stats();
        let account = engine.account().unwrap().metrics().unwrap();
        let mut last = event(4, "X", Side::Sell, 2, OrderAction::Trade, "10", 2, Some(1));
        last.trade_price = Some(extreme);
        last.timestamp.micros_since_midnight += 1;
        assert_eq!(
            engine.apply(&last),
            Err(RunError::Execution(ExecutionError::Overflow))
        );
        assert_eq!(engine.stats(), before);
        assert_eq!(engine.account().unwrap().metrics().unwrap(), account);
        assert_eq!(engine.replay.micros, first.timestamp.micros_since_midnight);
        assert_eq!(engine.replay.completed_trade_count(), 0);
        assert_eq!(engine.replay.live_order_count(), 1);
        assert_eq!(engine.replay.books[&symbol].sequence(), EventSeq(3));
        assert_eq!(
            engine.replay.books[&symbol].remaining(Side::Sell, OrderId(2)),
            Some(2)
        );
        assert!(engine.snapshot(&symbol).is_none());

        // The rejected leg is still available at the same sequence. In a
        // quote-only replay, the identical row requires no portfolio mark.
        engine.quote_only = true;
        assert!(engine.apply(&last).unwrap());
        assert_eq!(engine.replay.completed_trade_count(), 1);
        assert_eq!(engine.replay.live_order_count(), 0);
        assert!(engine.snapshot(&symbol).unwrap().asks.is_empty());
    }
}

#[derive(Default)]
struct RecordingSink {
    features: Vec<u64>,
    equity: Vec<u64>,
    fail: Option<&'static str>,
}

impl RecordingSink {
    fn check(&self, table: &str) -> Result<(), String> {
        if self.fail == Some(table) {
            return Err(format!("{table} failed"));
        }
        Ok(())
    }
}

impl ResultSink for RecordingSink {
    fn feature(&mut self, seq: u64, _: u64, _: &InstrumentId, _: FeatureRow) -> Result<(), String> {
        self.check("feature")?;
        self.features.push(seq);
        Ok(())
    }
    fn equity(&mut self, seq: u64, _: u64, _: &Metrics) -> Result<(), String> {
        self.check("equity")?;
        self.equity.push(seq);
        Ok(())
    }
    fn execution(
        &mut self,
        _: u64,
        _: u64,
        _: &MarketOrder,
        _: Option<Decimal>,
        _: Result<&ExecutionReport, &ExecutionError>,
    ) -> Result<(), String> {
        self.check("execution")
    }
    fn position(
        &mut self,
        _: u64,
        _: u64,
        _: &InstrumentId,
        _: u64,
        _: Option<Decimal>,
    ) -> Result<(), String> {
        self.check("position")
    }
}

fn asks() -> Source {
    Source(
        (1..=4)
            .map(|i| event(i, "X", Side::Sell, i, OrderAction::Add, "10", 2, None))
            .collect(),
    )
}

#[test]
fn sparse_sampling_does_not_change_equity_cadence() {
    let features = FeatureConfig {
        every: 2,
        ..Default::default()
    };
    let mut sink = RecordingSink::default();
    let mut engine = BacktestEngine::new(config("100")).unwrap();
    engine
        .run_session(&mut asks(), &mut sink, Some(&features))
        .unwrap();
    assert_eq!(sink.features, [2, 4]);
    assert_eq!(sink.equity, [1, 2, 3, 4]);

    let cfg = config("0");
    let mut analysis = BacktestEngine::features_only(cfg.instruments, cfg.replay).unwrap();
    let mut sink = RecordingSink::default();
    analysis
        .run_session(&mut asks(), &mut sink, Some(&features))
        .unwrap();
    analysis.write_equity(&mut sink).unwrap();
    assert_eq!(sink.features, [2, 4]);
    assert!(sink.equity.is_empty());
}

#[test]
fn failed_output_aborts_consumption_and_blocks_a_second_session() {
    for table in ["feature", "execution", "equity", "position"] {
        let mut cfg = config("100");
        cfg.strategies.push(StrategySpec {
            kind: "once_after_events".into(),
            after_events: 1,
            instrument: InstrumentId("X".into()),
            side: Side::Buy,
            quantity: 1,
        });
        let mut engine = BacktestEngine::new(cfg).unwrap();
        let mut sink = RecordingSink {
            fail: Some(table),
            ..Default::default()
        };
        let mut source = asks();
        let result = engine.run_session(&mut source, &mut sink, Some(&FeatureConfig::default()));
        assert_eq!(result, Err(RunError::Output(format!("{table} failed"))));
        let remaining = if table == "position" { 0 } else { 3 };
        assert_eq!(source.0.len(), remaining);
        assert_eq!(
            engine.run_session(&mut source, &mut sink, None),
            Err(RunError::Poisoned)
        );
        assert_eq!(source.0.len(), remaining);
    }
}

#[test]
fn an_invalid_streamed_order_has_context_and_blocks_all_consumers() {
    let mut engine = BacktestEngine::new(config("100")).unwrap();
    let mut rows = asks();
    rows.0[1].order_id = rows.0[0].order_id;
    let error = engine
        .run_session(&mut rows, &mut RecordingSink::default(), None)
        .unwrap_err();
    assert!(matches!(error, RunError::Source(message)
        if message.contains("ConflictingAdd") && message.contains("sequence 2")));
    assert_eq!(engine.stats.event_count, 1);
    assert_eq!(rows.0.len(), 2);
    assert!(engine.snapshot(&InstrumentId("X".into())).is_none());
}

#[test]
fn a_completed_trade_in_analysis_mode_updates_features_without_an_account() {
    let cfg = config("0");
    let mut engine = BacktestEngine::features_only(cfg.instruments, cfg.replay).unwrap();
    let mut source = Source(vec![
        event(1, "Z", Side::Buy, 1, OrderAction::Add, "9", 1, None),
        event(2, "X", Side::Buy, 1, OrderAction::Add, "9", 2, None),
        event(3, "X", Side::Sell, 2, OrderAction::Add, "9", 2, None),
        event(4, "X", Side::Sell, 2, OrderAction::Trade, "9", 1, Some(7)),
        event(5, "X", Side::Buy, 1, OrderAction::Trade, "9", 1, Some(7)),
    ]);
    let mut sink = RecordingSink::default();
    engine
        .run_session(&mut source, &mut sink, Some(&FeatureConfig::default()))
        .unwrap();
    assert_eq!(sink.features, [1, 2, 4]);
    assert!(sink.equity.is_empty());
    assert!(engine.account().is_none());
    assert_eq!(engine.stats().skipped, 1);
    assert_eq!(engine.replay.completed_trade_count(), 1);
}

#[test]
fn quote_mode_enforces_the_retained_report_limit_before_reusing_depth() {
    let mut cfg = config("0");
    cfg.replay.max_execution_reports = 1;
    let mut engine = BacktestEngine::quotes(cfg).unwrap();
    engine.load_state(&mut asks()).unwrap();
    let order = MarketOrder {
        instrument: InstrumentId("X".into()),
        side: Side::Buy,
        quantity: 3,
    };
    let report = engine.submit_market_order(order.clone()).unwrap();
    let before = engine.stats();
    assert_eq!(
        engine.submit_market_order(order.clone()),
        Err(ExecutionError::ReportLimit)
    );
    assert_eq!(engine.stats(), before);
    assert_eq!(engine.quote_market_order(&order).unwrap(), report);
    assert_eq!(engine.account().unwrap().cash(), Decimal::default());
}

#[test]
fn closing_equity_is_written_once_without_a_trade_and_never_for_quotes() {
    let mut cfg = config("100");
    cfg.replay.observation = ObservationBoundary::CompletedTradePair;
    let mut paper = BacktestEngine::new(cfg.clone()).unwrap();
    let mut quotes = BacktestEngine::quotes(cfg).unwrap();
    let mut sink = RecordingSink::default();
    paper.run_session(&mut asks(), &mut sink, None).unwrap();
    assert_eq!(sink.equity, [4]);
    quotes.run_session(&mut asks(), &mut sink, None).unwrap();
    assert_eq!(sink.equity, [4]);
}
