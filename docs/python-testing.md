# Installed-wheel checks

Use a fresh build directory so an old wheel cannot satisfy a test. Run these commands from a checkout with stable Rust, Python 3.12 and the appropriate Python development libraries.

```sh
set -eu
work=$(mktemp -d)
python3.12 -m venv "$work/build"
"$work/build/bin/python" -m pip install 'maturin>=1.9.4,<2'
"$work/build/bin/maturin" sdist --out "$work/dist"
tar -xzf "$work"/dist/backteste_rs-*.tar.gz -C "$work"
(
  cd "$work"/backteste_rs-*/
  "$work/build/bin/maturin" build --release --locked -i "$work/build/bin/python" --out "$work/dist"
)
set -- "$work"/dist/backteste_rs-*.whl
test "$#" -eq 1
python3.12 -m venv "$work/test"
"$work/test/bin/python" -m pip install "$1" 'pytest>=8,<10' pyarrow numpy
"$work/test/bin/python" -I -m pytest -v tests
```

The suite includes both unittest cases and parameterized pytest checks. The `-I` flag prevents imports from a local checkout or a user-specific Python path. The ISS tests mock the HTTP client. Replay and feature tests use synthetic files and read their output back.

The thread tests cover interpreter progress during native replay and use of a single engine on successive threads. The version test compares the wheel, extension, workspace manifests and lockfile. See [release validation](release.md) for additional checks.
