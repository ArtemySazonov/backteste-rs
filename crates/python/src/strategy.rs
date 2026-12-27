//! A Python strategy is an immutable configuration and a validated native
//! template. Each engine gets its own execution state, including TWAP cursors.

use super::*;
use serde_json::{json, Value};

#[derive(Clone)]
enum Plan {
    Once {
        direction: Side,
        limit: Option<Decimal>,
    },
    Imbalance(ImbalanceStrategy),
    Twap {
        strategy: Twap,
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
    #[pyo3(get)]
    kind: &'static str,
    #[pyo3(get)]
    after_events: u64,
    #[pyo3(get)]
    depth: usize,
    #[pyo3(get)]
    threshold: Option<String>,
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
        if instrument.trim().is_empty() {
            return Err(invalid("empty instrument"));
        }
        let plan = Plan::Once {
            direction: super::side(&side)?,
            limit: limit_price.as_deref().map(positive_price).transpose()?,
        };
        Ok(Self {
            instrument,
            side,
            quantity,
            limit_price,
            kind: "once_after_events",
            after_events,
            depth: 0,
            threshold: None,
            plan,
        })
    }

    #[staticmethod]
    fn imbalance(
        instrument: String,
        depth: usize,
        threshold: String,
        quantity: u64,
    ) -> PyResult<Self> {
        if instrument.trim().is_empty() {
            return Err(invalid("empty instrument"));
        }
        let strategy = ImbalanceStrategy::new(
            InstrumentId(instrument.clone()),
            depth,
            decimal(&threshold)?,
            quantity,
        )
        .map_err(config_error)?;
        Ok(Self {
            instrument,
            side: "both".into(),
            quantity,
            limit_price: None,
            kind: "imbalance",
            after_events: 0,
            depth,
            threshold: Some(threshold),
            plan: Plan::Imbalance(strategy),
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
        .map_err(config_error)?;
        let strategy = Twap::new(
            InstrumentId(instrument.clone()),
            super::side(&side)?,
            schedule,
            limit_price.as_deref().map(positive_price).transpose()?,
            repeat_daily,
        )
        .map_err(config_error)?;
        Ok(Self {
            instrument,
            side,
            quantity,
            limit_price,
            kind: "twap",
            after_events: 0,
            depth: 0,
            threshold: None,
            plan: Plan::Twap {
                strategy,
                schedule,
                repeat_daily,
            },
        })
    }
}

impl Strategy {
    pub(super) fn install(&self, engine: &mut BacktestEngine) -> Value {
        let mut spec = json!({
            "kind": self.kind, "instrument": self.instrument,
            "after_events": self.after_events, "side": self.side,
            "quantity": self.quantity, "depth": self.depth,
            "threshold": self.threshold, "limit_price": self.limit_price
        });
        match &self.plan {
            Plan::Once { direction, limit } => {
                let order = MarketOrder {
                    instrument: InstrumentId(self.instrument.clone()),
                    side: *direction,
                    quantity: self.quantity,
                };
                engine.add_strategy(AfterEvents {
                    count: self.after_events,
                    request: Some(Request {
                        order,
                        limit: *limit,
                    }),
                });
            }
            Plan::Imbalance(strategy) => engine.add_strategy(strategy.clone()),
            Plan::Twap {
                strategy,
                schedule,
                repeat_daily,
            } => {
                spec["schedule"] = json!(schedule);
                spec["repeat_daily"] = json!(repeat_daily);
                engine.add_strategy(strategy.clone());
            }
        }
        spec
    }
}
