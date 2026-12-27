use super::*;

#[test]
fn a_poisoned_state_is_never_returned_to_python() {
    let mut slot = Mutex::new(0);
    let result = std::panic::catch_unwind(|| {
        let _guard = slot.lock().unwrap();
        panic!("simulated failure while holding an exclusive lock");
    });
    assert!(result.is_err());
    assert!(slot.is_poisoned());
    assert!(exclusive(&mut slot, "history").is_err());
}
