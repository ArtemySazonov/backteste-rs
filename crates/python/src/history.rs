//! An explicit offline API. The paper strategy runner cannot access this writer.
use super::*;
use backteste_rs_moex::{parse_timestamp, validate_date};
use backteste_rs_storage::alternative::{AlternativeHistory, HistorySummary};

pub(super) fn micros(time: &str) -> PyResult<u64> {
    parse_timestamp(time)
        .map(|t| t.micros_since_midnight)
        .map_err(invalid)
}

#[pyclass(name = "OrderCommand", from_py_object, frozen)]
#[derive(Clone)]
pub(super) struct CommandPy(Command);

impl CommandPy {
    fn make(
        time: &str,
        instrument: String,
        side: &str,
        order_id: u64,
        action: CommandAction,
    ) -> PyResult<Self> {
        if instrument.trim().is_empty() {
            return Err(invalid("instrument cannot be empty"));
        }
        if matches!(
            action,
            CommandAction::Market { quantity: 0 } | CommandAction::Limit { quantity: 0, .. }
        ) {
            return Err(invalid("quantity must be positive"));
        }
        Ok(Self(Command {
            micros: micros(time)?,
            instrument: InstrumentId(instrument),
            side: super::side(side)?,
            order_id: OrderId(order_id),
            action,
        }))
    }
}

#[pymethods]
impl CommandPy {
    #[staticmethod]
    fn market(
        time: &str,
        instrument: String,
        side: &str,
        order_id: u64,
        quantity: u64,
    ) -> PyResult<Self> {
        Self::make(
            time,
            instrument,
            side,
            order_id,
            CommandAction::Market { quantity },
        )
    }
    #[staticmethod]
    fn limit(
        time: &str,
        instrument: String,
        side: &str,
        order_id: u64,
        quantity: u64,
        price: &str,
    ) -> PyResult<Self> {
        Self::make(
            time,
            instrument,
            side,
            order_id,
            CommandAction::Limit {
                quantity,
                price: positive_price(price)?,
            },
        )
    }
    #[staticmethod]
    fn cancel(time: &str, instrument: String, side: &str, order_id: u64) -> PyResult<Self> {
        Self::make(time, instrument, side, order_id, CommandAction::Cancel)
    }
}

#[pyclass(name = "AlternativeHistory")]
pub(super) struct HistoryPy {
    // All operations borrow exclusively. ArrowWriter is Send, but not Sync.
    inner: Mutex<Option<AlternativeHistory>>,
    completed: Option<HistorySummary>,
}
impl HistoryPy {
    fn slot(&mut self) -> PyResult<&mut Option<AlternativeHistory>> {
        self.inner
            .get_mut()
            .map_err(|_| runtime("history unavailable"))
    }
    fn open(&mut self) -> PyResult<&mut AlternativeHistory> {
        self.slot()?
            .as_mut()
            .ok_or_else(|| runtime("history is closed"))
    }

    fn summary(&mut self) -> PyResult<HistorySummary> {
        match self.completed {
            Some(summary) => Ok(summary),
            None => Ok(self.open()?.summary()),
        }
    }

    // Take ownership across the GIL release. On any failure the stream
    // and staged file are dropped together and the handle stays closed.
    fn update(
        &mut self,
        py: Python<'_>,
        apply: impl FnOnce(&mut AlternativeHistory) -> Result<(), String> + Send,
    ) -> PyResult<u64> {
        let slot = self.slot()?;
        let mut history = slot.take().ok_or_else(|| runtime("history is closed"))?;
        let (history, rows) = py
            .detach(move || {
                let before = history.state().event_count();
                apply(&mut history)?;
                let rows = history.state().event_count() - before;
                Ok::<_, String>((history, rows))
            })
            .map_err(runtime)?;
        *slot = Some(history);
        Ok(rows)
    }
}
#[pymethods]
impl HistoryPy {
    #[new]
    #[pyo3(signature=(paths,date,cutoff,instruments,output_path,*,replay_future=false,max_live_orders=5000000,pending_trade_pair_limit=100000,completed_trade_pair_limit=1000000,ring_capacity=None,ring_price_scale=None,reject_trade_price_anomalies=false))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        paths: Vec<PathBuf>,
        date: String,
        cutoff: &str,
        instruments: Instruments,
        output_path: PathBuf,
        replay_future: bool,
        max_live_orders: usize,
        pending_trade_pair_limit: usize,
        completed_trade_pair_limit: usize,
        ring_capacity: Option<usize>,
        ring_price_scale: Option<u32>,
        reject_trade_price_anomalies: bool,
    ) -> PyResult<Self> {
        let instruments = instruments_from(&instruments)?;
        let time = micros(cutoff)?;
        validate_date(&date).map_err(invalid)?;
        if max_live_orders == 0 || pending_trade_pair_limit == 0 || completed_trade_pair_limit == 0
        {
            return Err(invalid("replay limits must be positive"));
        }
        let config = ReplayConfig {
            book_backend: book_backend(&instruments, ring_capacity, ring_price_scale)?,
            reject_trade_price_anomalies,
            pending_trade_pair_limit,
            completed_trade_pair_limit,
            ..ReplayConfig::default()
        };
        let history = py
            .detach(move || {
                let create = if replay_future {
                    AlternativeHistory::continuing
                } else {
                    AlternativeHistory::new
                };
                create(
                    &paths,
                    &date,
                    time,
                    &instruments,
                    &output_path,
                    config,
                    max_live_orders,
                )
            })
            .map_err(runtime)?;
        Ok(Self {
            inner: Mutex::new(Some(history)),
            completed: None,
        })
    }

    fn __enter__(mut slf: PyRefMut<'_, Self>) -> PyResult<PyRefMut<'_, Self>> {
        slf.open()?;
        Ok(slf)
    }
    fn __exit__(
        &mut self,
        py: Python<'_>,
        exc_type: &Bound<'_, PyAny>,
        exc_value: &Bound<'_, PyAny>,
        traceback: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let _ = (exc_value, traceback); // Preserve the public Python keyword names.
        if self.slot()?.is_some() {
            if exc_type.is_none() {
                self.finish(py)?;
            } else {
                self.abort(py)?;
            }
        }
        Ok(())
    }

    #[getter]
    fn event_count(&mut self) -> PyResult<u64> {
        Ok(self.summary()?.event_count)
    }

    #[getter]
    fn skipped_cancels(&mut self) -> PyResult<u64> {
        Ok(self.summary()?.skipped_cancels)
    }

    #[pyo3(signature=(instrument,depth=10))]
    fn snapshot(&mut self, instrument: String, depth: usize) -> PyResult<SnapshotPy> {
        if depth == 0 {
            return Err(invalid("depth must be positive"));
        }
        let id = InstrumentId(instrument);
        let book = self.open()?.state().book(&id).map_err(runtime)?;
        Ok(book
            .snapshot_depth(id, BookCompleteness::UnknownStartup, depth)
            .into())
    }

    fn quote_market_order(&mut self, order: &MarketOrderPy) -> PyResult<ExecutionReportPy> {
        let order = order.build()?;
        let book = self
            .open()?
            .state()
            .book(&order.instrument)
            .map_err(runtime)?;
        quote(&order, None, book)
            .map(Into::into)
            .map_err(|e| runtime(format!("{e:?}")))
    }

    fn submit(&mut self, py: Python<'_>, command: CommandPy) -> PyResult<u64> {
        self.submit_many(py, vec![command])
    }
    fn submit_many(&mut self, py: Python<'_>, commands: Vec<CommandPy>) -> PyResult<u64> {
        self.update(py, move |history| {
            for cmd in commands {
                history.submit(&cmd.0)?;
            }
            Ok(())
        })
    }

    /// Rematch source orders through this timestamp, including ties.
    fn advance_to(&mut self, py: Python<'_>, time: &str) -> PyResult<u64> {
        let time = micros(time)?;
        self.update(py, move |history| history.advance_to(time))
    }

    fn finish(&mut self, py: Python<'_>) -> PyResult<u64> {
        let history = self
            .slot()?
            .take()
            .ok_or_else(|| runtime("history is closed"))?;
        let summary = py
            .detach(move || history.finish_with_summary())
            .map_err(runtime)?;
        self.completed = Some(summary);
        Ok(summary.event_count)
    }
    fn abort(&mut self, py: Python<'_>) -> PyResult<()> {
        let history = self.slot()?.take();
        py.detach(move || drop(history));
        Ok(())
    }
}
