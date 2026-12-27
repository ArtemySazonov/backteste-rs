use super::*;

#[test]
fn wall_clock_steps_do_not_reverse_elapsed_time() {
    let second = Duration::from_secs(1);
    let first = ClockReading::from_times(UNIX_EPOCH + second, Duration::ZERO).unwrap();
    let later = ClockReading::from_times(UNIX_EPOCH, second).unwrap();
    assert_eq!(later.age_since(first), Ok(1_000_000));
    assert_eq!(
        first.age_since(later).unwrap_err(),
        "monotonic clock went backwards"
    );
    assert!(ClockReading::from_times(UNIX_EPOCH - second, second).is_err());
}

#[test]
fn microsecond_conversion_does_not_wrap() {
    let elapsed = Duration::from_micros(u64::MAX);
    let valid = ClockReading::from_times(UNIX_EPOCH, elapsed).unwrap();
    assert_eq!(valid.monotonic_micros, u64::MAX);
    let excessive = elapsed + Duration::from_micros(1);
    let error = ClockReading::from_times(UNIX_EPOCH, excessive).unwrap_err();
    assert_eq!(error, "monotonic clock overflow");
    if let Some(wall) = UNIX_EPOCH.checked_add(excessive) {
        let error = ClockReading::from_times(wall, elapsed).unwrap_err();
        assert_eq!(error, "wall clock overflow");
    }
}
