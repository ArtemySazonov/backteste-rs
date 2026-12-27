use super::*;
const ISS: &str = r#"{"securities":{"columns":["SECID","BOARDID","LOTSIZE","DECIMALS","MINSTEP","CURRENCYID"],"data":[["SBER","TQBR",1,2,0.01,"SUR"]]}}"#;

fn parse(data: &str) -> Result<IssInstrumentMetadataPy, String> {
    let instrument = Instrument {
        engine: "stock",
        market: "shares",
        board: "TQBR",
        security: "SBER",
    };
    instrument.parse(data.as_bytes(), instrument.url()?, "unix-seconds:1".into())
}

#[test]
fn parses_exact_board_scoped_iss_metadata() {
    let meta = parse(ISS).unwrap();
    assert_eq!(meta.lot_size, 1);
    assert_eq!(meta.minimum_tick, "0.01");
    assert_eq!(meta.currency, "SUR");
    assert_eq!(meta.board, "TQBR");
    assert!(meta
        .historical_limit
        .contains("does not validate historical"));
    let precise = "0.012345678901234567890123456789";
    assert_eq!(
        parse(&ISS.replace("0.01", precise)).unwrap().minimum_tick,
        precise
    );
}

#[test]
fn rejects_missing_columns_missing_rows_and_invalid_metadata() {
    for (payload, reason) in [
        (
            r#"{"securities":{"columns":["SECID"],"data":[]}}"#.to_owned(),
            "missing BOARDID",
        ),
        (ISS.replace("SBER", "OTHER"), "no SBER row"),
        (ISS.replace("0.01", "0"), "MINSTEP"),
        (ISS.replace("0.01", "false"), "MINSTEP"),
        (
            ISS.replace("\"LOTSIZE\"", "\"LOTSIZE\",\"LOTSIZE\""),
            "duplicate ISS column LOTSIZE",
        ),
    ] {
        assert!(parse(&payload).unwrap_err().contains(reason));
    }
}

#[test]
fn timestamps_cannot_wrap_to_a_future_retrieval_date() {
    assert_eq!(timestamp(UNIX_EPOCH).unwrap(), "unix-seconds:0");
    assert!(timestamp(UNIX_EPOCH - std::time::Duration::from_secs(1)).is_err());
}
