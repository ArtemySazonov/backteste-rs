use backteste_rs_core::{
    BacktestConfig, BacktestEngine, Decimal, ExecutionReport, FeeSchedule, ImpactModel,
    InstrumentConfig, InstrumentId, MarketOrder, ObservationBoundary, ReplayConfig, RunReport,
    Side, StrategySpec,
};
use backteste_rs_moex::MoexEventSource;
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use std::str::FromStr;

mod iss;

use iss::IssInstrumentMetadataPy;

fn decimal(value: &str) -> PyResult<Decimal> {
    Decimal::from_str(value)
        .map_err(|error| PyValueError::new_err(format!("invalid decimal: {error:?}")))
}

fn side(value: &str) -> PyResult<Side> {
    match value {
        "buy" => Ok(Side::Buy),
        "sell" => Ok(Side::Sell),
        _ => Err(PyValueError::new_err("side must be 'buy' or 'sell'")),
    }
}

#[pyclass]
#[derive(Clone)]
struct Strategy {
    #[pyo3(get)]
    kind: String,
    #[pyo3(get)]
    after_events: u64,
    #[pyo3(get)]
    instrument: String,
    #[pyo3(get)]
    side: String,
    #[pyo3(get)]
    quantity: u64,
}

#[pymethods]
impl Strategy {
    #[new]
    fn new(
        kind: String,
        after_events: u64,
        instrument: String,
        side: String,
        quantity: u64,
    ) -> PyResult<Self> {
        side_from_str(&side)?;
        if kind != "once_after_events" || quantity == 0 || after_events == 0 {
            return Err(PyValueError::new_err(
                "unsupported strategy or invalid threshold/quantity",
            ));
        }
        Ok(Self {
            kind,
            after_events,
            instrument,
            side,
            quantity,
        })
    }
}

fn side_from_str(value: &str) -> PyResult<Side> {
    side(value)
}

#[pyclass(name = "BacktestConfig")]
#[derive(Clone)]
struct BacktestConfigPy {
    instruments: Vec<(String, u32, u32)>,
    #[pyo3(get)]
    iss_metadata: Vec<IssInstrumentMetadataPy>,
    starting_cash_rub: String,
    fee_rate: String,
    impact_per_unit: String,
    pending_trade_pair_limit: usize,
    completed_trade_pair_limit: usize,
    max_execution_reports: usize,
    max_position: u64,
    observation: String,
    strategies: Vec<Strategy>,
}

#[pymethods]
impl BacktestConfigPy {
    #[new]
    #[pyo3(signature = (instruments, starting_cash_rub, fee_rate="0", impact_per_unit="0", pending_trade_pair_limit=100000, max_execution_reports=1000000, max_position=1000000000, observation="completed_trade_pair", strategies=Vec::new(), completed_trade_pair_limit=1000000, iss_metadata=Vec::new()))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        instruments: Vec<(String, u32, u32)>,
        starting_cash_rub: String,
        fee_rate: &str,
        impact_per_unit: &str,
        pending_trade_pair_limit: usize,
        max_execution_reports: usize,
        max_position: u64,
        observation: &str,
        strategies: Vec<Py<Strategy>>,
        completed_trade_pair_limit: usize,
        iss_metadata: Vec<Py<IssInstrumentMetadataPy>>,
    ) -> PyResult<Self> {
        if instruments.is_empty()
            || pending_trade_pair_limit == 0
            || completed_trade_pair_limit == 0
            || max_execution_reports == 0
            || max_position == 0
        {
            return Err(PyValueError::new_err(
                "instruments and all caps must be positive",
            ));
        }
        let mut names = std::collections::HashSet::new();
        for (name, price_scale, quantity_scale) in &instruments {
            if name.is_empty() || *price_scale > 38 || *quantity_scale > 38 || !names.insert(name) {
                return Err(PyValueError::new_err(
                    "instrument names must be unique; scales must be at most 38",
                ));
            }
        }
        if observation != "each_record" && observation != "completed_trade_pair" {
            return Err(PyValueError::new_err(
                "observation must be 'each_record' or 'completed_trade_pair'",
            ));
        }
        decimal(&starting_cash_rub)?;
        decimal(fee_rate)?;
        decimal(impact_per_unit)?;
        Python::with_gil(|py| {
            for strategy in &strategies {
                let strategy = strategy.borrow(py);
                if !names.contains(&strategy.instrument) {
                    return Err(PyValueError::new_err(
                        "strategy instrument is not configured",
                    ));
                }
            }
            Ok(())
        })?;
        let strategies: Vec<Strategy> =
            Python::with_gil(|py| strategies.iter().map(|s| s.borrow(py).clone()).collect());
        let iss_metadata: Vec<IssInstrumentMetadataPy> = Python::with_gil(|py| {
            iss_metadata
                .iter()
                .map(|metadata| metadata.borrow(py).clone())
                .collect()
        });
        for metadata in &iss_metadata {
            if !names.contains(&metadata.security) {
                return Err(PyValueError::new_err(
                    "ISS metadata security must match a configured instrument",
                ));
            }
        }
        Ok(Self {
            instruments,
            iss_metadata,
            starting_cash_rub,
            fee_rate: fee_rate.into(),
            impact_per_unit: impact_per_unit.into(),
            pending_trade_pair_limit,
            completed_trade_pair_limit,
            max_execution_reports,
            max_position,
            observation: observation.into(),
            strategies,
        })
    }
}

impl BacktestConfigPy {
    fn build(&self) -> PyResult<BacktestConfig> {
        let strategies = self
            .strategies
            .iter()
            .map(|s| StrategySpec {
                kind: s.kind.clone(),
                after_events: s.after_events,
                instrument: InstrumentId(s.instrument.clone()),
                side: side(&s.side).expect("validated side"),
                quantity: s.quantity,
            })
            .collect();
        Ok(BacktestConfig {
            instruments: self
                .instruments
                .iter()
                .map(|(id, price_scale, quantity_scale)| InstrumentConfig {
                    id: InstrumentId(id.clone()),
                    price_scale: *price_scale,
                    quantity_scale: *quantity_scale,
                })
                .collect(),
            starting_cash_rub: decimal(&self.starting_cash_rub)?,
            replay: ReplayConfig {
                pending_trade_pair_limit: self.pending_trade_pair_limit,
                completed_trade_pair_limit: self.completed_trade_pair_limit,
                max_execution_reports: self.max_execution_reports,
                max_position: self.max_position,
                observation: if self.observation == "each_record" {
                    ObservationBoundary::EachRecord
                } else {
                    ObservationBoundary::CompletedTradePair
                },
                fee_schedule: FeeSchedule {
                    rate: decimal(&self.fee_rate)?,
                },
                impact: ImpactModel {
                    per_unit: decimal(&self.impact_per_unit)?,
                },
            },
            strategies,
        })
    }
}

#[pyclass(name = "MarketOrder")]
struct MarketOrderPy {
    instrument: String,
    side: String,
    quantity: u64,
}

#[pymethods]
impl MarketOrderPy {
    #[new]
    fn new(instrument: String, side: &str, quantity: u64) -> PyResult<Self> {
        side_from_str(side)?;
        if quantity == 0 {
            return Err(PyValueError::new_err("quantity must be positive"));
        }
        Ok(Self {
            instrument,
            side: side.into(),
            quantity,
        })
    }
}

#[pyclass(name = "Fill")]
#[derive(Clone)]
struct FillPy {
    #[pyo3(get)]
    price: String,
    #[pyo3(get)]
    quantity: u64,
    #[pyo3(get)]
    fee: String,
    #[pyo3(get)]
    impact: String,
}
#[pyclass(name = "ExecutionReport")]
#[derive(Clone)]
struct ExecutionReportPy {
    #[pyo3(get)]
    fills: Vec<FillPy>,
    #[pyo3(get)]
    vwap: Option<String>,
    #[pyo3(get)]
    remainder: u64,
    #[pyo3(get)]
    fees: String,
    #[pyo3(get)]
    impact_proxy: String,
}
#[pyclass(name = "RunReport")]
struct RunReportPy {
    #[pyo3(get)]
    executions: Vec<ExecutionReportPy>,
    #[pyo3(get)]
    final_cash_rub: String,
    #[pyo3(get)]
    event_count: u64,
}

fn report(report: ExecutionReport) -> ExecutionReportPy {
    ExecutionReportPy {
        fills: report
            .fills
            .into_iter()
            .map(|f| FillPy {
                price: f.price.to_string(),
                quantity: f.quantity,
                fee: f.fee.to_string(),
                impact: f.impact.to_string(),
            })
            .collect(),
        vwap: report.vwap.map(|v| v.to_string()),
        remainder: report.remainder,
        fees: report.fees.to_string(),
        impact_proxy: report.impact_proxy.to_string(),
    }
}

#[pyclass(name = "BacktestEngine")]
struct BacktestEnginePy {
    engine: BacktestEngine,
}

#[pymethods]
impl BacktestEnginePy {
    #[new]
    fn new(config: &BacktestConfigPy) -> PyResult<Self> {
        let engine =
            BacktestEngine::new(config.build()?).map_err(|e| PyValueError::new_err(e.0))?;
        Ok(Self { engine })
    }

    fn run(&mut self, py: Python<'_>, path: String) -> PyResult<RunReportPy> {
        let result = py.allow_threads(|| {
            let source = MoexEventSource::from_path(path).map_err(|e| e.to_string())?;
            self.engine.run(source).map_err(|e| format!("{e:?}"))
        });
        let result: RunReport = result.map_err(PyRuntimeError::new_err)?;
        Ok(RunReportPy {
            executions: result.executions.into_iter().map(report).collect(),
            final_cash_rub: result.final_cash_rub.to_string(),
            event_count: result.event_count,
        })
    }

    fn submit_market_order(&mut self, order: &MarketOrderPy) -> PyResult<ExecutionReportPy> {
        self.engine
            .submit_market_order(MarketOrder {
                instrument: InstrumentId(order.instrument.clone()),
                side: side(&order.side)?,
                quantity: order.quantity,
            })
            .map(report)
            .map_err(|e| PyRuntimeError::new_err(format!("{e:?}")))
    }
}

#[pymodule]
fn backteste_rs(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<IssInstrumentMetadataPy>()?;
    module.add_class::<Strategy>()?;
    module.add_class::<BacktestConfigPy>()?;
    module.add_class::<MarketOrderPy>()?;
    module.add_class::<FillPy>()?;
    module.add_class::<ExecutionReportPy>()?;
    module.add_class::<RunReportPy>()?;
    module.add_class::<BacktestEnginePy>()?;
    Ok(())
}
