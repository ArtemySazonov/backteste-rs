//! Build a self-contained replacement session without altering any source data.
use crate::{
    history::HistoryWriter,
    session::{is_history, Day},
};
use backteste_rs_core::{Command, HistoryBranch, InstrumentConfig, ReplayConfig};
use std::path::{Path, PathBuf};

pub struct AlternativeHistory {
    branch: HistoryBranch,
    output: HistoryWriter,
}

impl AlternativeHistory {
    pub fn new(
        paths: &[PathBuf],
        date: &str,
        cutoff_micros: u64,
        instruments: &[InstrumentConfig],
        output_path: &Path,
        config: ReplayConfig,
        max_live_orders: usize,
    ) -> Result<Self, String> {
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
        let mut output = HistoryWriter::new(output_path, date, cutoff_micros)?;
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
        Ok(Self { branch, output })
    }

    pub fn state(&self) -> &HistoryBranch {
        &self.branch
    }

    pub fn submit(&mut self, command: &Command) -> Result<(), String> {
        self.branch
            .submit(command, |event| self.output.push(event, "generated"))
            .map_err(|e| {
                format!(
                    "{} {:?} order {}: {e}",
                    command.instrument.0, command.side, command.order_id.0
                )
            })
    }

    pub fn finish(self) -> Result<u64, String> {
        self.branch.check_ready()?;
        self.output.finish()?;
        Ok(self.branch.event_count())
    }
}
