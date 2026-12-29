"""Verify attribution and package contents after building an sdist and a wheel."""

import sys
import tarfile
import zipfile
from email.parser import BytesParser
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FILES = ("LICENSE", "THIRD_PARTY_NOTICES")
LICENSE_ID = "LicenseRef-Backteste-rs-Source-Available-1.0"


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


def main(dist):
    (source,) = dist.glob("backteste_rs-*.tar.gz")
    with tarfile.open(source) as archive:
        (prefix,) = {path.split("/")[0] for path in archive.getnames()}

        def read(name):
            return archive.extractfile(f"{prefix}/{name}").read()

        check_files(read("PKG-INFO"), read)
        for manifest in (ROOT / "crates").glob("*/Cargo.toml"):
            crate = manifest.parent.name
            if read(f"crates/{crate}/LICENSE") != (ROOT / "LICENSE").read_bytes():
                raise ValueError(f"License mismatch for {crate}")

    wheels = list(dist.glob("backteste_rs-*.whl"))
    if not wheels:
        raise ValueError("No wheel to verify")
    for wheel in wheels:
        check_wheel(wheel)


def check_wheel(wheel):
    with zipfile.ZipFile(wheel) as package:
        package.getinfo("backteste_rs/__init__.pyi")
        (path,) = [p for p in package.namelist() if p.endswith(".dist-info/METADATA")]
        base = path.rsplit("/", 1)[0]
        check_files(
            package.read(path), lambda name: package.read(f"{base}/licenses/{name}")
        )


if __name__ == "__main__":
    main(Path(sys.argv[1]))
