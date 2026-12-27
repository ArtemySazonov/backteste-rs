//! Public Rust API, from session discovery to publication and replay.

use backteste_rs_core::{
    BacktestConfig, BacktestEngine, EventSource, InstrumentConfig, InstrumentId,
    ObservationBoundary, ReplayConfig, Side, StrategySpec,
};
use backteste_rs_storage::alternative::AlternativeHistory;
use backteste_rs_storage::history::HistoryReader;
use backteste_rs_storage::pipeline::{run_archives, ArchiveJob};
use backteste_rs_storage::session::{load_until, Day};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const DATE: &str = "20240229";
const CUTOFF: u64 = 36_000_000_000;
const LOG: &str = "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n\
                   1,AAA,S,100000000,10,1,100,2,,\n\
                   2,AAA,B,100000001,12,1,99,1,,\n";

fn source(root: &Path) -> PathBuf {
    let path = root.join(format!("OrderLog{DATE}.csv"));
    fs::write(&path, LOG).unwrap();
    path
}

fn count(source: &mut dyn EventSource) -> Result<u64, String> {
    let mut total = 0;
    while source.next_event().map_err(|e| e.0)?.is_some() {
        total += 1;
    }
    Ok(total)
}

fn instrument() -> InstrumentConfig {
    InstrumentConfig {
        id: InstrumentId("AAA".to_owned()),
        price_scale: 2,
        quantity_scale: 0,
    }
}

fn engine() -> BacktestEngine {
    BacktestEngine::new(BacktestConfig {
        instruments: vec![instrument()],
        starting_cash_rub: "1000".parse().unwrap(),
        replay: ReplayConfig {
            observation: ObservationBoundary::EachRecord,
            ..ReplayConfig::default()
        },
        strategies: vec![StrategySpec {
            kind: "once_after_events".to_owned(),
            after_events: 1,
            instrument: instrument().id,
            side: Side::Buy,
            quantity: 1,
        }],
    })
    .unwrap()
}

#[test]
fn the_summary_records_the_native_plan_and_paper_fills_preserve_market_depth() {
    let root = tempfile::tempdir().unwrap();
    let paths = [source(root.path())];
    let output = root.path().join("results");
    let mut engine = engine();
    let job = || ArchiveJob {
        paths: &paths,
        output_dir: &output,
        features: None,
        batch_size: 2,
        strategies: vec![],
    };
    let summary = run_archives(&mut engine, job(), None).unwrap();
    assert_eq!(summary.stats.event_count, 2);
    assert_eq!(summary.stats.executed, 1);
    assert_eq!(summary.metrics.unwrap().cash, "900".parse().unwrap());
    assert_eq!(
        engine.snapshot(&instrument().id).unwrap().asks[0].visible,
        2
    );
    let bytes = fs::read(output.join("summary.json")).unwrap();
    let report: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        report["config"]["strategies"],
        json!([{
            "kind": "once_after_events", "instrument": "AAA", "side": "Buy",
            "quantity": 1, "after_events": 1
        }])
    );
    let error = run_archives(&mut engine, job(), None).err().unwrap();
    assert!(error.contains("fresh engine"));
    assert_eq!(fs::read(output.join("summary.json")).unwrap(), bytes);
}

#[test]
fn inclusive_prefix_can_be_reopened_but_a_different_session_cannot_replace_it() {
    let root = tempfile::tempdir().unwrap();
    let paths = [source(root.path())];
    let output = root.path().join("prefix.parquet");
    let history = AlternativeHistory::new(
        &paths,
        DATE,
        CUTOFF,
        &[instrument()],
        &output,
        ReplayConfig::default(),
        8,
    )
    .unwrap();
    assert_eq!(history.finish().unwrap(), 1);
    let mut replay = HistoryReader::open(&output).unwrap();
    assert_eq!(replay.next_event().unwrap().unwrap().sequence.0, 1);
    assert_eq!(replay.next_event().unwrap(), None);
    drop(replay);
    let selected = Day::select(std::slice::from_ref(&output), DATE).unwrap();
    let original = Day::select(&paths, DATE).unwrap();
    assert_eq!(original.read(None, count).unwrap(), 2);
    assert_eq!(original.read(Some(CUTOFF), count).unwrap(), 1);
    assert_eq!(selected.read(None, count).unwrap(), 1);
    assert_eq!(selected.read(Some(CUTOFF - 1), count).unwrap(), 0);
    let tomorrow = "20240301";
    let day = Day::select(std::slice::from_ref(&output), tomorrow);
    assert!(day.err().unwrap().contains("not found"));
    let other_path = root.path().join("OrderLog20240301.csv");
    fs::write(&other_path, LOG).unwrap();
    fs::remove_file(&output).unwrap();
    AlternativeHistory::new(
        &[other_path],
        tomorrow,
        CUTOFF,
        &[instrument()],
        &output,
        ReplayConfig::default(),
        8,
    )
    .unwrap()
    .finish()
    .unwrap();
    let error = selected.read(None, count).unwrap_err();
    assert!(error.contains("date changed after discovery"));
    let mut engine = engine();
    assert!(load_until(&mut engine, &paths, DATE, 86_400_000_000).is_err());
    assert_eq!(load_until(&mut engine, &paths, DATE, CUTOFF).unwrap(), 1);
    assert_eq!(fs::read_to_string(&paths[0]).unwrap(), LOG);
}

#[test]
fn a_bad_prefix_cannot_be_published_as_a_continuing_history() {
    let root = tempfile::tempdir().unwrap();
    let paths = [source(root.path())];
    fs::write(&paths[0], "invalid header\n").unwrap();
    let output = root.path().join("fork.parquet");
    let error = AlternativeHistory::continuing(
        &paths,
        DATE,
        CUTOFF,
        &[instrument()],
        &output,
        ReplayConfig::default(),
        8,
    )
    .err()
    .unwrap();
    assert!(error.contains("OrderLog20240229.csv"), "{error}");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(&paths[0]).unwrap(), "invalid header\n");
}

#[test]
fn continuing_replay_and_state_loading_fail_closed_on_late_corruption() {
    let root = tempfile::tempdir().unwrap();
    let paths = [source(root.path())];
    let output = root.path().join("fork.parquet");
    let history = AlternativeHistory::continuing(
        &paths,
        DATE,
        CUTOFF,
        &[instrument()],
        &output,
        ReplayConfig::default(),
        8,
    )
    .unwrap();
    assert_eq!(history.finish().unwrap(), 2);

    let invalid = format!("{LOG}3,AAA,S,100000002,10,0,100,3,,\n");
    fs::write(&paths[0], invalid).unwrap();
    let mut engine = engine();
    let error = load_until(&mut engine, &paths, DATE, CUTOFF + 2000).unwrap_err();
    assert!(
        error.contains("Overfill") && error.contains("remaining 2"),
        "{error}"
    );
    assert!(engine.snapshot(&instrument().id).is_none());
    let saved = fs::read(&output).unwrap();
    let second = root.path().join("corrupt.parquet");
    let history = AlternativeHistory::continuing(
        &paths,
        DATE,
        CUTOFF,
        &[instrument()],
        &second,
        ReplayConfig::default(),
        8,
    )
    .unwrap();
    assert!(history.finish().unwrap_err().contains("Overfill"));
    assert!(!second.exists());
    assert_eq!(fs::read(output).unwrap(), saved);
}
