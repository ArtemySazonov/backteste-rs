use std::fs::File;
use std::path::Path;
use std::str::FromStr;

use backteste_rs_core::{
    Decimal, EventSeq, EventSource, InstrumentId, OrderAction, OrderEvent, OrderId, Side,
    Timestamp, TradeId,
};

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
    reader: csv::Reader<R>,
    next_sequence: u64,
    ended: bool,
}

impl<R: std::io::Read> MoexEventSource<R> {
    pub fn from_reader(reader: R) -> Result<Self, String> {
        let mut csv = csv::ReaderBuilder::new()
            .has_headers(true)
            .flexible(true)
            .from_reader(reader);
        let headers = csv.headers().map_err(|e| format!("header: {e}"))?;
        if headers.iter().ne(HEADER) {
            return Err(format!(
                "header: expected {}, got {}",
                HEADER.join(","),
                headers.iter().collect::<Vec<_>>().join(",")
            ));
        }
        Ok(Self {
            reader: csv,
            next_sequence: 1,
            ended: false,
        })
    }
}

impl MoexEventSource<File> {
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, String> {
        let file =
            File::open(path.as_ref()).map_err(|e| format!("{}: {e}", path.as_ref().display()))?;
        Self::from_reader(file)
    }
}

impl<R: std::io::Read> EventSource for MoexEventSource<R> {
    fn next_event(&mut self) -> Result<Option<OrderEvent>, backteste_rs_core::FeedError> {
        if self.ended {
            return Ok(None);
        }
        let mut record = csv::StringRecord::new();
        match self.reader.read_record(&mut record) {
            Ok(false) => {
                self.ended = true;
                Ok(None)
            }
            Ok(true) => {
                let row_number = self.next_sequence + 1;
                let event = parse_record(&record, self.next_sequence).map_err(|message| {
                    backteste_rs_core::FeedError::from(format!("line {row_number}: {message}"))
                })?;
                self.next_sequence = self.next_sequence.checked_add(1).ok_or_else(|| {
                    backteste_rs_core::FeedError::from(format!(
                        "line {row_number}: record sequence overflow"
                    ))
                })?;
                Ok(Some(event))
            }
            Err(error) => {
                let line = error
                    .position()
                    .map(|p| p.line())
                    .unwrap_or(self.next_sequence + 1);
                Err(backteste_rs_core::FeedError::from(format!(
                    "line {line}: CSV: {error}"
                )))
            }
        }
    }
}

fn parse_record(record: &csv::StringRecord, sequence: u64) -> Result<OrderEvent, String> {
    if record.len() != HEADER.len() {
        return Err(format!(
            "expected {} columns, got {}",
            HEADER.len(),
            record.len()
        ));
    }
    let field = |index: usize| record.get(index).unwrap_or("").trim();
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
    let timestamp = parse_timestamp(field(3))?;
    let order_id = OrderId(parse_u64(field(4), "ORDERNO")?);
    let action = match field(5) {
        "0" => OrderAction::Cancel,
        "1" => OrderAction::Add,
        "2" => OrderAction::Trade,
        value => return Err(format!("invalid ACTION '{value}'")),
    };
    let price = Decimal::from_str(field(6)).map_err(|e| format!("invalid PRICE: {e:?}"))?;
    let volume = parse_u64(field(7), "VOLUME")?;
    if volume == 0 {
        return Err("VOLUME must be positive".into());
    }
    let (trade_id, trade_price) = match action {
        OrderAction::Trade => {
            if field(8).is_empty() || field(9).is_empty() {
                return Err("trade requires TRADENO and TRADEPRICE".into());
            }
            (
                Some(TradeId(parse_u64(field(8), "TRADENO")?)),
                Some(
                    Decimal::from_str(field(9))
                        .map_err(|e| format!("invalid TRADEPRICE: {e:?}"))?,
                ),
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

fn parse_timestamp(raw: &str) -> Result<Timestamp, String> {
    if !raw.bytes().all(|byte| byte.is_ascii_digit()) || !(raw.len() == 9 || raw.len() == 12) {
        return Err(format!("TIME must contain 9 or 12 digits, got '{raw}'"));
    }
    let hour: u64 = raw[0..2].parse().unwrap();
    let minute: u64 = raw[2..4].parse().unwrap();
    let second: u64 = raw[4..6].parse().unwrap();
    if hour > 23 || minute > 59 || second > 59 {
        return Err(format!("TIME is outside the valid day: '{raw}'"));
    }
    let millis: u64 = raw[6..9].parse().unwrap();
    let micros = if raw.len() == 12 {
        raw[9..12].parse().unwrap()
    } else {
        0
    };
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
}
