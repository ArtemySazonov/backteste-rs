use crate::replay::Replay;
use crate::*;

/// Output is written synchronously. An error aborts the run before the next row.
pub trait ResultSink {
    fn feature(
        &mut self,
        seq: u64,
        micros: u64,
        id: &InstrumentId,
        row: FeatureRow,
    ) -> Result<(), String>;
    fn execution(
        &mut self,
        seq: u64,
        micros: u64,
        order: &MarketOrder,
        limit: Option<Decimal>,
        result: Result<&ExecutionReport, &ExecutionError>,
    ) -> Result<(), String>;
    fn equity(&mut self, seq: u64, micros: u64, metrics: &Metrics) -> Result<(), String>;
    fn position(
        &mut self,
        seq: u64,
        micros: u64,
        id: &InstrumentId,
        quantity: u64,
        average: Option<Decimal>,
    ) -> Result<(), String>;
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunStats {
    pub event_count: u64,
    pub skipped: u64,
    pub features: u64,
    pub executed: u64,
    pub rejected: u64,
}

pub struct BacktestEngine {
    config: BacktestConfig,
    replay: Replay,
    liquidity: HashMap<InstrumentId, ShadowDepth>,
    portfolio: Option<Portfolio>,
    strategies: Vec<Box<dyn NativeStrategy>>,
    executions: Vec<ExecutionReport>,
    rejections: Vec<(u64, MarketOrder, ExecutionError)>,
    stats: RunStats,
    poisoned: bool,
    max_live_orders: usize,
}

impl BacktestEngine {
    pub fn new(config: BacktestConfig) -> Result<Self, ConfigError> {
        let portfolio = Portfolio::new(config.starting_cash_rub);
        Self::build(config, Some(portfolio))
    }

    /// The feature path skips the shadow book, portfolio and strategy evaluation.
    pub fn features_only(
        instruments: Vec<InstrumentConfig>,
        replay: ReplayConfig,
    ) -> Result<Self, ConfigError> {
        Self::build(
            BacktestConfig {
                instruments,
                replay,
                starting_cash_rub: Decimal::default(),
                strategies: vec![],
            },
            None,
        )
    }

    fn build(config: BacktestConfig, portfolio: Option<Portfolio>) -> Result<Self, ConfigError> {
        let cfg = &config.replay;
        if config.instruments.is_empty()
            || cfg.pending_trade_pair_limit == 0
            || cfg.completed_trade_pair_limit == 0
            || cfg.max_execution_reports == 0
            || cfg.max_position == 0
            || cfg.fee_schedule.rate.coefficient() < 0
            || cfg.impact.per_unit.coefficient() < 0
            || config.starting_cash_rub.coefficient() < 0
        {
            return Err(ConfigError(
                "invalid instruments, limits, starting cash, fee or impact".into(),
            ));
        }
        let replay = Replay::new(&config.instruments)?;
        let mut engine = Self {
            config,
            replay,
            liquidity: HashMap::new(),
            portfolio,
            strategies: vec![],
            executions: vec![],
            rejections: vec![],
            stats: RunStats::default(),
            poisoned: false,
            max_live_orders: 5_000_000,
        };
        for spec in &engine.config.strategies {
            if spec.kind != "once_after_events"
                || spec.after_events == 0
                || spec.quantity == 0
                || !engine.replay.books.contains_key(&spec.instrument)
            {
                return Err(ConfigError("invalid strategy".into()));
            }
            engine.strategies.push(Box::new(AfterEvents {
                count: spec.after_events,
                request: Some(Request {
                    order: MarketOrder {
                        instrument: spec.instrument.clone(),
                        side: spec.side,
                        quantity: spec.quantity,
                    },
                    limit: None,
                }),
            }));
        }
        Ok(engine)
    }
    pub fn add_strategy(&mut self, strategy: impl NativeStrategy + 'static) {
        self.strategies.push(Box::new(strategy))
    }
    pub fn set_max_live_orders(&mut self, limit: usize) -> Result<(), ConfigError> {
        if self.stats.event_count != 0 || limit == 0 {
            return Err(ConfigError(
                "set a positive live-order limit before replay".into(),
            ));
        }
        self.max_live_orders = limit;
        Ok(())
    }
    pub fn max_live_orders(&self) -> usize {
        self.max_live_orders
    }
    pub fn config(&self) -> &BacktestConfig {
        &self.config
    }
    pub fn invalidate(&mut self) {
        self.poisoned = true;
    }
    pub fn stats(&self) -> RunStats {
        self.stats
    }
    pub fn rejections(&self) -> &[(u64, MarketOrder, ExecutionError)] {
        &self.rejections
    }
    pub fn account(&self) -> Option<&Portfolio> {
        self.portfolio.as_ref()
    }
    pub fn snapshot(&self, id: &InstrumentId) -> Option<BookSnapshot> {
        self.snapshot_depth(id, usize::MAX)
    }
    pub fn snapshot_depth(&self, id: &InstrumentId, depth: usize) -> Option<BookSnapshot> {
        if self.poisoned || !self.replay.ready() {
            return None;
        }
        self.replay
            .books
            .get(id)
            .map(|book| book.snapshot_depth(id.clone(), BookCompleteness::UnknownStartup, depth))
    }

    pub fn submit_market_order(
        &mut self,
        order: MarketOrder,
    ) -> Result<ExecutionReport, ExecutionError> {
        self.submit(order, None)
    }
    pub fn submit_ioc_limit(
        &mut self,
        order: MarketOrder,
        limit: Decimal,
    ) -> Result<ExecutionReport, ExecutionError> {
        self.submit(order, Some(limit))
    }
    fn submit(
        &mut self,
        order: MarketOrder,
        limit: Option<Decimal>,
    ) -> Result<ExecutionReport, ExecutionError> {
        let report = self.execute(&order, limit, true)?;
        self.executions.push(report.clone());
        Ok(report)
    }
    fn execute(
        &mut self,
        order: &MarketOrder,
        limit: Option<Decimal>,
        retain: bool,
    ) -> Result<ExecutionReport, ExecutionError> {
        if self.poisoned || !self.replay.ready() {
            return Err(ExecutionError::Unavailable);
        }
        if retain
            && self.executions.len() + self.rejections.len()
                >= self.config.replay.max_execution_reports
        {
            return Err(ExecutionError::ReportLimit);
        }
        if !self.replay.books.contains_key(&order.instrument) {
            return Err(ExecutionError::UnknownInstrument);
        }
        let depth = self.liquidity.entry(order.instrument.clone()).or_default();
        let result = self
            .portfolio
            .as_mut()
            .ok_or(ExecutionError::Unavailable)?
            .execute(order, limit, depth, &self.config.replay)?;
        self.stats.executed += 1;
        Ok(result)
    }

    fn apply(&mut self, e: &OrderEvent) -> Result<bool, RunError> {
        let completed = self
            .replay
            .apply(e, &self.config.replay, self.max_live_orders)?;
        self.stats.event_count = self
            .stats
            .event_count
            .checked_add(1)
            .ok_or(RunError::Book(BookError::Overflow))?;
        if let Some(portfolio) = &mut self.portfolio {
            let book = &self.replay.books[&e.instrument];
            let shadow = match self.liquidity.get_mut(&e.instrument) {
                Some(depth) => depth,
                None => self.liquidity.entry(e.instrument.clone()).or_default(),
            };
            let (historical, simulated) = match e.side {
                Side::Buy => (&book.bids, &mut shadow.0),
                Side::Sell => (&book.asks, &mut shadow.1),
            };
            // Only a touched price level can replenish simulated liquidity.
            match historical.get(&e.price) {
                Some(qty) => {
                    simulated.insert(e.price, *qty);
                }
                None => {
                    simulated.remove(&e.price);
                }
            }
            if completed {
                portfolio
                    .mark(&e.instrument, e.trade_price.ok_or(RunError::InvalidTrade)?)
                    .map_err(RunError::Execution)?;
            }
        }
        Ok(completed)
    }

    #[cfg(test)]
    pub(crate) fn apply_event(&mut self, e: OrderEvent) -> Result<bool, RunError> {
        self.apply(&e)
    }

    fn observe(&mut self, sink: &mut Option<&mut dyn ResultSink>) -> Result<(), RunError> {
        let Some(portfolio) = self.portfolio.as_ref() else {
            return Ok(());
        };
        let seq = self.stats.event_count;
        let micros = self.replay.micros;
        let view = Observation {
            books: &self.replay.books,
            positions: portfolio.positions(),
            cash: portfolio.cash(),
            event_count: seq,
            micros,
        };
        let mut orders = Vec::new();
        for strategy in &mut self.strategies {
            if let Some(request) = strategy.decide(&view).map_err(RunError::Feature)? {
                orders.push(request);
            }
        }
        for Request { order, limit } in orders {
            let result = self.execute(&order, limit, sink.is_none());
            if let Some(out) = sink.as_deref_mut() {
                out.execution(seq, micros, &order, limit, result.as_ref())
                    .map_err(RunError::Output)?;
            }
            match result {
                Ok(report) => {
                    if sink.is_none() {
                        self.executions.push(report)
                    }
                }
                Err(
                    error @ (ExecutionError::InsufficientCash
                    | ExecutionError::InsufficientPosition
                    | ExecutionError::PositionLimit),
                ) => {
                    self.stats.rejected += 1;
                    if sink.is_none() {
                        self.rejections.push((seq, order, error))
                    }
                }
                Err(error) => return Err(RunError::Execution(error)),
            }
        }
        if let Some(out) = sink.as_deref_mut() {
            self.write_equity(out)?;
        }
        Ok(())
    }

    fn write_equity(&self, out: &mut dyn ResultSink) -> Result<(), RunError> {
        if let Some(portfolio) = &self.portfolio {
            out.equity(
                self.stats.event_count,
                self.replay.micros,
                &portfolio.metrics().map_err(RunError::Execution)?,
            )
            .map_err(RunError::Output)?;
        }
        Ok(())
    }

    pub fn run<S: EventSource>(&mut self, mut source: S) -> Result<RunReport, RunError> {
        self.process::<FeatureState>(&mut source, None, None, false)?;
        Ok(RunReport {
            executions: self.executions.clone(),
            final_cash_rub: self.account().map(Portfolio::cash).unwrap_or_default(),
            event_count: self.stats.event_count,
        })
    }

    /// A complete trading day. Stream order reports instead of retaining
    /// fills in RAM, reset market state, carry the account and strategies.
    pub fn run_session(
        &mut self,
        source: &mut dyn EventSource,
        sink: &mut dyn ResultSink,
        features: Option<&FeatureConfig>,
    ) -> Result<(), RunError> {
        self.run_session_with::<FeatureState>(source, sink, features)
    }

    /// Use a custom native feature calculator with the same sampling barrier.
    pub fn run_session_with<F: FeatureCalculator>(
        &mut self,
        source: &mut dyn EventSource,
        sink: &mut dyn ResultSink,
        features: Option<&FeatureConfig>,
    ) -> Result<(), RunError> {
        if self.poisoned {
            return Err(RunError::Poisoned);
        }
        self.replay.finish()?;
        self.replay = Replay::new(&self.config.instruments).map_err(RunError::Config)?;
        self.liquidity.clear();
        self.process::<F>(source, Some(sink), features, true)
    }

    fn process<F: FeatureCalculator>(
        &mut self,
        source: &mut dyn EventSource,
        sink: Option<&mut dyn ResultSink>,
        features: Option<&FeatureConfig>,
        filter: bool,
    ) -> Result<(), RunError> {
        if self.poisoned {
            return Err(RunError::Poisoned);
        }
        let result = self.consume::<F>(source, sink, features, filter);
        self.poisoned = result.is_err();
        result
    }

    fn source_error(&self, event: &OrderEvent, cause: RunError) -> RunError {
        let remaining = self
            .replay
            .books
            .get(&event.instrument)
            .and_then(|b| b.remaining(event.side, event.order_id));
        let show = |n: Option<u64>| n.map_or_else(|| "none".into(), |x| x.to_string());
        RunError::Source(format!(
            "{cause:?}, sequence {}, instrument {}, {:?} order {}, trade {}, reported {}, remaining {}",
            event.sequence.0,event.instrument.0,event.side,event.order_id.0,
            show(event.trade_id.map(|t|t.0)),event.volume,show(remaining)
        ))
    }

    fn consume<F: FeatureCalculator>(
        &mut self,
        source: &mut dyn EventSource,
        mut sink: Option<&mut dyn ResultSink>,
        features: Option<&FeatureConfig>,
        filter: bool,
    ) -> Result<(), RunError> {
        let mut states = HashMap::new();
        if let Some(cfg) = features {
            cfg.validate().map_err(RunError::Feature)?;
            for id in self.replay.books.keys() {
                states.insert(id.clone(), F::default());
            }
        }
        let mut dirty = Vec::new();
        let mut last_equity = None;
        while let Some(e) = source.next_event().map_err(RunError::Feed)? {
            if filter && !self.replay.books.contains_key(&e.instrument) {
                self.stats.skipped += 1;
                continue;
            }
            let completed = self.apply(&e).map_err(|error| {
                if filter {
                    self.source_error(&e, error)
                } else {
                    error
                }
            })?;
            if let Some(state) = states.get_mut(&e.instrument) {
                state.ingest(&e, completed).map_err(RunError::Feature)?;
                if !dirty.contains(&e.instrument) {
                    dirty.push(e.instrument);
                }
            }
            if !self.replay.ready() {
                continue;
            }
            // Feature cadence is independent of the strategy observation policy.
            if let (Some(cfg), Some(out)) = (features, sink.as_deref_mut()) {
                for id in dirty.drain(..) {
                    let row = states
                        .get_mut(&id)
                        .unwrap()
                        .sample(cfg, &self.replay.books[&id], self.replay.micros)
                        .map_err(RunError::Feature)?;
                    if let Some(row) = row {
                        out.feature(self.stats.event_count, self.replay.micros, &id, row)
                            .map_err(RunError::Output)?;
                        self.stats.features += 1;
                    }
                }
            }
            if completed || self.config.replay.observation == ObservationBoundary::EachRecord {
                self.observe(&mut sink)?;
                last_equity = Some(self.stats.event_count);
            }
        }
        self.replay.finish()?;
        if let (Some(out), Some(portfolio)) = (sink, &self.portfolio) {
            if last_equity != Some(self.stats.event_count) {
                self.write_equity(out)?;
            }
            for instrument in &self.config.instruments {
                let id = &instrument.id;
                out.position(
                    self.stats.event_count,
                    self.replay.micros,
                    id,
                    portfolio.positions().get(id).copied().unwrap_or_default(),
                    portfolio.average_cost(id),
                )
                .map_err(RunError::Output)?;
            }
        }
        Ok(())
    }
}
