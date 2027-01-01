//! Per-instrument features for one session. Analytical projections can be shared
//! by exporters and numerical consumers. Ledger quantities stay in decimal form.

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

/// Convert an exact feature to the same floating-point value as the column
/// exporter. For a narrower input, cast this result after applying the scale.
/// Rounding the coefficient first can change the final representable value.
#[inline]
pub fn analytical(value: Decimal) -> f64 {
    value.coefficient() as f64 / 10f64.powi(value.scale() as i32)
}

/// Midprice as represented in the analytical export. Keep the order of
/// operations identical for both batch and streaming consumers.
#[inline]
pub fn analytical_midprice(bid: Decimal, ask: Decimal) -> f64 {
    (analytical(bid) + analytical(ask)) / 2.0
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
        let observations = self
            .observations
            .checked_add(1)
            .ok_or("observation overflow")?;
        if !observations.is_multiple_of(cfg.every)
            || self
                .last_sample
                .zip(cfg.interval_micros)
                .is_some_and(|(last, step)| micros.saturating_sub(last) < step)
        {
            self.observations = observations;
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
                "midprice" => pair.map(|((b, _), (a, _))| analytical_midprice(b, a)),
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
        self.observations = observations;
        self.last_sample = Some(micros);
        Ok(Some(FeatureRow { values }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EventSeq, InstrumentId, OrderId, Timestamp};

    fn add(n: u64, side: Side, price: &str, volume: u64) -> OrderEvent {
        OrderEvent {
            sequence: EventSeq(n),
            instrument: InstrumentId("TEST".into()),
            timestamp: Timestamp {
                raw: "100000000".into(),
                micros_since_midnight: 36_000_000_000,
            },
            side,
            order_id: OrderId(n),
            action: OrderAction::Add,
            price: price.parse().unwrap(),
            volume,
            trade_id: None,
            trade_price: None,
        }
    }

    #[test]
    fn analytical_quotes_round_once_before_downcasting() {
        let mut book = Book::default();
        let bid = add(1, Side::Buy, "260.00006", 90);
        let ask = add(2, Side::Sell, "260.00008", 10);
        book.apply(&bid).unwrap();
        book.apply(&ask).unwrap();
        let cfg = FeatureConfig {
            features: vec!["midprice".into(), "spread".into()],
            ..Default::default()
        };
        let values = FeatureState::default()
            .sample(&cfg, &book, 1)
            .unwrap()
            .unwrap()
            .values;
        let midpoint = analytical_midprice(bid.price, ask.price);
        assert_eq!(values[0].1, Some(midpoint));
        assert_eq!(midpoint as f32, 260.00007_f64 as f32);
        assert_ne!(midpoint as f32, 26_000_007_f32 / 100_000.0);
        assert_eq!(
            values[1].1,
            Some(analytical(ask.price.checked_sub(bid.price).unwrap()))
        );
    }

    #[test]
    fn two_sided_feature_values_and_exact_native_signal() {
        let mut book = Book::default();
        let mut state = FeatureState::default();
        for row in [
            add(1, Side::Sell, "103", 3),
            add(2, Side::Buy, "98", 5),
            add(3, Side::Buy, "99", 3),
            add(4, Side::Sell, "101", 1),
            add(5, Side::Sell, "0", 10),
        ] {
            book.apply(&row).unwrap();
            state.ingest(&row, false).unwrap();
        }
        let cfg = FeatureConfig::default();
        let row = state.sample(&cfg, &book, 1).unwrap().unwrap();
        assert_eq!(
            row.values,
            [
                ("best_bid", Some(99.)),
                ("best_ask", Some(101.)),
                ("bid_size", Some(3.)),
                ("ask_size", Some(1.)),
                ("bid_depth", Some(8.)),
                ("ask_depth", Some(4.)),
                ("spread", Some(2.)),
                ("midprice", Some(100.)),
                ("microprice", Some(100.5)),
                ("imbalance", Some(0.333333333333)),
                ("order_flow", Some(-6.)),
                ("trade_volume", Some(0.)),
            ]
        );
        assert_eq!(
            imbalance(&book, 2).unwrap().unwrap().to_string(),
            "0.333333333333"
        );
        assert_eq!(imbalance(&book, 1).unwrap().unwrap().to_string(), "0.5");
    }

    #[test]
    fn missing_side_exposes_nulls_and_depth_zero() {
        let mut book = Book::default();
        book.apply(&add(1, Side::Buy, "80", 10)).unwrap();
        let cfg = FeatureConfig {
            features: ["spread", "imbalance", "ask_depth", "best_bid"]
                .map(String::from)
                .to_vec(),
            ..Default::default()
        };
        let row = FeatureState::default()
            .sample(&cfg, &book, 1)
            .unwrap()
            .unwrap();
        assert_eq!(
            row.values,
            [
                ("spread", None),
                ("imbalance", None),
                ("ask_depth", Some(0.)),
                ("best_bid", Some(80.))
            ]
        );
    }

    #[test]
    fn event_and_clock_gates_preserve_cumulative_statistics() {
        let cfg = FeatureConfig {
            features: vec!["order_flow".into(), "trade_volume".into()],
            every: 2,
            interval_micros: Some(5),
            ..Default::default()
        };
        let mut state = FeatureState::default();
        let book = Book::default();
        let mut event = add(1, Side::Buy, "1", 10);
        state.ingest(&event, false).unwrap();
        assert!(state.sample(&cfg, &book, 1).unwrap().is_none());
        event.side = Side::Sell;
        event.volume = 4;
        state.ingest(&event, false).unwrap();
        let first = state.sample(&cfg, &book, 2).unwrap().unwrap();
        assert_eq!(
            first.values,
            [("order_flow", Some(6.)), ("trade_volume", Some(0.))]
        );
        event.action = OrderAction::Trade;
        state.ingest(&event, false).unwrap();
        event.side = Side::Buy;
        state.ingest(&event, true).unwrap();
        event.action = OrderAction::Cancel;
        event.volume = 6;
        state.ingest(&event, false).unwrap();
        for micros in [3, 6, 7] {
            assert!(state.sample(&cfg, &book, micros).unwrap().is_none());
        }
        let last = state.sample(&cfg, &book, 7).unwrap().unwrap();
        assert_eq!(
            last.values,
            [("order_flow", Some(0.)), ("trade_volume", Some(4.))]
        );
    }

    #[test]
    fn spread_subtracts_before_narrowing_and_depth_handles_wide_totals() {
        let mut book = Book::default();
        for row in [
            add(1, Side::Buy, "9999999999999999.99", u64::MAX),
            add(2, Side::Buy, "9999999999999999.98", u64::MAX),
            add(3, Side::Sell, "10000000000000000.00", u64::MAX),
        ] {
            book.apply(&row).unwrap();
        }
        let cfg = FeatureConfig {
            features: vec!["spread".into()],
            ..Default::default()
        };
        let row = FeatureState::default()
            .sample(&cfg, &book, 1)
            .unwrap()
            .unwrap();
        assert_eq!(row.values, [("spread", Some(0.01))]);
        assert_eq!(
            imbalance(&book, 2).unwrap().unwrap().to_string(),
            "0.333333333333"
        );
    }

    #[test]
    fn failed_feature_calculation_does_not_consume_a_sample_boundary() {
        let cfg = FeatureConfig {
            features: vec!["spread".into()],
            every: 2,
            ..Default::default()
        };
        let mut state = FeatureState::default();
        let mut book = Book::default();
        book.apply(&add(1, Side::Buy, "0.1", 1)).unwrap();
        assert!(state.sample(&cfg, &book, 1).unwrap().is_none());
        let mut extreme = book.clone();
        extreme
            .apply(&add(2, Side::Sell, &i128::MAX.to_string(), 1))
            .unwrap();
        assert!(state.sample(&cfg, &extreme, 2).is_err());
        book.apply(&add(2, Side::Sell, "0.2", 1)).unwrap();
        let row = state.sample(&cfg, &book, 2).unwrap().unwrap();
        assert_eq!(row.values, [("spread", Some(0.1))]);
    }

    #[test]
    fn configuration_rejects_bad_schema_and_cadence() {
        for names in [vec![], vec!["not_a_feature"], vec!["bid_depth", "depth"]] {
            let cfg = FeatureConfig {
                features: names.into_iter().map(String::from).collect(),
                ..Default::default()
            };
            assert!(cfg.validate().is_err());
        }
        assert!(FeatureConfig {
            every: 0,
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(FeatureConfig {
            interval_micros: Some(0),
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(FeatureConfig {
            depth: 0,
            ..Default::default()
        }
        .validate()
        .is_err());
    }
}
