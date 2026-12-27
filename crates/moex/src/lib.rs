use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::str::FromStr;

use backteste_rs_core::{
    Decimal, EventSeq, EventSource, FeedError, InstrumentId, OrderAction, OrderEvent, OrderId,
    Side, Timestamp, TradeId,
};
use csv_core::{ReadRecordResult, Reader};

mod sessions;
pub use sessions::{discover, validate_date, Session};

const MAX_RECORD_BYTES: usize = 64 * 1024;

const HEADER: [&str; 10] = [
    "NO",
    "SECCODE",
    "BUYSELL",
    "TIME",
    "ORDERNO",
    "ACTION",
    "PRICE",
    "VOLUME",
    "TRADENO",
    "TRADEPRICE",
];

pub struct MoexEventSource<R> {
    reader: BufReader<R>,
    parser: Reader,
    raw: Vec<u8>,
    decoded: Vec<u8>,
    line: u64,
    next_sequence: u64,
    ended: bool,
    failed: Option<FeedError>,
    cutoff_micros: Option<u64>,
}

impl<R: Read> MoexEventSource<R> {
    pub fn from_reader(reader: R) -> Result<Self, String> {
        let mut source = Self {
            reader: BufReader::with_capacity(MAX_RECORD_BYTES, reader),
            parser: Reader::new(),
            raw: Vec::with_capacity(256),
            decoded: vec![0; MAX_RECORD_BYTES],
            line: 0,
            next_sequence: 1,
            ended: false,
            failed: None,
            cutoff_micros: None,
        };
        let header = source.read_record().map_err(|e| format!("header: {e}"))?;
        if header != Some(HEADER) {
            return Err(format!(
                "line {}: header: expected {}",
                source.line.max(1),
                HEADER.join(",")
            ));
        }
        Ok(source)
    }

    /// MOEX type A uses one physical line per record. Limit the input before
    /// decoding CSV, including for a malformed unterminated quoted field.
    fn read_record(&mut self) -> Result<Option<[&str; HEADER.len()]>, String> {
        loop {
            self.raw.clear();
            let n = self
                .reader
                .by_ref()
                .take(MAX_RECORD_BYTES as u64 + 1)
                .read_until(b'\n', &mut self.raw)
                .map_err(|error| format!("line {}: {error}", self.line + 1))?;
            if n == 0 {
                self.ended = true;
                return Ok(None);
            }
            self.line += 1;
            if n > MAX_RECORD_BYTES {
                return Err(format!(
                    "line {}: record exceeds {MAX_RECORD_BYTES} bytes",
                    self.line
                ));
            }
            if self.raw != b"\n" && self.raw != b"\r\n" {
                break;
            }
        }
        if !self.raw.ends_with(b"\n") {
            self.raw.push(b'\n');
        }
        let mut ends = [0; HEADER.len()];
        let (result, consumed, _, count) =
            self.parser
                .read_record(&self.raw, &mut self.decoded, &mut ends);
        if result != ReadRecordResult::Record
            || count != HEADER.len()
            || !matches!(&self.raw[consumed..], b"" | b"\n")
        {
            return Err(format!(
                "line {}: expected {} columns in a single CSV record",
                self.line,
                HEADER.len()
            ));
        }
        let mut fields = [""; HEADER.len()];
        let mut start = 0;
        for (field, end) in fields.iter_mut().zip(ends) {
            *field = std::str::from_utf8(&self.decoded[start..end])
                .map_err(|error| format!("line {}: {error}", self.line))?;
            start = end;
        }
        Ok(Some(fields))
    }
}

impl MoexEventSource<File> {
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, String> {
        let file =
            File::open(path.as_ref()).map_err(|e| format!("{}: {e}", path.as_ref().display()))?;
        Self::from_reader(file)
    }
}

impl<R: Read> EventSource for MoexEventSource<R> {
    fn next_event(&mut self) -> Result<Option<OrderEvent>, FeedError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        if self.ended {
            return Ok(None);
        }
        let next = self.decode_event();
        if let Err(error) = &next {
            // A malformed record can leave the decoder mid-field. Never
            // attempt to continue from that state or skip a failed row.
            self.failed = Some(error.clone());
        }
        next
    }
}

impl<R: Read> MoexEventSource<R> {
    fn decode_event(&mut self) -> Result<Option<OrderEvent>, FeedError> {
        let sequence = self.next_sequence;
        let cutoff = self.cutoff_micros;
        let Some(record) = self.read_record()? else {
            return Ok(None);
        };
        let parsed = parse_timestamp(record[3].trim()).and_then(|time| {
            if cutoff.is_some_and(|until| time.micros_since_midnight > until) {
                Ok(None)
            } else {
                parse_record(&record, sequence, time).map(Some)
            }
        });
        let Some(event) =
            parsed.map_err(|message| FeedError(format!("line {}: {message}", self.line)))?
        else {
            self.ended = true;
            return Ok(None);
        };
        self.next_sequence = sequence
            .checked_add(1)
            .ok_or_else(|| FeedError(format!("line {}: record sequence overflow", self.line)))?;
        Ok(Some(event))
    }
}

fn parse_record(
    record: &[&str; HEADER.len()],
    sequence: u64,
    timestamp: Timestamp,
) -> Result<OrderEvent, String> {
    let field = |index: usize| record[index].trim();
    let _source_no = parse_u64(field(0), "NO")?;
    let instrument = field(1);
    if instrument.is_empty() {
        return Err("SECCODE is empty".into());
    }
    let side = match field(2) {
        "B" => Side::Buy,
        "S" => Side::Sell,
        value => return Err(format!("invalid BUYSELL '{value}'")),
    };
    let order_id = OrderId(parse_u64(field(4), "ORDERNO")?);
    let action = match field(5) {
        "0" => OrderAction::Cancel,
        "1" => OrderAction::Add,
        "2" => OrderAction::Trade,
        value => return Err(format!("invalid ACTION '{value}'")),
    };
    let price = Decimal::from_str(field(6)).map_err(|e| format!("invalid PRICE: {e:?}"))?;
    if price.coefficient() < 0 {
        return Err("PRICE must be nonnegative".into());
    }
    let volume = parse_u64(field(7), "VOLUME")?;
    if volume == 0 {
        return Err("VOLUME must be positive".into());
    }
    let (trade_id, trade_price) = match action {
        OrderAction::Trade => {
            if field(8).is_empty() || field(9).is_empty() {
                return Err("trade requires TRADENO and TRADEPRICE".into());
            }
            let trade_price =
                Decimal::from_str(field(9)).map_err(|e| format!("invalid TRADEPRICE: {e:?}"))?;
            if trade_price.coefficient() <= 0 {
                return Err("TRADEPRICE must be positive".into());
            }
            (
                Some(TradeId(parse_u64(field(8), "TRADENO")?)),
                Some(trade_price),
            )
        }
        _ => {
            if !field(8).is_empty() || !field(9).is_empty() {
                return Err("non-trade row must have empty TRADENO and TRADEPRICE".into());
            }
            (None, None)
        }
    };
    Ok(OrderEvent {
        sequence: EventSeq(sequence),
        instrument: InstrumentId(instrument.to_owned()),
        side,
        timestamp,
        order_id,
        action,
        price,
        volume,
        trade_id,
        trade_price,
    })
}

fn parse_u64(value: &str, name: &str) -> Result<u64, String> {
    value
        .parse()
        .map_err(|e| format!("invalid {name} '{value}': {e}"))
}

pub fn parse_timestamp(raw: &str) -> Result<Timestamp, String> {
    if !raw.bytes().all(|byte| byte.is_ascii_digit()) || !(raw.len() == 9 || raw.len() == 12) {
        return Err(format!("TIME must contain 9 or 12 digits, got '{raw}'"));
    }
    let digits = |s: &str| s.bytes().fold(0u64, |n, b| n * 10 + u64::from(b - b'0'));
    let hour = digits(&raw[0..2]);
    let minute = digits(&raw[2..4]);
    let second = digits(&raw[4..6]);
    if hour > 23 || minute > 59 || second > 59 {
        return Err(format!("TIME is outside the valid day: '{raw}'"));
    }
    let millis = digits(&raw[6..9]);
    let micros = digits(&raw[9..]);
    let micros_since_midnight =
        (((hour * 60 + minute) * 60 + second) * 1_000_000) + millis * 1_000 + micros;
    Ok(Timestamp {
        raw: raw.to_owned(),
        micros_since_midnight,
    })
}

#[cfg(test)]
#[path = "../tests/unit/mod.rs"]
mod tests;
