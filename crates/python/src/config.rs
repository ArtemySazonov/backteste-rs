use super::*;
use serde_json::{json, Value};
use std::collections::HashSet;

pub type Instruments = Vec<(String, u32, u32)>;

pub(super) fn instruments_from(specs: &Instruments) -> PyResult<Vec<InstrumentConfig>> {
    if specs.is_empty() {
        return Err(invalid("instruments and all caps must be positive"));
    }
    let mut names = HashSet::new();
    specs
        .iter()
        .map(|(name, p, q)| {
            if name.trim().is_empty() || *p > 38 || *q > 38 || !names.insert(name) {
                return Err(invalid(
                    "instrument names must be unique; scales must be at most 38",
                ));
            }
            Ok(InstrumentConfig {
                id: InstrumentId(name.clone()),
                price_scale: *p,
                quantity_scale: *q,
            })
        })
        .collect()
}

#[pyclass(from_py_object, get_all, frozen)]
#[derive(Clone)]
pub struct Strategy {
    kind: String,
    after_events: u64,
    instrument: String,
    side: String,
    quantity: u64,
    depth: usize,
    threshold: Option<String>,
    limit_price: Option<String>,
}
#[pymethods]
impl Strategy {
    #[new]
    #[pyo3(signature=(kind,after_events,instrument,side,quantity,*,limit_price=None))]
    fn new(
        kind: String,
        after_events: u64,
        instrument: String,
        side: String,
        quantity: u64,
        limit_price: Option<String>,
    ) -> PyResult<Self> {
        super::side(&side)?;
        if kind != "once_after_events" || quantity == 0 || after_events == 0 {
            return Err(invalid(
                "unsupported strategy or invalid threshold/quantity",
            ));
        }
        if let Some(price) = &limit_price {
            positive_price(price)?;
        }
        Ok(Self {
            kind,
            after_events,
            instrument,
            side,
            quantity,
            depth: 0,
            threshold: None,
            limit_price,
        })
    }
    #[staticmethod]
    fn imbalance(
        instrument: String,
        depth: usize,
        threshold: String,
        quantity: u64,
    ) -> PyResult<Self> {
        ImbalanceStrategy::new(
            InstrumentId(instrument.clone()),
            depth,
            decimal(&threshold)?,
            quantity,
        )
        .map_err(|e| invalid(e.0))?;
        Ok(Self {
            kind: "imbalance".into(),
            instrument,
            depth,
            threshold: Some(threshold),
            quantity,
            after_events: 0,
            side: "both".into(),
            limit_price: None,
        })
    }
}

#[pyclass(name = "BacktestConfig", frozen)]
pub struct BacktestConfigPy {
    config: BacktestConfig,
    quote_only: bool,
    max_live_orders: usize,
    strategies: Vec<Strategy>,
}

#[pymethods]
impl BacktestConfigPy {
    #[new]
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature=(instruments,starting_cash_rub,fee_rate="0",impact_per_unit="0",pending_trade_pair_limit=100000,max_execution_reports=1000000,max_position=1000000000,observation="completed_trade_pair",strategies=Vec::new(),completed_trade_pair_limit=1000000,max_live_orders=5000000,*,quote_only=false))]
    fn new(
        instruments: Instruments,
        starting_cash_rub: &str,
        fee_rate: &str,
        impact_per_unit: &str,
        pending_trade_pair_limit: usize,
        max_execution_reports: usize,
        max_position: u64,
        observation: &str,
        strategies: Vec<Strategy>,
        completed_trade_pair_limit: usize,
        max_live_orders: usize,
        quote_only: bool,
    ) -> PyResult<Self> {
        let instruments = instruments_from(&instruments)?;
        if pending_trade_pair_limit == 0
            || completed_trade_pair_limit == 0
            || max_live_orders == 0
            || max_execution_reports == 0
            || max_position == 0
        {
            return Err(invalid("instruments and all caps must be positive"));
        }
        for s in &strategies {
            if !instruments.iter().any(|i| i.id.0 == s.instrument) {
                return Err(invalid("strategy instrument is not configured"));
            }
        }
        let observation = match observation {
            "each_record" => ObservationBoundary::EachRecord,
            "completed_trade_pair" => ObservationBoundary::CompletedTradePair,
            _ => {
                return Err(invalid(
                    "observation must be 'each_record' or 'completed_trade_pair'",
                ))
            }
        };
        let starting_cash_rub = decimal(starting_cash_rub)?;
        let rate = decimal(fee_rate)?;
        let per_unit = decimal(impact_per_unit)?;
        if per_unit != Decimal::default() {
            return Err(invalid(
                "paper trading does not support nonzero impact_per_unit",
            ));
        }
        if [starting_cash_rub, rate]
            .iter()
            .any(|v| v.coefficient() < 0)
        {
            return Err(invalid("cash, fee and impact must be nonnegative"));
        }
        let replay = ReplayConfig {
            pending_trade_pair_limit,
            completed_trade_pair_limit,
            max_execution_reports,
            max_position,
            observation,
            fee_schedule: FeeSchedule { rate },
            impact: ImpactModel { per_unit },
        };
        Ok(Self {
            max_live_orders,
            quote_only,
            config: BacktestConfig {
                instruments,
                starting_cash_rub,
                replay,
                strategies: vec![],
            },
            strategies,
        })
    }
}

impl BacktestConfigPy {
    pub fn build(&self) -> PyResult<(BacktestEngine, Vec<Value>)> {
        let mut engine = if self.quote_only {
            BacktestEngine::quotes(self.config.clone())
        } else {
            BacktestEngine::new(self.config.clone())
        }
        .map_err(|e| invalid(e.0))?;
        engine
            .set_max_live_orders(self.max_live_orders)
            .map_err(|e| invalid(e.0))?;
        let mut specs = Vec::new();
        for s in &self.strategies {
            let instrument = InstrumentId(s.instrument.clone());
            if let Some(threshold) = &s.threshold {
                engine.add_strategy(
                    ImbalanceStrategy::new(instrument, s.depth, decimal(threshold)?, s.quantity)
                        .map_err(|e| invalid(e.0))?,
                );
            } else {
                let order = MarketOrder {
                    instrument,
                    side: side(&s.side)?,
                    quantity: s.quantity,
                };
                let limit = s.limit_price.as_deref().map(positive_price).transpose()?;
                engine.add_strategy(AfterEvents {
                    count: s.after_events,
                    request: Some(Request { order, limit }),
                });
            }
            specs.push(json!({
                "kind": s.kind, "instrument": s.instrument,
                "after_events": s.after_events, "side": s.side,
                "quantity": s.quantity, "depth": s.depth,
                "threshold": s.threshold, "limit_price": s.limit_price
            }));
        }
        Ok((engine, specs))
    }
}

#[pyclass(name = "FeatureConfig", from_py_object, frozen)]
#[derive(Clone)]
pub struct FeatureConfigPy {
    pub instruments: Vec<InstrumentConfig>,
    pub config: FeatureConfig,
    pub batch_size: usize,
    pub replay: ReplayConfig,
    pub max_live_orders: usize,
}
#[pymethods]
impl FeatureConfigPy {
    #[new]
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature=(instruments,features=None,depth=5,batch_size=65536,every=1,interval_micros=None,*,pending_trade_pair_limit=100000,completed_trade_pair_limit=1000000,max_live_orders=5000000))]
    fn new(
        instruments: Instruments,
        features: Option<Vec<String>>,
        depth: usize,
        batch_size: usize,
        every: u64,
        interval_micros: Option<u64>,
        pending_trade_pair_limit: usize,
        completed_trade_pair_limit: usize,
        max_live_orders: usize,
    ) -> PyResult<Self> {
        let instruments = instruments_from(&instruments)?;
        if !(1..=1_048_576).contains(&batch_size)
            || pending_trade_pair_limit == 0
            || completed_trade_pair_limit == 0
            || max_live_orders == 0
        {
            return Err(invalid(
                "batch_size must be in 1..=1048576 and limits positive",
            ));
        }
        let config = FeatureConfig {
            features: features.unwrap_or_else(|| FeatureConfig::default().features),
            depth,
            every,
            interval_micros,
        };
        config.validate().map_err(invalid)?;
        let replay = ReplayConfig {
            pending_trade_pair_limit,
            completed_trade_pair_limit,
            observation: ObservationBoundary::EachRecord,
            ..ReplayConfig::default()
        };
        Ok(Self {
            instruments,
            config,
            batch_size,
            max_live_orders,
            replay,
        })
    }
}
