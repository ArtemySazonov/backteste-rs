//! Thin PyO3 layer. Python only enters the analysis path for explicit batch transforms.
mod config;
mod history;
mod iss;
mod reports;
mod strategy;
use strategy::Strategy;

use arrow_array::RecordBatch;
use arrow_pyarrow::{FromPyArrow, ToPyArrow};
use backteste_rs_core::*;
use backteste_rs_moex::MoexEventSource;
use backteste_rs_storage::pipeline::{self, ArchiveJob};
use backteste_rs_storage::{history::HistoryReader, session};
use config::*;
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyDict;
use reports::*;
use std::path::PathBuf;
use std::sync::Mutex;

fn invalid(s: impl Into<String>) -> PyErr {
    PyValueError::new_err(s.into())
}
fn runtime(s: impl Into<String>) -> PyErr {
    PyRuntimeError::new_err(s.into())
}
fn decimal(value: &str) -> PyResult<Decimal> {
    value
        .parse()
        .map_err(|e| invalid(format!("invalid decimal: {e:?}")))
}
fn positive_price(value: &str) -> PyResult<Decimal> {
    let d = decimal(value)?;
    if d.coefficient() <= 0 {
        return Err(invalid("limit_price must be positive"));
    }
    Ok(d)
}
fn side(value: &str) -> PyResult<Side> {
    match value {
        "buy" => Ok(Side::Buy),
        "sell" => Ok(Side::Sell),
        _ => Err(invalid("side must be 'buy' or 'sell'")),
    }
}

#[pyclass(name = "MarketOrder", get_all, frozen)]
struct MarketOrderPy {
    instrument: String,
    side: String,
    quantity: u64,
}
#[pymethods]
impl MarketOrderPy {
    #[new]
    fn new(instrument: String, side: String, quantity: u64) -> PyResult<Self> {
        self::side(&side)?;
        if quantity == 0 {
            return Err(invalid("quantity must be positive"));
        }
        Ok(Self {
            instrument,
            side,
            quantity,
        })
    }
}
impl MarketOrderPy {
    fn build(&self) -> PyResult<MarketOrder> {
        Ok(MarketOrder {
            instrument: InstrumentId(self.instrument.clone()),
            side: side(&self.side)?,
            quantity: self.quantity,
        })
    }
}

// Borrow Arrow buffers through the C interface. Python returns only new columns.
// Retain the original native arrays instead of round-tripping them through Python.
fn transform_batch(
    py: Python<'_>,
    callback: &Py<PyAny>,
    batch: RecordBatch,
) -> PyResult<RecordBatch> {
    let input = batch.to_pyarrow(py)?;
    let result = callback.call1(py, (input,))?;
    let dict = result
        .bind(py)
        .cast::<PyDict>()
        .map_err(|_| invalid("callback must return a dict of Arrow arrays"))?;
    if dict.is_empty() {
        return Err(invalid("callback returned no columns"));
    }
    for key in dict.keys() {
        let name = key.extract::<String>()?;
        // Arrow C field names are NUL-terminated. Reject any name whose
        // suffix would be lost before the cross-batch schema check.
        if name.trim().is_empty()
            || name.contains('\0')
            || name == "date"
            || batch.column_by_name(&name).is_some()
        {
            return Err(invalid(format!(
                "invalid or duplicate feature column {name:?}"
            )));
        }
    }
    let columns = py
        .import("pyarrow")?
        .call_method1("record_batch", (dict,))?;
    let extra = RecordBatch::from_pyarrow_bound(&columns)?;
    if extra.num_rows() != batch.num_rows() {
        return Err(invalid("callback returned wrong row count"));
    }
    let (schema, mut columns, _) = batch.into_parts();
    let (added, arrays, _) = extra.into_parts();
    let fields = schema
        .fields()
        .iter()
        .chain(added.fields())
        .cloned()
        .collect::<Vec<_>>();
    columns.extend(arrays);
    RecordBatch::try_new(arrow_schema::Schema::new(fields).into(), columns)
        .map_err(|e| invalid(e.to_string()))
}

fn archives(
    engine: &mut BacktestEngine,
    paths: Vec<PathBuf>,
    output_dir: PathBuf,
    features: Option<FeatureConfigPy>,
    callback: Option<Py<PyAny>>,
    strategies: Vec<serde_json::Value>,
) -> Result<RunReportPy, String> {
    if features
        .as_ref()
        .is_some_and(|f| f.instruments != engine.config().instruments)
    {
        return Err("feature and backtest instruments must match".into());
    }
    if features
        .as_ref()
        .is_some_and(|f| f.replay.reject_trade_price_anomalies)
        && !engine.config().replay.reject_trade_price_anomalies
    {
        return Err("strict features require reject_trade_price_anomalies on the backtest".into());
    }
    let job = ArchiveJob {
        paths: &paths,
        output_dir: &output_dir,
        features: features.as_ref().map(|f| &f.config),
        batch_size: features.as_ref().map_or(65536, |f| f.batch_size),
        strategies,
    };
    let summary = if let Some(func) = callback {
        let mut transform = |batch| {
            Python::attach(|py| {
                transform_batch(py, &func, batch)
                    .map_err(|e| format!("Python feature callback: {e}"))
            })
        };
        pipeline::run_archives(engine, job, Some(&mut transform))?
    } else {
        pipeline::run_archives(engine, job, None)?
    };
    Ok(summary.into())
}

#[pyfunction]
#[pyo3(signature=(paths,config,output_dir,python_features=None))]
fn calculate_features(
    py: Python<'_>,
    paths: Vec<PathBuf>,
    config: FeatureConfigPy,
    output_dir: PathBuf,
    python_features: Option<Py<PyAny>>,
) -> PyResult<RunReportPy> {
    let mut engine =
        BacktestEngine::features_only(config.instruments.clone(), config.replay.clone())
            .map_err(|e| invalid(e.0))?;
    engine
        .set_max_live_orders(config.max_live_orders)
        .map_err(|e| invalid(e.0))?;
    py.detach(move || {
        archives(
            &mut engine,
            paths,
            output_dir,
            Some(config),
            python_features,
            vec![],
        )
    })
    .map_err(runtime)
}

#[pyclass(name = "BacktestEngine")]
struct BacktestEnginePy {
    // PyO3 requires Sync. All access uses exclusive Rust borrows, never waits
    // for a lock while holding the interpreter lock.
    engine: Mutex<BacktestEngine>,
    strategies: Vec<serde_json::Value>,
}
impl BacktestEnginePy {
    fn inner(&mut self) -> PyResult<&mut BacktestEngine> {
        self.engine
            .get_mut()
            .map_err(|_| runtime("engine unavailable"))
    }
}
#[pymethods]
impl BacktestEnginePy {
    #[new]
    fn new(config: &BacktestConfigPy) -> PyResult<Self> {
        let (engine, strategies) = config.build()?;
        Ok(Self {
            engine: Mutex::new(engine),
            strategies,
        })
    }
    fn run(&mut self, py: Python<'_>, path: PathBuf) -> PyResult<RunReportPy> {
        let engine = self.inner()?;
        py.detach(move || {
            let report = if session::is_history(&path) {
                engine.run(HistoryReader::open(&path)?)
            } else {
                engine.run(MoexEventSource::from_path(&path)?)
            }
            .map_err(|e| format!("{}: {e:?}", path.display()))?;
            RunReportPy::plain(engine, report)
        })
        .map_err(runtime)
    }
    #[pyo3(signature=(paths,output_dir,features=None,python_features=None))]
    fn run_archives(
        &mut self,
        py: Python<'_>,
        paths: Vec<PathBuf>,
        output_dir: PathBuf,
        features: Option<FeatureConfigPy>,
        python_features: Option<Py<PyAny>>,
    ) -> PyResult<RunReportPy> {
        let strategies = self.strategies.clone();
        let engine = self.inner()?;
        py.detach(move || {
            archives(
                engine,
                paths,
                output_dir,
                features,
                python_features,
                strategies,
            )
        })
        .map_err(runtime)
    }
    #[pyo3(signature=(instrument,depth=10))]
    fn snapshot(&mut self, instrument: String, depth: usize) -> PyResult<SnapshotPy> {
        if depth == 0 {
            return Err(invalid("depth must be positive"));
        }
        self.inner()?
            .snapshot_depth(&InstrumentId(instrument), depth)
            .map(Into::into)
            .ok_or_else(|| runtime("unknown instrument or unavailable book"))
    }
    #[getter]
    fn trade_price_anomalies(&mut self) -> PyResult<u64> {
        Ok(self.inner()?.stats().trade_price_anomalies)
    }
    fn load_until(
        &mut self,
        py: Python<'_>,
        paths: Vec<PathBuf>,
        date: String,
        cutoff: &str,
    ) -> PyResult<u64> {
        let time = history::micros(cutoff)?;
        let engine = self.inner()?;
        py.detach(move || session::load_until(engine, &paths, &date, time))
            .map_err(runtime)
    }

    fn quote_market_order(&mut self, order: &MarketOrderPy) -> PyResult<ExecutionReportPy> {
        self.inner()?
            .quote_market_order(&order.build()?)
            .map(Into::into)
            .map_err(|e| runtime(format!("{e:?}")))
    }

    fn submit_market_order(&mut self, order: &MarketOrderPy) -> PyResult<ExecutionReportPy> {
        self.inner()?
            .submit_market_order(order.build()?)
            .map(Into::into)
            .map_err(|e| runtime(format!("{e:?}")))
    }
    fn submit_ioc_limit(
        &mut self,
        order: &MarketOrderPy,
        limit_price: &str,
    ) -> PyResult<ExecutionReportPy> {
        self.inner()?
            .submit_ioc_limit(order.build()?, positive_price(limit_price)?)
            .map(Into::into)
            .map_err(|e| runtime(format!("{e:?}")))
    }
}

#[pymodule]
fn backteste_rs(module: &Bound<'_, PyModule>) -> PyResult<()> {
    // PEP 440 spells a Cargo release candidate X.Y.Z-rc.N as X.Y.ZrcN.
    let version = env!("CARGO_PKG_VERSION").replace("-rc.", "rc");
    module.add("__version__", version)?;
    module.add_class::<iss::IssInstrumentMetadataPy>()?;
    module.add_class::<history::HistoryPy>()?;
    module.add_class::<history::CommandPy>()?;
    module.add_class::<Strategy>()?;
    module.add_class::<BacktestConfigPy>()?;
    module.add_class::<FeatureConfigPy>()?;
    module.add_class::<MarketOrderPy>()?;
    module.add_class::<BacktestEnginePy>()?;
    module.add_class::<LevelPy>()?;
    module.add_class::<SnapshotPy>()?;
    module.add_class::<FillPy>()?;
    module.add_class::<ExecutionReportPy>()?;
    module.add_class::<RunReportPy>()?;
    module.add_function(wrap_pyfunction!(calculate_features, module)?)?;
    Ok(())
}
