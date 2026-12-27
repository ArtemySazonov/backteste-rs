use super::*;

#[test]
fn rejected_rows_do_not_advance_the_origin_boundary() {
    let mut session = Session::new(DATE, CUTOFF).unwrap();
    let mut after_day = add(1);
    after_day.timestamp.micros_since_midnight = DAY_MICROS;
    let mut missing_trade = add(1);
    missing_trade.action = OrderAction::Trade;
    let mut stray_trade = add(1);
    stray_trade.trade_id = Some(TradeId(1));
    let mut empty_symbol = add(1);
    empty_symbol.instrument.0 = " ".into();
    for (event, field) in [
        (add(0), "NO"),
        (after_day, "TIME"),
        (missing_trade, "TRADENO"),
        (stray_trade, "TRADENO"),
        (empty_symbol, "SECCODE"),
    ] {
        let err = session.accept(&event, "generated").unwrap_err();
        assert!(err.contains(field), "{err}");
        assert_eq!(
            (session.seq, session.time, session.synthetic),
            (0, 0, false)
        );
    }
    session.accept(&add(1), "historical").unwrap();
    assert!(session.accept(&add(1), "generated").is_err());
    session.accept(&add(2), "historical").unwrap();
    session.accept(&add(3), "generated").unwrap();
    assert!(session.accept(&add(4), "historical").is_err());
    assert_eq!(
        (session.seq, session.time, session.synthetic),
        (3, CUTOFF, true)
    );
}

#[test]
fn an_empty_or_poisoned_writer_cannot_publish() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("day.parquet");
    let empty = HistoryWriter::new(&path, DATE, CUTOFF).unwrap();
    assert!(empty.finish().unwrap_err().contains("empty"));
    let mut writer = HistoryWriter::new(&path, DATE, CUTOFF).unwrap();
    writer.push(&add(1), "historical").unwrap();
    writer.flush().unwrap();
    writer.flush().unwrap();
    assert!(writer.push(&add(1), "historical").is_err());
    let error = writer.push(&add(2), "historical").unwrap_err();
    assert!(error.contains("failed history"));
    assert!(writer.finish().is_err());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn invalid_inputs_include_the_source_path() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("bad.parquet");
    for content in [None, Some(b"not parquet")] {
        if let Some(bytes) = content {
            fs::write(&path, bytes).unwrap();
        }
        let error = HistoryReader::open(&path).err().unwrap();
        assert!(error.contains("bad.parquet:"), "{error}");
    }
    ArrowWriter::try_new(File::create(&path).unwrap(), schema(), None)
        .unwrap()
        .close()
        .unwrap();
    let error = HistoryReader::open(&path).err().unwrap();
    assert!(error.contains("empty history"), "{error}");
}

#[test]
fn a_cutoff_before_the_first_event_is_permanent_eof() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("day.parquet");
    let mut writer = HistoryWriter::new(&path, DATE, CUTOFF).unwrap();
    writer.push(&add(1), "historical").unwrap();
    writer.finish().unwrap();
    let mut reader = HistoryReader::open(&path)
        .unwrap()
        .through(Some(CUTOFF - 1));
    assert_eq!(reader.next_event().unwrap(), None);
    assert_eq!(reader.next_event().unwrap(), None);
    assert_eq!(reader.rows, 0);
}

fn one_row() -> RecordBatch {
    let mut columns = Columns::default();
    columns.append(&add(1), "historical").unwrap();
    columns.batch(&Session::new(DATE, CUTOFF).unwrap()).unwrap()
}

#[test]
fn required_fields_are_typed_and_non_null() {
    let batch = one_row();
    let row = Row {
        batch: &batch,
        index: 0,
    };
    assert_eq!(row.number(8).unwrap_err(), "null TRADENO");
    assert_eq!(row.number(1).unwrap_err(), "invalid type for SECCODE");
    assert!(row.decimal(1).unwrap_err().contains("invalid SECCODE"));
    let mut changed = Session::new(DATE, CUTOFF + 1).unwrap();
    let error = row.decode(&mut changed, add(1).timestamp).unwrap_err();
    assert!(error.contains("cutoff_micros changed"));
}

#[test]
fn malformed_wire_values_fail_without_consuming_the_sequence() {
    let mut session = Session::new(DATE, CUTOFF).unwrap();
    let bad: [(usize, arrow_array::ArrayRef, &str); 4] = [
        (2, Arc::new(StringArray::from(vec!["?"])), "BUYSELL"),
        (3, Arc::new(StringArray::from(vec!["010203004"])), "TIME"),
        (5, Arc::new(UInt8Array::from(vec![9])), "ACTION"),
        (6, Arc::new(StringArray::from(vec!["inf"])), "PRICE"),
    ];
    for (index, column, field) in bad {
        let mut arrays = one_row().columns().to_vec();
        arrays[index] = column;
        let batch = RecordBatch::try_new(schema(), arrays).unwrap();
        let row = Row {
            batch: &batch,
            index: 0,
        };
        let error = row.decode(&mut session, add(1).timestamp).unwrap_err();
        assert!(error.contains(field), "{error}");
        assert_eq!(session.seq, 0);
    }
}

#[test]
fn corrupted_column_data_does_not_pass_for_empty_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corrupt.parquet");
    let mut writer = HistoryWriter::new(&path, DATE, CUTOFF).unwrap();
    writer.push(&add(1), "historical").unwrap();
    writer.finish().unwrap();

    // Preserve the footer so discovery reaches the actual record batch.
    let mut bytes = fs::read(&path).unwrap();
    let builder = ParquetRecordBatchReaderBuilder::try_new(File::open(&path).unwrap()).unwrap();
    let (offset, length) = builder.metadata().row_group(0).column(0).byte_range();
    let range = offset as usize..(offset + length) as usize;
    bytes[range].fill(0);
    drop(builder);
    fs::write(&path, bytes).unwrap();
    let error = HistoryReader::open(&path).err().unwrap();
    assert!(error.contains("corrupt.parquet:"), "{error}");
    assert!(!error.contains("empty history"), "{error}");
}
