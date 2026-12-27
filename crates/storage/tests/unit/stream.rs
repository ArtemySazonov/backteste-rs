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

#[test]
fn failed_worker_start_is_not_an_empty_session() {
    let (_tx, rx) = sync_channel(1);
    let error = std::io::Error::other("no threads available");
    let result = SessionStream::from_worker(rx, Err(error));
    assert_eq!(
        result.err().unwrap(),
        "cannot start session reader: no threads available"
    );
}

#[test]
fn reader_panic_preserves_the_error_across_windows() {
    let (tx, rx) = sync_channel(1);
    let worker = thread::spawn(move || {
        drop(tx);
        panic!("simulated decoder panic");
    });
    let mut stream = SessionStream::from_worker(rx, Ok(worker)).unwrap();
    for cutoff in [0, u64::MAX] {
        let error = stream.through(cutoff).next_event().unwrap_err();
        assert_eq!(error.0, "session reader panicked");
    }
}
