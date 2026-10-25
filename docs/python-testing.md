# Python API Tests

The Python integration tests require the built `backteste_rs` extension and
pytest. Use one interpreter to build the wheel and a separate, clean virtual
environment to smoke-test that exact wheel:

```sh
./.venv/bin/python -m maturin build --locked --out target/wheels-smoke
python3 -m venv /tmp/backteste-rs-wheel-smoke
/tmp/backteste-rs-wheel-smoke/bin/python -m pip install pytest
/tmp/backteste-rs-wheel-smoke/bin/python -m pip install --force-reinstall --no-deps target/wheels-smoke/backteste_rs-<version>-<tag>.whl
/tmp/backteste-rs-wheel-smoke/bin/python -m pytest -v
```

Replace `<version>-<tag>` with the single wheel filename produced in the fresh
`target/wheels-smoke` directory. Do not use a wildcard that can select stale
wheels. The build interpreter and the clean smoke interpreter are separate.

The tests use synthetic CSV input and temporary directories. They do not read
the bundled order log or access a network service. Parameterized cases cover
invalid order sides, zero quantities, ISS fields, invalid URL segments, and
malformed or invalid ISS responses. A mocked network failure checks the
10-second timeout and error message. A negative Python integer raises
`OverflowError` during unsigned argument conversion before Rust validation;
the tests do not assert `ValueError` for that input. The suite also checks
exact fill values, configuration limits, multi-instrument replay, and GIL
release during replay.

The binding registration remains in `crates/python/src/lib.rs`. Current ISS
fetch and parsing behavior, including its Rust parser tests, lives in
`crates/python/src/iss.rs`. ISS access remains opt-in and outside replay.