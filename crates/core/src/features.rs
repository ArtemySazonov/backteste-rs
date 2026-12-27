//! Per-instrument features for one session. Only exported analytical columns use
//! floating point. Strategies consume the exact decimal depth signal directly.

use crate::{Book, Decimal, OrderAction, OrderEvent, Side};

const QUOTES: &[&str] = &["best_bid", "best_ask", "bid_size", "ask_size"];
const DEPTH: &[&str] = &["bid_depth", "ask_depth"];
const OTHER: &[&str] = &[
    "spread",
    "midprice",
    "microprice",
    "imbalance",
    "order_flow",
    "trade_volume",
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeatureConfig {
    pub features: Vec<String>,
    pub depth: usize,
    /// Sample every Nth eligible observation, per instrument.
    pub every: u64,
    /// Minimum elapsed exchange time between emitted samples.
    pub interval_micros: Option<u64>,
}

impl Default for FeatureConfig {
    fn default() -> Self {
        Self {
            features: ["top_of_book", "depth"]
                .into_iter()
                .chain(OTHER.iter().copied())
                .map(str::to_owned)
                .collect(),
            depth: 5,
            every: 1,
            interval_micros: None,
        }
    }
}

impl FeatureConfig {
    pub fn validate(&self) -> Result<(), String> {
        self.column_names().map(|_| ())
    }

    /// The fixed export schema, in request order, including grouped columns.
    pub fn column_names(&self) -> Result<Vec<&'static str>, String> {
        if self.depth == 0 || self.every == 0 || self.interval_micros == Some(0) {
            return Err("depth, every and interval_micros must be positive".into());
        }
        if self.features.is_empty() {
            return Err("select at least one feature".into());
        }
        let mut columns = Vec::new();
        for name in &self.features {
            let group = match name.as_str() {
                "top_of_book" => QUOTES,
                "depth" => DEPTH,
                other => {
                    let single = QUOTES
                        .iter()
                        .chain(DEPTH)
                        .chain(OTHER)
                        .find(|&&column| column == other)
                        .ok_or_else(|| format!("unknown feature '{other}'"))?;
                    std::slice::from_ref(single)
                }
            };
            for &column in group {
                if columns.contains(&column) {
                    return Err(format!("duplicate feature column '{column}'"));
                }
                columns.push(column);
            }
        }
        Ok(columns)
    }
}

pub(crate) fn sum_depth(
    mut levels: impl Iterator<Item = (Decimal, u64)>,
) -> Result<i128, &'static str> {
    levels.try_fold(0i128, |total, (_, quantity)| {
        total
            .checked_add(i128::from(quantity))
            .ok_or("depth overflow")
    })
}

fn depth_sums(book: &Book, depth: usize) -> Result<(i128, i128), String> {
    if depth == 0 {
        return Err("depth must be positive".into());
    }
    let sum = |side| sum_depth(book.quotes(side).take(depth));
    Ok((sum(Side::Buy)?, sum(Side::Sell)?))
}

/// Exact normalized volume imbalance from aggregated L1, L2 or L3 sizes.
/// Use the same calculation for recorded and native order book feeds.
pub fn depth_ratio((bids, asks): (i128, i128)) -> Result<Option<Decimal>, String> {
    if bids < 0 || asks < 0 {
        return Err("depth cannot be negative".into());
    }
    if bids == 0 || asks == 0 {
        return Ok(None);
    }
    let total = bids.checked_add(asks).ok_or("depth overflow")?;
    Decimal::new(bids - asks, 0)
        .and_then(|difference| difference.checked_div(Decimal::new(total, 0)?, 12))
        .map(Some)
        .map_err(|error| format!("imbalance: {error}"))
}

/// (bid volume - ask volume) / total volume across the top N price levels,
/// truncated toward zero to 12 places. One-sided markets have no signal.
pub fn imbalance(book: &Book, depth: usize) -> Result<Option<Decimal>, String> {
    depth_ratio(depth_sums(book, depth)?)
}

fn analytical(value: Decimal) -> f64 {
    value.coefficient() as f64 / 10f64.powi(value.scale() as i32)
}

#[derive(Debug, PartialEq)]
pub struct FeatureRow {
    pub values: Vec<(&'static str, Option<f64>)>,
}

#[derive(Default)]
pub struct FeatureState {
    order_flow: i128,
    trade_volume: u128,
    observations: u64,
    last_sample: Option<u64>,
    schema: Option<(FeatureConfig, Vec<&'static str>)>,
}

impl FeatureState {
    /// Exact native counters independent of analytics sampling. Read only once
    /// IncrementalReplay has cleared its global trade-pair barrier.
    pub fn order_flow(&self) -> i128 {
        self.order_flow
    }
    pub fn trade_volume(&self) -> u128 {
        self.trade_volume
    }
}

/// One independent calculator is created per configured instrument per session.
/// ingest() sees raw ledger changes. sample() runs only after reconciliation.
pub trait FeatureCalculator: Default {
    fn ingest(&mut self, event: &OrderEvent, completed_pair: bool) -> Result<(), String>;
    fn sample(
        &mut self,
        cfg: &FeatureConfig,
        book: &Book,
        micros: u64,
    ) -> Result<Option<FeatureRow>, String>;
}

impl FeatureCalculator for FeatureState {
    /// Feed every validated ledger row, even across a pending-pair barrier.
    /// Volume counts trades once. Flow measures cumulative signed changes
    /// in visible order quantity (positive on bids, negative on asks).
    fn ingest(&mut self, event: &OrderEvent, completed_pair: bool) -> Result<(), String> {
        let volume = i128::from(event.volume);
        let increase = (event.side == Side::Buy) == (event.action == OrderAction::Add);
        let flow = self
            .order_flow
            .checked_add(if increase { volume } else { -volume })
            .ok_or("order flow overflow")?;
        if completed_pair && event.action == OrderAction::Trade {
            self.trade_volume = self
                .trade_volume
                .checked_add(u128::from(event.volume))
                .ok_or("trade volume overflow")?;
        }
        self.order_flow = flow;
        Ok(())
    }

    /// Call at eligible observation boundaries only. Elapsed-time sampling
    /// uses the first event at or after the interval, without interpolation.
    fn sample(
        &mut self,
        cfg: &FeatureConfig,
        book: &Book,
        micros: u64,
    ) -> Result<Option<FeatureRow>, String> {
        let columns = match &self.schema {
            Some((previous, columns)) if previous == cfg => columns,
            _ => &self.schema.insert((cfg.clone(), cfg.column_names()?)).1,
        };
        self.observations = self
            .observations
            .checked_add(1)
            .ok_or("observation overflow")?;
        if !self.observations.is_multiple_of(cfg.every)
            || self
                .last_sample
                .zip(cfg.interval_micros)
                .is_some_and(|(last, step)| micros.saturating_sub(last) < step)
        {
            return Ok(None);
        }
        let bid = book.quotes(Side::Buy).next();
        let ask = book.quotes(Side::Sell).next();
        let pair = bid.zip(ask);
        let mut sums = None;
        let mut values = Vec::with_capacity(columns.len());
        for &name in columns {
            let value = match name {
                "best_bid" => bid.map(|(price, _)| analytical(price)),
                "best_ask" => ask.map(|(price, _)| analytical(price)),
                "bid_size" => bid.map(|(_, quantity)| quantity as f64),
                "ask_size" => ask.map(|(_, quantity)| quantity as f64),
                "spread" => pair
                    .map(|((b, _), (a, _))| a.checked_sub(b).map(analytical))
                    .transpose()
                    .map_err(|error| format!("spread: {error}"))?,
                "midprice" => pair.map(|((b, _), (a, _))| (analytical(b) + analytical(a)) / 2.0),
                "microprice" => pair.map(|((bid_px, bid_qty), (ask_px, ask_qty))| {
                    (analytical(ask_px) * bid_qty as f64 + analytical(bid_px) * ask_qty as f64)
                        / (bid_qty as f64 + ask_qty as f64)
                }),
                "imbalance" | "bid_depth" | "ask_depth" => {
                    let volumes = match sums {
                        Some(volumes) => volumes,
                        None => *sums.insert(depth_sums(book, cfg.depth)?),
                    };
                    match name {
                        "bid_depth" => Some(volumes.0 as f64),
                        "ask_depth" => Some(volumes.1 as f64),
                        _ => depth_ratio(volumes)?.map(analytical),
                    }
                }
                "order_flow" => Some(self.order_flow as f64),
                "trade_volume" => Some(self.trade_volume as f64),
                _ => return Err(format!("unknown feature column '{name}'")),
            };
            values.push((name, value));
        }
        self.last_sample = Some(micros);
        Ok(Some(FeatureRow { values }))
    }
}

#[cfg(test)]
#[path = "../tests/unit/features.rs"]
mod tests;
