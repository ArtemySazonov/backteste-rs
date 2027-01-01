"""Verify attribution and package contents for an sdist and its wheels."""

import argparse
import tarfile
import zipfile
from email.parser import BytesParser
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FILES = ("LICENSE", "THIRD_PARTY_NOTICES")
LICENSE_ID = "LicenseRef-Backteste-rs-Anti-Claude-1.0"


def check_files(metadata, read):
    fields = BytesParser().parsebytes(metadata)
    if (
        fields["Author"] != "Artemy Sazonov"
        or fields["License-Expression"] != LICENSE_ID
        or sorted(fields.get_all("License-File", [])) != list(FILES)
    ):
        raise ValueError("Missing or incorrect attribution in package metadata")
    for name in FILES:
        if read(name) != (ROOT / name).read_bytes():
            raise ValueError(f"{name} does not match the repository")


def check_source(archive):
    prefix = Path(archive.name).name.removesuffix(".tar.gz")
    members = archive.getmembers()
    names = {member.name for member in members}
    if len(names) != len(members) or any(
        not member.isfile()
        or not member.name.startswith(prefix + "/")
        or ".." in Path(member.name).parts
        for member in members
    ):
        raise ValueError("Unexpected or duplicate archive member")

    def read(name):
        return archive.extractfile(f"{prefix}/{name}").read()

    check_files(read("PKG-INFO"), read)
    patterns = (
        "LICENSE",
        "THIRD_PARTY_NOTICES",
        "README.md",
        "CONTRIBUTING.md",
        "docs/*.md",
        "benchmarks/*.md",
        "Cargo.lock",
        "Cargo.toml",
        "pyproject.toml",
        "backteste_rs.pyi",
        "crates/*/Cargo.toml",
        "crates/*/**/*.rs",
        "crates/core/examples/twap.straml",
        "crates/core/examples/clock.straml",
        "tests/test_*.py",
        "examples/*.py",
        "benchmarks/*.py",
        "tools/notices.py",
    )
    inputs = {path.relative_to(ROOT).as_posix() for pat in patterns for path in ROOT.glob(pat)}
    packed = {name[len(prefix) + 1 :] for name in names}
    relocated = {
        path.removesuffix("Cargo.toml") + "LICENSE"
        for path in inputs
        if path.startswith("crates/") and path.endswith("/Cargo.toml")
    }
    expected_paths = inputs | relocated | {"PKG-INFO"}
    if packed != expected_paths:
        raise ValueError(f"Different source file list: {sorted(packed ^ expected_paths)}")
    for name in sorted(inputs):
        expected = (ROOT / name).read_bytes()
        if name.startswith("crates/") and name.endswith("/Cargo.toml"):
            # maturin moves the workspace license beside each manifest.
            expected = expected.replace(
                b'license-file = "../../LICENSE"', b'license-file = "LICENSE"'
            )
            if read(name.removesuffix("Cargo.toml") + "LICENSE") != (ROOT / "LICENSE").read_bytes():
                raise ValueError(f"License mismatch for {name}")
        if expected != read(name):
            raise ValueError(f"Different source file: {name}")
    return prefix


def check_matrix(source, wheels):
    """Require one matching native wheel for every supported CI target."""
    platforms = {
        "Linux": ("manylinux", "linux_"),
        "Windows": ("win_",),
        "macOS": ("macosx_",),
    }
    missing = {
        (os, python) for os in platforms for python in ("cp312", "cp313", "cp314")
    }
    expected = source.name.removesuffix(".tar.gz")
    for wheel in wheels:
        package, python, abi, platform = wheel.stem.rsplit("-", 3)
        system = next(
            (os for os, prefixes in platforms.items() if platform.startswith(prefixes)), None
        )
        if package != expected or abi != python or (system, python) not in missing:
            raise ValueError(f"Unexpected or duplicate wheel: {wheel.name}")
        missing.remove((system, python))
    if missing:
        raise ValueError(f"Missing wheels: {sorted(missing)}")


def main(dist, *, matrix=False):
    (source,) = dist.glob("backteste_rs-*.tar.gz")
    with tarfile.open(source) as archive:
        check_source(archive)

    wheels = list(dist.glob("backteste_rs-*.whl"))
    if not wheels:
        raise ValueError("No wheel to verify")
    if matrix:
        check_matrix(source, wheels)
    for wheel in wheels:
        check_wheel(wheel)


def check_wheel(wheel):
    with zipfile.ZipFile(wheel) as package:
        if package.read("backteste_rs/__init__.pyi") != (ROOT / "backteste_rs.pyi").read_bytes():
            raise ValueError("Wheel type stub differs from checkout")
        (path,) = [p for p in package.namelist() if p.endswith(".dist-info/METADATA")]
        base = path.rsplit("/", 1)[0]
        check_files(package.read(path), lambda name: package.read(f"{base}/licenses/{name}"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dist", type=Path)
    parser.add_argument("--matrix", action="store_true", help="require the full CI wheel set")
    args = parser.parse_args()
    main(args.dist, matrix=args.matrix)
