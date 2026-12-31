//! A single replayable alternative day. Keep one canonical MOEX representation
//! for historical rows and synthetic rows, with provenance attached to each.
use std::fmt::Write;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arrow_array::builder::{StringBuilder, UInt64Builder, UInt8Builder};
use arrow_array::{Array, RecordBatch, StringArray, UInt64Array, UInt8Array};
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use backteste_rs_core::{
    Decimal, EventSeq, EventSource, FeedError, InstrumentId, OrderAction, OrderEvent, OrderId,
    Side, TradeId,
};
use backteste_rs_moex::{parse_timestamp, validate_date, InputVersion};
use parquet::arrow::arrow_reader::{ParquetRecordBatchReader, ParquetRecordBatchReaderBuilder};
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use tempfile::NamedTempFile;

use super::{check_destination, error, prepare_parent, publication::sync_published_file};

const BATCH_SIZE: usize = 8192;
const DAY_MICROS: u64 = 86_400_000_000;

fn schema() -> SchemaRef {
    use DataType::{UInt64, UInt8, Utf8};
    Arc::new(Schema::new(vec![
        Field::new("NO", UInt64, false),
        Field::new("SECCODE", Utf8, false),
        Field::new("BUYSELL", Utf8, false),
        Field::new("TIME", Utf8, false),
        Field::new("ORDERNO", UInt64, false),
        Field::new("ACTION", UInt8, false),
        Field::new("PRICE", Utf8, false),
        Field::new("VOLUME", UInt64, false),
        Field::new("TRADENO", UInt64, true),
        Field::new("TRADEPRICE", Utf8, true),
        Field::new("session_date", Utf8, false),
        Field::new("cutoff_micros", UInt64, false),
        Field::new("origin", Utf8, false),
    ]))
}

struct Session {
    date: String,
    cutoff: u64,
    seq: u64,
    time: u64,
    synthetic: bool,
    pair: Option<(InstrumentId, TradeId, bool)>,
}

impl Session {
    fn new(date: &str, cutoff: u64) -> Result<Self, String> {
        validate_date(date)?;
        if cutoff >= DAY_MICROS {
            return Err("cutoff_micros outside session day".into());
        }
        Ok(Self {
            date: date.to_owned(),
            cutoff,
            seq: 0,
            time: 0,
            synthetic: false,
            pair: None,
        })
    }

    // Unlike exchange NO or the sequence of a filtered stream, every
    // alternative-history row is renumbered consecutively starting at one.
    fn position(&mut self, seq: u64, time: u64) -> Result<(), String> {
        let expected = self.seq.checked_add(1).ok_or("history NO overflow")?;
        if seq != expected {
            return Err(format!(
                "nonconsecutive NO: expected {expected}, found {seq}"
            ));
        }
        if time < self.time || time >= DAY_MICROS {
            return Err("TIME outside day or decreasing".into());
        }
        self.seq = seq;
        self.time = time;
        Ok(())
    }

    fn finish(&self) -> Result<(), String> {
        if let Some((_, id, _)) = &self.pair {
            return Err(format!("incomplete synthetic trade {}", id.0));
        }
        Ok(())
    }

    /// Validate the same contract on write and read, including the boundary
    /// between the historical prefix and generated records at the same time.
    fn accept(&mut self, e: &OrderEvent, origin: &str) -> Result<(), String> {
        let t = e.timestamp.micros_since_midnight;
        self.position(e.sequence.0, t)?;
        match origin {
            "historical" | "inherited" if t <= self.cutoff && !self.synthetic => {}
            "generated" | "rematched" if t >= self.cutoff => self.synthetic = true,
            _ => {
                return Err(format!(
                    "invalid origin {origin:?} at {t} for cutoff {}",
                    self.cutoff
                ))
            }
        }
        if e.instrument.0.trim().is_empty() || e.instrument.0.len() > 65536 {
            return Err("invalid SECCODE".into());
        }
        if e.price.coefficient() < 0 || e.volume == 0 {
            return Err("PRICE must be nonnegative and VOLUME positive".into());
        }
        match (e.action, e.trade_id, e.trade_price) {
            (OrderAction::Trade, Some(_), Some(p)) if p.coefficient() > 0 => {}
            (OrderAction::Add | OrderAction::Cancel, None, None) => {}
            _ => return Err("TRADENO and positive TRADEPRICE required only for trades".into()),
        }
        // The matcher emits adjacent maker/taker rows, even across a
        // Parquet batch boundary. Historical prefixes can interleave legs.
        if let Some((symbol, id, generated)) = self.pair.take() {
            if symbol != e.instrument
                || Some(id) != e.trade_id
                || generated != (origin == "generated")
            {
                return Err(format!(
                    "inconsistent origin or missing leg for synthetic trade {}",
                    id.0
                ));
            }
        } else if self.synthetic {
            if let Some(id) = e.trade_id {
                self.pair = Some((e.instrument.clone(), id, origin == "generated"));
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Columns {
    no: UInt64Builder,
    symbol: StringBuilder,
    side: StringBuilder,
    time: StringBuilder,
    order: UInt64Builder,
    action: UInt8Builder,
    price: StringBuilder,
    volume: UInt64Builder,
    trade: UInt64Builder,
    trade_price: StringBuilder,
    origin: StringBuilder,
}

impl Columns {
    fn append(&mut self, e: &OrderEvent, origin: &str) -> Result<(), String> {
        self.no.append_value(e.sequence.0);
        self.symbol.append_value(&e.instrument.0);
        self.side.append_value(match e.side {
            Side::Buy => "B",
            Side::Sell => "S",
        });
        // MOEX's historical millisecond representation is normalized to 12 digits.
        let t = e.timestamp.micros_since_midnight;
        let s = t / 1_000_000;
        write!(
            self.time,
            "{:02}{:02}{:02}{:06}",
            s / 3600,
            s / 60 % 60,
            s % 60,
            t % 1_000_000
        )
        .map_err(error)?;
        self.time.append_value("");
        self.order.append_value(e.order_id.0);
        self.action.append_value(match e.action {
            OrderAction::Add => 1,
            OrderAction::Cancel => 0,
            OrderAction::Trade => 2,
        });
        write!(self.price, "{}", e.price).map_err(error)?;
        self.price.append_value("");
        self.volume.append_value(e.volume);
        self.trade.append_option(e.trade_id.map(|t| t.0));
        if let Some(price) = e.trade_price {
            write!(self.trade_price, "{price}").map_err(error)?;
            self.trade_price.append_value("");
        } else {
            self.trade_price.append_null();
        }
        self.origin.append_value(origin);
        Ok(())
    }

    fn batch(&mut self, session: &Session) -> Result<RecordBatch, String> {
        let len = self.no.values_slice().len();
        let dates = StringArray::from_iter_values(std::iter::repeat_n(session.date.as_str(), len));
        let cutoffs = UInt64Array::from(vec![session.cutoff; len]);
        RecordBatch::try_new(
            schema(),
            vec![
                Arc::new(self.no.finish()),
                Arc::new(self.symbol.finish()),
                Arc::new(self.side.finish()),
                Arc::new(self.time.finish()),
                Arc::new(self.order.finish()),
                Arc::new(self.action.finish()),
                Arc::new(self.price.finish()),
                Arc::new(self.volume.finish()),
                Arc::new(self.trade.finish()),
                Arc::new(self.trade_price.finish()),
                Arc::new(dates),
                Arc::new(cutoffs),
                Arc::new(self.origin.finish()),
            ],
        )
        .map_err(error)
    }
}

/// Stage in the destination's directory and publish only a complete file.
pub struct HistoryWriter {
    destination: PathBuf,
    writer: ArrowWriter<NamedTempFile>,
    session: Session,
    columns: Columns,
    failed: bool,
}

impl HistoryWriter {
    pub fn new(path: &Path, date: &str, cutoff_micros: u64) -> Result<Self, String> {
        let session = Session::new(date, cutoff_micros)?;
        let destination = std::path::absolute(path).map_err(error)?;
        check_destination(&destination)?;
        let parent = destination
            .parent()
            .ok_or("missing history output parent")?;
        prepare_parent(parent).map_err(error)?;
        let stage = tempfile::Builder::new()
            .prefix(".history-")
            .tempfile_in(parent)
            .map_err(error)?;
        let props = WriterProperties::builder()
            .set_compression(Compression::ZSTD(Default::default()))
            .set_max_row_group_row_count(Some(65_536))
            .set_max_row_group_bytes(Some(32 * 1024 * 1024))
            .build();
        let writer = ArrowWriter::try_new(stage, schema(), Some(props)).map_err(error)?;
        Ok(Self {
            destination,
            session,
            writer,
            columns: Columns::default(),
            failed: false,
        })
    }

    pub fn push(&mut self, event: &OrderEvent, origin: &str) -> Result<(), String> {
        if self.failed {
            return Err("cannot continue failed history".into());
        }
        self.failed = true;
        self.session.accept(event, origin)?;
        self.columns.append(event, origin)?;
        if self.columns.no.values_slice().len() >= BATCH_SIZE
            || self.columns.symbol.values_slice().len() >= 16 * 1024 * 1024
        {
            self.flush()?;
        }
        self.failed = false;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), String> {
        if !self.columns.no.values_slice().is_empty() {
            self.writer
                .write(&self.columns.batch(&self.session)?)
                .map_err(error)?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<(), String> {
        if self.failed {
            return Err("cannot publish failed history".into());
        }
        self.session.finish()?;
        if self.session.seq == 0 {
            return Err("cannot publish empty history".into());
        }
        self.flush()?;
        let file = self.writer.into_inner().map_err(error)?;
        file.as_file().sync_all().map_err(error)?;
        file.persist_noclobber(&self.destination).map_err(error)?;
        sync_published_file(&self.destination).map_err(error)
    }
}

struct Row<'a> {
    batch: &'a RecordBatch,
    index: usize,
}

impl<'a> Row<'a> {
    fn required<T: Array + 'static>(&self, column: usize) -> Result<&'a T, String> {
        let field = self.batch.schema_ref().field(column);
        let array = self.batch.column(column);
        if array.is_null(self.index) {
            return Err(format!("null {}", field.name()));
        }
        array
            .as_any()
            .downcast_ref()
            .ok_or_else(|| format!("invalid type for {}", field.name()))
    }

    fn text(&self, column: usize) -> Result<&'a str, String> {
        Ok(self.required::<StringArray>(column)?.value(self.index))
    }

    fn number(&self, column: usize) -> Result<u64, String> {
        Ok(self.required::<UInt64Array>(column)?.value(self.index))
    }

    fn decimal(&self, column: usize) -> Result<Decimal, String> {
        self.text(column)?.parse().map_err(|e| {
            format!(
                "invalid {}: {e}",
                self.batch.schema_ref().field(column).name()
            )
        })
    }

    // Session identity and the canonical clock apply even to a discarded suffix.
    fn timestamp(&self, session: &Session) -> Result<backteste_rs_core::Timestamp, String> {
        if self.text(10)? != session.date || self.number(11)? != session.cutoff {
            return Err("session_date or cutoff_micros changed within history".into());
        }
        let raw = self.text(3)?;
        if raw.len() != 12 {
            return Err("TIME must be HHMMSSffffff".into());
        }
        parse_timestamp(raw)
    }

    fn decode(
        &self,
        session: &mut Session,
        timestamp: backteste_rs_core::Timestamp,
    ) -> Result<OrderEvent, String> {
        let event = OrderEvent {
            sequence: EventSeq(self.number(0)?),
            instrument: InstrumentId(self.text(1)?.to_owned()),
            side: match self.text(2)? {
                "B" => Side::Buy,
                "S" => Side::Sell,
                other => return Err(format!("invalid BUYSELL {other:?}")),
            },
            timestamp,
            order_id: OrderId(self.number(4)?),
            action: match self.required::<UInt8Array>(5)?.value(self.index) {
                0 => OrderAction::Cancel,
                1 => OrderAction::Add,
                2 => OrderAction::Trade,
                other => return Err(format!("invalid ACTION {other}")),
            },
            price: self.decimal(6)?,
            volume: self.number(7)?,
            trade_id: if self.batch.column(8).is_null(self.index) {
                None
            } else {
                Some(TradeId(self.number(8)?))
            },
            trade_price: if self.batch.column(9).is_null(self.index) {
                None
            } else {
                Some(self.decimal(9)?)
            },
        };
        session.accept(&event, self.text(12)?)?;
        Ok(event)
    }
}

/// A bounded, single-session source. Order lifetimes and trade pairing are
/// validated by the same core replay code used for ordinary MOEX logs.
pub struct HistoryReader {
    path: PathBuf,
    pub(crate) version: InputVersion,
    reader: ParquetRecordBatchReader,
    batch: RecordBatch,
    index: usize,
    rows: u64,
    session: Session,
    failed: Option<FeedError>,
    until: Option<u64>,
    ended: bool,
}

impl HistoryReader {
    pub fn open(path: &Path) -> Result<Self, String> {
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        Self::read_header(&path).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn read_header(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let version = InputVersion::from_file(&file)?;
        let builder = ParquetRecordBatchReaderBuilder::try_new(file).map_err(|e| e.to_string())?;
        let expected = schema();
        let fields = builder.schema().fields();
        if fields.len() != expected.fields().len()
            || fields
                .iter()
                .zip(expected.fields())
                .any(|(a, b)| a.name() != b.name() || a.data_type() != b.data_type())
        {
            return Err("expected MOEX alternative history Parquet schema".into());
        }
        let mut reader = builder
            .with_batch_size(BATCH_SIZE)
            .build()
            .map_err(|e| e.to_string())?;
        let batch = reader
            .next()
            .transpose()
            .map_err(|e| e.to_string())?
            .filter(|batch| batch.num_rows() > 0)
            .ok_or("empty history")?;
        let first = Row {
            batch: &batch,
            index: 0,
        };
        let session = Session::new(first.text(10)?, first.number(11)?)?;
        Ok(Self {
            path: path.to_owned(),
            version,
            reader,
            batch,
            index: 0,
            rows: 0,
            session,
            failed: None,
            until: None,
            ended: false,
        })
    }

    pub fn date(&self) -> &str {
        &self.session.date
    }

    pub fn cutoff_micros(&self) -> u64 {
        self.session.cutoff
    }

    pub(crate) fn through(mut self, until: Option<u64>) -> Self {
        self.until = until;
        self
    }

    fn advance(&mut self) -> Result<Option<OrderEvent>, String> {
        loop {
            while self.index >= self.batch.num_rows() {
                let Some(batch) = self.reader.next() else {
                    self.session.finish()?;
                    self.version.verify_path(&self.path)?;
                    self.ended = true;
                    return Ok(None);
                };
                self.batch = batch.map_err(|e| e.to_string())?;
                self.index = 0;
            }
            let row = Row {
                batch: &self.batch,
                index: self.index,
            };
            let timestamp = row.timestamp(&self.session)?;
            if self
                .until
                .is_some_and(|t| timestamp.micros_since_midnight > t)
            {
                // Check the unfiltered timeline without interpreting order
                // fields that belong only to the discarded future.
                self.session
                    .position(row.number(0)?, timestamp.micros_since_midnight)?;
                self.rows += 1;
                self.index += 1;
                continue;
            }
            let event = row.decode(&mut self.session, timestamp)?;
            self.rows += 1;
            self.index += 1;
            return Ok(Some(event));
        }
    }
}

impl EventSource for HistoryReader {
    fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError> {
        if self.ended {
            return Ok(None);
        }
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        self.advance().map_err(|msg| {
            let err = FeedError(format!(
                "{}: row {}: {msg}",
                self.path.display(),
                self.rows + 1
            ));
            self.failed = Some(err.clone());
            err
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use backteste_rs_core::{BacktestConfig, BacktestEngine, InstrumentConfig, ReplayConfig};
    use std::fs;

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
    fn parquet_session_requires_an_in_day_cutoff_and_complete_consumption() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("day.parquet");
        let mut writer = HistoryWriter::new(&path, DATE, CUTOFF).unwrap();
        writer.push(&add(1), "historical").unwrap();
        writer.finish().unwrap();
        let day = crate::session::Day::select(&[path], DATE).unwrap();
        assert!(day
            .read(Some(DAY_MICROS), |_| Ok(()))
            .unwrap_err()
            .contains("cutoff outside session day"));
        assert!(day
            .read(None, |_| Ok(()))
            .unwrap_err()
            .contains("stopped before EOF"));
        day.read(Some(CUTOFF), |source| {
            assert_eq!(source.next_event().unwrap(), Some(add(1)));
            Ok(())
        })
        .unwrap();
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
        let mut writer =
            ArrowWriter::try_new(File::create(&path).unwrap(), schema(), None).unwrap();
        writer.write(&columns.batch(&session).unwrap()).unwrap();
        writer.close().unwrap();
        let mut reader = HistoryReader::open(&path).unwrap();
        assert_eq!(reader.next_event().unwrap(), Some(add(1)));
        let failure = reader.next_event().unwrap_err();
        assert!(failure.0.contains("invalid.parquet: row 2") && failure.0.contains("VOLUME"));
        assert_eq!(reader.next_event().unwrap_err(), failure);
        let day = crate::session::Day::select(&[path], DATE).unwrap();
        let swallowed = day.read(None, |src| {
            assert!(src.next_event().unwrap().is_some());
            assert!(src.next_event().is_err());
            Ok(())
        });
        assert_eq!(swallowed.unwrap_err(), failure.0);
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
}
