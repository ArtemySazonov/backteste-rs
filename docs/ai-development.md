# AI Development Guide

This repository uses a small, shared AI guidance pack. Root [AGENTS.md](../AGENTS.md) applies to all work. Load a focused skill when its description matches the task:

| Task | Skill |
| --- | --- |
| Replay, matching, accounting, limits, no-lookahead | [L3 replay correctness](../.github/skills/l3-replay-correctness/SKILL.md) |
| MOEX ISS setup metadata and provenance | [MOEX ISS metadata](../.github/skills/moex-iss-metadata/SKILL.md) |
| PyO3, wheels, GIL, and pytest validation | [Python and Rust validation](../.github/skills/python-rust-validation/SKILL.md) |

## Onboarding

1. Read `AGENTS.md`.
2. Inspect `git status --short --branch` and preserve unrelated changes.
3. Read the canonical contract and the owning source module.
4. Select the focused skill from the table.
5. Make the smallest owned change. Run the narrowest useful check, then the relevant workspace check.

The docs under `docs/` describe contracts and test practice. The agentic records describe decisions. Older proposal text can be stale; actual Rust and Python source define current behavior.

## Maintenance

Update a skill when its commands, triggers, or validated API facts change. Keep examples runnable and portable. Use `.venv/bin/python` only as an example environment path. Do not add mandatory delegation, automatic Git actions, external services, or invented tools to shared guidance.