# Decision Record: Engine Documentation Package

- **Owner:** Quantitative Technical Writer. **Workflow:** `backteste-rs`. **Iteration:** `010`. **Shard:** `docs-lead/package`. **Language policy:** `STE_BASED`.
- **Problem:** Existing canonical pages described core contracts but did not provide one discoverable package, a complete Python walkthrough, or a focused operations and accounting reference.
- **Writer decision:** Add `docs/README.md` and five focused guides for architecture, execution, Rust API, Python usage, and operations. Link existing canonical pages instead of duplicating them. Correct documentation claims only when Rust source or the public stub supports the correction.
- **Reason and trade-off:** Source inspection is the authority. The package states exact arithmetic, observation barriers, strict NVTK overfill rejection, bounded state, current-only ISS provenance, and missing PnL/latency/cancel behavior. It does not add functionality or marketing claims. The worked sweep documents the current impact proxy and cash formulas, including their separation.
- **Lead decision:** Accept this as a documentation-only packet. Keep source, tests, executable configuration, dependencies, coverage evidence, and excluded untracked records unchanged. The parent must arrange independent QA before commit.
- **Validation:** Static Markdown-link and whitespace checks are required. The synthetic Python example must be checked against the installed build artifact when feasible. Full workspace tests are not a documentation gate; any run result must be reported separately.
- **Uncertainty:** The current worktree contains unrelated `.gitignore`, `.vscode`, `.DS_Store`, PDF, and untracked iteration records. They are preserved and excluded from this packet.

## Iteration 010 QA revision

- **QA decision (attributed):** Revise the packet for four documentation findings: link the root README to `docs/README.md`; document that decreasing timestamps are rejected while equal timestamps are accepted; align `docs/core.md` with that enforcement; and replace the unsupported operations link-validation reference with a reproducible command. The synthetic execution evidence remains `2` events, fills `[5, 7]`, and VWAP `100.583333333333`.
- **Lead decision (attributed):** The revised packet remains documentation-only. Rust source is authoritative, no new behavior is introduced, and only the previous packet's documentation ownership is changed. Parent retesting is required before final QA acceptance; this record does not claim acceptance.
- **Validation status:** Focused link check, synthetic clean-wheel example, and `git diff --check` were rerun for this revision. Workspace test results are reported separately and are not a documentation gate. The three sibling team policy files were unavailable in the repository, so full policy conformance could not be verified.

## Iteration 010 final disposition

- **Quantitative QA Engineer decision (attributed):** `PASS`, no findings. The documented link check is clean, `git diff --check` is clean, and the clean-wheel two-event run confirms fills `[5, 7]`, VWAP `100.583333333333`, equal timestamps accepted, decreasing timestamps rejected, fees `12.07`, and impact `2.4`. The checks passed.
- **Policy record:** QA read all three sibling policies from the exact user-provided prompt paths successfully. The earlier writer-tool limitation must not be interpreted as evidence that those files were inherently absent.
- **Lead disposition (attributed):** Accept the documentation-only package for the local commit pending. There is no code behavior change.