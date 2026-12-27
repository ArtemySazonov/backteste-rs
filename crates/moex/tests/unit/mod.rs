use super::*;
use std::io::Cursor;
const HEADER_LINE: &str =
    "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n";
type TestSource = MoexEventSource<Box<dyn Read>>;

fn reader(input: impl Read + 'static) -> Result<TestSource, String> {
    TestSource::from_reader(Box::new(input))
}

fn source(body: &str) -> TestSource {
    reader(Cursor::new(format!("{HEADER_LINE}{body}").into_bytes())).unwrap()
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
    let mut utf8 = reader(Cursor::new(bytes)).unwrap();
    assert!(utf8.next_event().is_err());
    let mut zero = source("1,A,B,100000000,1,2,0,1,2,0\n");
    assert!(zero.next_event().unwrap_err().0.contains("TRADEPRICE"));
}

#[test]
fn headers_and_end_of_file_are_unambiguous() {
    for header in [
        "",
        "NO,SEC,X,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n",
    ] {
        let error = MoexEventSource::from_reader(header.as_bytes())
            .err()
            .unwrap();
        assert!(error.contains("line 1: header: expected"), "{error}");
    }
    let mut empty = source("\n\r\n");
    assert_eq!(empty.next_event(), Ok(None));
    assert_eq!(empty.next_event(), Ok(None));
}

#[test]
fn invalid_fields_poison_the_source_at_the_physical_line() {
    let valid = "1,X,B,100000000,1,1,12,2,,";
    for (row, field) in [
        ("-,X,B,100000000,1,1,12,2,,", "NO"),
        ("1, ,B,100000000,1,1,12,2,,", "SECCODE"),
        ("1,X,?,100000000,1,1,12,2,,", "BUYSELL"),
        ("1,X,B,100000000,1,3,12,2,,", "ACTION"),
        ("1,X,B,100000000,1,1,12,0,,", "VOLUME"),
        ("1,X,B,100000000,1,1,-1,1,,", "PRICE"),
        ("1,X,B,100000000,1,1,12,1,3,", "non-trade"),
        ("1,X,S,100000000,1,0,12,1,,1", "non-trade"),
        ("1,X,S,100000000,1,2,12,1,3,abc", "TRADEPRICE"),
        ("1,X,S,100000000,1,2,12,1,abc,1", "TRADENO"),
    ] {
        let mut input = source(&format!("\n{row}\n{valid}"));
        let error = input.next_event().unwrap_err();
        assert!(error.0.starts_with("line 3: "), "{error:?}");
        assert!(error.0.contains(field), "{error:?}");
        assert_eq!(input.next_event().unwrap_err(), error);
    }
}

#[test]
fn sequence_exhaustion_cannot_wrap_or_skip_a_row() {
    let mut input = source("1,X,B,100000000,1,1,12,2,,\n");
    input.next_sequence = u64::MAX;
    let error = input.next_event().unwrap_err();
    assert_eq!(error.0, "line 2: record sequence overflow");
    assert_eq!(input.next_event().unwrap_err(), error);
}

#[test]
fn an_io_failure_after_a_header_is_not_a_clean_eof() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("storage unavailable"))
        }
    }
    let mut input = reader(HEADER_LINE.as_bytes().chain(Broken)).unwrap();
    assert_eq!(
        input.next_event().unwrap_err().0,
        "line 2: storage unavailable"
    );
    assert!(reader(Broken).is_err());
}

#[test]
fn unterminated_last_record_and_a_cutoff_at_the_prior_millisecond() {
    let rows = "1,X,B,100000000,1,1,12,2,,\n2,X,B,100000001,2,1,13,1,,";
    let mut full = source(rows);
    assert_eq!(full.next_event().unwrap().unwrap().sequence, EventSeq(1));
    assert_eq!(full.next_event().unwrap().unwrap().sequence, EventSeq(2));
    assert_eq!(full.next_event().unwrap(), None);

    let mut prefix = source(rows);
    prefix.cutoff_micros = Some(36_000_000_000);
    assert_eq!(prefix.next_event().unwrap().unwrap().sequence, EventSeq(1));
    assert_eq!(prefix.next_event().unwrap(), None);
    assert_eq!(prefix.next_event().unwrap(), None);
    assert_eq!(prefix.next_sequence, 2);
}
