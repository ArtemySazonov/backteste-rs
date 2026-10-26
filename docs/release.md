# Release Validation

## Supported Matrix

The package metadata declares Python `>=3.9`. Release evidence currently covers CPython 3.12 on macOS arm64 with the `cp312-cp312-macosx_11_0_arm64` wheel tag. Python 3.9, 3.10, 3.11, 3.13, and 3.14 are declared or possible environments, but they are not validated by this release audit. PyO3 0.21 rejects Python 3.14 unless the stable ABI override is used; do not use that override as release evidence.

The CI Python job uses CPython 3.12 on Ubuntu. It builds with `Cargo.lock`, installs the one wheel produced in the job with `--no-deps`, and runs the installed package tests with `pytest -v`. Rust CI runs formatting, locked workspace tests, and locked Clippy.

## Fresh Wheel Recipe

Use a supported build interpreter and select one wheel path. Do not use a wildcard during installation.

```sh
rm -rf target/wheels-release-audit /tmp/backteste-rs-wheel-smoke312-audit
PYO3_PYTHON="$PWD/.venv/bin/python" .venv/bin/python -m maturin build --locked --release --interpreter "$PWD/.venv/bin/python" --out target/wheels-release-audit
wheel_path=$(find target/wheels-release-audit -maxdepth 1 -type f -name 'backteste_rs-*.whl' -print -quit)
python3.12 -m venv /tmp/backteste-rs-wheel-smoke312-audit
/tmp/backteste-rs-wheel-smoke312-audit/bin/python -m pip install pytest
/tmp/backteste-rs-wheel-smoke312-audit/bin/python -m pip install --force-reinstall --no-deps "$wheel_path"
/tmp/backteste-rs-wheel-smoke312-audit/bin/python -m pytest -v tests/test_python_api.py
```

The suite mocks MOEX ISS responses. It does not require live network access. The installed extension must import from the isolated environment before the test command runs.

## Limitations And Rollback

This recipe validates the wheel and API at one source revision. It does not validate historical ISS terms, full 177 MB replay, 1 TB workloads, or every platform and Python version. Record the wheel path, SHA256, source revision, and test result with each audit. If a release candidate fails, retain the prior candidate and rebuild after the owning source or packaging change. Do not publish from an audit that has a failed or blocked gate.