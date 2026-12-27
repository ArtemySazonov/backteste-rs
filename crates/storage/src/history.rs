//! A single replayable alternative day. Keep one canonical MOEX representation
//! for historical rows and synthetic rows, with provenance attached to each.
use std::fmt::Write;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arrow_array::builder::{StringBuilder, UInt64Builder, UInt8Builder};
use arrow_array::{Array, RecordBatch, StringArray, UInt64Array, UInt8Array};
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use backteste_rs_core::{
    Decimal, EventSeq, EventSource, FeedError, InstrumentId, OrderAction, OrderEvent, OrderId,
    Side, TradeId,
};
use backteste_rs_moex::{parse_timestamp, validate_date};
use parquet::arrow::arrow_reader::{ParquetRecordBatchReader, ParquetRecordBatchReaderBuilder};
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use tempfile::NamedTempFile;

use super::{check_destination, error};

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
        })
    }

    /// Validate the same contract on write and read, including the boundary
    /// between the historical prefix and generated records at the same time.
    fn accept(&mut self, e: &OrderEvent, origin: &str) -> Result<(), String> {
        let t = e.timestamp.micros_since_midnight;
        if e.sequence.0 <= self.seq {
            return Err("NO must be positive and strictly increasing".into());
        }
        if t < self.time || t >= DAY_MICROS {
            return Err("TIME outside day or decreasing".into());
        }
        let synthetic = match origin {
            "historical" | "inherited" if t <= self.cutoff && !self.synthetic => false,
            "generated" | "rematched" if t >= self.cutoff => true,
            _ => {
                return Err(format!(
                    "invalid origin {origin:?} at {t} for cutoff {}",
                    self.cutoff
                ))
            }
        };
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
        self.synthetic = synthetic;
        self.seq = e.sequence.0;
        self.time = t;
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
        fs::create_dir_all(parent).map_err(error)?;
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
        if self.session.seq == 0 {
            return Err("cannot publish empty history".into());
        }
        self.flush()?;
        let file = self.writer.into_inner().map_err(error)?;
        file.as_file().sync_all().map_err(error)?;
        file.persist_noclobber(self.destination).map_err(error)?;
        Ok(())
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

    fn decode(
        &self,
        session: &mut Session,
        timestamp: backteste_rs_core::Timestamp,
    ) -> Result<OrderEvent, String> {
        if self.text(10)? != session.date || self.number(11)? != session.cutoff {
            return Err("session_date or cutoff_micros changed within history".into());
        }
        let raw = self.text(3)?;
        if raw.len() != 12 {
            return Err("TIME must be HHMMSSffffff".into());
        }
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
    reader: ParquetRecordBatchReader,
    batch: RecordBatch,
    index: usize,
    rows: u64,
    session: Session,
    failed: Option<FeedError>,
    until: Option<u64>,
    ended: bool,
}

fn parquet_error(error: parquet::errors::ParquetError) -> String {
    error.to_string()
}

impl HistoryReader {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::read_header(path).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn read_header(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let builder = ParquetRecordBatchReaderBuilder::try_new(file).map_err(parquet_error)?;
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
            .map_err(parquet_error)?;
        let batch = reader
            .next()
            .transpose()
            .map_err(parquet_error)?
            .filter(|batch| batch.num_rows() > 0)
            .ok_or("empty history")?;
        let first = Row {
            batch: &batch,
            index: 0,
        };
        let session = Session::new(first.text(10)?, first.number(11)?)?;
        Ok(Self {
            path: path.to_owned(),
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
        while self.index >= self.batch.num_rows() {
            let Some(batch) = self.reader.next() else {
                return Ok(None);
            };
            self.batch = batch.map_err(parquet_error)?;
            self.index = 0;
        }
        let row = Row {
            batch: &self.batch,
            index: self.index,
        };
        let timestamp = parse_timestamp(row.text(3)?)?;
        if self
            .until
            .is_some_and(|t| timestamp.micros_since_midnight > t)
        {
            self.ended = true;
            return Ok(None);
        }
        let event = row.decode(&mut self.session, timestamp)?;
        self.rows += 1;
        self.index += 1;
        Ok(Some(event))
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
#[path = "../tests/unit/history.rs"]
mod tests;
