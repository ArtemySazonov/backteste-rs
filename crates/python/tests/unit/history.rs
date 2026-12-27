use super::*;

/// A native call can release the GIL while holding the exclusive history
/// borrow. Even a property read must fail promptly during that interval.
#[test]
fn getters_reject_reentrant_access_and_can_be_read_after_release() {
    crate::tests::initialize_python();
    Python::attach(|py| {
        let history = Bound::new(
            py,
            HistoryPy {
                inner: Mutex::new(None),
                completed: Some(HistorySummary {
                    event_count: 7,
                    skipped_cancels: 2,
                }),
            },
        )
        .unwrap();
        let exclusive = history.borrow_mut();
        for field in ["event_count", "skipped_cancels"] {
            let error = history.getattr(field).unwrap_err();
            assert!(error.is_instance_of::<PyRuntimeError>(py));
        }
        drop(exclusive);
        for (field, expected) in [("event_count", 7), ("skipped_cancels", 2)] {
            let value = history.getattr(field).unwrap().extract::<u64>().unwrap();
            assert_eq!(value, expected);
        }
    });
}
