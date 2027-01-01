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
    pub trade_price_anomalies: u64,
    pub features: u64,
    pub executed: u64,
    pub rejected: u64,
}

pub struct BacktestEngine {
    config: BacktestConfig,
    replay: Replay,
    portfolio: Option<Portfolio>,
    quote_only: bool,
    fail_on_rejection: bool,
    strategies: Vec<Box<dyn NativeStrategy>>,
    executions: Vec<ExecutionReport>,
    rejections: Vec<(u64, MarketOrder, ExecutionError)>,
    stats: RunStats,
    sessions: u64,
    poisoned: bool,
    max_live_orders: usize,
}

impl BacktestEngine {
    pub fn new(config: BacktestConfig) -> Result<Self, ConfigError> {
        let portfolio = Portfolio::new(config.starting_cash_rub);
        Self::build(config, Some(portfolio))
    }

    /// Evaluate each request independently with no fees or risk checks.
    pub fn quotes(config: BacktestConfig) -> Result<Self, ConfigError> {
        let mut engine = Self::new(config)?;
        engine.quote_only = true;
        Ok(engine)
    }
    pub fn quote_only(&self) -> bool {
        self.quote_only
    }

    /// The feature path skips the portfolio and strategy evaluation.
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
            || cfg.impact.per_unit.coefficient() != 0
            || config.starting_cash_rub.coefficient() < 0
        {
            return Err(ConfigError(
                "invalid instruments, limits, starting cash, fee or impact".into(),
            ));
        }
        let replay = Replay::new(&config.instruments, cfg.book_backend)?;
        let mut engine = Self {
            config,
            replay,
            portfolio,
            quote_only: false,
            fail_on_rejection: false,
            strategies: vec![],
            executions: vec![],
            rejections: vec![],
            stats: RunStats::default(),
            sessions: 0,
            poisoned: false,
            max_live_orders: 5_000_000,
        };
        for spec in &engine.config.strategies {
            spec.validate()?;
            if !engine.replay.books.contains_key(&spec.instrument) {
                return Err(ConfigError("unconfigured strategy instrument".into()));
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

    /// Abort replay on the first strategy risk rejection. The default
    /// records it and continues. Other execution errors always abort.
    pub fn set_fail_on_rejection(&mut self, enabled: bool) -> Result<(), ConfigError> {
        if self.sessions != 0 || self.stats.event_count != 0 || self.poisoned {
            return Err(ConfigError("set the rejection policy before replay".into()));
        }
        self.fail_on_rejection = enabled;
        Ok(())
    }

    pub fn fail_on_rejection(&self) -> bool {
        self.fail_on_rejection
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
    /// Whether a workflow requiring a fresh engine may start. Even a replay
    /// with zero events advances the session used by first-day strategies.
    pub fn is_fresh(&self) -> bool {
        !self.poisoned && self.sessions == 0 && self.stats == RunStats::default()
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

    /// Stateless paper quote. No portfolio, risk or liquidity changes.
    pub fn quote_market_order(
        &self,
        order: &MarketOrder,
    ) -> Result<ExecutionReport, ExecutionError> {
        if self.poisoned || !self.replay.ready() {
            return Err(ExecutionError::Unavailable);
        }
        let book = self
            .replay
            .books
            .get(&order.instrument)
            .ok_or(ExecutionError::UnknownInstrument)?;
        quote(order, None, book)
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
        if self.poisoned {
            return Err(ExecutionError::Unavailable);
        }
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
        if !self.replay.ready() {
            return Err(ExecutionError::Unavailable);
        }
        if retain
            && self.executions.len() + self.rejections.len()
                >= self.config.replay.max_execution_reports
        {
            return Err(ExecutionError::ReportLimit);
        }
        let book = self
            .replay
            .books
            .get(&order.instrument)
            .ok_or(ExecutionError::UnknownInstrument)?;
        let result = if self.quote_only {
            quote(order, limit, book)?
        } else {
            self.portfolio
                .as_mut()
                .ok_or(ExecutionError::Unavailable)?
                .execute(order, limit, book, &self.config.replay)?
        };
        self.stats.executed += 1;
        Ok(result)
    }

    fn apply(&mut self, e: &OrderEvent) -> Result<bool, RunError> {
        let prior = self.replay.trade_price_anomalies;
        let completed = self
            .replay
            .apply(e, &self.config.replay, self.max_live_orders)?;
        self.stats.event_count = self
            .stats
            .event_count
            .checked_add(1)
            .ok_or(RunError::Book(BookError::Overflow))?;
        self.stats.trade_price_anomalies += self.replay.trade_price_anomalies - prior;
        if completed && !self.quote_only {
            if let Some(portfolio) = &mut self.portfolio {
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

    fn observe(
        &mut self,
        updated: &InstrumentId,
        sink: &mut Option<&mut dyn ResultSink>,
    ) -> Result<(), RunError> {
        let Some(portfolio) = self.portfolio.as_ref() else {
            return Ok(());
        };
        let seq = self.stats.event_count;
        let micros = self.replay.micros;
        let view = Observation {
            session: self.sessions.max(1),
            updated,
            books: &self.replay.books,
            quote_only: self.quote_only,
            positions: portfolio.positions(),
            cash: portfolio.cash(),
            event_count: seq,
            micros,
        };
        let mut orders = Vec::new();
        for (index, strategy) in self.strategies.iter_mut().enumerate() {
            if let Some(request) = strategy.decide(&view).map_err(RunError::Feature)? {
                orders.push((index, request));
            }
        }
        for (index, request) in orders {
            let result = self.execute(&request.order, request.limit, sink.is_none());
            self.strategies[index].on_execution(&request, result.as_ref());
            let Request { order, limit } = request;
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
                    if self.fail_on_rejection {
                        return Err(RunError::Execution(error));
                    }
                    if sink.is_none() {
                        self.rejections.push((seq, order, error))
                    }
                }
                Err(error) => return Err(RunError::Execution(error)),
            }
        }
        if !self.quote_only {
            if let Some(out) = sink.as_deref_mut() {
                self.write_equity(out)?;
            }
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

    /// Reconstruct market state from an already time-bounded source. No
    /// strategy callbacks, portfolio executions or feature output are run.
    pub fn load_state(&mut self, source: &mut dyn EventSource) -> Result<u64, RunError> {
        if self.poisoned {
            return Err(RunError::Poisoned);
        }
        if !self.is_fresh() {
            return Err(RunError::Config(ConfigError(
                "load_state requires a fresh engine".into(),
            )));
        }
        self.poisoned = true;
        while let Some(event) = source.next_event().map_err(RunError::Feed)? {
            if self
                .replay
                .skip_unselected(&event)
                .map_err(RunError::Source)?
            {
                self.stats.skipped += 1;
                continue;
            }
            self.apply(&event)
                .map_err(|e| RunError::Source(self.replay.describe_error(&event, e)))?;
        }
        self.replay.finish()?;
        self.poisoned = false;
        Ok(self.stats.event_count)
    }

    pub fn run<S: EventSource>(&mut self, mut source: S) -> Result<RunReport, RunError> {
        self.sessions = self.sessions.max(1);
        self.process::<FeatureState>(&mut source, None, None, false)?;
        Ok(RunReport {
            executions: self.executions.clone(),
            final_cash_rub: self.account().map(Portfolio::cash).unwrap_or_default(),
            trade_price_anomalies: self.stats.trade_price_anomalies,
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
        self.replay = Replay::new(&self.config.instruments, self.config.replay.book_backend)
            .map_err(RunError::Config)?;
        self.sessions = self
            .sessions
            .checked_add(1)
            .ok_or(RunError::Book(BookError::Overflow))?;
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
        // A callback can unwind after a fill and before its report is written.
        // Keep external orders disabled until the whole run succeeds.
        self.poisoned = true;
        self.consume::<F>(source, sink, features, filter)?;
        self.poisoned = false;
        Ok(())
    }

    fn consume<F: FeatureCalculator>(
        &mut self,
        source: &mut dyn EventSource,
        mut sink: Option<&mut dyn ResultSink>,
        features: Option<&FeatureConfig>,
        filter: bool,
    ) -> Result<(), RunError> {
        // Stable indices coalesce updates in first-seen order while a trade
        // pair is pending, without cloning symbols or scanning a dirty list.
        let mut indices = HashMap::new();
        let mut states = Vec::new();
        if let Some(cfg) = features {
            cfg.validate().map_err(RunError::Feature)?;
            for id in self.replay.books.keys() {
                indices.insert(id.clone(), states.len());
                states.push((id.clone(), F::default(), false));
            }
        }
        let mut dirty = Vec::new();
        let mut last_equity = None;
        while let Some(e) = source.next_event().map_err(RunError::Feed)? {
            if filter && self.replay.skip_unselected(&e).map_err(RunError::Source)? {
                self.stats.skipped += 1;
                continue;
            }
            let completed = self.apply(&e).map_err(|error| {
                if filter {
                    RunError::Source(self.replay.describe_error(&e, error))
                } else {
                    error
                }
            })?;
            if let Some(&index) = indices.get(&e.instrument) {
                let (_, state, pending) = &mut states[index];
                state.ingest(&e, completed).map_err(RunError::Feature)?;
                if !*pending {
                    dirty.push(index);
                    *pending = true;
                }
            }
            if !self.replay.ready() {
                continue;
            }
            // Feature cadence is independent of the strategy observation policy.
            if let (Some(cfg), Some(out)) = (features, sink.as_deref_mut()) {
                for index in dirty.drain(..) {
                    let (id, state, pending) = &mut states[index];
                    *pending = false;
                    let row = state
                        .sample(cfg, &self.replay.books[id], self.replay.micros)
                        .map_err(RunError::Feature)?;
                    if let Some(row) = row {
                        out.feature(self.stats.event_count, self.replay.micros, id, row)
                            .map_err(RunError::Output)?;
                        self.stats.features += 1;
                    }
                }
            }
            if completed || self.config.replay.observation == ObservationBoundary::EachRecord {
                self.observe(&e.instrument, &mut sink)?;
                last_equity = Some(self.stats.event_count);
            }
        }
        self.replay.finish()?;
        if self.quote_only {
            return Ok(());
        }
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
