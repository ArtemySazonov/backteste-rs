//! Python configures an immutable native plan once. No Python dispatch is
//! involved in market updates, execution callbacks or session transitions.

use super::*;
use serde_json::{json, Value};

#[derive(Clone)]
enum Plan {
    Once(u64),
    Imbalance {
        depth: usize,
        threshold: String,
    },
    Twap {
        schedule: TwapSchedule,
        repeat_daily: bool,
    },
}

#[pyclass(from_py_object, frozen)]
#[derive(Clone)]
pub struct Strategy {
    #[pyo3(get)]
    pub(super) instrument: String,
    #[pyo3(get)]
    side: String,
    #[pyo3(get)]
    quantity: u64,
    #[pyo3(get)]
    limit_price: Option<String>,
    plan: Plan,
}

#[pymethods]
impl Strategy {
    #[new]
    #[pyo3(signature=(kind,after_events,instrument,side,quantity,*,limit_price=None))]
    fn new(
        kind: &str,
        after_events: u64,
        instrument: String,
        side: String,
        quantity: u64,
        limit_price: Option<String>,
    ) -> PyResult<Self> {
        if kind != "once_after_events" || after_events == 0 || quantity == 0 {
            return Err(invalid(
                "unsupported strategy or invalid threshold/quantity",
            ));
        }
        Self::instruction(
            instrument,
            side,
            quantity,
            limit_price,
            Plan::Once(after_events),
        )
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
            instrument,
            side: "both".into(),
            quantity,
            limit_price: None,
            plan: Plan::Imbalance { depth, threshold },
        })
    }

    /// Divide a parent into whole lots across [start, end) exchange time.
    /// Use 9 or 12 digit MOEX timestamps. Only the exclusive end accepts
    /// 240000000 or 240000000000. Missed windows expire. A new parent is
    /// started each additional session only with repeat_daily.
    #[staticmethod]
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature=(instrument,side,quantity,*,start,end,slices,lot_size=1,limit_price=None,repeat_daily=false))]
    fn twap(
        instrument: String,
        side: String,
        quantity: u64,
        start: &str,
        end: &str,
        slices: u64,
        lot_size: u64,
        limit_price: Option<String>,
        repeat_daily: bool,
    ) -> PyResult<Self> {
        let schedule = TwapSchedule::new(
            history::micros(start)?,
            match end {
                "240000000" | "240000000000" => 86_400_000_000,
                _ => history::micros(end)?,
            },
            slices,
            quantity,
            lot_size,
        )
        .map_err(|e| invalid(e.0))?;
        Self::instruction(
            instrument,
            side,
            quantity,
            limit_price,
            Plan::Twap {
                schedule,
                repeat_daily,
            },
        )
    }

    #[getter]
    fn kind(&self) -> &'static str {
        match self.plan {
            Plan::Once(_) => "once_after_events",
            Plan::Imbalance { .. } => "imbalance",
            Plan::Twap { .. } => "twap",
        }
    }

    #[getter]
    fn after_events(&self) -> u64 {
        match self.plan {
            Plan::Once(n) => n,
            _ => 0,
        }
    }

    #[getter]
    fn depth(&self) -> usize {
        match self.plan {
            Plan::Imbalance { depth, .. } => depth,
            _ => 0,
        }
    }

    #[getter]
    fn threshold(&self) -> Option<&str> {
        match &self.plan {
            Plan::Imbalance { threshold, .. } => Some(threshold),
            _ => None,
        }
    }
}

impl Strategy {
    fn instruction(
        instrument: String,
        side: String,
        quantity: u64,
        limit_price: Option<String>,
        plan: Plan,
    ) -> PyResult<Self> {
        super::side(&side)?;
        if instrument.trim().is_empty() {
            return Err(invalid("empty instrument"));
        }
        if let Some(price) = &limit_price {
            positive_price(price)?;
        }
        Ok(Self {
            instrument,
            side,
            quantity,
            limit_price,
            plan,
        })
    }

    pub(super) fn install(&self, engine: &mut BacktestEngine) -> PyResult<Value> {
        let instrument = InstrumentId(self.instrument.clone());
        let limit = self
            .limit_price
            .as_deref()
            .map(positive_price)
            .transpose()?;
        let mut spec = json!({
            "kind": self.kind(), "instrument": self.instrument,
            "after_events": self.after_events(), "side": self.side,
            "quantity": self.quantity, "depth": self.depth(),
            "threshold": self.threshold(), "limit_price": self.limit_price
        });
        match &self.plan {
            Plan::Once(count) => {
                let order = MarketOrder {
                    instrument,
                    side: side(&self.side)?,
                    quantity: self.quantity,
                };
                engine.add_strategy(AfterEvents {
                    count: *count,
                    request: Some(Request { order, limit }),
                });
            }
            Plan::Imbalance { depth, threshold } => {
                engine.add_strategy(
                    ImbalanceStrategy::new(instrument, *depth, decimal(threshold)?, self.quantity)
                        .map_err(|e| invalid(e.0))?,
                );
            }
            Plan::Twap {
                schedule,
                repeat_daily,
            } => {
                spec["schedule"] = json!(schedule);
                spec["repeat_daily"] = json!(repeat_daily);
                engine.add_strategy(
                    Twap::new(
                        instrument,
                        side(&self.side)?,
                        *schedule,
                        limit,
                        *repeat_daily,
                    )
                    .map_err(|e| invalid(e.0))?,
                );
            }
        }
        Ok(spec)
    }
}
