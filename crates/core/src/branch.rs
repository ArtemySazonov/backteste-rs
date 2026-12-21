//! An independent timeline, never reachable through the paper execution path.
use crate::replay::Replay;
use crate::*;

/// Only publishes the historical state after all trade pairs at the cutoff close.
/// The matcher tracks FIFO priority. Replay independently validates the exact
/// global sequence being written, including price, quantity and resource limits.
pub struct HistoryBranch {
    ledger: Replay,
    matchers: HashMap<InstrumentId, Matcher>,
    config: ReplayConfig,
    max_live_orders: usize,
    sequence: u64,
    cutoff: u64,
    failed: bool,
}

impl HistoryBranch {
    /// Source must be restricted to the selected day. Physical order breaks ties.
    pub fn load(
        source: &mut dyn EventSource,
        instruments: &[InstrumentConfig],
        cutoff: u64,
        config: ReplayConfig,
        max_live_orders: usize,
        mut emit: impl FnMut(&OrderEvent) -> Result<(), String>,
    ) -> Result<Self, String> {
        if instruments.is_empty()
            || cutoff >= 86_400_000_000
            || max_live_orders == 0
            || config.pending_trade_pair_limit == 0
            || config.completed_trade_pair_limit == 0
        {
            return Err("invalid instruments, cutoff or replay limits".into());
        }
        let mut ledger = Replay::new(instruments).map_err(|e| e.0)?;
        let mut matchers: HashMap<_, _> = ledger
            .books
            .keys()
            .map(|id| (id.clone(), Matcher::default()))
            .collect();
        let mut sequence = 0;
        while let Some(mut event) = source.next_event().map_err(|e| e.0)? {
            if event.timestamp.micros_since_midnight > cutoff {
                break;
            }
            let Some(matcher) = matchers.get_mut(&event.instrument) else {
                continue;
            };
            // Selected rows form a standalone, densely numbered order log.
            let physical = event.sequence;
            event.sequence = EventSeq(sequence + 1);
            ledger
                .apply(&event, &config, max_live_orders)
                .map_err(|err| {
                    format!(
                        "source sequence {}: {}",
                        physical.0,
                        ledger.describe_error(&event, err)
                    )
                })?;
            matcher.ingest(&event)?;
            emit(&event)?;
            sequence = event.sequence.0;
        }
        ledger
            .finish()
            .map_err(|e| format!("cutoff splits a trade pair: {e:?}"))?;
        Ok(Self {
            ledger,
            matchers,
            config,
            max_live_orders,
            sequence,
            cutoff,
            failed: false,
        })
    }

    pub fn event_count(&self) -> u64 {
        self.sequence
    }

    pub fn check_ready(&self) -> Result<(), String> {
        if self.failed || !self.ledger.ready() {
            return Err("history branch unavailable".into());
        }
        Ok(())
    }

    pub fn book(&self, id: &InstrumentId) -> Result<&Book, String> {
        self.check_ready()?;
        self.ledger
            .books
            .get(id)
            .ok_or_else(|| format!("unknown instrument {}", id.0))
    }

    /// The caller must discard staged output on any failure. A command may
    /// produce many trade legs, which stream directly to the result writer.
    pub fn submit(
        &mut self,
        command: &Command,
        mut emit: impl FnMut(&OrderEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.failed {
            return Err("history branch unavailable".into());
        }
        self.failed = true;
        if command.micros < self.cutoff || command.micros < self.ledger.micros {
            return Err("command time precedes cutoff or previous command".into());
        }
        let matcher = self
            .matchers
            .get_mut(&command.instrument)
            .ok_or_else(|| format!("unknown instrument {}", command.instrument.0))?;
        matcher.submit(command, &mut |mut event| {
            event.sequence = EventSeq(
                self.sequence
                    .checked_add(1)
                    .ok_or("history sequence overflow")?,
            );
            self.ledger
                .apply(&event, &self.config, self.max_live_orders)
                .map_err(|e| self.ledger.describe_error(&event, e))?;
            emit(&event)?;
            self.sequence = event.sequence.0;
            Ok(())
        })?;
        self.ledger
            .finish()
            .map_err(|err| format!("generated incomplete trade: {err:?}"))?;
        self.failed = false;
        Ok(())
    }
}
