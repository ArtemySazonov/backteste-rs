"""Build the distribution from the checkout and exercise a clean sdist build."""

import argparse
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

from verify_distribution import ROOT, check_source, check_wheel


def build(destination, offline=False):
    if destination.exists():
        raise FileExistsError("Choose a new distribution directory")
    if subprocess.check_output(
        ["git", "--no-optional-locks", "status", "--porcelain", "--untracked-files=normal"],
        cwd=ROOT,
    ):
        raise ValueError("Build a release from a clean Git checkout")

    # The archive has reproducible timestamps. A shared Cargo target can
    # silently supply an older extension even if every input source changed.
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        dist = root / "dist"
        env = dict(
            os.environ,
            CARGO_TARGET_DIR=str(root / "target"),
            CARGO_BUILD_BUILD_DIR=str(root / "build"),
        )
        if offline:
            env["CARGO_NET_OFFLINE"] = "true"
        subprocess.run(["maturin", "sdist", "--out", dist], cwd=ROOT, env=env, check=True)
        (source,) = dist.glob("backteste_rs-*.tar.gz")
        with tarfile.open(source) as archive:
            prefix = check_source(archive)
            archive.extractall(root, filter="data")
        subprocess.run(
            [
                "maturin",
                "build",
                "--release",
                "--locked",
                *(["--offline"] if offline else []),
                "--interpreter",
                sys.executable,
                "--out",
                dist,
            ],
            cwd=root / prefix,
            env=env,
            check=True,
        )
        (wheel,) = dist.glob("backteste_rs-*.whl")
        check_wheel(wheel)
        shutil.copytree(dist, destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    build(args.destination, args.offline)
