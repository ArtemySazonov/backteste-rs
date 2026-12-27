use super::*;
use backteste_rs_storage::pipeline::Summary;
use pyo3::types::PyList;

#[pyclass(name = "Level", get_all, frozen, skip_from_py_object)]
#[derive(Clone)]
pub struct LevelPy {
    price: String,
    visible: u64,
    order_count: u64,
}
#[pyclass(name = "BookSnapshot", get_all, frozen)]
pub struct SnapshotPy {
    instrument: String,
    sequence: u64,
    bids: Vec<LevelPy>,
    asks: Vec<LevelPy>,
    completeness: String,
}
impl From<BookSnapshot> for SnapshotPy {
    fn from(book: BookSnapshot) -> Self {
        let levels = |v: Vec<Level>| {
            v.into_iter()
                .map(|l| LevelPy {
                    price: l.price.to_string(),
                    visible: l.visible,
                    order_count: l.order_count,
                })
                .collect()
        };
        Self {
            instrument: book.instrument.0,
            sequence: book.sequence.0,
            bids: levels(book.bids),
            asks: levels(book.asks),
            completeness: format!("{:?}", book.completeness),
        }
    }
}

#[pyclass(name = "Fill", get_all, frozen, skip_from_py_object)]
#[derive(Clone)]
pub struct FillPy {
    price: String,
    quantity: u64,
    fee: String,
    impact: String,
}
#[pyclass(name = "ExecutionReport", get_all, frozen, skip_from_py_object)]
#[derive(Clone)]
pub struct ExecutionReportPy {
    fills: Vec<FillPy>,
    vwap: Option<String>,
    remainder: u64,
    executed_volume: u64,
    fees: String,
    impact_proxy: String,
}
impl From<ExecutionReport> for ExecutionReportPy {
    fn from(report: ExecutionReport) -> Self {
        (&report).into()
    }
}

impl From<&ExecutionReport> for ExecutionReportPy {
    fn from(report: &ExecutionReport) -> Self {
        Self {
            executed_volume: report.executed_volume(),
            fills: report
                .fills
                .iter()
                .map(|fill| FillPy {
                    price: fill.price.to_string(),
                    quantity: fill.quantity,
                    fee: fill.fee.to_string(),
                    impact: fill.impact.to_string(),
                })
                .collect(),
            vwap: report.vwap.map(|x| x.to_string()),
            remainder: report.remainder,
            fees: report.fees.to_string(),
            impact_proxy: report.impact_proxy.to_string(),
        }
    }
}

/// Keep native results until Python asks for a list. A borrowed conversion
/// avoids cloning the Rust fill vectors or allocating a second report list.
struct Executions(Vec<ExecutionReport>);

impl<'py> IntoPyObject<'py> for &Executions {
    type Target = PyList;
    type Output = Bound<'py, PyList>;
    type Error = PyErr;

    fn into_pyobject(self, py: Python<'py>) -> PyResult<Self::Output> {
        PyList::new(py, self.0.iter().map(ExecutionReportPy::from))
    }
}

#[pyclass(name = "RunReport", frozen)]
pub struct RunReportPy {
    #[pyo3(get)]
    executions: Executions,
    #[pyo3(get)]
    pub rejections: Vec<(u64, String, String)>,
    #[pyo3(get)]
    event_count: u64,
    #[pyo3(get)]
    skipped_count: u64,
    #[pyo3(get)]
    feature_count: u64,
    #[pyo3(get)]
    execution_count: u64,
    #[pyo3(get)]
    rejection_count: u64,
    #[pyo3(get)]
    final_cash_rub: String,
    #[pyo3(get)]
    final_equity_rub: String,
    #[pyo3(get)]
    realized_pnl: String,
    #[pyo3(get)]
    unrealized_pnl: String,
    #[pyo3(get)]
    max_drawdown: String,
    #[pyo3(get)]
    total_return: String,
    #[pyo3(get)]
    turnover: String,
}
impl From<Summary> for RunReportPy {
    fn from(summary: Summary) -> Self {
        let stats = summary.stats;
        let m = summary.metrics.unwrap_or_default();
        Self {
            executions: Executions(vec![]),
            rejections: vec![],
            event_count: stats.event_count,
            skipped_count: stats.skipped,
            feature_count: stats.features,
            execution_count: stats.executed,
            rejection_count: stats.rejected,
            final_cash_rub: m.cash.to_string(),
            final_equity_rub: m.equity.to_string(),
            realized_pnl: m.realized_pnl.to_string(),
            unrealized_pnl: m.unrealized_pnl.to_string(),
            max_drawdown: m.max_drawdown.to_string(),
            total_return: m.total_return.to_string(),
            turnover: m.turnover.to_string(),
        }
    }
}
impl RunReportPy {
    pub fn plain(engine: &BacktestEngine, result: RunReport) -> Self {
        let mut report = Self::from(Summary {
            stats: engine.stats(),
            metrics: engine.account().map(Metrics::from),
        });
        report.executions = Executions(result.executions);
        report.rejections = engine
            .rejections()
            .iter()
            .map(|(seq, order, error)| (*seq, order.instrument.0.clone(), format!("{error:?}")))
            .collect();
        report
    }
}
