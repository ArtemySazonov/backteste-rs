"""Check the installed wheel and all four workspace members together."""

import importlib.metadata
from pathlib import Path

import pytest

import backteste_rs as bt


def test_native_extension_matches_installed_distribution():
    assert bt.__version__ == importlib.metadata.version("backteste-rs")


def test_workspace_versions_match_the_wheel_and_locked_crates():
    tomllib = pytest.importorskip("tomllib")  # CI uses Python 3.12.
    root = Path(__file__).resolve().parents[1]

    def read(path):
        return tomllib.loads((root / path).read_text(encoding="utf-8"))

    assert read("pyproject.toml")["project"]["version"] == bt.__version__
    version = bt.__version__.replace("rc", "-rc.")
    locked = read("Cargo.lock")["package"]
    quant = {p["name"]: p["version"] for p in locked if p["name"].startswith("backteste-rs-")}
    expected = {}
    for member in read("Cargo.toml")["workspace"]["members"]:
        manifest = read(Path(member) / "Cargo.toml")
        assert manifest["package"]["version"] == version
        expected[manifest["package"]["name"]] = version
        for name, dependency in manifest.get("dependencies", {}).items():
            if name.startswith("backteste-rs-"):
                assert dependency["version"] == f"={version}"
    assert quant == expected
