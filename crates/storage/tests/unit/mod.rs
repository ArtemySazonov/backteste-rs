use super::*;
use arrow_array::{Array, StringArray, UInt64Array};
use backteste_rs_core::Fill;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::basic::Compression;
use serde_json::json;

fn read(destination: &Path, table: &str, date: &str) -> RecordBatch {
    let path = destination.join(format!("{table}/date={date}/part-00000.parquet"));
    let file = fs::File::open(path).unwrap();
    let reader = ParquetRecordBatchReaderBuilder::try_new(file).unwrap();
    assert!(matches!(
        reader.metadata().row_group(0).column(0).compression(),
        Compression::ZSTD(_)
    ));
    reader.build().unwrap().next().unwrap().unwrap()
}

fn feature(value: Option<f64>) -> FeatureRow {
    FeatureRow {
        values: vec![("spread", value)],
    }
}

fn strings<'a>(batch: &'a RecordBatch, name: &str) -> &'a StringArray {
    batch
        .column_by_name(name)
        .unwrap()
        .as_any()
        .downcast_ref()
        .unwrap()
}

#[test]
fn features_flush_at_batch_and_day_boundaries_before_publication() {
    let root = tempfile::tempdir().unwrap();
    let dest = root.path().join("run");
    let mut calls = Vec::new();
    let mut transform = |batch: RecordBatch| {
        calls.push(batch.num_rows());
        Ok(batch)
    };
    let mut out = Output::new(&dest, 2, Some(&mut transform)).unwrap();
    let symbol = InstrumentId("MOEX".into());
    out.start_day("20240201").unwrap();
    for seq in 1..=3 {
        out.feature(seq, seq * 100, &symbol, feature(Some(0.5)))
            .unwrap();
    }
    out.start_day("20240202").unwrap();
    out.feature(4, 0, &symbol, feature(None)).unwrap();
    assert!(!dest.exists());
    out.finish(json!({"event_count":4})).unwrap();
    assert_eq!(calls, [2, 1, 1]);
    let first = read(&dest, "features", "20240201");
    assert_eq!(first.num_rows(), 3);
    assert_eq!(strings(&first, "instrument").value(2), "MOEX");
    let last = read(&dest, "features", "20240202");
    assert_eq!(last.num_rows(), 1);
    assert!(last.column_by_name("spread").unwrap().is_null(0));
    assert_eq!(strings(&last, "session_date").value(0), "20240202");
    let summary: serde_json::Value =
        serde_json::from_slice(&fs::read(dest.join("summary.json")).unwrap()).unwrap();
    assert_eq!(summary["event_count"], 4);
    assert!(!dest.join("orders").exists());
    assert!(Output::new(&dest, 1, None).is_err());
}

#[test]
fn exact_amounts_order_join_and_rejections() {
    let root = tempfile::tempdir().unwrap();
    let dest = root.path().join("run");
    let mut out = Output::new(&dest, 1, None).unwrap();
    let order = MarketOrder {
        instrument: InstrumentId("AAA".into()),
        side: Side::Buy,
        quantity: 8,
    };
    let price: Decimal = "100.1234567890123456789".parse().unwrap();
    let zero = Decimal::default();
    let report = ExecutionReport {
        fills: vec![Fill {
            price,
            quantity: 5,
            fee: zero,
            impact: zero,
        }],
        fees: zero,
        impact_proxy: zero,
        vwap: Some(price),
        remainder: 3,
    };
    out.start_day("20240202").unwrap();
    out.execution(1, 10, &order, None, Err(&ExecutionError::InsufficientCash))
        .unwrap();
    out.execution(1, 10, &order, Some(price), Ok(&report))
        .unwrap();
    out.position(1, 10, &order.instrument, 5, Some(price))
        .unwrap();
    out.equity(
        1,
        10,
        &Metrics {
            cash: price,
            ..Default::default()
        },
    )
    .unwrap();
    out.finish(json!({})).unwrap();
    let orders = read(&dest, "orders", "20240202");
    let fills = read(&dest, "fills", "20240202");
    let positions = read(&dest, "positions", "20240202");
    let equity = read(&dest, "equity", "20240202");
    assert_eq!(orders.num_rows(), 2);
    assert_eq!(strings(&orders, "rejection").value(0), "InsufficientCash");
    assert!(strings(&orders, "rejection").is_null(1));
    assert_eq!(strings(&orders, "limit_price").value(1), price.to_string());
    assert_eq!(strings(&fills, "price").value(0), price.to_string());
    assert_eq!(
        strings(&positions, "average_cost").value(0),
        price.to_string()
    );
    assert_eq!(strings(&equity, "cash").value(0), price.to_string());
    let order_id = |batch: &RecordBatch, index| {
        batch
            .column_by_name("order_id")
            .unwrap()
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap()
            .value(index)
    };
    assert_eq!(order_id(&fills, 0), order_id(&orders, 1));
    assert_ne!(order_id(&orders, 1), order_id(&orders, 0));
}

#[test]
fn dropped_runs_and_publish_conflicts_preserve_destination() {
    let root = tempfile::tempdir().unwrap();
    let dest = root.path().join("run");
    let mut out = Output::new(&dest, 1, None).unwrap();
    out.start_day("20240202").unwrap();
    out.feature(1, 1, &InstrumentId("AAA".into()), feature(None))
        .unwrap();
    drop(out);
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    let out = Output::new(&dest, 1, None).unwrap();
    fs::create_dir(&dest).unwrap();
    assert!(out.finish(json!({})).is_err());
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn transform_failure_or_wrong_length_prevents_publish() {
    let root = tempfile::tempdir().unwrap();
    let dest = root.path().join("run");
    for err in [false, true] {
        let mut transform = |batch: RecordBatch| {
            if err {
                Err("callback failed".into())
            } else {
                Ok(batch.slice(0, 0))
            }
        };
        let mut out = Output::new(&dest, 1, Some(&mut transform)).unwrap();
        out.start_day("20240202").unwrap();
        assert!(out
            .feature(1, 1, &InstrumentId("AAA".into()), feature(None))
            .is_err());
        assert!(out.finish(json!({})).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
}

#[test]
fn transformed_schema_must_stay_stable_across_dates() {
    let root = tempfile::tempdir().unwrap();
    let dest = root.path().join("run");
    let mut second = false;
    let mut transform = |batch: RecordBatch| {
        if second {
            let mut fields = batch.schema().fields().to_vec();
            fields.push(std::sync::Arc::new(arrow_schema::Field::new(
                "extra",
                arrow_schema::DataType::UInt64,
                false,
            )));
            let mut columns = batch.columns().to_vec();
            columns.push(std::sync::Arc::new(UInt64Array::from(vec![99])));
            RecordBatch::try_new(
                std::sync::Arc::new(arrow_schema::Schema::new(fields)),
                columns,
            )
            .map_err(error)
        } else {
            second = true;
            Ok(batch)
        }
    };
    let mut out = Output::new(&dest, 8, Some(&mut transform)).unwrap();
    for date in ["20240101", "20240102"] {
        out.start_day(date).unwrap();
        out.feature(1, 1, &InstrumentId("AAA".into()), feature(None))
            .unwrap();
    }
    assert!(out
        .finish(json!({}))
        .unwrap_err()
        .contains("schema changed"));
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn bad_output_configuration_never_leaves_a_stage() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("run");
    for batch in [0, 1_048_577] {
        assert!(Output::new(&path, batch, None).is_err());
    }
    for date in ["2024011", "2024/101"] {
        let mut output = Output::new(&path, 1, None).unwrap();
        assert!(output.start_day(date).unwrap_err().contains("YYYYMMDD"));
        assert!(output.finish(json!({})).is_err());
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    fs::write(&path, b"preserve").unwrap();
    assert!(Output::new(&path.join("invalid"), 1, None).is_err());
    assert_eq!(fs::read(path).unwrap(), b"preserve");
}

#[test]
fn an_execution_before_the_first_session_poisons_the_whole_run() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("run");
    let mut output = Output::new(&path, 2, None).unwrap();
    let order = MarketOrder {
        instrument: InstrumentId("AAA".into()),
        side: Side::Buy,
        quantity: 1,
    };
    let err = output
        .execution(1, 0, &order, None, Err(&ExecutionError::InsufficientCash))
        .unwrap_err();
    assert!(err.contains("session has not started"));
    assert!(output.start_day("20240201").is_err());
    assert!(output.finish(json!({})).is_err());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn quote_only_orders_export_just_the_request_volume_and_vwap() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("quotes");
    let mut output = Output::new(&path, 1, None).unwrap();
    output.quote_only = true;
    output.start_day("20240201").unwrap();
    let order = MarketOrder {
        instrument: InstrumentId("AAA".into()),
        side: Side::Sell,
        quantity: 3,
    };
    let price = "10.1".parse().unwrap();
    let report = ExecutionReport {
        fills: vec![Fill {
            price,
            quantity: 2,
            fee: Decimal::default(),
            impact: Decimal::default(),
        }],
        vwap: Some(price),
        remainder: 1,
        fees: Decimal::default(),
        impact_proxy: Decimal::default(),
    };
    output.execution(1, 1, &order, None, Ok(&report)).unwrap();
    output.finish(json!({})).unwrap();
    let rows = read(&path, "orders", "20240201");
    assert_eq!(strings(&rows, "side").value(0), "sell");
    assert_eq!(strings(&rows, "vwap").value(0), "10.1");
    let volumes = rows
        .column_by_name("executed_volume")
        .unwrap()
        .as_any()
        .downcast_ref::<UInt64Array>()
        .unwrap();
    assert_eq!(volumes.value(0), 2);
    assert!(rows.column_by_name("fees").is_none());
    assert!(!path.join("fills").exists());
}
