//! Date discovery shared by replay, feature export and the history fork.
use super::history::HistoryReader;
use backteste_rs_core::{BacktestEngine, EventSource};
use backteste_rs_moex::{discover, validate_date, Session};
use std::path::{Path, PathBuf};

pub fn is_history(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("parquet"))
}

// Reader errors may already identify their source. Ledger and matcher
// errors originate outside the reader and need the same context.
pub(crate) fn source_error(label: &str, message: String) -> String {
    if message
        .strip_prefix(label)
        .is_some_and(|s| s.starts_with(": "))
    {
        message
    } else {
        format!("{label}: {message}")
    }
}

pub(crate) struct Day {
    pub date: String,
    pub path: PathBuf,
    pub member: Option<String>,
    moex: Option<Session>,
}

pub(crate) fn days(paths: &[PathBuf]) -> Result<Vec<Day>, String> {
    let mut list = Vec::new();
    let mut logs = Vec::new();
    for path in paths {
        if is_history(path) {
            let reader = HistoryReader::open(path)?;
            list.push(Day {
                date: reader.date().to_owned(),
                path: path.clone(),
                member: None,
                moex: None,
            });
        } else {
            logs.push(path.clone());
        }
    }
    if !logs.is_empty() || paths.is_empty() {
        for session in discover(&logs)? {
            list.push(Day {
                date: session.date.clone(),
                path: session.path.clone(),
                member: session.member.clone(),
                moex: Some(session),
            });
        }
    }
    list.sort_by(|a, b| a.date.cmp(&b.date));
    for pair in list.windows(2) {
        if pair[0].date == pair[1].date {
            return Err(format!(
                "duplicate session date {} in {} and {}",
                pair[0].date,
                pair[0].path.display(),
                pair[1].path.display()
            ));
        }
    }
    Ok(list)
}

impl Day {
    pub fn label(&self) -> String {
        match &self.member {
            Some(member) => format!("{}!{member}", self.path.display()),
            None => self.path.display().to_string(),
        }
    }

    pub fn select(paths: &[PathBuf], date: &str) -> Result<Self, String> {
        validate_date(date)?;
        days(paths)?
            .into_iter()
            .find(|d| d.date == date)
            .ok_or_else(|| format!("session {date} not found"))
    }

    pub fn read<T>(
        &self,
        until: Option<u64>,
        consume: impl FnOnce(&mut dyn EventSource) -> Result<T, String>,
    ) -> Result<T, String> {
        if let Some(session) = &self.moex {
            return match until {
                Some(time) => session.replay_through(time, consume),
                None => session.replay(consume),
            };
        }
        let inner = HistoryReader::open(&self.path)?;
        if inner.date() != self.date {
            return Err("history date changed after discovery".into());
        }
        let mut reader = inner.through(until);
        consume(&mut reader).map_err(|e| source_error(&self.label(), e))
    }
}

pub fn load_until(
    engine: &mut BacktestEngine,
    paths: &[PathBuf],
    date: &str,
    cutoff_micros: u64,
) -> Result<u64, String> {
    if cutoff_micros >= 86_400_000_000 {
        return Err("cutoff outside session day".into());
    }
    let day = Day::select(paths, date)?;
    let result = day.read(Some(cutoff_micros), |src| {
        engine.load_state(src).map_err(|e| format!("{e:?}"))
    });
    if result.is_err() {
        engine.invalidate();
    }
    result
}
