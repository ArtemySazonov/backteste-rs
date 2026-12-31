//! Streaming market data APIs. L3 rows and aggregate L2 changes have different
//! sequencing rules. Both expose the same exact, read-only depth signals.
use crate::{
    features::{depth_ratio, sum_depth},
    replay::Replay,
    *,
};
use std::collections::{BTreeMap, HashSet};

/// A completed trade can still be behind another pair's global barrier.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Boundary {
    pub ready: bool,
    pub completed_trade: bool,
    pub observe: bool,
}

/// An incremental version of the strict historical L3 engine. A bad row or
/// incomplete session poisons the feed. Reconstruct from trusted input to recover.
#[derive(Clone, Debug)]
pub struct IncrementalReplay {
    replay: Replay,
    instruments: Vec<InstrumentConfig>,
    config: ReplayConfig,
    max_live_orders: usize,
    failed: bool,
}

impl IncrementalReplay {
    pub fn new(
        instruments: &[InstrumentConfig],
        config: ReplayConfig,
        max_live_orders: usize,
    ) -> Result<Self, String> {
        if instruments.is_empty()
            || max_live_orders == 0
            || config.pending_trade_pair_limit == 0
            || config.completed_trade_pair_limit == 0
        {
            return Err("configure instruments and positive replay limits".into());
        }
        Ok(Self {
            replay: Replay::new(instruments, config.book_backend).map_err(|e| e.0)?,
            instruments: instruments.to_vec(),
            config,
            max_live_orders,
            failed: false,
        })
    }

    fn begin(&mut self) -> Result<(), String> {
        if self.failed {
            return Err("incremental replay unavailable".into());
        }
        self.failed = true;
        Ok(())
    }

    /// Apply a row for a configured instrument. Unknown instruments are errors.
    pub fn apply(&mut self, event: &OrderEvent) -> Result<Boundary, String> {
        self.begin()?;
        self.apply_row(event)
    }

    /// Feed every physical row, including those outside the configured universe.
    /// Unselected rows advance only the sequence and timestamp checks and return
    /// `None`. They cannot create observations or release pending trade pairs.
    /// Sequences must be positive and strictly increasing, with gaps allowed.
    /// Any error poisons the feed. Use `reset_day` at a clean session boundary.
    pub fn apply_selected(&mut self, event: &OrderEvent) -> Result<Option<Boundary>, String> {
        self.begin()?;
        if self.replay.skip_unselected(event)? {
            self.failed = false;
            return Ok(None);
        }
        self.apply_row(event).map(Some)
    }

    fn apply_row(&mut self, event: &OrderEvent) -> Result<Boundary, String> {
        let completed_trade = self
            .replay
            .apply(event, &self.config, self.max_live_orders)
            .map_err(|err| self.replay.describe_error(event, err))?;
        self.failed = false;
        let ready = self.replay.ready();
        let observe = ready
            && (completed_trade || self.config.observation == ObservationBoundary::EachRecord);
        Ok(Boundary {
            ready,
            completed_trade,
            observe,
        })
    }

    /// Number of completed pairs outside positive order bounds this day.
    pub fn trade_price_anomalies(&self) -> u64 {
        self.replay.trade_price_anomalies
    }

    pub fn book(&self, id: &InstrumentId) -> Option<&Book> {
        if self.failed || !self.replay.ready() {
            return None;
        }
        self.replay.books.get(id)
    }

    pub fn finish(&mut self) -> Result<(), String> {
        self.begin()?;
        self.replay.check_pairs("end of session")?;
        self.failed = false;
        Ok(())
    }

    pub fn reset_day(&mut self) -> Result<(), String> {
        self.finish()?;
        self.replay = Replay::new(&self.instruments, self.config.book_backend).map_err(|e| e.0)?;
        Ok(())
    }
}

/// A single instrument's aggregate book. Quantities are absolute. No synthetic
/// order IDs, trade pairs or queue priority are inferred from aggregate changes.
#[derive(Clone, Debug)]
pub struct L2Book {
    bids: BTreeMap<Decimal, u64>,
    asks: BTreeMap<Decimal, u64>,
    last_applied: Option<u64>,
    missed_through: Option<u64>,
    max_levels: usize,
}

impl Default for L2Book {
    fn default() -> Self {
        Self {
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            last_applied: None,
            missed_through: None,
            max_levels: 100_000,
        }
    }
}

impl L2Book {
    pub fn with_limit(max_levels: usize) -> Result<Self, String> {
        if max_levels == 0 {
            return Err("max_levels must be positive".into());
        }
        Ok(Self {
            max_levels,
            ..Default::default()
        })
    }

    pub fn sequence(&self) -> Option<u64> {
        self.last_applied.filter(|_| self.missed_through.is_none())
    }

    /// Clear depth and sequence history on disconnect, resubscription or
    /// upstream loss. The next snapshot may start a new sequence.
    pub fn invalidate(&mut self) {
        self.clear_depth();
        self.last_applied = None;
        self.missed_through = None;
    }

    fn clear_depth(&mut self) {
        self.bids.clear();
        self.asks.clear();
    }

    // Retain the sequence bound when a packet error invalidates liquidity.
    fn reject_packet(&mut self, seq: u64) {
        self.clear_depth();
        self.missed_through = Some(self.missed_through.map_or(seq, |last| last.max(seq)));
    }

    /// A snapshot must advance past applied data and cover all missed packets.
    pub fn snapshot(
        &mut self,
        seq: u64,
        bids: &[(Decimal, u64)],
        asks: &[(Decimal, u64)],
    ) -> Result<(), String> {
        let result = self.replace(seq, bids, asks);
        if result.is_err() {
            self.reject_packet(seq);
        }
        result
    }

    fn replace(
        &mut self,
        seq: u64,
        bids: &[(Decimal, u64)],
        asks: &[(Decimal, u64)],
    ) -> Result<(), String> {
        if self.last_applied.is_some_and(|last| seq <= last)
            || self.missed_through.is_some_and(|missed| seq < missed)
        {
            return Err("stale L2 snapshot".into());
        }
        if bids.len().saturating_add(asks.len()) > self.max_levels {
            return Err("L2 level limit exceeded".into());
        }
        self.clear_depth();
        for (map, rows) in [(&mut self.bids, bids), (&mut self.asks, asks)] {
            for &(price, size) in rows {
                if price.coefficient() <= 0 || size == 0 || map.insert(price, size).is_some() {
                    return Err("invalid or duplicate L2 snapshot level".into());
                }
            }
        }
        self.last_applied = Some(seq);
        self.missed_through = None;
        Ok(())
    }

    pub fn update(
        &mut self,
        seq: u64,
        side: Side,
        price: Decimal,
        quantity: u64,
    ) -> Result<(), String> {
        self.update_batch(seq, &[(side, price, quantity)])
    }

    /// One packet has one consecutive sequence, even across many levels.
    /// A zero quantity removes a level. Any error invalidates all depth.
    pub fn update_batch(&mut self, seq: u64, rows: &[(Side, Decimal, u64)]) -> Result<(), String> {
        let result = self.patch(seq, rows);
        if result.is_err() {
            self.reject_packet(seq);
        }
        result
    }

    fn patch(&mut self, seq: u64, rows: &[(Side, Decimal, u64)]) -> Result<(), String> {
        if self.sequence().and_then(|s| s.checked_add(1)) != Some(seq) {
            return Err("L2 gap or stale update, fresh snapshot required".into());
        }
        if rows.len() > self.max_levels.saturating_mul(2) {
            return Err("L2 packet exceeds limit".into());
        }
        let mut seen = HashSet::new();
        for &(side, price, qty) in rows {
            if price.coefficient() <= 0 || (rows.len() > 1 && !seen.insert((side, price))) {
                return Err("invalid or duplicate L2 price".into());
            }
            let levels = match side {
                Side::Buy => &mut self.bids,
                Side::Sell => &mut self.asks,
            };
            if qty == 0 {
                levels.remove(&price).ok_or("missing L2 level to remove")?;
            } else {
                levels.insert(price, qty);
            }
        }
        if self.bids.len() + self.asks.len() > self.max_levels {
            return Err("L2 level limit exceeded".into());
        }
        self.last_applied = Some(seq);
        Ok(())
    }

    pub fn levels(&self, side: Side) -> impl Iterator<Item = (Decimal, u64)> + '_ {
        let mut levels = match side {
            Side::Buy => self.bids.iter(),
            Side::Sell => self.asks.iter(),
        };
        std::iter::from_fn(move || {
            let (&price, &size) = match side {
                Side::Buy => levels.next_back(),
                Side::Sell => levels.next(),
            }?;
            Some((price, size))
        })
    }

    pub fn signals(&self, depth: usize) -> Result<DepthSignals, String> {
        self.sequence().ok_or("L2 book requires a snapshot")?;
        DepthSignals::from_levels(self.levels(Side::Buy), self.levels(Side::Sell), depth)
    }
}

/// Native signal values, independent of analytical output and its sampling rate.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DepthSignals {
    pub best_bid: Option<(Decimal, u64)>,
    pub best_ask: Option<(Decimal, u64)>,
    pub bid_depth: i128,
    pub ask_depth: i128,
    pub imbalance: Option<Decimal>,
}

impl DepthSignals {
    /// Compute the same signals on borrowed L1/L2 snapshots as on a native
    /// book. Each input must contain validated, best-first price levels.
    /// No depth is imputed on a sparse or one-sided feed.
    pub fn from_levels(
        bids: impl IntoIterator<Item = (Decimal, u64)>,
        asks: impl IntoIterator<Item = (Decimal, u64)>,
        depth: usize,
    ) -> Result<Self, String> {
        if depth == 0 {
            return Err("depth must be positive".into());
        }
        fn summarize(
            side: impl Iterator<Item = (Decimal, u64)>,
            depth: usize,
        ) -> Result<(Option<(Decimal, u64)>, i128), String> {
            let mut rows = side.take(depth).peekable();
            let best = rows.peek().copied();
            Ok((best, sum_depth(rows)?))
        }
        let (best_bid, bid_depth) = summarize(bids.into_iter(), depth)?;
        let (best_ask, ask_depth) = summarize(asks.into_iter(), depth)?;
        let imbalance = depth_ratio((bid_depth, ask_depth))?;
        Ok(Self {
            best_bid,
            best_ask,
            bid_depth,
            ask_depth,
            imbalance,
        })
    }
}

impl Book {
    pub fn signals(&self, depth: usize) -> Result<DepthSignals, String> {
        DepthSignals::from_levels(self.quotes(Side::Buy), self.quotes(Side::Sell), depth)
    }
}
