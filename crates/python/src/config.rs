use super::*;
use crate::iss::IssInstrumentMetadataPy;
use serde_json::Value;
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

pub(super) fn book_backend(
    instruments: &[InstrumentConfig],
    capacity: Option<usize>,
    scale: Option<u32>,
) -> PyResult<OrderBookBackend> {
    let Some(capacity) = capacity else {
        return if scale.is_some() {
            Err(invalid("ring_price_scale requires ring_capacity"))
        } else {
            Ok(OrderBookBackend::Tree)
        };
    };
    let price_scale = scale.unwrap_or_else(|| {
        instruments
            .iter()
            .map(|spec| spec.price_scale)
            .max()
            .unwrap_or_default()
    });
    let backend = OrderBookBackend::Ring {
        capacity,
        price_scale,
    };
    backend
        .validate(instruments.len())
        .map_err(|error| invalid(error.0))?;
    Ok(backend)
}

#[pyclass(name = "BacktestConfig", frozen)]
pub struct BacktestConfigPy {
    config: BacktestConfig,
    quote_only: bool,
    #[pyo3(get)]
    fail_on_rejection: bool,
    #[pyo3(get)]
    iss_metadata: Vec<IssInstrumentMetadataPy>,
    max_live_orders: usize,
    strategies: Vec<Strategy>,
}

#[pymethods]
impl BacktestConfigPy {
    #[new]
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature=(
        instruments, starting_cash_rub, fee_rate="0", impact_per_unit="0",
        pending_trade_pair_limit=100000, max_execution_reports=1000000,
        max_position=1000000000, observation="completed_trade_pair",
        strategies=Vec::new(), completed_trade_pair_limit=1000000, max_live_orders=5000000,
        *, quote_only=false, ring_capacity=None, ring_price_scale=None,
        iss_metadata=Vec::new(), fail_on_rejection=false, reject_trade_price_anomalies=false
    ))]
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
        ring_capacity: Option<usize>,
        ring_price_scale: Option<u32>,
        iss_metadata: Vec<IssInstrumentMetadataPy>,
        fail_on_rejection: bool,
        reject_trade_price_anomalies: bool,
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
        for metadata in &iss_metadata {
            if !instruments.iter().any(|i| i.id.0 == metadata.security) {
                return Err(invalid(
                    "ISS metadata security must match a configured instrument",
                ));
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
            book_backend: book_backend(&instruments, ring_capacity, ring_price_scale)?,
            reject_trade_price_anomalies,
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
            fail_on_rejection,
            iss_metadata,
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
        engine
            .set_fail_on_rejection(self.fail_on_rejection)
            .map_err(|e| invalid(e.0))?;
        let specs = self
            .strategies
            .iter()
            .map(|strategy| strategy.install(&mut engine))
            .collect::<PyResult<_>>()?;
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
    #[pyo3(signature=(instruments,features=None,depth=5,batch_size=65536,every=1,interval_micros=None,*,pending_trade_pair_limit=100000,completed_trade_pair_limit=1000000,max_live_orders=5000000,ring_capacity=None,ring_price_scale=None,reject_trade_price_anomalies=false))]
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
        ring_capacity: Option<usize>,
        ring_price_scale: Option<u32>,
        reject_trade_price_anomalies: bool,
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
            book_backend: book_backend(&instruments, ring_capacity, ring_price_scale)?,
            reject_trade_price_anomalies,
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
