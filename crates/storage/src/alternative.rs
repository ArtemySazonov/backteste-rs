//! Build a self-contained replacement session without altering any source data.
use crate::{
    history::HistoryWriter,
    session::{is_history, source_error, Day},
    stream::SessionStream,
};
use backteste_rs_core::{Command, HistoryBranch, InstrumentConfig, ReplayConfig};
use std::path::{Path, PathBuf};

pub struct AlternativeHistory {
    branch: HistoryBranch,
    output: HistoryWriter,
    future: Option<SessionStream>,
    source: String,
}

#[derive(Clone, Copy, Debug)]
pub struct HistorySummary {
    pub event_count: u64,
    pub skipped_cancels: u64,
}

fn prepare(
    paths: &[PathBuf],
    date: &str,
    cutoff: u64,
    output_path: &Path,
) -> Result<(Day, HistoryWriter, &'static str), String> {
    if !is_history(output_path) {
        return Err("output_path must end in .parquet".into());
    }
    let day = Day::select(paths, date)?;
    // A prior scenario can itself contain generated orders. Never label
    // these rows as original exchange history on a second fork.
    let prefix = if is_history(&day.path) {
        "inherited"
    } else {
        "historical"
    };
    Ok((day, HistoryWriter::new(output_path, date, cutoff)?, prefix))
}

impl AlternativeHistory {
    /// Replace the source suffix entirely with explicit commands.
    pub fn new(
        paths: &[PathBuf],
        date: &str,
        cutoff_micros: u64,
        instruments: &[InstrumentConfig],
        output_path: &Path,
        config: ReplayConfig,
        max_live_orders: usize,
    ) -> Result<Self, String> {
        let (day, mut output, prefix) = prepare(paths, date, cutoff_micros, output_path)?;
        let branch = day.read(Some(cutoff_micros), |src| {
            HistoryBranch::load(
                src,
                instruments,
                cutoff_micros,
                config,
                max_live_orders,
                |event| output.push(event, prefix),
            )
        })?;
        Ok(Self {
            branch,
            output,
            future: None,
            source: day.label(),
        })
    }

    /// Interleave explicit commands with subsequent source adds and cancels.
    pub fn continuing(
        paths: &[PathBuf],
        date: &str,
        cutoff_micros: u64,
        instruments: &[InstrumentConfig],
        output_path: &Path,
        config: ReplayConfig,
        max_live_orders: usize,
    ) -> Result<Self, String> {
        let (day, mut output, prefix) = prepare(paths, date, cutoff_micros, output_path)?;
        let source = day.label();
        let mut stream = SessionStream::open(day, instruments)?;
        let branch = HistoryBranch::load_continuing(
            &mut stream.through(cutoff_micros),
            instruments,
            cutoff_micros,
            config,
            max_live_orders,
            |event| output.push(event, prefix),
        )
        .map_err(|e| source_error(&source, e))?;
        Ok(Self {
            branch,
            output,
            future: Some(stream),
            source,
        })
    }

    pub fn state(&self) -> &HistoryBranch {
        &self.branch
    }

    pub fn submit(&mut self, command: &Command) -> Result<(), String> {
        if self.future.is_some() {
            self.advance_to(command.micros)?;
        }
        self.branch
            .submit(command, |event| self.output.push(event, "generated"))
            .map_err(|e| {
                format!(
                    "{} {:?} order {}: {e}",
                    command.instrument.0, command.side, command.order_id.0
                )
            })
    }

    pub fn advance_to(&mut self, micros: u64) -> Result<(), String> {
        let stream = self
            .future
            .as_mut()
            .ok_or("advance_to requires replay_future=True")?;
        self.branch
            .advance(&mut stream.through(micros), micros, |event| {
                self.output.push(event, "rematched")
            })
            .map_err(|e| source_error(&self.source, e))
    }

    pub fn summary(&self) -> HistorySummary {
        HistorySummary {
            event_count: self.branch.event_count(),
            skipped_cancels: self.branch.skipped_cancels(),
        }
    }

    pub fn finish_with_summary(mut self) -> Result<HistorySummary, String> {
        if self.future.is_some() {
            self.advance_to(86_400_000_000 - 1)?;
        }
        self.branch
            .finish()
            .map_err(|e| source_error(&self.source, e))?;
        let summary = self.summary();
        self.output.finish()?;
        Ok(summary)
    }

    pub fn finish(self) -> Result<u64, String> {
        self.finish_with_summary().map(|s| s.event_count)
    }
}
