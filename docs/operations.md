# Operations

## Supported evidence

The package metadata declares Python `>=3.9`. Current release evidence covers CPython 3.12 on macOS arm64 with the wheel tag `cp312-cp312-macosx_11_0_arm64`. The repository also contains Rust workspace checks and core coverage evidence. These facts do not certify every declared Python version, platform, workload size, or historical dataset.

Run the focused documentation checks from the repository root. This standard-library command resolves repository-local Markdown links and reports missing targets:

```sh
python3.12 -c 'from pathlib import Path; import re, sys; root = Path("."); errors = []; pattern = re.compile(r"\[[^\]]+\]\(([^)#]+)(?:#[^)]+)?\)"); [errors.append(f"{path}: {target}") for path in root.glob("**/*.md") if not any(part in {".git", "target", ".venv"} for part in path.parts) for target in pattern.findall(path.read_text(encoding="utf-8")) if target and not target.startswith(("http://", "https://", "mailto:")) and not (path.parent / target).resolve().exists()]; print("missing links:", *errors, sep="\n") if errors else print("markdown links: passed"); sys.exit(bool(errors))'
python3.12 -m pytest -q tests/test_python_api.py
cargo test --workspace --locked
```

The Python command uses the current environment. For release evidence, use the exact-wheel clean-environment recipe in [release.md](release.md). Documentation-only changes do not require a full workspace test claim; record commands as passed, failed, not run, or blocked.

## Troubleshooting

| Symptom | Likely cause | Action |
| --- | --- | --- |
| `invalid header` | CSV header differs from the ten-column contract | Use the exact header in [moex-format.md](moex-format.md) |
| `UnmatchedTrade` | Input ended with a pending trade pair | Check pair identity and increase the pending cap only when justified |
| NVTK overfill | Strict visible-order quantity is exceeded | Treat the file as incompatible with the current contract; do not disable the check |
| `InsufficientCash` | Buy notional plus fee exceeds cash | Increase configured starting cash or reduce order quantity |
| `InsufficientPosition` | Sell exceeds simulated long inventory | Replay prior buys or reduce the sell quantity |
| `ReportLimit` | Retained execution count reached its cap | Increase the cap or reduce strategy output |
| `Poisoned` | A prior run failed | Create a new engine and replay from the required start |
| ISS metadata rejection | Missing, ambiguous, or invalid current ISS fields | Inspect the mocked response or use reviewed historical overrides |

## Resource bounds

The CSV adapter streams rows. Memory is bounded by live books, strategy state, pending pairs, completed pair keys, and retained execution reports. A large completed-pair limit can consume substantial memory. The engine does not provide an unbounded history mode.

## Roadmap and explicit gaps

The current implementation has no PnL or mark-to-market report, latency model, cancel snapshot, exchange matching or FIFO queue, tick/lot conversion, non-RUB settlement, historical ISS resolver, or whole-run rollback. Adding any of these changes the contract and requires source, tests, and documentation updates. The bundled data also does not establish exchange priority, session semantics, or historical metadata.

## Related evidence

- [Release audit](release.md) contains the exact wheel recipe and support limits.
- [Coverage evidence](coverage.md) contains the current core line counts and commands.
- [Python tests](python-testing.md) describes installed-wheel testing.
- [AI development](ai-development.md) describes repository development conventions.