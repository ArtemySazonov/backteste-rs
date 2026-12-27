use super::*;
use std::sync::Once;

// Register the extension before the first interpreter start, even when
// Rust's test harness starts several binding tests at once.
pub(crate) fn initialize_python() {
    static START: Once = Once::new();
    START.call_once(|| {
        pyo3::append_to_inittab!(backteste_rs);
        Python::initialize();
    });
}

#[test]
fn the_embedded_module_registers_its_types_and_package_version() {
    initialize_python();
    Python::attach(|py| {
        let module = py.import("backteste_rs").unwrap();
        let version = module
            .getattr("__version__")
            .unwrap()
            .extract::<String>()
            .unwrap();
        assert_eq!(version, env!("CARGO_PKG_VERSION"));
        for name in [
            "BacktestEngine",
            "AlternativeHistory",
            "Strategy",
            "calculate_features",
        ] {
            assert!(module.getattr(name).unwrap().is_callable());
        }
    });
}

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
