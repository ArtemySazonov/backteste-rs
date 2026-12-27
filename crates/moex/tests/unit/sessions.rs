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

#[test]
fn one_row_consumer_must_hit_the_requested_boundary_and_the_declared_size() {
    fn one(source: &mut dyn EventSource) -> Result<(), String> {
        // The adapter must notice a parse failure even if its caller ignores it.
        let _ = source.next_event();
        Ok(())
    }
    let header = "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\n";
    let first = format!("{header}1,X,B,100000000,1,1,10,1,,\n");
    let rows = format!("{first}2,X,B,100000001,2,1,11,1,,\n");
    let declared = rows.len() as u64;
    let cutoff = Some(36_000_000_000);
    let read = |s: &str, size, until| replay_reader(s.as_bytes(), size, until, one);
    assert_eq!(read(&first, first.len() as u64, None), Ok(()));
    assert_eq!(read(&rows, declared, cutoff), Ok(()));
    let early = read(&rows, declared, None).unwrap_err();
    assert!(early.contains("stopped before EOF"), "{early}");
    let truncated = read(&rows, declared + 1, cutoff).unwrap_err();
    assert!(truncated.contains("actual byte count"), "{truncated}");
    let bad = format!("{header}invalid\n");
    let error = read(&bad, bad.len() as u64, None).unwrap_err();
    assert!(error.contains("line 2"), "{error}");
}
