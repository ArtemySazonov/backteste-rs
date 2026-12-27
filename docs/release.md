# Release validation

Use a single version for the four Rust crates, exact internal version constraints and the Python distribution. Commit the workspace lockfile. Rust applications that depend on the crates should pin the release or Git revision and keep their own lockfile.

The Python package declares CPython 3.9 or newer. CI exercises Python 3.12 on Linux. An extension wheel targets the interpreter and platform named in its filename. Build and verify another wheel for each additional target.

## Checks

- Run [the contributor checks](../CONTRIBUTING.md) and review the [coverage scope](coverage.md).
- Build a source distribution and then a wheel from that archive. Verify that the stub is packaged and the native extension reports the same version as the installed distribution. Follow the [installed-wheel procedure](python-testing.md).
- Run both examples and the small benchmark smoke test in [CI](../.github/workflows/ci.yml). Keep benchmark results separate from correctness claims.
- Verify that the distribution contains no source market data, credentials, private strategies or generated research output.

PyO3 0.29 uses `Python::detach` for native replay. Maturin 1.9.4 or newer configures extension builds separately from Rust test executables. When testing Rust locally, use a Python installation with development libraries and set `PYO3_PYTHON` to the intended interpreter.

Store the exact source revision, lockfile, tested wheels and interpreter details together. To roll back, reinstall a verified matching wheel and restore the consuming application's previous Rust dependency pin. Re-run a known study before using a new release on a larger archive.
