//! An independent timeline, never reachable through the paper execution path.
use crate::replay::Replay;
use crate::*;
use std::collections::HashSet;

/// Validate the unmodified feed separately. Its trade legs are outcomes of
/// the old market, never instructions to trade on the changed book.
struct Original {
    ledger: Replay,
    // A command can reuse an ID consumed early on the branch. A later source
    // cancellation still belongs to the old order, even at the same price.
    replaced: HashSet<(InstrumentId, Side, OrderId)>,
    skipped_cancels: u64,
}

/// Only publishes the historical state after all trade pairs at the cutoff close.
/// Each matcher owns its committed book and FIFO priority. The branch
/// reserves aggregate capacity and assigns one dense sequence across symbols.
pub struct HistoryBranch {
    live_orders: usize,
    completed_trades: usize,
    matchers: HashMap<InstrumentId, Matcher>,
    config: ReplayConfig,
    max_live_orders: usize,
    sequence: u64,
    clock: u64,
    original: Option<Original>,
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
        emit: impl FnMut(&OrderEvent) -> Result<(), String>,
    ) -> Result<Self, String> {
        Self::build(
            source,
            instruments,
            cutoff,
            config,
            max_live_orders,
            false,
            emit,
        )
    }

    /// Retain the original ledger for strict validation of later windows.
    /// Pass a prefix ending at the cutoff. The first later event must be
    /// available to the first advance, so an unbounded reader is rejected.
    pub fn load_continuing(
        prefix: &mut dyn EventSource,
        instruments: &[InstrumentConfig],
        cutoff: u64,
        config: ReplayConfig,
        max_live_orders: usize,
        emit: impl FnMut(&OrderEvent) -> Result<(), String>,
    ) -> Result<Self, String> {
        Self::build(
            prefix,
            instruments,
            cutoff,
            config,
            max_live_orders,
            true,
            emit,
        )
    }

    fn build(
        source: &mut dyn EventSource,
        instruments: &[InstrumentConfig],
        cutoff: u64,
        config: ReplayConfig,
        max_live_orders: usize,
        continuing: bool,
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
        let mut ledger = Replay::new(instruments, config.book_backend).map_err(|e| e.0)?;
        let mut matchers = HashMap::with_capacity(instruments.len());
        for id in ledger.books.keys() {
            let matcher = Matcher::with_backend(config.book_backend).map_err(|e| e.0)?;
            matchers.insert(id.clone(), matcher);
        }
        let mut sequence = 0_u64;
        let mut physical = EventSeq(0);
        while let Some(mut event) = source.next_event().map_err(|e| e.0)? {
            if event.timestamp.micros_since_midnight > cutoff {
                if continuing {
                    return Err(format!(
                        "source sequence {} past prefix cutoff",
                        event.sequence.0
                    ));
                }
                break;
            }
            let Some(matcher) = matchers.get_mut(&event.instrument) else {
                continue;
            };
            // Validate physical order before assigning dense output numbers.
            // A filtered source can start late or have arbitrarily large gaps.
            if event.sequence <= physical {
                return Err(format!(
                    "source sequence {} must increase after {}",
                    event.sequence.0, physical.0
                ));
            }
            physical = event.sequence;
            event.sequence = EventSeq(sequence.checked_add(1).ok_or("history sequence overflow")?);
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
        ledger.check_pairs("cutoff splits a trade pair")?;
        let live_orders = ledger.live_order_count();
        let completed_trades = ledger.completed_trade_count();
        let original = continuing.then(|| Original {
            ledger: ledger.into_source(physical),
            replaced: HashSet::new(),
            skipped_cancels: 0,
        });
        Ok(Self {
            live_orders,
            completed_trades,
            matchers,
            config,
            max_live_orders,
            sequence,
            clock: cutoff,
            original,
            failed: false,
        })
    }

    pub fn event_count(&self) -> u64 {
        self.sequence
    }

    pub fn skipped_cancels(&self) -> u64 {
        self.original.as_ref().map_or(0, |o| o.skipped_cancels)
    }

    /// Check the original feed only at EOF. A window may end between old
    /// trade legs, but generated trade pairs always complete in one command.
    pub fn finish(&self) -> Result<(), String> {
        self.check_ready()?;
        if let Some(original) = &self.original {
            original.ledger.check_pairs("original session")?;
        }
        Ok(())
    }

    pub fn check_ready(&self) -> Result<(), String> {
        if self.failed {
            return Err("history branch unavailable".into());
        }
        Ok(())
    }

    pub fn book(&self, id: &InstrumentId) -> Result<&Book, String> {
        self.check_ready()?;
        self.matchers
            .get(id)
            .map(Matcher::book)
            .ok_or_else(|| format!("unknown instrument {}", id.0))
    }

    /// The caller must discard staged output on any failure. A command may
    /// produce many trade legs, which stream directly to the result writer.
    pub fn submit(
        &mut self,
        command: &Command,
        emit: impl FnMut(&OrderEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        self.check_ready()?;
        self.failed = true;
        if command.micros < self.clock {
            return Err("command time precedes cutoff or previous command".into());
        }
        if self.original.is_some() && command.micros != self.clock {
            return Err("advance the source through the command time first".into());
        }
        self.execute(command, emit)?;
        if let Some(original) = &mut self.original {
            if !matches!(command.action, CommandAction::Cancel)
                && original.ledger.books[&command.instrument]
                    .remaining(command.side, command.order_id)
                    .is_some()
            {
                original.replaced.insert((
                    command.instrument.clone(),
                    command.side,
                    command.order_id,
                ));
            }
        }
        self.clock = command.micros;
        self.failed = false;
        Ok(())
    }

    /// Consume the source interval (clock, through] before any commands at
    /// the same instant. Even an empty window moves the branch clock.
    pub fn advance(
        &mut self,
        window: &mut dyn EventSource,
        through: u64,
        mut emit: impl FnMut(&OrderEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        self.check_ready()?;
        self.failed = true;
        if through < self.clock || through >= 86_400_000_000 {
            return Err("invalid or decreasing scenario time".into());
        }
        if self.original.is_none() {
            return Err("advance requires source continuation".into());
        }
        while let Some(event) = window.next_event().map_err(|e| e.0)? {
            let micros = event.timestamp.micros_since_midnight;
            if micros <= self.clock || micros > through {
                return Err(format!(
                    "source sequence {} outside replay window",
                    event.sequence.0
                ));
            }
            let seq = event.sequence.0;
            if let Some(command) = self.rematch(event)? {
                self.execute(&command, &mut emit)
                    .map_err(|e| format!("rematching source sequence {seq}: {e}"))?;
            }
        }
        self.clock = through;
        self.failed = false;
        Ok(())
    }

    fn rematch(&mut self, event: OrderEvent) -> Result<Option<Command>, String> {
        let original = self.original.as_mut().ok_or("missing original ledger")?;
        if !original.ledger.books.contains_key(&event.instrument) {
            return Ok(None);
        }
        original
            .ledger
            .apply(&event, &self.config, self.max_live_orders)
            .map_err(|e| {
                format!(
                    "original session: {}",
                    original.ledger.describe_error(&event, e)
                )
            })?;
        let side = event.side;
        let id = event.order_id;
        let replaced = !original.replaced.is_empty()
            && original.ledger.books[&event.instrument]
                .remaining(side, id)
                .is_none()
            && original
                .replaced
                .remove(&(event.instrument.clone(), side, id));
        let quantity = event.volume;
        let action = match event.action {
            OrderAction::Trade => return Ok(None),
            OrderAction::Add if event.price == Decimal::default() => {
                CommandAction::Market { quantity }
            }
            OrderAction::Add => CommandAction::Limit {
                price: event.price,
                quantity,
            },
            OrderAction::Cancel => {
                if replaced
                    || self.matchers[&event.instrument]
                        .book()
                        .remaining(side, id)
                        .is_none()
                {
                    original.skipped_cancels += 1;
                    return Ok(None);
                }
                // Matcher cancels the scenario's actual remaining volume.
                CommandAction::Cancel
            }
        };
        Ok(Some(Command {
            instrument: event.instrument,
            side,
            order_id: id,
            micros: event.timestamp.micros_since_midnight,
            action,
        }))
    }

    fn execute(
        &mut self,
        command: &Command,
        emit: impl FnMut(&OrderEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        let matcher = self
            .matchers
            .get_mut(&command.instrument)
            .ok_or_else(|| format!("unknown instrument {}", command.instrument.0))?;
        let limits = matching::Limits {
            sequence: EventSeq(self.sequence),
            allow_add: self.live_orders < self.max_live_orders,
            remaining_trades: self.config.completed_trade_pair_limit - self.completed_trades,
        };
        let before = matcher.book().order_count();
        let trades = matcher.submit_at(command, limits, emit)?;
        self.live_orders = self.live_orders - before + matcher.book().order_count();
        self.completed_trades += trades;
        self.sequence = matcher.book().sequence().0;
        Ok(())
    }
}
