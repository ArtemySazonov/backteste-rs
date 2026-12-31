//! Date discovery shared by replay, feature export and the history fork.
use super::history::HistoryReader;
use backteste_rs_core::{BacktestEngine, EventSource};
use backteste_rs_moex::{discover, validate_date, InputVersion, Session};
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

pub struct Day {
    pub date: String,
    pub path: PathBuf,
    pub member: Option<String>,
    source: Source,
}

enum Source {
    Moex(Session),
    History(InputVersion),
}

pub fn days(paths: &[PathBuf]) -> Result<Vec<Day>, String> {
    let mut list = Vec::new();
    let mut logs = Vec::new();
    for path in paths {
        if is_history(path) {
            let path = std::path::absolute(path).map_err(|e| e.to_string())?;
            let reader = HistoryReader::open(&path)?;
            list.push(Day {
                date: reader.date().to_owned(),
                path,
                member: None,
                source: Source::History(reader.version),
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
                source: Source::Moex(session),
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
        if until.is_some_and(|time| time >= 86_400_000_000) {
            return Err("cutoff outside session day".into());
        }
        match &self.source {
            Source::Moex(session) => match until {
                Some(time) => session.replay_through(time, consume),
                None => session.replay(consume),
            },
            Source::History(version) => {
                let inner = HistoryReader::open(&self.path)?;
                if inner.date() != self.date || inner.version != *version {
                    return Err(format!("{}: history changed after discovery", self.label()));
                }
                let mut reader = inner.through(until);
                let result = consume(&mut reader).map_err(|e| source_error(&self.label(), e))?;
                // Match plain and ZIP sessions. A callback may stop just before
                // EOF, but cannot skip records or swallow a sticky reader error.
                if reader.next_event().map_err(|e| e.0)?.is_some() {
                    return Err(format!("{}: session stopped before EOF", self.label()));
                }
                Ok(result)
            }
        }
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
