---
name: python-rust-validation
description: "Use when validating the PyO3 Python API, Rust wheel builds, GIL behavior, pytest parameterization, clean-environment imports, or Rust/Python integration contracts."
---

# Python and Rust Validation

Use this skill for binding changes and release-like Python validation.

## Procedure

1. Run `cargo test --workspace --locked`.
2. Build a fresh wheel with the selected build interpreter, for example `./.venv/bin/python -m maturin build --locked --out target/wheels-smoke`.
3. Create a clean smoke environment with `python3 -m venv /tmp/backteste-rs-wheel-smoke`, install test dependencies with `/tmp/backteste-rs-wheel-smoke/bin/python -m pip install 'pytest>=8,<10' pyarrow numpy`, and install the exact wheel path with `/tmp/backteste-rs-wheel-smoke/bin/python -m pip install --force-reinstall --no-deps target/wheels-smoke/backteste_rs-<version>-<tag>.whl`.
4. Run `/tmp/backteste-rs-wheel-smoke/bin/python -I -m pytest -v tests` from that clean environment. Do not use an unbuilt local module or a wildcard that can select stale wheels as wheel evidence.
5. Use `pytest.mark.parametrize` for invalid sides, zero quantities, URL segments, and other boundary inputs.
6. Test PyO3 conversions at the binding boundary. Unsigned negative Python integers can fail as `OverflowError` before Rust validation.
7. For long replay calls, verify that the GIL is released by running a worker thread during `engine.run`.

## Review points

Check `Send` and GIL assumptions before changing threaded or blocking code. Keep ISS tests network-mocked. Report build warnings and environment limitations separately from test results.