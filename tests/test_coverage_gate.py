"""The coverage gate must fail closed even when a percentage rounds to 100."""

import runpy
from pathlib import Path

import pytest


ROOT = Path(__file__).resolve().parents[1]
REPORT = runpy.run_path(str(ROOT / "scripts" / "coverage_report.py"))


@pytest.mark.parametrize("name", ["source_lines", "lines", "functions"])
@pytest.mark.parametrize(("count", "hits"), [(0, 0), (10_000_000, 9_999_999)])
def test_exact_counts_are_required(name, count, hits):
    complete = {"count": 1, "covered": 1}
    summary = {"source_lines": complete, "totals": {"lines": complete, "functions": complete}}
    REPORT["check_summary"](summary)
    section = summary if name == "source_lines" else summary["totals"]
    section[name] = {"count": count, "covered": hits}
    with pytest.raises(SystemExit, match=name):
        REPORT["check_summary"](summary)


def test_lcov_is_checked_independently_of_the_native_summary(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    source = tmp_path / "module.rs"
    lcov = tmp_path / "run.lcov"
    lcov.write_text("SF:module.rs\nDA:10,8\nDA:12,0,checksum\nend_of_record\n")
    counts = REPORT["lines_by_file"](lcov)
    native = {"files": [{"filename": str(source), "summary": {}}], "totals": {}}
    summary = REPORT["summarize"](native, counts, {source})
    assert summary["source_lines"] == {"count": 2, "covered": 1}
    with pytest.raises(SystemExit, match="No coverage data"):
        REPORT["summarize"](native, counts, {source, tmp_path / "missing.rs"})
    with pytest.raises(SystemExit, match="No coverage data"):
        REPORT["summarize"](native, {}, {source})
    with pytest.raises(SystemExit, match="Unexpected files"):
        REPORT["summarize"](native, counts, set())
