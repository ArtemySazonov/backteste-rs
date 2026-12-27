use super::*;
use backteste_rs_core::{BacktestConfig, BacktestEngine, InstrumentConfig, ReplayConfig};

const DATE: &str = "20240229";
const CUTOFF: u64 = 3_723_004_000;

fn add(seq: u64) -> OrderEvent {
    OrderEvent {
        sequence: EventSeq(seq),
        instrument: InstrumentId("AAA".to_owned()),
        side: Side::Buy,
        timestamp: parse_timestamp("010203004000").unwrap(),
        order_id: OrderId(seq),
        action: OrderAction::Add,
        price: "123.000000000000000001".parse().unwrap(),
        volume: 4,
        trade_id: None,
        trade_price: None,
    }
}

#[test]
fn exact_alternative_log_roundtrips_and_replays() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("day.parquet");
    let mut writer = HistoryWriter::new(&path, DATE, CUTOFF).unwrap();
    let mut bid = add(1);
    bid.timestamp = parse_timestamp("010203004").unwrap();
    writer.push(&bid, "historical").unwrap();
    let mut ask = add(2);
    ask.side = Side::Sell;
    writer.push(&ask, "generated").unwrap();
    bid.timestamp = parse_timestamp("010203004000").unwrap();
    let mut expected = vec![bid.clone(), ask.clone()];
    for (i, mut e) in [bid, ask].into_iter().enumerate() {
        e.sequence = EventSeq(3 + i as u64);
        e.timestamp = parse_timestamp("010203004001").unwrap();
        e.action = OrderAction::Trade;
        e.trade_id = Some(TradeId(u64::MAX));
        e.trade_price = Some(e.price);
        e.volume = 1;
        writer.push(&e, "rematched").unwrap();
        expected.push(e);
    }
    let cancel = OrderEvent {
        sequence: EventSeq(5),
        timestamp: parse_timestamp("235959999999").unwrap(),
        action: OrderAction::Cancel,
        volume: 3,
        ..add(1)
    };
    writer.push(&cancel, "generated").unwrap();
    expected.push(cancel);
    assert!(!path.exists());
    writer.finish().unwrap();
    let raw = ParquetRecordBatchReaderBuilder::try_new(File::open(&path).unwrap()).unwrap();
    assert!(matches!(
        raw.metadata().row_group(0).column(0).compression(),
        Compression::ZSTD(_)
    ));
    assert_eq!(raw.schema().fields(), schema().fields());
    let mut reader = HistoryReader::open(&path).unwrap();
    assert_eq!(reader.date(), DATE);
    assert_eq!(reader.cutoff_micros(), CUTOFF);
    for event in expected {
        assert_eq!(reader.next_event().unwrap(), Some(event));
    }
    assert_eq!(reader.next_event().unwrap(), None);
    let id = InstrumentId("AAA".into());
    let mut engine = BacktestEngine::new(BacktestConfig {
        instruments: vec![InstrumentConfig {
            id: id.clone(),
            price_scale: 18,
            quantity_scale: 0,
        }],
        starting_cash_rub: Decimal::default(),
        replay: ReplayConfig::default(),
        strategies: vec![],
    })
    .unwrap();
    assert_eq!(
        engine
            .run(HistoryReader::open(&path).unwrap())
            .unwrap()
            .event_count,
        5
    );
    let book = engine.snapshot(&id).unwrap();
    assert!(book.bids.is_empty());
    assert_eq!(book.asks[0].visible, 3);
}

#[test]
fn batches_preserve_source_order_and_flush_the_tail() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("large.parquet");
    let mut writer = HistoryWriter::new(&path, DATE, CUTOFF).unwrap();
    let count = BATCH_SIZE as u64 + 1;
    for i in 1..=count {
        writer.push(&add(i), "historical").unwrap();
    }
    writer.finish().unwrap();
    let mut reader = HistoryReader::open(&path).unwrap();
    for i in 1..=count {
        assert_eq!(reader.next_event().unwrap(), Some(add(i)));
    }
    assert!(reader.next_event().unwrap().is_none());
}

#[test]
fn failed_history_never_publishes_or_overwrites_a_concurrent_destination() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("error.parquet");
    assert!(HistoryWriter::new(&path, "20230229", CUTOFF).is_err());
    assert!(HistoryWriter::new(&path, DATE, DAY_MICROS).is_err());
    let mut writer = HistoryWriter::new(&path, DATE, CUTOFF).unwrap();
    writer.push(&add(1), "generated").unwrap();
    assert!(writer.push(&add(2), "historical").is_err());
    assert!(writer.finish().is_err());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    let mut writer = HistoryWriter::new(&path, DATE, CUTOFF).unwrap();
    writer.push(&add(1), "historical").unwrap();
    fs::write(&path, b"existing").unwrap();
    assert!(writer.finish().is_err());
    assert_eq!(fs::read(&path).unwrap(), b"existing");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn invalid_rows_fail_at_the_source_row_without_skipping() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("invalid.parquet");
    let session = Session::new(DATE, CUTOFF).unwrap();
    let mut columns = Columns::default();
    columns.append(&add(1), "historical").unwrap();
    columns
        .append(
            &OrderEvent {
                volume: 0,
                ..add(2)
            },
            "generated",
        )
        .unwrap();
    let mut writer = ArrowWriter::try_new(File::create(&path).unwrap(), schema(), None).unwrap();
    writer.write(&columns.batch(&session).unwrap()).unwrap();
    writer.close().unwrap();
    let mut reader = HistoryReader::open(&path).unwrap();
    assert_eq!(reader.next_event().unwrap(), Some(add(1)));
    let failure = reader.next_event().unwrap_err();
    assert!(failure.0.contains("invalid.parquet: row 2") && failure.0.contains("VOLUME"));
    assert_eq!(reader.next_event().unwrap_err(), failure);
}

#[test]
fn reject_other_parquet_schemas() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("wrong.parquet");
    let other = Arc::new(Schema::new(vec![Field::new("NO", DataType::UInt64, false)]));
    ArrowWriter::try_new(File::create(&path).unwrap(), other, None)
        .unwrap()
        .close()
        .unwrap();
    assert!(HistoryReader::open(&path).err().unwrap().contains("schema"));
}

#[path = "history/validation.rs"]
mod validation;
