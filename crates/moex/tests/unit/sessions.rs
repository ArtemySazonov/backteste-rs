use super::*;

#[test]
fn size_limits_are_inclusive_without_allocating_large_files() {
    assert_eq!(validate_size(MAX_FILE_BYTES, "log"), Ok(()));
    for size in [MAX_FILE_BYTES + 1, u64::MAX] {
        let error = validate_size(size, "log").unwrap_err();
        assert_eq!(error, "log: order log exceeds size limit");
    }
}

#[test]
fn consumer_cannot_skip_a_corrupt_tail_by_returning_early() {
    let bad = b"NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\ninvalid\n";
    let result = replay_reader(bad.as_slice(), bad.len() as u64, None, |_| Ok(()));
    assert!(result.unwrap_err().contains("line 2"));
}
