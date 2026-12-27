use super::*;

#[test]
fn size_limits_are_inclusive_without_allocating_large_files() {
    assert_eq!(validate_size(MAX_FILE_BYTES, "log"), Ok(()));
    for size in [MAX_FILE_BYTES + 1, u64::MAX] {
        let error = validate_size(size, "log").unwrap_err();
        assert_eq!(error, "log: order log exceeds size limit");
    }
}
