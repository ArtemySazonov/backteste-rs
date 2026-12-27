#!/usr/bin/env bash
# Run in a disposable Python environment with maturin, pytest, numpy and pyarrow.
set -euo pipefail
cd "$(dirname "$0")/.."

export CARGO_TARGET_DIR="$PWD/target/coverage"
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_TEST_DEBUG=0
export RUSTFLAGS="-C instrument-coverage"
export PYO3_PYTHON="$(python -c 'import sys; print(sys.executable)')"
report="$CARGO_TARGET_DIR/report"
mkdir -p "$report"
run=$(mktemp -d "$CARGO_TARGET_DIR/run.XXXXXXXX")
trap 'rm -rf -- "$run"' EXIT
export LLVM_PROFILE_FILE="$run/build-%p-%m.profraw"

cargo test --locked --workspace --tests --no-run \
    --message-format=json-render-diagnostics > "$run/binaries.jsonl"

# Install exactly this build. The extension and the Rust test executables
# contribute profiles to the same report, including calls made through Arrow.
python -m maturin build --locked -i "$PYO3_PYTHON" --out "$run"
wheels=("$run"/*.whl)
test "${#wheels[@]}" -eq 1
python -m pip install --force-reinstall --no-deps "${wheels[0]}"
export LLVM_PROFILE_FILE="$run/test-%p-%m.profraw"
cargo test --locked --workspace --tests
python -I -m pytest -q tests
python -I scripts/coverage_report.py "$run" "$report" "$@"
