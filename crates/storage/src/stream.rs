//! Keep the borrowed ZIP member (or Parquet reader) open across interactive
//! calls without collecting a day in memory or reopening it for each command.
use crate::session::Day;
use backteste_rs_core::{EventSource, FeedError, InstrumentConfig, OrderEvent};
use std::collections::HashSet;
use std::sync::mpsc::{sync_channel, Receiver};
use std::thread::{self, JoinHandle};

const BATCH_SIZE: usize = 1024;

pub(crate) struct SessionStream {
    batches: Option<Receiver<Vec<OrderEvent>>>,
    worker: Option<JoinHandle<Result<(), String>>>,
    current: std::vec::IntoIter<OrderEvent>,
    status: Result<(), FeedError>,
}

impl SessionStream {
    pub(crate) fn open(day: Day, instruments: &[InstrumentConfig]) -> Result<Self, String> {
        let selected: HashSet<_> = instruments.iter().map(|i| i.id.clone()).collect();
        let (tx, rx) = sync_channel(2);
        let worker = thread::Builder::new()
            .name("session-reader".into())
            .spawn(move || {
                let mut batch = Vec::new();
                let result = day.read(None, |source| {
                    let mut rows = 0;
                    while let Some(event) = source.next_event().map_err(|e| e.0)? {
                        if selected.contains(&event.instrument) {
                            batch.push(event);
                        }
                        rows += 1;
                        // Count physical rows so an abort also stops the reader
                        // promptly during stretches of unselected instruments.
                        if rows == BATCH_SIZE {
                            tx.send(std::mem::take(&mut batch))
                                .map_err(|_| "session reader cancelled")?;
                            rows = 0;
                        }
                    }
                    Ok(())
                });
                // Preserve the valid rows preceding any later parse error.
                if !batch.is_empty() {
                    let _ = tx.send(batch);
                }
                result
            })
            .map_err(|e| format!("cannot start session reader: {e}"))?;
        Ok(Self {
            batches: Some(rx),
            worker: Some(worker),
            current: Default::default(),
            status: Ok(()),
        })
    }

    /// A window consumes only rows up to and including the given time. The
    /// first later row stays in the current batch for the next window.
    pub(crate) fn through(&mut self, inclusive_micros: u64) -> impl EventSource + '_ {
        Window {
            stream: self,
            inclusive_micros,
        }
    }

    fn stop(&mut self) {
        // Disconnect before joining, since the producer can be blocked on send.
        drop(self.batches.take());
        if let Some(worker) = self.worker.take() {
            // Only a successful Day::read (including ZIP integrity checks)
            // authorizes EOF. Disconnection alone could also mean a panic.
            self.status = worker
                .join()
                .unwrap_or_else(|_| Err("session reader panicked".into()))
                .map_err(FeedError);
        }
    }
}

impl Drop for SessionStream {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Window<'a> {
    stream: &'a mut SessionStream,
    inclusive_micros: u64,
}

impl EventSource for Window<'_> {
    fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError> {
        let stream = &mut self.stream;
        loop {
            if let Some(next) = stream.current.as_slice().first() {
                return if next.timestamp.micros_since_midnight <= self.inclusive_micros {
                    Ok(stream.current.next())
                } else {
                    Ok(None)
                };
            }
            let Some(rx) = &stream.batches else {
                return stream.status.clone().map(|()| None);
            };
            match rx.recv() {
                Ok(batch) => stream.current = batch.into_iter(),
                Err(_) => stream.stop(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use backteste_rs_core::InstrumentId;
    use std::fmt::Write;

    fn session(rows: &str) -> (tempfile::TempDir, SessionStream) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("OrderLog20240229.csv");
        let header = "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n";
        std::fs::write(&path, format!("{header}{rows}")).unwrap();
        let day = Day::select(&[path], "20240229").unwrap();
        let instrument = InstrumentConfig {
            id: InstrumentId("AAA".to_owned()),
            price_scale: 2,
            quantity_scale: 0,
        };
        (dir, SessionStream::open(day, &[instrument]).unwrap())
    }

    #[test]
    fn adjacent_windows_preserve_ties_across_batches_and_skip_empty_batches() {
        let mut rows = String::new();
        for i in 1..=2 * BATCH_SIZE + 2 {
            let symbol = if i < 2 * BATCH_SIZE { "BBB" } else { "AAA" };
            let ms = if i == 2 * BATCH_SIZE + 2 { 2 } else { 1 };
            writeln!(rows, "{i},{symbol},B,00000000{ms},{i},1,1,1,,").unwrap();
        }
        let (_dir, mut stream) = session(&rows);
        assert_eq!(stream.through(999).next_event().unwrap(), None);
        for seq in [2 * BATCH_SIZE, 2 * BATCH_SIZE + 1] {
            let event = stream.through(1000).next_event().unwrap().unwrap();
            assert_eq!(event.sequence.0, seq as u64);
        }
        assert_eq!(stream.through(1000).next_event().unwrap(), None);
        assert!(stream.through(2000).next_event().unwrap().is_some());
        assert_eq!(stream.through(u64::MAX).next_event().unwrap(), None);
        assert_eq!(stream.through(u64::MAX).next_event().unwrap(), None);
    }

    #[test]
    fn failure_after_partial_batch_is_sticky() {
        let (_dir, mut stream) = session("1,AAA,B,000000001,1,1,1,1,,\nbroken\n");
        assert!(stream.through(1000).next_event().unwrap().is_some());
        let error = stream.through(u64::MAX).next_event().unwrap_err();
        assert!(
            error.0.contains("OrderLog20240229.csv: line 3"),
            "{error:?}"
        );
        assert_eq!(stream.through(u64::MAX).next_event().unwrap_err(), error);
    }

    #[test]
    fn abort_with_backpressure_joins_reader() {
        let rows = "1,AAA,B,000000001,1,1,1,1,,\n".repeat(8 * BATCH_SIZE);
        let (_dir, mut stream) = session(&rows);
        assert_eq!(stream.through(0).next_event().unwrap(), None);
        drop(stream);
    }
}
