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
pub use sessions::{discover, validate_date, InputVersion, Session};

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
    previous_micros: u64,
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
            previous_micros: 0,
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
        // csv-core is deliberately permissive: e.g. a closing quote
        // followed by another digit would concatenate the two tokens.
        if self.raw.contains(&b'"') && !valid_quotes(&self.raw) {
            return Err(format!("line {}: malformed CSV quoting", self.line));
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

/// Validate just the framing. csv-core still performs the actual unescaping.
/// The usual unquoted record only pays for a single byte search.
fn valid_quotes(raw: &[u8]) -> bool {
    use Field::*;
    enum Field {
        Start,
        Bare,
        Quoted,
        Closed,
    }
    let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
    let mut field = Start;
    for &byte in raw.strip_suffix(b"\r").unwrap_or(raw) {
        field = match (field, byte) {
            (Start | Closed, b'"') => Quoted,
            (Quoted, b'"') => Closed,
            (Quoted, _) => Quoted,
            (_, b',') => Start,
            (Closed, _) | (Bare, b'"') => return false,
            _ => Bare,
        };
    }
    !matches!(field, Quoted)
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
        let mut previous = self.previous_micros;
        let event = loop {
            let Some(record) = self.read_record()? else {
                return Ok(None);
            };
            let parsed = parse_timestamp(record[3].trim()).and_then(|time| {
                let t = time.micros_since_midnight;
                if t < previous {
                    return Err("decreasing TIME across session rows".into());
                }
                previous = t;
                if cutoff.is_some_and(|until| t > until) {
                    // Drain the excluded suffix for global ordering and ZIP
                    // integrity, leaving its order payload uninterpreted.
                    Ok(None)
                } else {
                    parse_record(&record, sequence, time).map(Some)
                }
            });
            if let Some(event) =
                parsed.map_err(|message| FeedError(format!("line {}: {message}", self.line)))?
            {
                break event;
            }
        };
        self.previous_micros = previous;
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
    // SECCODE is opaque. Trimming it can merge two independent order books.
    let instrument = record[1];
    if instrument.trim().is_empty() {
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
mod tests {
    use super::*;
    use std::io::Cursor;
    const HEADER_LINE: &str =
        "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n";
    fn source(body: &str) -> MoexEventSource<Cursor<Vec<u8>>> {
        MoexEventSource::from_reader(Cursor::new(format!("{HEADER_LINE}{body}").into_bytes()))
            .unwrap()
    }

    #[test]
    fn parses_precisions_crlf_optionals_and_physical_sequence() {
        let mut input =
            source("9,ABC,B,100000000,7,1,12.3400,2,,\r\n2,ABC,S,100000000123,8,2,12,1,4,12.5\r\n");
        let first = input.next_event().unwrap().unwrap();
        let second = input.next_event().unwrap().unwrap();
        assert_eq!(first.sequence, EventSeq(1));
        assert_eq!(first.timestamp.micros_since_midnight, 36_000_000_000);
        assert_eq!(second.sequence, EventSeq(2));
        assert_eq!(second.timestamp.micros_since_midnight, 36_000_000_123);
        assert_eq!(input.next_event().unwrap(), None);
    }

    #[test]
    fn rejects_malformed_trade_with_line_context() {
        let mut input = source("1,A,B,100000000,1,1,1.0,1,,\n2,A,S,100000000,2,2,1.0,1,,\n");
        input.next_event().unwrap().unwrap();
        assert!(input
            .next_event()
            .unwrap_err()
            .0
            .contains("line 3: trade requires"));
    }

    #[test]
    fn rejects_column_mismatch_and_decimal_overflow() {
        let mut mismatch = source("1,A,B,100000000,1,1,1.0,1\n");
        assert!(mismatch
            .next_event()
            .unwrap_err()
            .0
            .contains("expected 10 columns"));
        let mut overflow =
            source("1,A,B,100000000,1,1,999999999999999999999999999999999999999999,1,,\n");
        assert!(overflow
            .next_event()
            .unwrap_err()
            .0
            .contains("invalid PRICE"));
    }

    #[test]
    fn rejects_malformed_decimal_with_line_context() {
        let mut input = source("1,A,B,100000000,1,1,12x,1,,\n");
        let error = input.next_event().unwrap_err().0;
        assert!(error.contains("line 2: invalid PRICE"));
    }

    #[test]
    fn limits_header_and_body_before_decoding() {
        let long = "x".repeat(MAX_RECORD_BYTES + 1);
        assert!(MoexEventSource::from_reader(long.as_bytes()).is_err());
        let mut input = source(&format!("1,\"{long}"));
        assert!(input
            .next_event()
            .unwrap_err()
            .0
            .contains("line 2: record exceeds"));
    }

    #[test]
    fn closing_quotes_must_end_a_field_and_escaped_quotes_are_preserved() {
        let mut valid = source("3,\"A,\"\"1\"\"\",B,100000000,1,1,\"12.30\",\"4\",,\r\n");
        let row = valid.next_event().unwrap().unwrap();
        assert_eq!(row.instrument.0, "A,\"1\"");
        assert_eq!(row.price.to_string(), "12.3");
        assert_eq!(row.volume, 4);
        for value in [r#""1"2"#, r#"1"2"#, r#""1" "#, r#""1"2"3""#] {
            let mut input = source(&format!("1,A,B,100000000,1,1,{value},2,,\n"));
            let err = input.next_event().unwrap_err();
            assert!(err.0.contains("line 2: malformed CSV quoting"));
            assert_eq!(input.next_event().unwrap_err(), err);
        }
    }

    #[test]
    fn cutoff_drains_time_order_without_interpreting_future_order_fields() {
        let mut input = source("2,A,B,100000000,1,1,10,1,,\n1,B,X,110000000,2,1,BAD,1,,\n");
        input.cutoff_micros = Some(36_000_000_000);
        assert!(input.next_event().unwrap().is_some());
        assert_eq!(input.next_event().unwrap(), None);
        let mut bad = source(
            "2,A,B,100000000,1,1,10,1,,\n1,B,B,110000000,2,1,1,1,,\n3,A,B,100000000,1,0,10,1,,\n",
        );
        bad.cutoff_micros = Some(36_000_000_000);
        assert!(bad.next_event().unwrap().is_some());
        assert!(bad
            .next_event()
            .unwrap_err()
            .0
            .contains("line 4: decreasing TIME"));
    }

    #[test]
    fn rejects_split_records_invalid_utf8_and_bad_trade_prices() {
        let mut split = source("1,\"A\nB\",B,100000000,1,1,1,1,,\n");
        let first = split.next_event().unwrap_err();
        assert_eq!(split.next_event().unwrap_err(), first);
        let mut bytes = HEADER_LINE.as_bytes().to_vec();
        bytes.extend_from_slice(b"1,\xff,B,100000000,1,1,1,1,,\n");
        let mut utf8 = MoexEventSource::from_reader(bytes.as_slice()).unwrap();
        assert!(utf8.next_event().is_err());
        let mut zero = source("1,A,B,100000000,1,2,0,1,2,0\n");
        assert!(zero.next_event().unwrap_err().0.contains("TRADEPRICE"));
    }
}
