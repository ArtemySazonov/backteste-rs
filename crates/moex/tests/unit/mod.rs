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
