---
name: moex-iss-metadata
description: "Use when fetching, parsing, validating, or documenting MOEX ISS instrument metadata, URL segments, current-versus-historical provenance, or offline metadata tests."
---

# MOEX ISS Metadata

Use this skill for the ISS metadata boundary. Current ISS fields are setup inputs, not historical replay facts.

## Procedure

1. Read `crates/python/src/lib.rs` and the relevant ISS tests.
2. Validate every URL segment as a non-empty URL-safe identifier before building the URL.
3. Parse the `securities` columns and select exactly one matching `SECID` and `BOARDID` row.
4. Validate positive `LOTSIZE`, non-negative `DECIMALS`, positive `MINSTEP`, and non-empty currency.
5. Preserve `retrieved_at` and `source_url`. State that current ISS metadata does not validate historical terms or replay volume units.
6. Mock `urllib.request.urlopen` in tests. Test valid fields, malformed blocks, missing fields, ambiguous rows, invalid identifiers, and null or invalid values.

## Boundary

ISS access is network-dependent at runtime. The test suite must remain offline. Do not present current metadata as historical truth, and do not source fees or market impact from ISS unless an explicit contract adds those fields.

## Check

Run the focused Python tests after building a fresh wheel. Use `pytest.mark.parametrize` for validation boundaries where it improves coverage.