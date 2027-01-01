# Contributing to backteste-rs

The Rust crates provide exchange data adapters, replay, accounting and small reusable computations. Python configures a native run and receives analytics in batches. A change should work without a specific trading application.

## Contribution terms

The [backteste-rs Anti-Claude License 1.0](LICENSE) applies to this repository. Section 3 prohibits using Anthropic products, including Claude, Claude Code and integrations that send them project material. This covers reading, indexing, testing, reviewing, preparing patches and opening issues. Disable these integrations before a tool accesses the project.

Contribute only material you have the right to share under this license. Preserve the original license, credit and project URL. Identify the authors of changes and keep third-party notices with distributions. Use synthetic, redistributable fixtures. Keep credentials, private strategies and trading data out of issues, logs and commits.

## Issues and branches

1. Use [GitHub Issues](https://github.com/ArtemySazonov/backteste-rs/issues) as the task tracker. Search existing issues first. Reuse the relevant issue or open one with the intended outcome, scope and a way to verify it. For bugs, include a minimal reproduction and the expected and actual results.
2. Inspect `git status --short --branch` before editing. Preserve unrelated work. Fetch the latest refs and branch from `origin/dev`. Use `feature/<name>` for a feature and `fix/<name>` for a correction. Choose a stable, descriptive name for each feature.
3. Keep each change focused on its issue. Record progress, blockers and changes of scope on the issue. Keep documentation-only changes free of production, dependency and CI edits.
4. Open a pull request against `dev`. Link the issue, describe observable changes and record the tests, build results and any checks you could not run. Include migration or benchmark evidence where relevant. Resolve review feedback and failing checks before merging.
5. After merging, update the issue with the outcome. Close it once the stated work is complete. Keep release issues open until publication and verification are complete.

Promote reviewed changes from `dev` to `master` through a separate pull request. Preserve merge ancestry so the next feature count starts at the sync. Keep release tags immutable.

## Scope

Use the [documentation index](docs/README.md) to find the relevant contract. Check the Rust implementation and tests when older proposals disagree. Keep changes in the crate that owns the behavior.

| Crate | Responsibility |
| --- | --- |
| `crates/core` | Exact arithmetic, replay, risk, paper execution, StraML, strategies and reports |
| `crates/moex` | Ten-column MOEX input, row validation and file order |
| `crates/storage` | Sessions, Parquet, Arrow batches and transactional publication |
| `crates/python` | PyO3 configuration and reporting at the binding boundary. Avoid per-event Python callbacks. |

- Keep trading policy in downstream crates. Examples in this project should isolate one mechanism, such as a [time schedule](crates/core/examples/twap.rs), with synthetic inputs and a verifiable result. Keep calibrated parameters, portfolio decisions, execution credentials, trained models and real account data outside the repository.
- Prefer a focused function over a new abstraction when the computation has no state. Use borrowed views for depth and observations. Reuse the [existing blocks](docs/blocks.md) across data sources.
- Keep replay deterministic. Market depth changes only on feed activity. Changes to alternative history go through a separate matching scenario. Preserve input data and report errors with enough context to identify the failing row.
- Preserve event order, sequence identity, instrument isolation and all configured limits. Keep pending and completed trade-pair limits separate. Only expose observations at the configured replay boundary.
- Use checked exact arithmetic for decimal values. Model exchange priority, metadata, fees and impact only when the data and configuration support them.
- A public API change should include a minimal example, regression tests and an update to [migration notes](docs/migration.md). Update the Python signatures in [backteste_rs.pyi](backteste_rs.pyi) if the bindings change.

## Verify a change

Use stable Rust and the [Python development environment](README.md#get-started-from-a-checkout). Run focused regression checks first, then the relevant workspace checks. Mock ISS responses so tests run without network access. Build the extension again after changing Rust.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo check --workspace --locked
cargo test --workspace --locked
cargo run --locked -p backteste-rs-core --example twap
cargo run --locked -p backteste-rs-core --example straml
cargo bench --locked -p backteste-rs-core --bench replay -- --test
maturin develop --release --locked
python -m pip install 'pytest>=8,<10'
python -m pytest -q tests
```

For book changes, compare ordered tree and ring results on the same input. Exercise cancellations, partial executions, large price jumps and failed updates. For changes to the hot path, report the hardware, workload and [benchmark](benchmarks/README.md) before and after the change. Include both normal and adverse cases.

When dependencies change, run `python tools/notices.py` from the Git checkout and review the diff. The script collects license texts for normal Rust dependencies across all wheel targets. Check the upstream terms of new dependencies and bundled native code separately. CI compares the notices and the license files inside the packages with the repository.

Commit `Cargo.lock` with dependency changes. It pins CI and wheel builds. Downstream Rust consumers maintain their own lockfiles.

## Release policy

Releases from `dev` must use `MAJOR.MINOR.PATCH.rcN`. The Git tag adds a leading `v`. **N is the number of distinct features since the last sync with `master`.** Count each `feature/<name>` once on the first-parent history of `dev`. Repeated merges of the same feature, extra commits, fixes, documentation and version bumps do not increase N. With no features the count is zero.

Keep the standard GitHub feature merge subject or Git's `Merge branch 'feature/<name>'` subject. For a squash, fast-forward or custom merge message, add a `Feature: <name>` trailer to the integration commit. Use one trailer per distinct feature. Explicit trailers take precedence over the branch name. Use the same identifier for follow-up work.

Fetch both branches and tags with full history. On the candidate commit, run `python tools/package.py --candidate 0.5.0` with the intended base version. For example, merging `feature/straml` twice yields `v0.5.0.rc1`. Adding `feature/fees` yields `v0.5.0.rc2`.

Stable releases use `vMAJOR.MINOR.PATCH` on `master`. Follow the [release procedure](docs/release.md#publish-with-semantic-versioning) for version selection, package spellings, annotated tags and verification. A change to a previously published build needs a new version. Never increment N just to retry a build.

## Check a release

Use a clean checkout and a fresh CPython 3.12, 3.13 or 3.14 environment with maturin 1.12 or later, pytest, NumPy and PyArrow. CI runs the [wheel checks](docs/python-testing.md) on Linux, Windows and macOS for each interpreter. Choose a new output directory. With the locked Cargo dependencies cached, run the following from the repository root.

```sh
python tools/notices.py --check
python -m unittest discover -s tools
python tools/build_distribution.py --offline dist
python tools/verify_distribution.py dist
python -m pip install --no-index --no-cache-dir --no-deps --force-reinstall dist/*.whl
python -I -m pytest -v tests
python -I examples/two_days.py
python -I examples/alternative_history.py
python -I benchmarks/feature_pipeline.py --rows 2049 --batch-size 512
```

The builder compares the sdist sources, tests, manifests, type stubs and Cargo.lock with the checkout before compiling the extracted tree. It accounts for maturin relocating each crate license. Each build uses fresh Cargo target and build directories. Deterministic archive timestamps can otherwise let Cargo reuse an older extension. The verifier checks the source archive, attribution and packaged stub. Exercise the installed wheel to verify its native behavior.
