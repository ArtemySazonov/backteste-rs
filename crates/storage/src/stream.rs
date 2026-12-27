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
            });
        Self::from_worker(rx, worker)
    }

    fn from_worker(
        rx: Receiver<Vec<OrderEvent>>,
        worker: std::io::Result<JoinHandle<Result<(), String>>>,
    ) -> Result<Self, String> {
        let worker = worker.map_err(|e| format!("cannot start session reader: {e}"))?;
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
#[path = "../tests/unit/stream.rs"]
mod tests;
