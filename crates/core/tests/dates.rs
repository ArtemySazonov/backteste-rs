use backteste_rs_core::{date_from_ymd, parse_session_date};

#[test]
fn ledger_and_archive_keys_follow_one_gregorian_cycle() {
    // Every leap-year rule and month boundary, including the century changes.
    let mut count = 0;
    for year in 1800..2200 {
        for month in 0..=13 {
            for day in 0..=32 {
                let key = year * 10_000 + month * 100 + day;
                let parsed = date_from_ymd(key);
                let label = parse_session_date(&key.to_string());
                assert_eq!(parsed.as_ref().ok(), label.as_ref().ok());
                if let Ok(date) = parsed {
                    assert_eq!(
                        (date.year() as u32, date.month() as u32, date.day() as u32),
                        (year, month, day)
                    );
                    count += 1;
                }
            }
        }
    }
    assert_eq!(count, 146_097);
    assert!(date_from_ymd(19000229).is_err());
    assert!(date_from_ymd(20000229).is_ok());
    assert!(date_from_ymd(21000229).is_err());
}

#[test]
fn reject_ambiguous_numeric_keys_and_noncanonical_labels() {
    for number in [
        0,
        10101,
        9991231,
        10000000,
        20241200,
        99991232,
        100000101,
        u32::MAX,
    ] {
        assert!(date_from_ymd(number).is_err(), "{number}");
    }
    for text in [
        "",
        "00000101",
        "+0240101",
        " 0240101",
        "2024-01-01",
        "20240229 ",
        "2024011",
        "２０２４０２２９",
        "2024é29",
        "20240101\n",
        "20240230",
    ] {
        assert!(parse_session_date(text).is_err(), "{text:?}");
    }
    for key in [10000101, 20240229, 99991231] {
        assert_eq!(date_from_ymd(key), parse_session_date(&key.to_string()));
    }
    assert_eq!(parse_session_date("00010101").unwrap().year(), 1);
}
