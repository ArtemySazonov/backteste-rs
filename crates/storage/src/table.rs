use std::collections::HashSet;
use std::fmt::Write;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arrow_array::builder::{Float64Builder, StringBuilder, UInt64Builder};
use arrow_array::{types::TimestampMillisecondType, ArrayRef, RecordBatch, TimestampSecondArray};
use arrow_schema::{DataType, Schema, SchemaRef, TimeUnit};
use backteste_rs_core::{Decimal, InstrumentId};
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;

use super::{error, Transform};

/// Rotate writers to bound retained row-group metadata even for very long days.
const GROUP_ROWS: usize = 65_536;
const GROUPS_PER_FILE: usize = 64;
const STRING_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Cell<'a> {
    UInt(u64),
    Text(Option<&'a str>),
    Float(Option<f64>),
    Money(Option<Decimal>),
}

enum Column {
    UInt(UInt64Builder),
    Text(StringBuilder),
    Float(Float64Builder),
}

impl Column {
    fn new(cell: Cell<'_>) -> Self {
        match cell {
            Cell::UInt(_) => Self::UInt(UInt64Builder::new()),
            Cell::Text(_) | Cell::Money(_) => Self::Text(StringBuilder::new()),
            Cell::Float(_) => Self::Float(Float64Builder::new()),
        }
    }

    fn append(&mut self, cell: Cell<'_>) -> Result<bool, String> {
        match (self, cell) {
            (Self::UInt(b), Cell::UInt(v)) => b.append_value(v),
            (Self::Float(b), Cell::Float(v)) => b.append_option(v),
            (Self::Text(b), Cell::Text(v)) => {
                if v.is_some_and(|s| s.len() > STRING_LIMIT) {
                    return Err("result string too large".into());
                }
                b.append_option(v);
                return Ok(b.values_slice().len() >= STRING_LIMIT);
            }
            (Self::Text(b), Cell::Money(None)) => b.append_null(),
            (Self::Text(b), Cell::Money(Some(amount))) => {
                // Commit directly to Arrow's UTF-8 buffer without allocating
                // a temporary String for every monetary field on every tick.
                write!(b, "{amount}").map_err(error)?;
                b.append_value("");
                return Ok(b.values_slice().len() >= STRING_LIMIT);
            }
            _ => return Err("result field type changed".into()),
        }
        Ok(false)
    }

    fn finish(&mut self) -> ArrayRef {
        match self {
            Self::UInt(b) => Arc::new(b.finish()),
            Self::Float(b) => Arc::new(b.finish()),
            Self::Text(b) => Arc::new(b.finish()),
        }
    }
}

/// Parquet has no logical seconds-only timestamp. Arrow's default fallback
/// would publish a plain integer. Widen only these arrays, retaining the
/// timezone, field metadata and validity mask of the input.
fn parquet_timestamps(batch: RecordBatch) -> Result<RecordBatch, String> {
    let source = batch.schema();
    let seconds = |ty: &DataType| matches!(ty, DataType::Timestamp(TimeUnit::Second, _));
    if !source
        .fields()
        .iter()
        .any(|field| seconds(field.data_type()))
    {
        return Ok(batch);
    }
    let mut fields = source.fields().to_vec();
    let mut columns = batch.columns().to_vec();
    for (field, column) in fields.iter_mut().zip(&mut columns) {
        let DataType::Timestamp(TimeUnit::Second, zone) = field.data_type() else {
            continue;
        };
        let raw = column
            .as_any()
            .downcast_ref::<TimestampSecondArray>()
            .ok_or("invalid second timestamp array")?;
        let millis = raw
            .try_unary::<_, TimestampMillisecondType, _>(|t| {
                t.checked_mul(1000)
                    .ok_or_else(|| format!("timestamp overflow in {}", field.name()))
            })?
            .with_timezone_opt(zone.clone());
        let ty = DataType::Timestamp(TimeUnit::Millisecond, zone.clone());
        *field = Arc::new(field.as_ref().clone().with_data_type(ty));
        *column = Arc::new(millis);
    }
    let schema = Schema::new_with_metadata(fields, source.metadata().clone());
    RecordBatch::try_new(Arc::new(schema), columns).map_err(error)
}

pub(super) struct Table<'a> {
    name: &'static str,
    date: String,
    path: PathBuf,
    batch_size: usize,
    rows: usize,
    columns: Vec<(&'static str, Column)>,
    pub(super) transform: Option<&'a mut Transform<'a>>,
    schema: Option<SchemaRef>,
    writer: Option<ArrowWriter<File>>,
    part: u64,
}

impl<'a> Table<'a> {
    pub(super) fn new(name: &'static str, batch_size: usize) -> Self {
        Self {
            name,
            date: String::new(),
            path: PathBuf::new(),
            batch_size,
            rows: 0,
            columns: Vec::new(),
            transform: None,
            schema: None,
            writer: None,
            part: 0,
        }
    }

    pub(super) fn start_day(&mut self, root: &Path, date: &str) -> Result<(), String> {
        if date <= self.date.as_str() {
            return Err("output dates must be strictly increasing".into());
        }
        self.finish_day()?;
        self.date = date.to_owned();
        self.path = root.join(self.name).join(format!("date={date}"));
        self.part = 0;
        Ok(())
    }

    pub(super) fn finish_day(&mut self) -> Result<(), String> {
        self.flush()?;
        self.close_file()
    }

    fn close_file(&mut self) -> Result<(), String> {
        if let Some(writer) = self.writer.take() {
            writer
                .into_inner()
                .map_err(error)?
                .sync_all()
                .map_err(error)?;
            self.part += 1;
        }
        Ok(())
    }

    pub(super) fn push<'b>(
        &mut self,
        seq: u64,
        micros: u64,
        id: Option<&InstrumentId>,
        values: impl IntoIterator<Item = (&'static str, Cell<'b>)>,
    ) -> Result<(), String> {
        if self.date.is_empty() {
            return Err("output session has not started".into());
        }
        let init = self.columns.is_empty();
        let mut count = 0;
        let mut full = false;
        let mut append = |name: &'static str, value: Cell<'_>| -> Result<(), String> {
            if init {
                self.columns.push((name, Column::new(value)));
            }
            let Some((expected, builder)) = self.columns.get_mut(count) else {
                return Err("extra result column".into());
            };
            if *expected != name {
                return Err(format!("expected column {expected}, found {name}"));
            }
            full |= builder.append(value)?;
            count += 1;
            Ok(())
        };
        append("seq", Cell::UInt(seq))?;
        append("micros", Cell::UInt(micros))?;
        append("session_date", Cell::Text(Some(&self.date)))?;
        if let Some(id) = id {
            append("instrument", Cell::Text(Some(&id.0)))?;
        }
        for (name, value) in values {
            append(name, value)?;
        }
        if count != self.columns.len() {
            return Err("missing result column".into());
        }
        self.rows += 1;
        if full || self.rows >= self.batch_size {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), String> {
        if self.rows == 0 {
            return Ok(());
        }
        // Never infer nullability from the first batch. Prices and features
        // can transition between populated and missing as the book changes.
        let batch = RecordBatch::try_from_iter_with_nullable(
            self.columns
                .iter_mut()
                .map(|(name, column)| (*name, column.finish(), true)),
        )
        .map_err(error)?;
        let batch = if let Some(transform) = &mut self.transform {
            // Arrow clones share buffers. Appending columns normally requires
            // only pointer comparisons, even for large batches.
            let result = transform(batch.clone())?;
            if result.num_rows() != self.rows
                || !result
                    .schema_ref()
                    .fields()
                    .starts_with(batch.schema_ref().fields())
                || batch
                    .columns()
                    .iter()
                    .zip(result.columns())
                    .any(|(a, b)| !Arc::ptr_eq(a, b) && a.as_ref() != b.as_ref())
            {
                return Err("feature transform must preserve row count and native columns".into());
            }
            result
        } else {
            batch
        };
        let schema = batch.schema();
        if let Some(expected) = &self.schema {
            if *expected != schema {
                return Err(format!("{} schema changed between batches", self.name));
            }
        } else {
            let mut names = HashSet::new();
            for field in schema.fields() {
                let name = field.name();
                // Parquet cannot represent every Arrow type, including unions.
                // Keep callback output flat and reject unsupported types before
                // constructing a writer, even if a nested child would be valid.
                if !matches!(
                    field.data_type(),
                    DataType::Boolean
                        | DataType::Int8
                        | DataType::Int16
                        | DataType::Int32
                        | DataType::Int64
                        | DataType::UInt8
                        | DataType::UInt16
                        | DataType::UInt32
                        | DataType::UInt64
                        | DataType::Float32
                        | DataType::Float64
                        | DataType::Utf8
                        | DataType::LargeUtf8
                        | DataType::Date32
                        | DataType::Timestamp(_, _)
                ) {
                    return Err(format!(
                        "unsupported result type for {name}: {}",
                        field.data_type()
                    ));
                }
                if name.is_empty() || name == "date" || !names.insert(name) {
                    return Err(format!("duplicate or invalid column: {name}"));
                }
            }
            self.schema = Some(schema.clone());
        }

        // Compare the callback's original schema above, before conversion
        // could hide a seconds-to-milliseconds change between batches.
        let batch = parquet_timestamps(batch)?;
        if self.writer.is_none() {
            fs::create_dir_all(&self.path).map_err(error)?;
            let path = self.path.join(format!("part-{:05}.parquet", self.part));
            let file = File::create_new(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let props = WriterProperties::builder()
                .set_compression(Compression::ZSTD(Default::default()))
                .set_max_row_group_row_count(Some(GROUP_ROWS))
                .build();
            self.writer =
                Some(ArrowWriter::try_new(file, batch.schema(), Some(props)).map_err(error)?);
        }
        let writer = self.writer.as_mut().ok_or("missing Parquet writer")?;
        writer.write(&batch).map_err(error)?;
        if writer.in_progress_size() >= STRING_LIMIT {
            writer.flush().map_err(error)?;
        }
        if writer.flushed_row_groups().len() >= GROUPS_PER_FILE {
            self.close_file()?;
        }
        self.rows = 0;
        Ok(())
    }
}
