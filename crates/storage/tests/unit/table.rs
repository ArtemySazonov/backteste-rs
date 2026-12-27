use super::Cell::{Float, Text, UInt};
use super::*;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;

const DATE: &str = "20240229";

#[test]
fn incomplete_or_changed_rows_are_not_written() {
    let root = tempfile::tempdir().unwrap();
    let cases = [
        (vec![("value", Float(None))], "field type changed"),
        (vec![("different", UInt(1))], "expected column value"),
        (vec![], "missing result column"),
        (
            vec![("value", UInt(1)), ("extra", UInt(2))],
            "extra result column",
        ),
    ];
    for (fields, reason) in cases {
        let mut table = Table::new("quotes", 2);
        table.start_day(root.path(), DATE).unwrap();
        table.push(1, 0, None, [("value", UInt(0))]).unwrap();
        let error = table.push(2, 1, None, fields).unwrap_err();
        assert!(error.contains(reason), "{error}");
        assert!(!table.path.exists());
    }
}

#[test]
fn reserved_and_duplicate_column_names_fail_before_file_creation() {
    let root = tempfile::tempdir().unwrap();
    for field in ["", "date", "seq"] {
        let mut table = Table::new("custom", 1);
        table.start_day(root.path(), DATE).unwrap();
        let error = table.push(1, 0, None, [(field, UInt(1))]).unwrap_err();
        assert!(error.contains("invalid column"), "{error}");
        assert!(!table.path.exists());
    }
}

#[test]
fn oversized_text_fails_before_copying_it_into_arrow() {
    let value = "x".repeat(STRING_LIMIT + 1);
    let mut column = Column::new(Text(None));
    let error = column.append(Text(Some(&value))).unwrap_err();
    assert_eq!(error, "result string too large");
    assert_eq!(column.finish().len(), 0);
}

#[test]
fn rotation_preserves_rows_and_never_overwrites_a_part() {
    let root = tempfile::tempdir().unwrap();
    let mut table = Table::new("orders", 4);
    let row = [("quantity", UInt(1))];
    assert!(table.push(1, 0, None, row).is_err());
    table.start_day(root.path(), DATE).unwrap();
    assert!(table.start_day(root.path(), DATE).is_err());
    for seq in 1..=2 {
        table.push(seq, 0, None, row).unwrap();
        table.flush_with_limits(1, 1).unwrap();
        assert_eq!(table.part, seq);
        let path = table.path.join(format!("part-{:05}.parquet", seq - 1));
        let reader = ParquetRecordBatchReaderBuilder::try_new(File::open(path).unwrap()).unwrap();
        assert_eq!(reader.metadata().file_metadata().num_rows(), 1);
        let batch = reader.build().unwrap().next().unwrap().unwrap();
        let ids = batch
            .column(0)
            .as_any()
            .downcast_ref::<arrow_array::UInt64Array>()
            .unwrap();
        assert_eq!(ids.value(0), seq);
    }
    let next = table.path.join("part-00002.parquet");
    fs::write(&next, b"preserve").unwrap();
    table.push(3, 0, None, row).unwrap();
    assert!(table
        .finish_day()
        .unwrap_err()
        .contains("part-00002.parquet"));
    assert_eq!(fs::read(next).unwrap(), b"preserve");
}
